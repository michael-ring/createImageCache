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
    Field::PSFSignalWeight,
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
    /// Approximate PSF signal weight, see [`psf_signal_weight`].
    pub psf_signal_weight: Option<f64>,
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

/// Largest sample value, to put pixel values on the 0..1 scale.
const SAMPLE_MAX: f64 = 65535.0;

/// Radius of a Moffat (beta 4) profile at one tenth of its maximum, in units
/// of its sigma: (1 + r^2 / sigma^2)^-4 = 1/10. PixInsight measures the flux of
/// its PSF Signal Weight inside the ellipse at this level (the FWTM).
fn tenth_maximum_radius() -> f64 {
    (10.0_f64.powf(0.25) - 1.0).sqrt()
}

/// Fitted Moffat sigma divided by the measured HFR, both in pixels. The median
/// over the 11,300 stars of the two test cameras is 2.29 (`cdk14`) and 2.11
/// (`speedy`), with 80 % of the stars within 0.3 of it. It gives the size of a
/// star without fitting a PSF to it, which is what takes the time.
const SIGMA_PER_HFR: f64 = 2.2;

/// An approximation of PixInsight's PSF Signal Weight (PSFSW).
///
/// PixInsight describes it as the sum of the stars' PSF fluxes plus the sum of
/// their mean fluxes (flux per pixel of the FWTM ellipse, which rises as stars
/// get smaller), divided by the noise times the background. This follows that
/// structure with the detector's own numbers: the flux of every detected star
/// (summed pixels above the local background), the size of the ellipse from the
/// star's HFR (see [`SIGMA_PER_HFR`]; no PSF is fitted), the noise from the
/// detector's kappa-sigma estimate (PixInsight uses a multiscale one), and all
/// of it on the 0..1 sample scale. PixInsight's normalization constants are
/// not published, so they are 1 here. The value ranks the frames of one
/// session against each other; it is not comparable to PixInsight's number.
///
/// `None` when no star has a usable flux and size, or the noise or background
/// is not positive.
pub fn psf_signal_weight(result: &HocusFocusDetectionResult) -> Option<f64> {
    let radius = tenth_maximum_radius() * SIGMA_PER_HFR;
    let (mut flux, mut mean_flux) = (0.0, 0.0);
    for star in &result.stars {
        let area = std::f64::consts::PI * (radius * star.hfr).powi(2);
        let star_flux = star.flux / SAMPLE_MAX;
        if star_flux.is_finite() && star_flux > 0.0 && area.is_finite() && area > 0.0 {
            flux += star_flux;
            mean_flux += star_flux / area;
        }
    }
    let noise = result.noise_sigma / SAMPLE_MAX;
    let background = result.background_mean / SAMPLE_MAX;
    if flux > 0.0 && noise > 0.0 && background > 0.0 {
        Some((flux + mean_flux) / (noise * background))
    } else {
        None
    }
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
        psf_signal_weight: psf_signal_weight(result),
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
    if let Some(weight) = stars.psf_signal_weight {
        set_if_empty(meta, Field::PSFSignalWeight, Raw::Float(weight));
    }
}

pub fn needs_pixels(meta: &Meta) -> bool {
    COMPUTED.iter().any(|field| meta.is_empty(*field))
}

/// Whether the PSF of every star has to be fitted: only `FWHM` and
/// `Eccentricity` need it. The detector fits one star after the other, which is
/// most of the time of step 7 (about four fifths on the test frames), so a frame
/// whose JSON has both is measured without it.
fn needs_psf_fit(meta: &Meta) -> bool {
    meta.is_empty(Field::FWHM) || meta.is_empty(Field::Eccentricity)
}

/// Detection settings: HocusFocus 4, with a Moffat PSF fit per star when
/// `fit_psf` is set.
fn detection_params(fit_psf: bool) -> HocusFocusParams {
    let mut params = HocusFocusParams::v4();
    params.psf_type = if fit_psf {
        PSFType::Moffat4
    } else {
        PSFType::None
    };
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

    let params = detection_params(needs_psf_fit(meta));
    let result = detect_stars_hocus_focus(&samples, image.width, image.height, &params);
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
    use seiza_stars::hocus_focus_star_detection::HocusFocusStar;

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
            psf_signal_weight: Some(1234.5678),
        };
        let mut meta = Meta::default();
        fill_stars(&mut meta, &stars, Some(0.3));
        assert_eq!(meta.get(Field::DetectedStars), Some("3145"));
        assert_eq!(meta.get(Field::HFR), Some("3.50"));
        assert_eq!(meta.get(Field::FWHM), Some("2.10"));
        assert_eq!(meta.get(Field::Eccentricity), Some("0.51"));
        assert_eq!(meta.get(Field::PSFSignalWeight), Some("1234.56"));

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
            psf_signal_weight: None,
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
        // The weight is approximate and has no recorded value; it must exist
        // and be positive.
        assert!(got(Field::PSFSignalWeight) > 0.0);
    }

    /// A detected star with a flux in ADU and an HFR in pixels, without a fit.
    fn star(flux: f64, hfr: f64) -> HocusFocusStar {
        HocusFocusStar {
            position: (0.0, 0.0),
            hfr,
            fwhm: 3.0,
            brightness: 0.0,
            background: 0.0,
            snr: 10.0,
            flux,
            pixel_count: 100,
            saturated: false,
            psf_model: None,
        }
    }

    fn detection(
        stars: Vec<HocusFocusStar>,
        noise: f64,
        background: f64,
    ) -> HocusFocusDetectionResult {
        HocusFocusDetectionResult {
            stars,
            average_hfr: 2.0,
            average_fwhm: 3.0,
            noise_sigma: noise,
            background_mean: background,
        }
    }

    #[test]
    fn psf_signal_weight_follows_signal_sharpness_noise_and_background() {
        let base = detection(vec![star(6553.5, 2.0)], 65.535, 655.35);
        let weight = psf_signal_weight(&base).unwrap();
        // Hand calculation on the 0..1 scale: flux 0.1, noise 0.001,
        // background 0.01, ellipse radius sqrt(10^0.25 - 1) * 2.2 * HFR.
        let radius = (10.0_f64.powf(0.25) - 1.0).sqrt() * 2.2 * 2.0;
        let area = std::f64::consts::PI * radius * radius;
        let expected = (0.1 + 0.1 / area) / (0.001 * 0.01);
        assert!(
            (weight - expected).abs() < 1e-6 * expected,
            "{weight} {expected}"
        );
        // More signal, smaller stars, less noise or less background all raise it.
        let better = |stars, noise, background| {
            psf_signal_weight(&detection(stars, noise, background)).unwrap()
        };
        assert!(better(vec![star(13107.0, 2.0)], 65.535, 655.35) > weight);
        assert!(better(vec![star(6553.5, 1.0)], 65.535, 655.35) > weight);
        assert!(better(vec![star(6553.5, 2.0)], 32.0, 655.35) > weight);
        assert!(better(vec![star(6553.5, 2.0)], 65.535, 300.0) > weight);
    }

    #[test]
    fn psf_signal_weight_needs_stars_noise_and_background() {
        assert_eq!(psf_signal_weight(&detection(vec![], 1.0, 1.0)), None);
        let one = || vec![star(100.0, 2.0)];
        assert!(psf_signal_weight(&detection(one(), 1.0, 1.0)).is_some());
        assert_eq!(psf_signal_weight(&detection(one(), 0.0, 1.0)), None);
        assert_eq!(psf_signal_weight(&detection(one(), 1.0, 0.0)), None);
        // A star without flux or size adds nothing.
        let useless = vec![star(0.0, 2.0), star(100.0, 0.0), star(f64::NAN, 2.0)];
        assert_eq!(psf_signal_weight(&detection(useless, 1.0, 1.0)), None);
    }

    #[test]
    fn the_psf_is_fitted_only_when_fwhm_or_eccentricity_is_missing() {
        let mut meta = Meta::default();
        assert!(needs_psf_fit(&meta));
        meta.set(Field::FWHM, "2.10".to_string());
        assert!(needs_psf_fit(&meta));
        meta.set(Field::Eccentricity, "0.50".to_string());
        assert!(!needs_psf_fit(&meta));
        assert_eq!(detection_params(true).psf_type, PSFType::Moffat4);
        assert_eq!(detection_params(false).psf_type, PSFType::None);
    }

    #[test]
    fn a_frame_with_fwhm_and_eccentricity_gets_the_weight_without_a_fit() {
        let dir = test_data()
            .join("cdk14")
            .join("2026-11-29")
            .join("NGC 2467");
        let name = "CDK14_OIII_2750_1200.00_2026-11-30_02-09-11_-19.96\u{b0}C_.fits";
        let mut fitted = Meta::default();
        fill_from_file(&mut fitted, &dir.join(name)).unwrap();
        let mut json_like = Meta::default();
        for field in [
            Field::ADUMin,
            Field::ADUMax,
            Field::ADUMean,
            Field::ADUMedian,
            Field::ADUStDev,
            Field::DetectedStars,
            Field::HFR,
            Field::FWHM,
            Field::Eccentricity,
        ] {
            json_like.set(field, fitted.get(field).unwrap().to_string());
        }
        fill_from_file(&mut json_like, &dir.join(name)).unwrap();
        // Same weight with and without the fit: it does not depend on it.
        assert_eq!(
            json_like.get(Field::PSFSignalWeight),
            fitted.get(Field::PSFSignalWeight)
        );
        assert!(json_like.get(Field::PSFSignalWeight).is_some());
    }
}
