//! Step 7: compute the fields that only the pixel data can give.
//!
//! This is the one place that reads pixels. It runs only for an image that
//! still has one of these fields empty after the JSON and the FITS header.

use std::path::Path;

use anyhow::{Context, Result};
use seiza_fits::{FitsImage, Statistics};
use seiza_stars::hocus_focus_star_detection::{
    detect_stars_hocus_focus, HocusFocusDetectionResult, HocusFocusParams,
};
use seiza_stars::{pixel_scale_arcsec, PSFType};

use crate::fields::{Field, Meta};
use crate::format::{render, Raw};

const FOCAL_LENGTH_KEY: &str = "FOCALLEN";
const PIXEL_SIZE_KEY: &str = "XPIXSZ";

/// The fields this module can fill.
const COMPUTED: &[Field] = &[
    Field::ADUMin,
    Field::ADUMax,
    Field::ADUMean,
    Field::ADUMedian,
    Field::ADUStDev,
    Field::DetectedStars,
    Field::HFR,
    Field::FWHM,
    Field::Eccentricity,
];

/// Frame-level star numbers, before unit conversion.
#[derive(Debug, Clone, PartialEq)]
pub struct StarSummary {
    pub count: usize,
    /// Pixels. NaN when no star was measured.
    pub hfr: f64,
    /// Median of the per-star fitted FWHM, in pixels.
    pub fwhm_px: Option<f64>,
    /// Median of the per-star fitted eccentricity.
    pub eccentricity: Option<f64>,
}

/// Median of `values`, or `None` when empty. Non-finite values are skipped.
pub fn median(values: &[f64]) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    Some(if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    })
}

/// Reduces a detection result to the frame-level numbers.
///
/// FWHM and eccentricity are medians over the stars' fitted PSF models. They
/// match the N.I.N.A. HocusFocus values far better than the frame average the
/// detector reports without a fit (see AGENTS.md, "Decisions so far").
pub fn summarize_stars(result: &HocusFocusDetectionResult) -> StarSummary {
    let models: Vec<_> = result
        .stars
        .iter()
        .filter_map(|star| star.psf_model.as_ref())
        .collect();
    let fwhm: Vec<f64> = models.iter().map(|m| m.fwhm).collect();
    let eccentricity: Vec<f64> = models.iter().map(|m| m.eccentricity).collect();
    StarSummary {
        count: result.stars.len(),
        hfr: result.average_hfr,
        fwhm_px: median(&fwhm),
        eccentricity: median(&eccentricity),
    }
}

fn set_if_empty(meta: &mut Meta, field: Field, raw: Raw) {
    if meta.is_empty(field) {
        if let Some(text) = render(field, raw) {
            meta.set(field, text);
        }
    }
}

/// Fills the empty `ADU*` fields.
pub fn fill_adu(meta: &mut Meta, stats: &Statistics) {
    set_if_empty(meta, Field::ADUMin, Raw::Int(i64::from(stats.min)));
    set_if_empty(meta, Field::ADUMax, Raw::Int(i64::from(stats.max)));
    set_if_empty(meta, Field::ADUMedian, Raw::Int(i64::from(stats.median)));
    set_if_empty(meta, Field::ADUMean, Raw::Float(stats.mean));
    set_if_empty(meta, Field::ADUStDev, Raw::Float(stats.std_dev));
}

/// Fills the empty star fields. `FWHM` is in arcseconds, so it stays empty
/// when the pixel scale is unknown.
pub fn fill_stars(meta: &mut Meta, stars: &StarSummary, arcsec_per_pixel: Option<f64>) {
    set_if_empty(meta, Field::DetectedStars, Raw::Int(stars.count as i64));
    if stars.hfr.is_finite() {
        set_if_empty(meta, Field::HFR, Raw::Float(stars.hfr));
    }
    if let Some((fwhm, scale)) = stars.fwhm_px.zip(arcsec_per_pixel) {
        set_if_empty(meta, Field::FWHM, Raw::Float(fwhm * scale));
    }
    if let Some(eccentricity) = stars.eccentricity {
        set_if_empty(meta, Field::Eccentricity, Raw::Float(eccentricity));
    }
}

pub fn needs_pixels(meta: &Meta) -> bool {
    COMPUTED.iter().any(|field| meta.is_empty(*field))
}

/// Detection settings: HocusFocus 4 with a Moffat PSF fit per star.
fn detection_params() -> HocusFocusParams {
    let mut params = HocusFocusParams::v4();
    params.psf_type = PSFType::Moffat4;
    params
}

/// Reads the pixels of `path` and fills the empty computed fields of `meta`.
/// The file is not opened when none of them is empty.
pub fn fill_from_file(meta: &mut Meta, path: &Path) -> Result<()> {
    if !needs_pixels(meta) {
        return Ok(());
    }
    let image = FitsImage::open(path)
        .with_context(|| format!("reading pixel data of {}", path.display()))?;
    // Borrows the samples for 16-bit mono frames, so there is one copy.
    let samples = image.to_u16();

    fill_adu(meta, &image.statistics());

    let result = detect_stars_hocus_focus(&samples, image.width, image.height, &detection_params());
    let scale = image
        .header_f64(FOCAL_LENGTH_KEY)
        .zip(image.header_f64(PIXEL_SIZE_KEY))
        .and_then(|(focal, pixel)| pixel_scale_arcsec(focal, pixel));
    fill_stars(meta, &summarize_stars(&result), scale);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{test_data, TempDir};

    #[test]
    fn median_of_odd_even_and_empty() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 3.0, 2.0]), Some(2.5));
        assert_eq!(median(&[f64::NAN, 5.0]), Some(5.0));
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn adu_fields_are_filled_and_json_values_win() {
        let stats = Statistics {
            min: 381,
            max: 65535,
            mean: 578.0576,
            std_dev: 349.1211,
            median: 566,
            mad: 0.0,
            count: 1,
        };
        let mut meta = Meta::default();
        meta.set(Field::ADUMax, "60000".to_string());
        fill_adu(&mut meta, &stats);
        assert_eq!(meta.get(Field::ADUMin), Some("381"));
        assert_eq!(meta.get(Field::ADUMax), Some("60000"));
        assert_eq!(meta.get(Field::ADUMedian), Some("566"));
        assert_eq!(meta.get(Field::ADUMean), Some("578.05"));
        assert_eq!(meta.get(Field::ADUStDev), Some("349.12"));
    }

    #[test]
    fn fwhm_is_converted_to_arcseconds() {
        let stars = StarSummary {
            count: 3145,
            hfr: 3.5039,
            fwhm_px: Some(7.0),
            eccentricity: Some(0.5183),
        };
        let mut meta = Meta::default();
        fill_stars(&mut meta, &stars, Some(0.3));
        assert_eq!(meta.get(Field::DetectedStars), Some("3145"));
        assert_eq!(meta.get(Field::HFR), Some("3.50"));
        assert_eq!(meta.get(Field::FWHM), Some("2.10"));
        assert_eq!(meta.get(Field::Eccentricity), Some("0.51"));

        let mut unscaled = Meta::default();
        fill_stars(&mut unscaled, &stars, None);
        assert!(unscaled.is_empty(Field::FWHM));
        assert_eq!(unscaled.get(Field::HFR), Some("3.50"));
    }

    #[test]
    fn a_frame_without_stars_has_a_count_but_no_measurements() {
        let stars = StarSummary {
            count: 0,
            hfr: f64::NAN,
            fwhm_px: None,
            eccentricity: None,
        };
        let mut meta = Meta::default();
        fill_stars(&mut meta, &stars, Some(0.3));
        assert_eq!(meta.get(Field::DetectedStars), Some("0"));
        assert!(meta.is_empty(Field::HFR));
        assert!(meta.is_empty(Field::FWHM));
        assert!(meta.is_empty(Field::Eccentricity));
    }

    #[test]
    fn a_complete_image_is_not_opened() {
        let mut meta = Meta::default();
        for field in COMPUTED {
            meta.set(*field, "1".to_string());
        }
        // The file does not exist: success proves it was never opened.
        let tmp = TempDir::new("measure-skip");
        assert!(fill_from_file(&mut meta, &tmp.path().join("absent.fits")).is_ok());
    }

    #[test]
    fn unreadable_file_is_an_error_naming_the_path() {
        let tmp = TempDir::new("measure-bad");
        let path = tmp.path().join("broken.fits");
        std::fs::write(&path, b"not fits").unwrap();
        let err = fill_from_file(&mut Meta::default(), &path).unwrap_err();
        assert!(format!("{err:#}").contains("broken.fits"));
    }

    /// Compares the computed values with the ones N.I.N.A. recorded for the
    /// same frame. The tolerances are the agreement found when the method was
    /// chosen; `DetectedStars` is known to run 22 to 30 % high.
    #[test]
    fn computed_values_match_the_recorded_ones_for_a_real_frame() {
        let dir = test_data()
            .join("cdk14")
            .join("2026-11-29")
            .join("NGC 2467");
        let name = "CDK14_OIII_2750_1200.00_2026-11-30_02-09-11_-19.96°C_.fits";
        let entries = crate::jsonmeta::read_entries(&dir.join("ImageMetaData.json")).unwrap();
        let recorded = entries
            .iter()
            .find(|e| crate::jsonmeta::entry_stem(e) == Some(crate::format::stem_of(name)))
            .expect("recorded entry for the frame");
        let num = |key: &str| recorded[key].as_f64().unwrap();

        let mut meta = Meta::default();
        fill_from_file(&mut meta, &dir.join(name)).unwrap();
        let got = |field: Field| -> f64 { meta.get(field).unwrap().parse().unwrap() };

        assert_eq!(got(Field::ADUMin), num("ADUMin"));
        assert_eq!(got(Field::ADUMax), num("ADUMax"));
        assert_eq!(got(Field::ADUMedian), num("ADUMedian"));
        assert!((got(Field::ADUMean) - num("ADUMean")).abs() < 0.01);
        assert!((got(Field::ADUStDev) - num("ADUStDev")).abs() < 0.01);
        assert!((got(Field::HFR) - num("HFR")).abs() < 0.03);
        assert!((got(Field::FWHM) - num("FWHM")).abs() < 0.06);
        assert!((got(Field::Eccentricity) - num("Eccentricity")).abs() < 0.02);
        let stars = got(Field::DetectedStars);
        assert!(stars >= num("DetectedStars") && stars <= num("DetectedStars") * 1.35);
    }
}
