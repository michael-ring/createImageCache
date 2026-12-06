//! Step 6: compute `SunAngle` and `MoonAngle` when no header or JSON gave them.
//!
//! The angle is the separation between the target (`ObjectRA`, `ObjectDEC`) and
//! the Sun or Moon as seen from the site (`SiteLat`, `SiteLong`) at the middle
//! of the exposure. The method was chosen by comparing with the values N.I.N.A.
//! wrote into the FITS headers of all 13 test frames: topocentric positions in
//! the mean-of-date frame match the Sun within 0.004 degrees and the Moon
//! within 0.18 degrees. The Moon's limit is satkit's low-precision lunar model
//! (about 0.3 degrees), not the geometry.

use std::path::Path;
use std::sync::Once;

use anyhow::{Context, Result};
use satkit::frametransform::{qitrf2gcrf_approx, qmod2gcrf};
use satkit::lpephem::{moon, sun};
use satkit::{ITRFCoord, Instant, Vector3};
use seiza_fits::HeaderValue;

use crate::fields::{Field, Meta};
use crate::format::{parse_sexagesimal, render, Raw};

const MID_EXPOSURE_KEY: &str = "DATE-AVG";
const EXPOSURE_START_KEY: &str = "DATE-OBS";
const DEGREES_PER_HOUR: f64 = 15.0;
const SEA_LEVEL_M: f64 = 0.0;

/// Where and when the angles are measured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sighting {
    pub ra_deg: f64,
    pub dec_deg: f64,
    pub site_lat_deg: f64,
    pub site_lon_deg: f64,
}

/// Right ascension and declination in degrees of a vector.
fn ra_dec(v: &Vector3) -> (f64, f64) {
    let r = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (
        v[1].atan2(v[0]).to_degrees().rem_euclid(360.0),
        (v[2] / r).asin().to_degrees(),
    )
}

/// Angle between two directions in degrees.
pub fn separation_deg(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (ra1, dec1) = (a.0.to_radians(), a.1.to_radians());
    let (ra2, dec2) = (b.0.to_radians(), b.1.to_radians());
    let cosine = dec1.sin() * dec2.sin() + dec1.cos() * dec2.cos() * (ra1 - ra2).cos();
    cosine.clamp(-1.0, 1.0).acos().to_degrees()
}

/// Sun and Moon angles in degrees from the target at `time`.
///
/// Both bodies are moved to the site (the Moon is a degree away from where a
/// geocentric position puts it) and expressed in the mean-of-date frame, which
/// is the frame the target coordinates have to be compared in to reproduce the
/// recorded values.
pub fn sun_and_moon_angles(sighting: &Sighting, time: &Instant) -> (f64, f64) {
    let site_gcrf = qitrf2gcrf_approx(time)
        * ITRFCoord::from_geodetic_deg(sighting.site_lat_deg, sighting.site_lon_deg, SEA_LEVEL_M)
            .itrf;
    let to_mod = qmod2gcrf(time).conjugate();
    let from_site = |body: Vector3| ra_dec(&(to_mod * (body - site_gcrf)));
    let target = (sighting.ra_deg, sighting.dec_deg);
    (
        separation_deg(target, from_site(sun::pos_gcrf(time))),
        separation_deg(target, from_site(moon::pos_gcrf(time))),
    )
}

/// The UTC time from the header: the middle of the exposure, else its start.
fn exposure_time(cards: &[(String, HeaderValue)]) -> Option<Instant> {
    let text = [MID_EXPOSURE_KEY, EXPOSURE_START_KEY]
        .iter()
        .find_map(|key| {
            cards
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .and_then(|(_, value)| value.as_str())
        })?;
    let utc = if text.ends_with('Z') {
        text.to_string()
    } else {
        format!("{text}Z")
    };
    Instant::from_rfc3339(&utc).ok()
}

/// The target and site from `meta`, or `None` when any of them is empty or
/// unreadable. `ObjectRA` is in hours, the others in degrees.
fn sighting_of(meta: &Meta) -> Option<Sighting> {
    let value = |field: Field| meta.get(field).and_then(parse_sexagesimal);
    Some(Sighting {
        ra_deg: value(Field::ObjectRA)? * DEGREES_PER_HOUR,
        dec_deg: value(Field::ObjectDEC)?,
        site_lat_deg: value(Field::SiteLat)?,
        site_lon_deg: value(Field::SiteLong)?,
    })
}

/// Fills the empty angle fields of `meta`. Does nothing when the target, the
/// site or the exposure time is missing.
pub fn fill_from_cards(meta: &mut Meta, cards: &[(String, HeaderValue)]) {
    let (Some(sighting), Some(time)) = (sighting_of(meta), exposure_time(cards)) else {
        return;
    };
    let (sun_angle, moon_angle) = sun_and_moon_angles(&sighting, &time);
    for (field, angle) in [(Field::SunAngle, sun_angle), (Field::MoonAngle, moon_angle)] {
        if meta.is_empty(field) {
            if let Some(text) = render(field, Raw::Float(angle)) {
                meta.set(field, text);
            }
        }
    }
}

/// satkit warns on stderr that no Earth orientation table is loaded. The
/// approximate frame transform used here does not read one, so the warning
/// would only mislead.
fn silence_eop_warning() {
    static ONCE: Once = Once::new();
    ONCE.call_once(satkit::earth_orientation_params::disable_eop_time_warning);
}

/// Whether `SunAngle` or `MoonAngle` is still empty.
pub fn needs_angles(meta: &Meta) -> bool {
    meta.is_empty(Field::SunAngle) || meta.is_empty(Field::MoonAngle)
}

/// Reads the exposure time from the header of `path` and fills the empty angle
/// fields of `meta`. The file is not opened when both are already filled.
pub fn fill_from_file(meta: &mut Meta, path: &Path) -> Result<()> {
    if !needs_angles(meta) {
        return Ok(());
    }
    silence_eop_warning();
    let cards = seiza_fits::read_header(path)
        .with_context(|| format!("reading FITS header of {}", path.display()))?;
    fill_from_cards(meta, &cards);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fits;
    use crate::testutil::{test_data, TempDir};

    fn first_fits(dir: &Path) -> std::path::PathBuf {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "fits"))
            .collect();
        files.sort();
        files.remove(0)
    }

    /// Recomputes the angles of a real frame from its own object and site and
    /// compares them with the values the camera software recorded.
    fn check_against_header(dir: &Path, sun_tolerance: f64, moon_tolerance: f64) {
        let path = first_fits(dir);
        let cards = seiza_fits::read_header(&path).unwrap();
        let recorded = |key: &str| {
            cards
                .iter()
                .find(|(name, _)| name == key)
                .and_then(|(_, value)| value.as_f64())
                .unwrap()
        };

        // Only the inputs: everything the header says except the two angles.
        let mut filled = Meta::default();
        fits::fill_from_cards(&mut filled, &cards);
        let mut meta = Meta::default();
        for field in [
            Field::ObjectRA,
            Field::ObjectDEC,
            Field::SiteLat,
            Field::SiteLong,
        ] {
            meta.set(field, filled.get(field).unwrap().to_string());
        }

        fill_from_cards(&mut meta, &cards);
        let got = |field: Field| -> f64 { meta.get(field).unwrap().parse().unwrap() };
        assert!((got(Field::SunAngle) - recorded("SUNANGLE")).abs() < sun_tolerance);
        assert!((got(Field::MoonAngle) - recorded("MOONANGL")).abs() < moon_tolerance);
    }

    #[test]
    fn angles_match_the_recorded_ones_in_chile() {
        check_against_header(
            &test_data()
                .join("cdk14")
                .join("2026-11-29")
                .join("NGC 2467"),
            0.01,
            0.12,
        );
    }

    #[test]
    fn angles_match_the_recorded_ones_in_texas() {
        check_against_header(
            &test_data()
                .join("speedy")
                .join("Abell 85")
                .join("2025-12-07"),
            0.01,
            0.2,
        );
    }

    #[test]
    fn separation_of_known_directions() {
        assert!((separation_deg((0.0, 0.0), (90.0, 0.0)) - 90.0).abs() < 1e-9);
        assert!((separation_deg((10.0, 90.0), (200.0, 90.0))).abs() < 1e-9);
        assert!((separation_deg((0.0, 45.0), (180.0, 45.0)) - 90.0).abs() < 1e-9);
        assert_eq!(separation_deg((33.0, -20.0), (33.0, -20.0)), 0.0);
    }

    #[test]
    fn the_moon_is_moved_to_the_site() {
        // A geocentric Moon is up to a degree from the one an observer sees.
        let time = Instant::from_rfc3339("2026-11-30T06:01:18Z").unwrap();
        let target = (118.0, -26.0);
        let near = |lat| {
            let sighting = Sighting {
                ra_deg: target.0,
                dec_deg: target.1,
                site_lat_deg: lat,
                site_lon_deg: -70.85,
            };
            sun_and_moon_angles(&sighting, &time).1
        };
        assert!((near(-30.5) - near(60.0)).abs() > 0.1);
    }

    #[test]
    fn missing_inputs_leave_the_angles_empty() {
        let cards = vec![(
            "DATE-AVG".to_string(),
            HeaderValue::String("2026-11-30T06:01:18.4310505".into()),
        )];
        let mut meta = Meta::default();
        fill_from_cards(&mut meta, &cards);
        assert!(meta.is_empty(Field::SunAngle));
        assert!(meta.is_empty(Field::MoonAngle));
    }

    #[test]
    fn filled_angles_are_kept_and_the_file_is_not_opened() {
        let mut meta = Meta::default();
        meta.set(Field::SunAngle, "1.00".to_string());
        meta.set(Field::MoonAngle, "2.00".to_string());
        let tmp = TempDir::new("sky-skip");
        assert!(fill_from_file(&mut meta, &tmp.path().join("absent.fits")).is_ok());
        assert_eq!(meta.get(Field::SunAngle), Some("1.00"));
    }

    #[test]
    fn unreadable_header_is_an_error_naming_the_path() {
        let tmp = TempDir::new("sky-bad");
        let path = tmp.path().join("broken.fits");
        std::fs::write(&path, b"not fits").unwrap();
        let err = fill_from_file(&mut Meta::default(), &path).unwrap_err();
        assert!(format!("{err:#}").contains("broken.fits"));
    }
}
