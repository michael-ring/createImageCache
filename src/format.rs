//! Pure value conversions. No I/O.

use crate::fields::Field;

/// A value read from JSON or a FITS header before it is rendered as text.
#[derive(Debug, Clone, PartialEq)]
pub enum Raw {
    Int(i64),
    Float(f64),
    Text(String),
}

/// Renders `raw` as the stored text for `field`.
///
/// `SiteLat` and `SiteLong` become sexagesimal; every other float is cut to two
/// decimals; integers and text are kept as they are.
pub fn render(field: Field, raw: Raw) -> Option<String> {
    let is_site = matches!(field, Field::SiteLat | Field::SiteLong);
    match raw {
        Raw::Int(i) if is_site => sexagesimal(i as f64),
        Raw::Int(i) => Some(i.to_string()),
        Raw::Float(f) if is_site => sexagesimal(f),
        Raw::Float(f) => truncate_decimals(f),
        Raw::Text(t) if is_site => match t.trim().parse::<f64>() {
            Ok(f) => sexagesimal(f),
            Err(_) => Some(t),
        },
        Raw::Text(t) => Some(t),
    }
}

/// Cuts `value` to two decimals without rounding.
///
/// The cut happens on the text, not by multiplying by 100, because
/// `0.29 * 100` is `28.999...` and would lose a digit.
pub fn truncate_decimals(value: f64) -> Option<String> {
    truncate_to_places(value, 2)
}

/// Cuts `value` to `places` decimals (1 to 6) without rounding, toward zero.
/// A value that truncates to a negative zero is written as plain zero.
pub fn truncate_to_places(value: f64, places: usize) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    let text = format!("{value:.6}");
    let dot = text.find('.')?;
    let cut = &text[..dot + 1 + places.clamp(1, 6)];
    let negative_zero = cut.starts_with('-') && cut.chars().all(|c| matches!(c, '-' | '0' | '.'));
    Some(if negative_zero {
        cut[1..].to_string()
    } else {
        cut.to_string()
    })
}

/// Converts decimal degrees to signed `DD MM SS`, truncating the seconds.
///
/// Minutes and seconds come from whole seconds, so they never carry past 59.
/// The small epsilon keeps values such as 0.29 degrees from losing a second
/// to float error.
pub fn sexagesimal(degrees: f64) -> Option<String> {
    if !degrees.is_finite() {
        return None;
    }
    let total = (degrees.abs() * 3600.0 + 1e-6).floor() as u64;
    let sign = if degrees < 0.0 && total > 0 { "-" } else { "" };
    Some(format!(
        "{sign}{:02} {:02} {:02}",
        total / 3600,
        (total % 3600) / 60,
        total % 60
    ))
}

/// Right ascension in degrees as `HH MM SS`, the form of `ObjectRA`: hours,
/// minutes and whole seconds of time, truncated. The angle is first brought
/// into 0 to 360 degrees.
pub fn right_ascension(degrees: f64) -> Option<String> {
    if !degrees.is_finite() {
        return None;
    }
    // One hour is 15 degrees, so a degree is 240 seconds of time.
    let total = (degrees.rem_euclid(360.0) * 240.0 + 1e-6).floor() as u64;
    Some(format!(
        "{:02} {:02} {:02}",
        total / 3600,
        (total % 3600) / 60,
        total % 60
    ))
}

/// Declination in degrees as `+DD MM SS` or `-DD MM SS`, the form of
/// `ObjectDEC`: the sign is always written, seconds are truncated.
pub fn declination(degrees: f64) -> Option<String> {
    if !degrees.is_finite() || degrees.abs() > 90.0 {
        return None;
    }
    let total = (degrees.abs() * 3600.0 + 1e-6).floor() as u64;
    let sign = if degrees < 0.0 && total > 0 { '-' } else { '+' };
    Some(format!(
        "{sign}{:02} {:02} {:02}",
        total / 3600,
        (total % 3600) / 60,
        total % 60
    ))
}

/// Parses `DD MM SS` (also `DD:MM:SS`, with a leading `+` or `-`) into decimal
/// units. The sign applies to the whole value, so `-00 30 00` is `-0.5`, which
/// a sign taken from the degrees number would lose.
pub fn parse_sexagesimal(text: &str) -> Option<f64> {
    let text = text.trim();
    let negative = text.starts_with('-');
    let mut parts = text
        .trim_start_matches(['+', '-'])
        .split(|c: char| c.is_whitespace() || c == ':')
        .filter(|part| !part.is_empty());
    let degrees: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next().map_or(Some(0.0), |p| p.parse().ok())?;
    let seconds: f64 = parts.next().map_or(Some(0.0), |p| p.parse().ok())?;
    if parts.next().is_some() {
        return None;
    }
    let value = degrees + minutes / 60.0 + seconds / 3600.0;
    Some(if negative { -value } else { value })
}

/// The file stem of a path that may use `/` or `\`, whatever the host OS.
///
/// `Path::file_stem` cannot be used for the Windows paths in `FilePath` on
/// macOS and Linux, where `\` is an ordinary file name character.
pub fn stem_of(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// The two-digit seconds of an ISO time such as `2026-11-30T05:09:11.2142967Z`.
pub fn utc_seconds(utc: &str) -> Option<&str> {
    let time = &utc[utc.find('T')? + 1..];
    let seconds = time.split(':').nth(2)?;
    let digits = seconds
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(seconds.len());
    let seconds = &seconds[..digits];
    (seconds.len() == 2).then_some(seconds)
}

/// Completes `YYYY-MM-DD hh:mm` with `:ss`. A value that already has seconds is
/// returned unchanged.
pub fn with_seconds(start: &str, seconds: &str) -> String {
    if start.len() == "YYYY-MM-DD hh:mm".len() {
        format!("{start}:{seconds}")
    } else {
        start.to_string()
    }
}

/// Turns `2026-11-30T02:51:18.3414379` into `2026-11-30 02:51:18`.
pub fn reformat_date_loc(value: &str) -> Option<String> {
    let whole = value.trim().split('.').next()?.replace('T', " ");
    let b = whole.as_bytes();
    let well_formed = b.len() == 19 && b[4] == b'-' && b[10] == b' ' && b[13] == b':';
    well_formed.then_some(whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_instead_of_rounding() {
        assert_eq!(truncate_decimals(1.7045).as_deref(), Some("1.70"));
        assert_eq!(
            truncate_decimals(2.091956961443478).as_deref(),
            Some("2.09")
        );
        assert_eq!(truncate_decimals(0.29).as_deref(), Some("0.29"));
        assert_eq!(truncate_decimals(1200.0).as_deref(), Some("1200.00"));
        assert_eq!(truncate_decimals(-19.9621).as_deref(), Some("-19.96"));
        assert_eq!(truncate_decimals(-0.001).as_deref(), Some("0.00"));
        assert_eq!(truncate_decimals(f64::NAN), None);
    }

    #[test]
    fn right_ascension_is_hours_minutes_seconds_truncated() {
        // 118.37891 degrees = 7.8919 h = 7 h 53 min 30.94 s.
        assert_eq!(right_ascension(118.37891).as_deref(), Some("07 53 30"));
        assert_eq!(right_ascension(0.0).as_deref(), Some("00 00 00"));
        assert_eq!(right_ascension(358.77539).as_deref(), Some("23 55 06"));
        assert_eq!(right_ascension(359.999_999).as_deref(), Some("23 59 59"));
        assert_eq!(right_ascension(360.0).as_deref(), Some("00 00 00"));
        assert_eq!(right_ascension(-10.0).as_deref(), Some("23 20 00"));
        assert_eq!(right_ascension(f64::NAN), None);
    }

    #[test]
    fn declination_always_has_a_sign_and_truncates_seconds() {
        assert_eq!(declination(-26.41757).as_deref(), Some("-26 25 03"));
        assert_eq!(declination(62.84147).as_deref(), Some("+62 50 29"));
        assert_eq!(declination(0.0).as_deref(), Some("+00 00 00"));
        assert_eq!(declination(-0.0001).as_deref(), Some("+00 00 00"));
        assert_eq!(declination(-0.5).as_deref(), Some("-00 30 00"));
        assert_eq!(declination(90.0).as_deref(), Some("+90 00 00"));
        assert_eq!(declination(91.0), None);
        assert_eq!(declination(f64::INFINITY), None);
    }

    #[test]
    fn coordinates_use_the_same_form_as_the_object_fields() {
        // OBJCTRA '07 53 31' and OBJCTDEC '-26 25 06' / '+62 50 33' in the headers.
        let ra = right_ascension(118.38).unwrap();
        let dec = declination(62.8426).unwrap();
        assert_eq!((ra.len(), dec.len()), (8, 9));
        assert_eq!(
            parse_sexagesimal(&ra).map(|h| (h * 15.0 * 100.0).round() / 100.0),
            Some(118.38)
        );
        assert_eq!(
            parse_sexagesimal(&dec).map(|d| (d * 100.0).floor() / 100.0),
            Some(62.84)
        );
    }

    #[test]
    fn one_decimal_truncation_goes_toward_zero() {
        assert_eq!(truncate_to_places(-179.953, 1).as_deref(), Some("-179.9"));
        assert_eq!(truncate_to_places(179.99, 1).as_deref(), Some("179.9"));
        assert_eq!(truncate_to_places(12.0, 1).as_deref(), Some("12.0"));
        assert_eq!(truncate_to_places(-0.04, 1).as_deref(), Some("0.0"));
        assert_eq!(truncate_to_places(0.29, 1).as_deref(), Some("0.2"));
        assert_eq!(truncate_to_places(f64::NAN, 1), None);
    }

    #[test]
    fn sexagesimal_truncates_seconds() {
        assert_eq!(sexagesimal(-30.52631).as_deref(), Some("-30 31 34"));
        assert_eq!(sexagesimal(-99.39203).as_deref(), Some("-99 23 31"));
        assert_eq!(sexagesimal(31.548).as_deref(), Some("31 32 52"));
        assert_eq!(sexagesimal(-0.5).as_deref(), Some("-00 30 00"));
        assert_eq!(sexagesimal(0.0).as_deref(), Some("00 00 00"));
        assert_eq!(sexagesimal(f64::INFINITY), None);
    }

    #[test]
    fn site_fields_are_sexagesimal_other_floats_are_not() {
        assert_eq!(
            render(Field::SiteLat, Raw::Float(-30.52631)).as_deref(),
            Some("-30 31 34")
        );
        assert_eq!(
            render(Field::HFR, Raw::Float(3.4899)).as_deref(),
            Some("3.48")
        );
        assert_eq!(render(Field::ADUMin, Raw::Int(381)).as_deref(), Some("381"));
        assert_eq!(
            render(Field::PierSide, Raw::Text("West".into())).as_deref(),
            Some("West")
        );
    }

    #[test]
    fn sexagesimal_text_is_parsed_back() {
        assert_eq!(
            parse_sexagesimal("-30 31 34"),
            Some(-(30.0 + 31.0 / 60.0 + 34.0 / 3600.0))
        );
        assert_eq!(
            parse_sexagesimal("+62 50 33"),
            Some(62.0 + 50.0 / 60.0 + 33.0 / 3600.0)
        );
        assert_eq!(
            parse_sexagesimal("07:53:31"),
            Some(7.0 + 53.0 / 60.0 + 31.0 / 3600.0)
        );
        assert_eq!(parse_sexagesimal("-00 30 00"), Some(-0.5));
        assert_eq!(parse_sexagesimal("12.5"), Some(12.5));
        assert_eq!(parse_sexagesimal(""), None);
        assert_eq!(parse_sexagesimal("a b c"), None);
        assert_eq!(parse_sexagesimal("1 2 3 4"), None);
    }

    #[test]
    fn stem_handles_windows_and_unix_paths() {
        assert_eq!(
            stem_of(
                "C:/Users/Pilot/Pictures/cdk14/NGC 2467/CDK14_OIII_2750_1200.00_x_-19.96°C_.fits"
            ),
            "CDK14_OIII_2750_1200.00_x_-19.96°C_"
        );
        assert_eq!(stem_of(r"C:\Users\mail\a b.fits"), "a b");
        assert_eq!(stem_of("plain.fits"), "plain");
        assert_eq!(stem_of("noext"), "noext");
    }

    #[test]
    fn seconds_come_from_the_utc_time() {
        assert_eq!(utc_seconds("2026-11-30T05:09:11.2142967Z"), Some("11"));
        assert_eq!(utc_seconds("2025-12-08T04:50:44.7929137Z"), Some("44"));
        assert_eq!(utc_seconds("2025-12-08T04:50:07Z"), Some("07"));
        assert_eq!(utc_seconds("garbage"), None);
        assert_eq!(
            with_seconds("2026-11-30 02:09", "11"),
            "2026-11-30 02:09:11"
        );
        assert_eq!(
            with_seconds("2026-11-30 02:09:55", "11"),
            "2026-11-30 02:09:55"
        );
    }

    #[test]
    fn date_loc_is_reformatted() {
        assert_eq!(
            reformat_date_loc("2026-11-30T02:51:18.3414379").as_deref(),
            Some("2026-11-30 02:51:18")
        );
        assert_eq!(reformat_date_loc("not a date"), None);
    }
}
