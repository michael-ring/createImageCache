//! The metadata fields tracked for every image, and one image's values.

use std::collections::BTreeMap;

/// Declares [`Field`] and derives its name list and names from the variants,
/// so a field name exists in exactly one place.
macro_rules! fields {
    ($($variant:ident),* $(,)?) => {
        /// One tracked metadata field. The variant name is the field name used
        /// in `ImageMetaData*.json` and in the report.
        ///
        /// Variant names must equal the JSON key and report text exactly, so the
        /// acronym names (`HFR`, `FWHM`) are kept.
        #[allow(clippy::upper_case_acronyms)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Field {
            $($variant),*
        }

        impl Field {
            /// Every field, in declaration order.
            pub const ALL: &'static [Field] = &[$(Field::$variant),*];

            pub fn name(self) -> &'static str {
                match self {
                    $(Field::$variant => stringify!($variant)),*
                }
            }
        }
    };
}

fields!(
    FilterName,
    ExposureStart,
    Duration,
    CameraTemp,
    ADUStDev,
    ADUMean,
    ADUMedian,
    ADUMin,
    ADUMax,
    DetectedStars,
    HFR,
    FWHM,
    Eccentricity,
    PSFSignalWeight,
    GuidingRMSArcSec,
    GuidingRMSRAArcSec,
    GuidingRMSDECArcSec,
    FocuserPosition,
    RotatorPosition,
    PierSide,
    Telescope,
    Alias,
    SiteLat,
    SiteLong,
    Object,
    ObjectRA,
    ObjectDEC,
    ObjectROT,
    SolvedRA,
    SolvedDEC,
    SolvedRotation,
    CloudCover,
    SunAngle,
    MoonAngle,
    Mpsas,
);

impl Field {
    pub fn from_name(name: &str) -> Option<Field> {
        Field::ALL.iter().copied().find(|f| f.name() == name)
    }

    /// Whether the field measures a quantity, so its JSON value is a number.
    /// Names, times and the `DD MM SS` coordinates are text, whatever they
    /// look like: a telescope called `305` is still a name.
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Field::Duration
                | Field::CameraTemp
                | Field::ADUStDev
                | Field::ADUMean
                | Field::ADUMedian
                | Field::ADUMin
                | Field::ADUMax
                | Field::DetectedStars
                | Field::HFR
                | Field::FWHM
                | Field::Eccentricity
                | Field::PSFSignalWeight
                | Field::GuidingRMSArcSec
                | Field::GuidingRMSRAArcSec
                | Field::GuidingRMSDECArcSec
                | Field::FocuserPosition
                | Field::RotatorPosition
                | Field::ObjectROT
                | Field::SolvedRotation
                | Field::CloudCover
                | Field::SunAngle
                | Field::MoonAngle
                | Field::Mpsas
        )
    }
}

/// True when `text` is written as a JSON number (no `+`, no leading zeros).
fn is_json_number(text: &str) -> bool {
    serde_json::from_str::<serde_json::Number>(text).is_ok()
}

/// The values of one image. A field without an entry is empty; an empty or
/// whitespace-only value is never stored, so "empty" has one representation.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Meta {
    values: BTreeMap<Field, String>,
}

impl Meta {
    /// Stores `value` unless it is blank. Returns whether it was stored.
    pub fn set(&mut self, field: Field, value: String) -> bool {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.values.insert(field, trimmed.to_string());
        true
    }

    pub fn get(&self, field: Field) -> Option<&str> {
        self.values.get(&field).map(String::as_str)
    }

    /// How many fields have a value.
    pub fn filled_count(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self, field: Field) -> bool {
        !self.values.contains_key(&field)
    }

    /// The structure as one line of JSON: every field, in declaration order,
    /// or `null` when it is empty.
    ///
    /// Measured quantities ([`Field::is_numeric`]) are JSON numbers written
    /// exactly as stored, so `1200.00` keeps its two decimals. Everything else
    /// is a string, including the `DD MM SS` coordinates. A numeric field whose
    /// text is not a valid JSON number falls back to a string rather than
    /// producing invalid JSON.
    pub fn to_json(&self) -> String {
        let quote = |text: &str| serde_json::to_string(text).unwrap_or_else(|_| "null".into());
        let members: Vec<String> = Field::ALL
            .iter()
            .map(|field| {
                let value = match self.get(*field) {
                    None => "null".to_string(),
                    Some(text) if field.is_numeric() && is_json_number(text) => text.to_string(),
                    Some(text) => quote(text),
                };
                format!("{}:{value}", quote(field.name()))
            })
            .collect();
        format!("{{{}}}", members.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_thirty_five_fields_with_declared_names() {
        assert_eq!(Field::ALL.len(), 35);
        assert_eq!(Field::Mpsas.name(), "Mpsas");
        assert_eq!(Field::GuidingRMSDECArcSec.name(), "GuidingRMSDECArcSec");
        assert_eq!(Field::from_name("SiteLat"), Some(Field::SiteLat));
        assert_eq!(Field::from_name("Gain"), None);
    }

    #[test]
    fn json_lists_every_field_in_order_with_null_for_empty() {
        let mut meta = Meta::default();
        meta.set(Field::Object, "NGC \"2467\" \u{b0}".to_string());
        meta.set(Field::Duration, "1200.00".to_string());
        let json = meta.to_json();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let object = parsed.as_object().unwrap();
        assert_eq!(object.len(), Field::ALL.len());
        assert_eq!(object["Object"], "NGC \"2467\" \u{b0}");
        assert!(object["Mpsas"].is_null());
        // Declaration order, not alphabetical: FilterName comes first.
        assert!(
            json.starts_with("{\"FilterName\":null,\"ExposureStart\":null,"),
            "{json}"
        );
        assert!(json.ends_with("\"Mpsas\":null}"), "{json}");
        assert!(!json.contains('\n'));
    }

    #[test]
    fn measurements_are_numbers_written_as_stored_and_text_stays_text() {
        let mut meta = Meta::default();
        for (field, text) in [
            (Field::Duration, "1200.00"),
            (Field::CameraTemp, "-19.96"),
            (Field::ADUMin, "381"),
            (Field::DetectedStars, "3145"),
            (Field::CloudCover, "0.00"),
            (Field::Mpsas, "20.73"),
            (Field::FilterName, "OIII"),
            (Field::ExposureStart, "2026-11-30 02:09:11"),
            (Field::Telescope, "305"),
            (Field::Alias, "cdk14"),
            (Field::Object, "3"),
            (Field::SiteLat, "-30 31 34"),
            (Field::ObjectRA, "07 53 31"),
            (Field::PierSide, "West"),
        ] {
            meta.set(field, text.to_string());
        }
        let json = meta.to_json();
        // Numbers keep their text, trailing zeros included.
        for member in [
            "\"Duration\":1200.00,",
            "\"CameraTemp\":-19.96,",
            "\"ADUMin\":381,",
            "\"DetectedStars\":3145,",
            "\"CloudCover\":0.00,",
            "\"Mpsas\":20.73}",
        ] {
            assert!(json.contains(member), "{member} in {json}");
        }
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["Duration"].as_f64(), Some(1200.0));
        assert_eq!(parsed["ADUMin"].as_i64(), Some(381));
        assert_eq!(parsed["CameraTemp"].as_f64(), Some(-19.96));
        // Names, times and coordinates are strings even when they look numeric.
        for (key, text) in [
            ("FilterName", "OIII"),
            ("ExposureStart", "2026-11-30 02:09:11"),
            ("Telescope", "305"),
            ("Object", "3"),
            ("SiteLat", "-30 31 34"),
            ("ObjectRA", "07 53 31"),
            ("PierSide", "West"),
        ] {
            assert_eq!(parsed[key], text, "{key}");
        }
    }

    #[test]
    fn a_numeric_field_that_is_not_a_number_stays_valid_json_as_a_string() {
        let mut meta = Meta::default();
        for (field, text) in [
            (Field::HFR, "n/a"),
            (Field::Duration, "+5"),
            (Field::ADUMax, "007"),
            (Field::FWHM, "1e400x"),
            (Field::SunAngle, "110.31"),
        ] {
            meta.set(field, text.to_string());
        }
        let parsed: serde_json::Value = serde_json::from_str(&meta.to_json()).unwrap();
        assert_eq!(parsed["HFR"], "n/a");
        assert_eq!(parsed["Duration"], "+5");
        assert_eq!(parsed["ADUMax"], "007");
        assert_eq!(parsed["FWHM"], "1e400x");
        assert_eq!(parsed["SunAngle"].as_f64(), Some(110.31));
    }

    #[test]
    fn exactly_the_measured_fields_are_numeric() {
        let numeric: Vec<&str> = Field::ALL
            .iter()
            .filter(|f| f.is_numeric())
            .map(|f| f.name())
            .collect();
        assert_eq!(numeric.len(), 23, "{numeric:?}");
        for text in [
            "FilterName",
            "ExposureStart",
            "PierSide",
            "Telescope",
            "SiteLat",
            "SiteLong",
            "Object",
            "ObjectRA",
            "ObjectDEC",
            "SolvedRA",
            "SolvedDEC",
        ] {
            assert!(!numeric.contains(&text), "{text}");
        }
    }

    #[test]
    fn blank_values_stay_empty_and_zero_is_a_value() {
        let mut meta = Meta::default();
        assert!(!meta.set(Field::Object, "  ".to_string()));
        assert!(meta.is_empty(Field::Object));
        assert!(meta.set(Field::CloudCover, "0.00".to_string()));
        assert!(!meta.is_empty(Field::CloudCover));
        assert_eq!(meta.get(Field::CloudCover), Some("0.00"));
    }
}
