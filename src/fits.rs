//! Step 5: fill remaining gaps from the FITS header.

use std::path::Path;

use anyhow::{Context, Result};
use seiza_fits::HeaderValue;

use crate::fields::{Field, Meta};
use crate::format::{reformat_date_loc, render, Raw};

/// FITS keyword to field. Keywords are matched ignoring case.
const MAPPING: &[(&str, Field)] = &[
    ("EXPOSURE", Field::Duration),
    ("DATE-LOC", Field::ExposureStart),
    ("CCD-TEMP", Field::CameraTemp),
    ("TELESCOP", Field::Telescope),
    ("PIERSIDE", Field::PierSide),
    ("SITELAT", Field::SiteLat),
    ("SITELONG", Field::SiteLong),
    ("FILTER", Field::FilterName),
    ("OBJECT", Field::Object),
    ("OBJCTRA", Field::ObjectRA),
    ("OBJCTDEC", Field::ObjectDEC),
    ("OBJCTROT", Field::ObjectROT),
    ("FOCUSPOS", Field::FocuserPosition),
    ("ROTATOR", Field::RotatorPosition),
    ("CLOUDCVR", Field::CloudCover),
    ("MPSAS", Field::Mpsas),
    ("SUNANGLE", Field::SunAngle),
    ("MOONANGL", Field::MoonAngle),
];

fn raw_of(value: &HeaderValue) -> Option<Raw> {
    match value {
        HeaderValue::Integer(i) => Some(Raw::Int(*i)),
        HeaderValue::Float(f) => Some(Raw::Float(*f)),
        HeaderValue::String(s) | HeaderValue::Raw(s) => Some(Raw::Text(s.clone())),
        HeaderValue::Logical(_) => None,
    }
}

fn convert(field: Field, raw: Raw) -> Option<String> {
    match (field, raw) {
        (Field::ExposureStart, Raw::Text(text)) => reformat_date_loc(&text),
        (Field::ExposureStart, _) => None,
        (field, raw) => render(field, raw),
    }
}

/// Fills the empty mapped fields of `meta` from `cards`. Fields that already
/// have a value are left alone, so JSON data wins over the header.
pub fn fill_from_cards(meta: &mut Meta, cards: &[(String, HeaderValue)]) {
    for (keyword, field) in MAPPING {
        if !meta.is_empty(*field) {
            continue;
        }
        let value = cards
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(keyword))
            .and_then(|(_, value)| raw_of(value))
            .and_then(|raw| convert(*field, raw));
        if let Some(value) = value {
            meta.set(*field, value);
        }
    }
}

/// Values of `IMAGETYP` that mark a frame that is not a picture of the sky.
const SKIPPED_IMAGE_TYPES: &[&str] = &["BIAS", "FLAT", "DARK", "SNAPSHOT"];
/// True when `cards` say the frame is a bias, flat, dark or snapshot. The
/// value is compared ignoring case and surrounding whitespace; a missing
/// `IMAGETYP` means the frame is kept.
pub fn is_skipped_type(cards: &[(String, HeaderValue)]) -> bool {
    cards
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("IMAGETYP"))
        .is_some_and(|(_, value)| match value {
            HeaderValue::String(text) => {
                let text = text.trim();
                SKIPPED_IMAGE_TYPES
                    .iter()
                    .any(|kind| kind.eq_ignore_ascii_case(text))
            }
            _ => false,
        })
}
/// Whether the header of `path` marks it as a frame to skip (see
/// [`is_skipped_type`]). A header that cannot be read does not skip the file:
/// the fill step reports that error.
pub fn is_skipped_file(path: &Path) -> bool {
    seiza_fits::read_header(path).is_ok_and(|cards| is_skipped_type(&cards))
}
pub fn needs_header(meta: &Meta) -> bool {
    MAPPING.iter().any(|(_, field)| meta.is_empty(*field))
}

/// Reads the header of `path` (never the pixel data) and fills `meta`.
/// The file is not opened when every mapped field already has a value.
pub fn fill_from_file(meta: &mut Meta, path: &Path) -> Result<()> {
    if !needs_header(meta) {
        return Ok(());
    }
    let cards = seiza_fits::read_header(path)
        .with_context(|| format!("reading FITS header of {}", path.display()))?;
    fill_from_cards(meta, &cards);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{test_data, TempDir};

    fn card(name: &str, value: HeaderValue) -> (String, HeaderValue) {
        (name.to_string(), value)
    }

    #[test]
    fn bias_flat_dark_and_snapshot_are_skipped_whatever_their_case() {
        let typed = |text: &str| vec![card("IMAGETYP", HeaderValue::String(text.into()))];
        for kind in ["BIAS", "Flat", "dark", " Snapshot ", "DARK"] {
            assert!(is_skipped_type(&typed(kind)), "{kind}");
        }
        for kind in ["LIGHT", "Light Frame", ""] {
            assert!(!is_skipped_type(&typed(kind)), "{kind}");
        }
        assert!(!is_skipped_type(&[]));
        assert!(!is_skipped_type(&[card(
            "IMAGETYP",
            HeaderValue::Integer(1)
        )]));
        assert!(is_skipped_type(&[card(
            "imagetyp",
            HeaderValue::String("Dark".into())
        )]));
    }
    #[test]
    fn the_test_frames_are_not_skipped() {
        let dir = test_data().join("speedy");
        let first = walkdir::WalkDir::new(dir)
            .into_iter()
            .filter_map(Result::ok)
            .find(|e| e.path().extension().is_some_and(|x| x == "fits"))
            .unwrap();
        assert!(!is_skipped_file(first.path()));
    }
    #[test]
    fn cards_fill_empty_fields_only() {
        let cards = vec![
            card("exposure", HeaderValue::Float(1200.0)),
            card(
                "DATE-LOC",
                HeaderValue::String("2026-11-30T02:51:18.3414379".into()),
            ),
            card("SITELAT", HeaderValue::Float(-30.52631)),
            card("SITELONG", HeaderValue::Float(-70.8531)),
            card("FOCUSPOS", HeaderValue::Integer(15222)),
            card("CLOUDCVR", HeaderValue::Float(0.0)),
            card("TELESCOP", HeaderValue::String("CDK14".into())),
        ];
        let mut meta = Meta::default();
        meta.set(Field::Telescope, "Already".to_string());
        fill_from_cards(&mut meta, &cards);

        assert_eq!(meta.get(Field::Duration), Some("1200.00"));
        assert_eq!(meta.get(Field::ExposureStart), Some("2026-11-30 02:51:18"));
        assert_eq!(meta.get(Field::SiteLat), Some("-30 31 34"));
        assert_eq!(meta.get(Field::SiteLong), Some("-70 51 11"));
        assert_eq!(meta.get(Field::FocuserPosition), Some("15222"));
        assert_eq!(meta.get(Field::CloudCover), Some("0.00"));
        assert_eq!(meta.get(Field::Telescope), Some("Already"));
        assert!(meta.is_empty(Field::Mpsas));
    }

    #[test]
    fn reads_the_header_of_a_real_file() {
        let path = test_data()
            .join("speedy")
            .join("Abell 85")
            .join("2025-12-07")
            .join(
                "ATR2600M_Lacerta FN1506c_Sii_100_600.00_2025-12-07_22-50-44_0.00°C_High Conversion Gain.fits",
            );
        let mut meta = Meta::default();
        fill_from_file(&mut meta, &path).unwrap();
        assert_eq!(meta.get(Field::Telescope), Some("Lacerta FN1506c"));
        assert_eq!(meta.get(Field::Object), Some("Abell 85"));
        assert_eq!(meta.get(Field::ObjectDEC), Some("+62 50 33"));
        assert_eq!(meta.get(Field::SiteLat), Some("31 32 52"));
        assert_eq!(meta.get(Field::ExposureStart), Some("2025-12-07 22:50:44"));
        assert_eq!(meta.get(Field::CameraTemp), Some("0.00"));
        assert!(meta.is_empty(Field::Mpsas));
    }

    #[test]
    fn unreadable_file_is_an_error_naming_the_path() {
        let tmp = TempDir::new("fits-bad");
        let path = tmp.path().join("broken.fits");
        std::fs::write(&path, b"this is not a fits file").unwrap();
        let mut meta = Meta::default();
        let err = fill_from_file(&mut meta, &path).unwrap_err();
        assert!(format!("{err:#}").contains("broken.fits"));
    }
}
