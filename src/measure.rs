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

/// Radius of the fitted PSF at one tenth of its maximum, in units of the
/// fitted sigma. The flux of PixInsight's PSF Signal Weight is measured inside
/// this ellipse (the full width at tenth maximum, FWTM).
fn tenth_maximum_radius(psf_type: PSFType) -> Option<f64> {
    match psf_type {
        // exp(-r^2 / 2 sigma^2) = 1/10
        PSFType::Gaussian => Some((2.0 * 10.0_f64.ln()).sqrt()),
        // (1 + r^2 / sigma^2)^-4 = 1/10
        PSFType::Moffat4 => Some((10.0_f64.powf(0.25) - 1.0).sqrt()),
        PSFType::None => None,
    }
}

/// An approximation of PixInsight's PSF Signal Weight (PSFSW).
///
/// PixInsight describes it as the sum of the stars' PSF fluxes plus the sum of
/// their mean fluxes (flux per pixel of the FWTM ellipse, which rises as stars
/// get smaller), divided by the noise times the background. This follows that
/// structure with the detector's own numbers: the flux of every fitted star
/// (summed pixels above the local background), the noise from the
/// detector's kappa-sigma estimate (PixInsight uses a multiscale one), and all
/// of it on the 0..1 sample scale. PixInsight's normalization constants are
/// not published, so they are 1 here. The value ranks the frames of one
/// session against each other; it is not comparable to PixInsight's number.
///
/// `None` when no star has a fit, or the noise or background is not positive.
pub fn psf_signal_weight(result: &HocusFocusDetectionResult) -> Option<f64> {
    let (mut flux, mut mean_flux) = (0.0, 0.0);
    for star in &result.stars {
        let Some(model) = &star.psf_model else {
            continue;
        };
        let Some(radius) = tenth_maximum_radius(model.psf_type) else {
            continue;
        };
        let area =
            std::f64::consts::PI * (model.sigma_x * radius).abs() * (model.sigma_y * radius).abs();
        let star_flux = star.flux / SAMPLE_MAX;
        if star_flux.is_finite() && star_flux > 0.0 && area > 0.0 {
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

    fn fitted_star(
        flux: f64,
        sigma: f64,
    ) -> seiza_stars::hocus_focus_star_detection::HocusFocusStar {
        use seiza_stars::PSFModel;
        seiza_stars::hocus_focus_star_detection::HocusFocusStar {
            position: (0.0, 0.0),
            hfr: 2.0,
            fwhm: 3.0,
            brightness: 0.0,
            background: 0.0,
            snr: 10.0,
            flux,
            pixel_count: 100,
            saturated: false,
            psf_model: Some(PSFModel {
                psf_type: PSFType::Moffat4,
                amplitude: 1.0,
                background: 0.0,
                x0: 0.0,
                y0: 0.0,
                sigma_x: sigma,
                sigma_y: sigma,
                theta: 0.0,
                r_squared: 1.0,
                rmse: 0.0,
                fwhm: 3.0,
                eccentricity: 0.0,
            }),
        }
    }

    fn detection(
        stars: Vec<seiza_stars::hocus_focus_star_detection::HocusFocusStar>,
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
        let base = detection(vec![fitted_star(6553.5, 2.0)], 65.535, 655.35);
        let weight = psf_signal_weight(&base).unwrap();
        // Hand calculation on the 0..1 scale: flux 0.1, noise 0.001,
        // background 0.01, tenth-maximum radius sqrt(10^0.25 - 1) sigma.
        let radius_sq = 10.0_f64.powf(0.25) - 1.0;
        let area = std::f64::consts::PI * 4.0 * radius_sq;
        let expected = (0.1 + 0.1 / area) / (0.001 * 0.01);
        assert!(
            (weight - expected).abs() < 1e-6 * expected,
            "{weight} {expected}"
        );
        // More signal, smaller stars, less noise or less background all raise it.
        let better = |stars, noise, background| {
            psf_signal_weight(&detection(stars, noise, background)).unwrap()
        };
        assert!(better(vec![fitted_star(13107.0, 2.0)], 65.535, 655.35) > weight);
        assert!(better(vec![fitted_star(6553.5, 1.0)], 65.535, 655.35) > weight);
        assert!(better(vec![fitted_star(6553.5, 2.0)], 32.0, 655.35) > weight);
        assert!(better(vec![fitted_star(6553.5, 2.0)], 65.535, 300.0) > weight);
    }

    #[test]
    fn psf_signal_weight_needs_fitted_stars_noise_and_background() {
        assert_eq!(psf_signal_weight(&detection(vec![], 1.0, 1.0)), None);
        let star = || fitted_star(100.0, 2.0);
        assert_eq!(psf_signal_weight(&detection(vec![star()], 0.0, 1.0)), None);
        assert_eq!(psf_signal_weight(&detection(vec![star()], 1.0, 0.0)), None);
        let mut unfitted = star();
        unfitted.psf_model = None;
        assert_eq!(
            psf_signal_weight(&detection(vec![unfitted], 1.0, 1.0)),
            None
        );
    }
}
