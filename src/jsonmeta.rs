//! Step 4: fill metadata from `ImageMetaData*.json`.

use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::fields::{Field, Meta};
use crate::format::{render, stem_of, utc_seconds, with_seconds, Raw};

const FILE_PATH_KEY: &str = "FilePath";
const EXPOSURE_START_UTC_KEY: &str = "ExposureStartUTC";

/// True for `ImageMetaData.json`, `ImageMetaData-2025-12-07.json` and the same
/// names in any letter case.
pub fn is_metadata_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("imagemetadata") && lower.ends_with(".json")
}

/// The stem of the entry's `FilePath`, which is the key of the image it
/// describes.
pub fn entry_stem(entry: &Value) -> Option<&str> {
    entry.get(FILE_PATH_KEY)?.as_str().map(stem_of)
}

fn raw_of(value: &Value) -> Option<Raw> {
    match value {
        Value::Number(n) => match n.as_i64() {
            Some(i) => Some(Raw::Int(i)),
            None => n.as_f64().map(Raw::Float),
        },
        Value::String(s) => Some(Raw::Text(s.clone())),
        _ => None,
    }
}

/// Copies the tracked fields of one JSON entry into `meta`.
///
/// Keys that are not tracked fields are ignored. `ExposureStart` in the JSON
/// stops at the minute, so the seconds come from `ExposureStartUTC`.
pub fn apply_entry(entry: &Value, meta: &mut Meta) {
    let Some(object) = entry.as_object() else {
        return;
    };
    for (key, value) in object {
        let Some(field) = Field::from_name(key) else {
            continue;
        };
        if let Some(text) = raw_of(value).and_then(|raw| render(field, raw)) {
            meta.set(field, text);
        }
    }
    let seconds = object
        .get(EXPOSURE_START_UTC_KEY)
        .and_then(Value::as_str)
        .and_then(utc_seconds);
    if let (Some(start), Some(seconds)) = (meta.get(Field::ExposureStart), seconds) {
        let completed = with_seconds(start, seconds);
        meta.set(Field::ExposureStart, completed);
    }
}

/// Reads and parses one metadata file. The file must hold a JSON array.
pub fn read_entries(path: &Path) -> Result<Vec<Value>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading metadata file {}", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .with_context(|| format!("parsing metadata file {}", path.display()))?;
    match value {
        Value::Array(entries) => Ok(entries),
        _ => anyhow::bail!("metadata file {} is not a JSON array", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{test_data, TempDir};
    use serde_json::json;

    #[test]
    fn recognizes_metadata_file_names() {
        assert!(is_metadata_file("ImageMetaData.json"));
        assert!(is_metadata_file("ImageMetaData-2025-12-07.json"));
        assert!(is_metadata_file("imagemetadata.JSON"));
        assert!(!is_metadata_file("WeatherData-2025-12-07.json"));
        assert!(!is_metadata_file("AcquisitionDetails-2025-12-07.json"));
        assert!(!is_metadata_file("ImageMetaData.csv"));
    }

    #[test]
    fn entry_is_converted_to_field_values() {
        let entry = json!({
            "FilePath": r"C:\Users\Pilot\a b_1200.00_-19.96°C_.fits",
            "FilterName": "OIII",
            "ExposureStart": "2026-11-30 02:09",
            "ExposureStartUTC": "2026-11-30T05:09:11.2142967Z",
            "Duration": 1200.0,
            "CameraTemp": -19.9621,
            "ADUMin": 381,
            "HFR": 3.4899,
            "Gain": 2750,
            "SiteLat": -30.52631
        });
        assert_eq!(entry_stem(&entry), Some("a b_1200.00_-19.96°C_"));

        let mut meta = Meta::default();
        apply_entry(&entry, &mut meta);
        assert_eq!(meta.get(Field::FilterName), Some("OIII"));
        assert_eq!(meta.get(Field::ExposureStart), Some("2026-11-30 02:09:11"));
        assert_eq!(meta.get(Field::Duration), Some("1200.00"));
        assert_eq!(meta.get(Field::CameraTemp), Some("-19.96"));
        assert_eq!(meta.get(Field::ADUMin), Some("381"));
        assert_eq!(meta.get(Field::HFR), Some("3.48"));
        assert_eq!(meta.get(Field::SiteLat), Some("-30 31 34"));
        assert!(meta.is_empty(Field::Mpsas));
    }

    #[test]
    fn null_and_blank_values_stay_empty() {
        let mut meta = Meta::default();
        apply_entry(&json!({"PierSide": null, "Object": "  "}), &mut meta);
        assert!(meta.is_empty(Field::PierSide));
        assert!(meta.is_empty(Field::Object));
    }

    #[test]
    fn real_file_has_seven_entries_with_seconds() {
        let path = test_data()
            .join("cdk14")
            .join("2026-11-29")
            .join("NGC 2467")
            .join("ImageMetaData.json");
        let entries = read_entries(&path).unwrap();
        assert_eq!(entries.len(), 7);
        let mut meta = Meta::default();
        apply_entry(&entries[0], &mut meta);
        assert_eq!(meta.get(Field::ExposureStart), Some("2026-11-30 02:09:11"));
        assert_eq!(meta.get(Field::FilterName), Some("OIII"));
        assert_eq!(meta.get(Field::Eccentricity), Some("0.52"));
    }

    #[test]
    fn invalid_json_is_an_error_not_a_panic() {
        let tmp = TempDir::new("json-bad");
        let path = tmp.path().join("ImageMetaData.json");
        std::fs::write(&path, "{ not json").unwrap();
        let err = read_entries(&path).unwrap_err();
        assert!(format!("{err:#}").contains("ImageMetaData.json"));

        std::fs::write(&path, "{}").unwrap();
        assert!(read_entries(&path).is_err());
    }
}
