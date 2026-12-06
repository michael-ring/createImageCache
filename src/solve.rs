//! Step 8: plate solve a frame and record where it points.
//!
//! The solver is `seiza`'s `solve_image`. It reads the frame, finds the stars,
//! and solves around the pointing and pixel scale the FITS header gives (a
//! hinted solve, tens of milliseconds), falling back to a blind solve when the
//! hint is wrong. It needs the Seiza star catalogs on disk: see
//! `seiza::data_paths` for where it looks (`SEIZA_CATALOG_DIR`, or the
//! directory `seiza setup` installs into).

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Result};
use seiza::image_solve::{solve_image, ImageSolveOptions};
use seiza::prior::SolveSource;
use seiza::wcs::image_center;
use seiza::SolveLimits;
use seiza_stars::pixel_scale_arcsec;

use crate::fields::{Field, Meta};
use crate::format::{declination, right_ascension, truncate_to_places};

/// Default for `--platesolve-timeout`: seconds a single frame may take to solve.
pub const DEFAULT_TIMEOUT_SECS: u64 = 10;
/// The default as a duration, for the tests.
#[cfg(test)]
const SOLVE_TIMEOUT: Duration = Duration::from_secs(DEFAULT_TIMEOUT_SECS);
/// Blind pixel scales (arcseconds per pixel) when the header gives none.
const BLIND_SCALE_RANGE: (f64, f64) = (0.1, 30.0);
/// How far from the header's pixel scale a blind solve looks, as a factor.
const BLIND_SCALE_MARGIN: f64 = 2.0;
/// Decimals kept for the rotation.
const ROTATION_DECIMALS: usize = 1;
const FOCAL_LENGTH_KEY: &str = "FOCALLEN";
const PIXEL_SIZE_KEY: &str = "XPIXSZ";

/// Where a solved frame points, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// Right ascension of the frame center.
    pub ra_deg: f64,
    pub dec_deg: f64,
    /// Rotation of the frame as `seiza` defines it: the angle of the image's
    /// positive y axis on the sky, measured from south toward east, from -180
    /// to 180 (a north-up frame with normal parity reads about 180).
    pub rotation_deg: f64,
}

/// How a frame was solved, for `--verbose`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SolveInfo {
    pub source: SolveSource,
    /// Stars found in the frame.
    pub detected_stars: usize,
    /// Detected stars that matched a catalog star.
    pub matched_stars: usize,
    /// RMS of the match residuals, arcseconds.
    pub rms_arcsec: f64,
    /// Pixel scale of the solution, arcseconds per pixel.
    pub scale_arcsec_px: f64,
}

impl SolveInfo {
    /// The kind of solve in words, then the numbers behind it.
    pub fn describe(&self) -> String {
        let kind = match self.source {
            SolveSource::HeaderHint => {
                "hinted solve (around the position and pixel scale in the header)"
            }
            SolveSource::Blind => {
                "blind solve (whole-sky search, the header position did not solve)"
            }
            SolveSource::HeaderChecked => "header WCS confirmed by a fresh fit",
            SolveSource::HeaderUnchecked => "header WCS not confirmed",
        };
        format!(
            "{kind}, {} stars found, {} matched, rms {:.2}\", {:.4}\"/px",
            self.detected_stars, self.matched_stars, self.rms_arcsec, self.scale_arcsec_px
        )
    }
}

/// What a plate-solve attempt came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Nothing was tried: all fields are filled, or the catalogs are missing.
    Skipped,
    Solved(SolveInfo),
    /// The frame did not solve; the reason is the solver's.
    NotSolved(String),
}

impl Outcome {
    /// The warning to show for a frame that did not solve.
    pub fn warning(&self, path: &Path) -> Option<String> {
        match self {
            Outcome::NotSolved(reason) => Some(format!(
                "could not plate solve {}: {reason}",
                path.display()
            )),
            _ => None,
        }
    }

    /// A short remark for `--verbose`.
    pub fn note(&self) -> Option<String> {
        match self {
            Outcome::Skipped => None,
            Outcome::Solved(info) => Some(info.describe()),
            Outcome::NotSolved(reason) => Some(format!("not solved: {reason}")),
        }
    }
}

/// Whether solving can be tried. Once the catalogs turn out to be missing, the
/// remaining frames are not tried, so the problem is reported once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Solver {
    Ready,
    Unavailable,
}

/// Fills the empty `SolvedRA`, `SolvedDEC` and `SolvedRotation` fields.
///
/// RA and Dec are written in the same forms as `ObjectRA` and `ObjectDEC`
/// (`HH MM SS`, `+DD MM SS`); the rotation is truncated to one decimal.
pub fn fill_position(meta: &mut Meta, position: &Position) {
    let values = [
        (Field::SolvedRA, right_ascension(position.ra_deg)),
        (Field::SolvedDEC, declination(position.dec_deg)),
        (
            Field::SolvedRotation,
            truncate_to_places(position.rotation_deg, ROTATION_DECIMALS),
        ),
    ];
    for (field, value) in values {
        if let (true, Some(value)) = (meta.is_empty(field), value) {
            meta.set(field, value);
        }
    }
}

pub fn needs_solving(meta: &Meta) -> bool {
    [Field::SolvedRA, Field::SolvedDEC, Field::SolvedRotation]
        .iter()
        .any(|field| meta.is_empty(*field))
}

/// The pixel scale the header promises, in arcseconds per pixel.
fn header_scale(path: &Path) -> Option<f64> {
    let cards = seiza_fits::read_header(path).ok()?;
    let number = |key: &str| {
        cards
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .and_then(|(_, value)| value.as_f64())
    };
    pixel_scale_arcsec(number(FOCAL_LENGTH_KEY)?, number(PIXEL_SIZE_KEY)?)
}

/// Solves `path` and returns where it points.
///
/// `Err` means the solver cannot work at all (no catalogs). A frame that simply
/// does not solve is `Ok(Err(reason))`: that is a fact about the frame, not a
/// failure of the run.
fn solve(
    path: &Path,
    catalog_directory: Option<&Path>,
    timeout: Duration,
) -> Result<std::result::Result<(Position, SolveInfo), String>> {
    let (min_scale, max_scale) = header_scale(path).map_or(BLIND_SCALE_RANGE, |scale| {
        (scale / BLIND_SCALE_MARGIN, scale * BLIND_SCALE_MARGIN)
    });
    let options = ImageSolveOptions {
        catalog_directory,
        min_scale_arcsec_px: min_scale,
        max_scale_arcsec_px: max_scale,
        sip_order: 0,
    };
    match solve_image(path, &options, &SolveLimits::within(timeout)) {
        Ok(solved) if solved.source == SolveSource::HeaderUnchecked => Ok(Err(
            "no stars matched the catalog; the header's own position was not confirmed".into(),
        )),
        Ok(solved) => {
            let (x, y) = image_center(solved.width, solved.height);
            let wcs = &solved.solution.wcs;
            let (ra_deg, dec_deg) = wcs.pixel_to_world(x, y);
            let position = Position {
                ra_deg,
                dec_deg,
                rotation_deg: wcs.rotation_degrees(),
            };
            let info = SolveInfo {
                source: solved.source,
                detected_stars: solved.stars.len(),
                matched_stars: solved.solution.matched_stars,
                rms_arcsec: solved.solution.rms_arcsec,
                scale_arcsec_px: wcs.scale_arcsec_per_px(),
            };
            Ok(Ok((position, info)))
        }
        Err(seiza::Error::Catalog(reason)) => bail!(
            "plate solving is not available: {reason}. Download the Seiza catalogs with \
             `createImageCache --download-catalogs` (set SEIZA_CATALOG_DIR first to use \
             another directory); SolvedRA, SolvedDEC and SolvedRotation stay empty"
        ),
        Err(other) => Ok(Err(other.to_string())),
    }
}

/// Plate solves the frame at `path` and fills the empty solved fields of
/// `meta`. A frame that does not solve is an [`Outcome::NotSolved`], not an
/// error.
///
/// Nothing is read when all three fields already have a value, or when an
/// earlier frame showed that the catalogs are missing.
pub fn fill_from_file(
    meta: &mut Meta,
    path: &Path,
    solver: &mut Solver,
    timeout: Duration,
) -> Result<Outcome> {
    attempt(meta, path, solver, None, timeout)
}

fn attempt(
    meta: &mut Meta,
    path: &Path,
    solver: &mut Solver,
    catalog_directory: Option<&Path>,
    timeout: Duration,
) -> Result<Outcome> {
    if *solver == Solver::Unavailable || !needs_solving(meta) {
        return Ok(Outcome::Skipped);
    }
    match solve(path, catalog_directory, timeout) {
        Err(err) => {
            *solver = Solver::Unavailable;
            Err(err)
        }
        Ok(Ok((position, info))) => {
            fill_position(meta, &position);
            Ok(Outcome::Solved(info))
        }
        Ok(Err(reason)) => Ok(Outcome::NotSolved(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{test_data, TempDir};

    fn catalogs_installed() -> bool {
        let found = crate::testutil::catalogs_installed();
        if !found {
            eprintln!("skipped: no Seiza star catalog is installed on this machine");
        }
        found
    }

    fn frame(dir: &[&str]) -> std::path::PathBuf {
        let mut path = test_data();
        path.extend(dir);
        let mut files: Vec<_> = std::fs::read_dir(&path)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "fits"))
            .collect();
        files.sort();
        files.remove(0)
    }

    #[test]
    fn position_is_written_in_the_forms_of_the_object_fields() {
        let mut meta = Meta::default();
        fill_position(
            &mut meta,
            &Position {
                ra_deg: 118.37891,
                dec_deg: -26.41757,
                rotation_deg: -179.953,
            },
        );
        assert_eq!(meta.get(Field::SolvedRA), Some("07 53 30"));
        assert_eq!(meta.get(Field::SolvedDEC), Some("-26 25 03"));
        assert_eq!(meta.get(Field::SolvedRotation), Some("-179.9"));
    }

    #[test]
    fn existing_values_are_kept_and_json_numbers_stay_numbers() {
        let mut meta = Meta::default();
        meta.set(Field::SolvedRA, "01 02 03".to_string());
        fill_position(
            &mut meta,
            &Position {
                ra_deg: 10.0,
                dec_deg: 5.5,
                rotation_deg: 12.99,
            },
        );
        assert_eq!(meta.get(Field::SolvedRA), Some("01 02 03"));
        assert_eq!(meta.get(Field::SolvedDEC), Some("+05 30 00"));
        let json: serde_json::Value = serde_json::from_str(&meta.to_json()).unwrap();
        assert_eq!(json["SolvedRotation"].as_f64(), Some(12.9));
        assert_eq!(json["SolvedDEC"], "+05 30 00");
        assert_eq!(json["SolvedRA"], "01 02 03");
    }

    #[test]
    fn a_complete_frame_is_not_opened() {
        let mut meta = Meta::default();
        for field in [Field::SolvedRA, Field::SolvedDEC, Field::SolvedRotation] {
            meta.set(field, "1".to_string());
        }
        let tmp = TempDir::new("solve-skip");
        let mut solver = Solver::Ready;
        let result = fill_from_file(
            &mut meta,
            &tmp.path().join("absent.fits"),
            &mut solver,
            SOLVE_TIMEOUT,
        );
        assert!(matches!(result, Ok(Outcome::Skipped)));
        assert_eq!(solver, Solver::Ready);
    }

    #[test]
    fn real_cdk14_frame_solves_to_the_target() {
        if !catalogs_installed() {
            return;
        }
        let path = frame(&["cdk14", "2026-11-29", "NGC 2467"]);
        let mut meta = Meta::default();
        let mut solver = Solver::Ready;
        let Outcome::Solved(info) =
            fill_from_file(&mut meta, &path, &mut solver, SOLVE_TIMEOUT).unwrap()
        else {
            panic!("the frame should solve");
        };
        // Solved around the header's position and scale, not blind; hundreds of
        // stars matched and the pixel scale is the camera's 0.30 arcsec/px.
        assert_eq!(info.source, SolveSource::HeaderHint);
        assert!(
            info.matched_stars > 100 && info.matched_stars <= info.detected_stars,
            "{info:?}"
        );
        assert!((info.scale_arcsec_px - 0.302).abs() < 0.005, "{info:?}");
        assert!(info.rms_arcsec < 1.5, "{info:?}");
        // The header says OBJCTRA 07 53 31 and the mount was at 118.389 degrees.
        assert_eq!(meta.get(Field::SolvedRA), Some("07 53 30"));
        let dec = meta.get(Field::SolvedDEC).unwrap();
        assert!(dec.starts_with("-26 2"), "{dec}");
        let rotation: f64 = meta.get(Field::SolvedRotation).unwrap().parse().unwrap();
        assert!((-180.0..=-179.8).contains(&rotation), "{rotation}");
        assert_eq!(
            meta.get(Field::SolvedRotation)
                .unwrap()
                .split('.')
                .nth(1)
                .map(str::len),
            Some(1)
        );
    }

    #[test]
    fn real_speedy_frame_solves_in_the_other_hemisphere() {
        if !catalogs_installed() {
            return;
        }
        let path = frame(&["speedy", "Abell 85", "2025-12-07"]);
        let mut meta = Meta::default();
        let outcome = fill_from_file(&mut meta, &path, &mut Solver::Ready, SOLVE_TIMEOUT).unwrap();
        assert!(matches!(outcome, Outcome::Solved(_)), "{outcome:?}");
        // Abell 85 is at 23 55 04, +62 50 33; the field center is within a degree.
        assert_eq!(meta.get(Field::SolvedRA), Some("23 55 03"));
        assert!(meta.get(Field::SolvedDEC).unwrap().starts_with("+62 50"));
    }

    #[test]
    fn missing_catalogs_are_one_clear_error_and_stop_further_attempts() {
        let empty = TempDir::new("solve-nocatalog");
        let path = frame(&["speedy", "Abell 85", "2025-12-07"]);
        let mut meta = Meta::default();
        let mut solver = Solver::Ready;
        let err = attempt(
            &mut meta,
            &path,
            &mut solver,
            Some(empty.path()),
            SOLVE_TIMEOUT,
        )
        .unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains("plate solving is not available"),
            "{message}"
        );
        assert!(message.contains("--download-catalogs"), "{message}");
        assert!(message.contains("SEIZA_CATALOG_DIR"), "{message}");
        assert_eq!(solver, Solver::Unavailable);
        assert!(meta.is_empty(Field::SolvedRA));
        // The next frame is not tried again, so the error is not repeated.
        let again = attempt(
            &mut meta,
            &path,
            &mut solver,
            Some(empty.path()),
            SOLVE_TIMEOUT,
        );
        assert!(matches!(again, Ok(Outcome::Skipped)));
    }

    #[test]
    fn a_frame_that_does_not_solve_is_a_warning_not_an_error() {
        if !catalogs_installed() {
            return;
        }
        let tmp = TempDir::new("solve-noise");
        let path = tmp.path().join("noise.fits");
        let mut state = 7u32;
        let pixels: Vec<f32> = (0..256 * 256)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                1000.0 + (state >> 20) as f32
            })
            .collect();
        seiza_fits::write_f32_image(
            &path,
            256,
            256,
            seiza_fits::F32ImageData::Mono(&pixels),
            &[],
        )
        .unwrap();
        let mut meta = Meta::default();
        let mut solver = Solver::Ready;
        let outcome =
            attempt(&mut meta, &path, &mut solver, None, Duration::from_secs(20)).unwrap();
        let warning = outcome.warning(&path).expect("a warning");
        assert!(warning.contains("could not plate solve"), "{warning}");
        assert!(warning.contains("noise.fits"), "{warning}");
        assert!(outcome.note().unwrap().starts_with("not solved: "));
        assert_eq!(solver, Solver::Ready);
        assert!(meta.is_empty(Field::SolvedRA));
    }

    fn info(source: SolveSource) -> SolveInfo {
        SolveInfo {
            source,
            detected_stars: 600,
            matched_stars: 426,
            rms_arcsec: 3.2345,
            scale_arcsec_px: 1.70871,
        }
    }

    #[test]
    fn the_kind_of_solve_is_described_in_words_with_the_numbers() {
        let hinted = info(SolveSource::HeaderHint).describe();
        assert_eq!(
            hinted,
            "hinted solve (around the position and pixel scale in the header), \
             600 stars found, 426 matched, rms 3.23\", 1.7087\"/px"
        );
        let blind = info(SolveSource::Blind).describe();
        assert!(
            blind.starts_with("blind solve (whole-sky search"),
            "{blind}"
        );
        assert!(info(SolveSource::HeaderChecked)
            .describe()
            .starts_with("header WCS confirmed"));
    }

    #[test]
    fn outcomes_give_a_note_and_only_a_failure_gives_a_warning() {
        let path = Path::new("x.fits");
        let solved = Outcome::Solved(info(SolveSource::HeaderHint));
        assert!(solved.note().unwrap().starts_with("hinted solve"));
        assert_eq!(solved.warning(path), None);
        assert_eq!(Outcome::Skipped.note(), None);
        assert_eq!(Outcome::Skipped.warning(path), None);
        let failed = Outcome::NotSolved("no stars".into());
        assert_eq!(failed.note().as_deref(), Some("not solved: no stars"));
        assert_eq!(
            failed.warning(path).as_deref(),
            Some("could not plate solve x.fits: no stars")
        );
    }
}
