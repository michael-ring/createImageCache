//! Names of the directories that hold the jpg previews.

/// Characters Windows does not allow in a file or directory name.
const WINDOWS_INVALID: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Names Windows reserves for devices, with or without an extension.
const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Turns free text such as an object name into one directory name that is
/// valid on Windows, macOS and Linux. Spaces inside the name are kept.
///
/// Invalid characters and control characters are removed. Leading and trailing
/// spaces and dots are removed too: Windows rejects trailing ones, and a name
/// of only dots (`..`) would climb out of the target directory. A reserved
/// device name gets an underscore appended. Returns `None` when nothing is
/// left.
pub fn dir_name(text: &str) -> Option<String> {
    let kept: String = text
        .chars()
        .filter(|c| !c.is_control() && !WINDOWS_INVALID.contains(c))
        .collect();
    let trimmed = kept.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        return None;
    }
    let device = trimmed.split('.').next().unwrap_or(trimmed).trim_end();
    let reserved = WINDOWS_RESERVED
        .iter()
        .any(|name| name.eq_ignore_ascii_case(device));
    Some(if reserved {
        format!("{trimmed}_")
    } else {
        trimmed.to_string()
    })
}

/// True when `name` can be used as a directory name exactly as written.
pub fn is_valid_dir_name(name: &str) -> bool {
    dir_name(name).as_deref() == Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_are_kept() {
        assert_eq!(dir_name("NGC 2467").as_deref(), Some("NGC 2467"));
        assert_eq!(dir_name("Abell 85").as_deref(), Some("Abell 85"));
    }

    #[test]
    fn windows_invalid_characters_are_removed() {
        assert_eq!(
            dir_name("a<b>c:d\"e/f\\g|h?i*j").as_deref(),
            Some("abcdefghij")
        );
        assert_eq!(dir_name("M 31\u{7}\n").as_deref(), Some("M 31"));
        assert_eq!(
            dir_name("NGC 1976 / Orion").as_deref(),
            Some("NGC 1976  Orion")
        );
    }

    #[test]
    fn unicode_is_kept() {
        assert_eq!(
            dir_name("Sh2-240 \u{2013} Spaghetti").as_deref(),
            Some("Sh2-240 \u{2013} Spaghetti")
        );
    }

    #[test]
    fn leading_and_trailing_spaces_and_dots_are_removed() {
        assert_eq!(dir_name("  IC 434. ").as_deref(), Some("IC 434"));
        assert_eq!(dir_name("..").as_deref(), None);
        assert_eq!(dir_name("../../etc").as_deref(), Some("etc"));
    }

    #[test]
    fn reserved_device_names_get_an_underscore() {
        assert_eq!(dir_name("CON").as_deref(), Some("CON_"));
        assert_eq!(dir_name("nul").as_deref(), Some("nul_"));
        assert_eq!(dir_name("com1.txt").as_deref(), Some("com1.txt_"));
        assert_eq!(dir_name("CONSOLE").as_deref(), Some("CONSOLE"));
    }

    #[test]
    fn nothing_left_is_none() {
        assert_eq!(dir_name(""), None);
        assert_eq!(dir_name("<>:?*"), None);
        assert_eq!(dir_name("   "), None);
    }

    #[test]
    fn valid_names_are_recognized() {
        assert!(is_valid_dir_name("rh-305"));
        assert!(!is_valid_dir_name("a/b"));
        assert!(!is_valid_dir_name(" lead"));
    }
}
