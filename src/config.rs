//! Reads and checks `createImageCache.json`.
//!
//! Every problem is reported with the file name, the place in the file and what
//! to do about it, because the file is edited by hand.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::format::{parse_sexagesimal, sexagesimal};
use crate::target::is_valid_dir_name;

pub const CONFIG_FILE_NAME: &str = "createImageCache.json";
const ALIASES_KEY: &str = "telescopealiases";
const TELESCOPE_KEY: &str = "TELESCOPE";
const SITE_LAT_KEY: &str = "SITELAT";
const MAX_LATITUDE_DEG: f64 = 90.0;

const EXPECTED_SHAPE: &str = r#"Expected structure:
  {
    "telescopealiases": {
      "<alias>": { "TELESCOPE": ["<name as in the image>", "<other name>"] },
      "<alias at a site>": { "TELESCOPE": "<name>", "SITELAT": "-30 28 12" }
    }
  }"#;

/// One test an image must pass to belong to a scope alias.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// The image's telescope is one of these names, lowercase and trimmed.
    Telescope(Vec<String>),
    /// The image's site latitude, as `DD MM SS`, equals this value.
    SiteLat(String),
}

/// A readable scope name and the conditions that select it. All conditions
/// must hold.
#[derive(Debug, Clone, PartialEq)]
pub struct Alias {
    pub name: String,
    /// Line of the alias in the file, for messages.
    pub line: Option<usize>,
    pub conditions: Vec<Condition>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub aliases: Vec<Alias>,
}

/// Text as it is compared: surrounding whitespace and letter case do not count.
pub fn normalize_text(text: &str) -> String {
    text.trim().to_lowercase()
}

/// Where the default configuration file is looked for: the directory of the
/// program, the directory above it and the one above that, then the per-user
/// configuration directory (see [`user_config_dir`]), in this order.
fn search_paths(program_dir: &Path, user_dir: Option<&Path>) -> Vec<PathBuf> {
    program_dir
        .ancestors()
        .take(3)
        .chain(user_dir)
        .map(|dir| dir.join(CONFIG_FILE_NAME))
        .collect()
}

/// The per-user configuration directory of the tool, where an installed copy
/// (for example inside an application bundle) finds its configuration:
/// `~/Library/Application Support/createImageCache` on macOS,
/// `%APPDATA%\createImageCache` on Windows and
/// `$XDG_CONFIG_HOME/createImageCache` (default `~/.config/createImageCache`)
/// elsewhere. `None` when the needed environment variable is not set.
pub fn user_config_dir() -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library").join("Application Support"))
    } else if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")))
    };
    base.map(|base| base.join("createImageCache"))
}

/// The first of `candidates` that is a file, or an error that lists them all.
fn first_existing(candidates: Vec<PathBuf>) -> Result<PathBuf> {
    if let Some(found) = candidates.iter().find(|path| path.is_file()) {
        return Ok(found.clone());
    }
    let list = candidates
        .iter()
        .map(|path| format!("    {}", path.display()))
        .collect::<Vec<_>>()
        .join("\n");
    anyhow::bail!(
        "configuration file {CONFIG_FILE_NAME} not found. Looked in:\n{list}\n\
         Put it in one of these directories, or pass --config <FILE> to use another one."
    )
}

/// `createImageCache.json` in the directory of the running program, or else in
/// the directory above it, or the one above that, or else in the per-user
/// configuration directory.
pub fn default_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()
        .context("cannot find the program's own location; pass --config <FILE>")?;
    let dir = exe
        .parent()
        .context("the program has no parent directory; pass --config <FILE>")?;
    first_existing(search_paths(dir, user_config_dir().as_deref()))
}

pub fn load(path: &Path) -> Result<Config> {
    let bytes = std::fs::read(path).map_err(|err| read_error(path, &err))?;
    let text = String::from_utf8(bytes).map_err(|_| {
        anyhow::anyhow!(
            "configuration file {} is not valid UTF-8 text. Save it as UTF-8.",
            path.display()
        )
    })?;
    parse(&text, path)
}

fn read_error(path: &Path, err: &std::io::Error) -> anyhow::Error {
    if err.kind() == std::io::ErrorKind::NotFound {
        anyhow::anyhow!(
            "configuration file {} not found.\n\
             Put {CONFIG_FILE_NAME} in the same directory as the program, or pass \
             --config <FILE> to use another one.",
            path.display()
        )
    } else {
        anyhow::anyhow!("cannot read configuration file {}: {err}", path.display())
    }
}

/// Parses and checks the text of a configuration file. `path` is only used in
/// messages.
pub fn parse(text: &str, path: &Path) -> Result<Config> {
    let root: Value = serde_json::from_str(text).map_err(|err| syntax_error(text, path, &err))?;
    let mut problems = Vec::new();
    let aliases = read_aliases(&root, text, &mut problems);
    if !problems.is_empty() {
        let mut message = format!(
            "{} is valid JSON but does not have the expected content:\n",
            path.display()
        );
        for problem in &problems {
            let _ = writeln!(message, "  - {problem}");
        }
        message.push_str(EXPECTED_SHAPE);
        bail!(message);
    }
    Ok(Config { aliases })
}

/// Explains a JSON syntax error: where it is, what the parser expected, and the
/// offending line with a marker.
fn syntax_error(text: &str, path: &Path, err: &serde_json::Error) -> anyhow::Error {
    let line_number = err.line().max(1);
    let lines: Vec<&str> = text.lines().collect();
    let line_number = line_number.min(lines.len().max(1));
    let source = lines.get(line_number - 1).copied().unwrap_or("");
    // serde appends " at line L column C"; the position is shown separately.
    let reason = err.to_string();
    let reason = reason
        .rfind(" at line ")
        .map_or(reason.as_str(), |at| &reason[..at]);

    // Keep tabs so the marker lines up under the right character.
    let before: String = source
        .chars()
        .take(err.column().saturating_sub(1))
        .map(|c| if c == '\t' { '\t' } else { ' ' })
        .collect();
    let gutter = line_number.to_string();
    anyhow::anyhow!(
        "invalid JSON in {} at line {}, column {}: {}\n  {} | {}\n  {} | {}^\n\
         Check the marked spot and the line before it. A missing or extra comma, \
         a missing quote or a missing bracket are the usual causes.",
        path.display(),
        err.line(),
        err.column(),
        reason,
        gutter,
        source,
        " ".repeat(gutter.len()),
        before
    )
}

/// The 1-based line holding `"key":` at or after `from_line`. The key may sit
/// anywhere on the line, because objects can be written on one line.
fn find_key_line(text: &str, key: &str, from_line: usize) -> Option<usize> {
    let quoted = format!("\"{key}\"");
    text.lines()
        .enumerate()
        .skip(from_line.saturating_sub(1))
        .find(|(_, line)| {
            line.match_indices(&quoted)
                .any(|(at, _)| line[at + quoted.len()..].trim_start().starts_with(':'))
        })
        .map(|(index, _)| index + 1)
}

fn read_aliases(root: &Value, text: &str, problems: &mut Vec<String>) -> Vec<Alias> {
    let Some(section) = root.get(ALIASES_KEY) else {
        problems.push(format!("the top-level key \"{ALIASES_KEY}\" is missing"));
        return Vec::new();
    };
    let Some(section) = section.as_object() else {
        problems.push(format!("\"{ALIASES_KEY}\" must be an object of aliases"));
        return Vec::new();
    };
    let section_line = find_key_line(text, ALIASES_KEY, 1).unwrap_or(1);
    section
        .iter()
        .filter_map(|(name, value)| {
            let line = find_key_line(text, name, section_line);
            read_alias(name, value, line, text, problems)
        })
        .collect()
}

fn where_is(path: &str, line: Option<usize>) -> String {
    match line {
        Some(line) => format!("{path} (line {line})"),
        None => path.to_string(),
    }
}

fn read_alias(
    name: &str,
    value: &Value,
    line: Option<usize>,
    text: &str,
    problems: &mut Vec<String>,
) -> Option<Alias> {
    let here = where_is(&format!("{ALIASES_KEY}.{name}"), line);
    if !is_valid_dir_name(name) {
        problems.push(format!(
            "{here}: the alias is used as a directory name, so it must not be empty or \
             contain any of < > : \" / \\ | ? * or start or end with a space or a dot"
        ));
    }
    let Some(object) = value.as_object() else {
        problems.push(format!(
            "{here}: expected an object of conditions such as {{\"TELESCOPE\": \"...\"}}"
        ));
        return None;
    };
    if object.is_empty() {
        problems.push(format!(
            "{here}: has no conditions, so it would match every image"
        ));
        return None;
    }
    let before = problems.len();
    let conditions: Vec<Condition> = object
        .iter()
        .filter_map(|(key, value)| {
            let key_line = line.and_then(|from| find_key_line(text, key, from));
            let there = where_is(&format!("{ALIASES_KEY}.{name}.{key}"), key_line);
            read_condition(key, value, &there, problems)
        })
        .collect();
    (problems.len() == before).then_some(Alias {
        name: name.to_string(),
        line,
        conditions,
    })
}

fn read_condition(
    key: &str,
    value: &Value,
    there: &str,
    problems: &mut Vec<String>,
) -> Option<Condition> {
    match key.to_ascii_uppercase().as_str() {
        TELESCOPE_KEY => read_telescope(value, there, problems),
        SITE_LAT_KEY => read_site_lat(value, there, problems),
        _ => {
            problems.push(format!(
                "{there}: unknown condition \"{key}\". Supported conditions: \
                 {TELESCOPE_KEY}, {SITE_LAT_KEY}"
            ));
            None
        }
    }
}

fn read_telescope(value: &Value, there: &str, problems: &mut Vec<String>) -> Option<Condition> {
    let items: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        single => vec![single],
    };
    let names: Option<Vec<String>> = items
        .iter()
        .map(|item| {
            item.as_str()
                .map(normalize_text)
                .filter(|name| !name.is_empty())
        })
        .collect();
    match names {
        Some(names) if !names.is_empty() => Some(Condition::Telescope(names)),
        _ => {
            problems.push(format!(
                "{there}: expected a telescope name or a non-empty list of names, \
                 each a non-empty string"
            ));
            None
        }
    }
}

fn read_site_lat(value: &Value, there: &str, problems: &mut Vec<String>) -> Option<Condition> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    };
    let normalized = parse_sexagesimal(&text)
        .filter(|degrees| degrees.abs() <= MAX_LATITUDE_DEG)
        .and_then(sexagesimal);
    if normalized.is_none() {
        problems.push(format!(
            "{there}: expected a latitude between -90 and 90 such as \"-30 28 12\" \
             (degrees minutes seconds) or \"-30.47\" (decimal degrees)"
        ));
    }
    normalized.map(Condition::SiteLat)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_file_is_looked_for_in_the_program_directory_and_two_above() {
        let base = crate::testutil::TempDir::new("cfgsearch");
        let program = base.path().join("a").join("b").join("bin");
        std::fs::create_dir_all(&program).unwrap();
        let user = base.path().join("user");
        std::fs::create_dir_all(&user).unwrap();
        let paths = search_paths(&program, Some(&user));
        assert_eq!(
            paths,
            [
                program.join(CONFIG_FILE_NAME),
                program.parent().unwrap().join(CONFIG_FILE_NAME),
                program
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join(CONFIG_FILE_NAME),
                user.join(CONFIG_FILE_NAME),
            ]
        );
        assert_eq!(search_paths(&program, None), paths[..3]);
        let err = format!("{:#}", first_existing(paths.clone()).unwrap_err());
        assert!(
            err.contains("not found") && err.contains("--config"),
            "{err}"
        );
        for path in &paths {
            assert!(err.contains(&path.display().to_string()), "{err}");
        }
        // The nearest file wins; a farther one is used when nothing is nearer,
        // and the per-user file only when none is beside the program.
        std::fs::write(&paths[3], "{}").unwrap();
        assert_eq!(first_existing(paths.clone()).unwrap(), paths[3]);
        std::fs::write(&paths[2], "{}").unwrap();
        assert_eq!(first_existing(paths.clone()).unwrap(), paths[2]);
        std::fs::write(&paths[1], "{}").unwrap();
        assert_eq!(first_existing(paths.clone()).unwrap(), paths[1]);
        std::fs::write(&paths[0], "{}").unwrap();
        assert_eq!(first_existing(paths.clone()).unwrap(), paths[0]);
    }

    fn parse_text(text: &str) -> Result<Config> {
        parse(text, Path::new("cfg.json"))
    }

    fn message(result: Result<Config>) -> String {
        format!("{:#}", result.unwrap_err())
    }

    #[test]
    fn the_real_configuration_file_is_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(CONFIG_FILE_NAME);
        let config = load(&path).unwrap();
        assert_eq!(config.aliases.len(), 10);
        let cdk17cl = config.aliases.iter().find(|a| a.name == "cdk17cl").unwrap();
        assert_eq!(
            cdk17cl.conditions,
            [
                Condition::SiteLat("-30 28 12".into()),
                Condition::Telescope(vec!["pw17".into(), "cdk17".into()]),
            ]
        );
        let nm = config.aliases.iter().find(|a| a.name == "cdk17nm").unwrap();
        assert!(nm
            .conditions
            .contains(&Condition::SiteLat("35 19 52".into())));
        let single = config.aliases.iter().find(|a| a.name == "rh-305").unwrap();
        assert_eq!(
            single.conditions,
            [Condition::Telescope(vec!["305".into()])]
        );
        assert!(single.line.is_some());
    }

    #[test]
    fn missing_file_says_where_to_put_it() {
        let msg = message(load(Path::new("/nonexistent/dir/createImageCache.json")));
        assert!(msg.contains("/nonexistent/dir/createImageCache.json not found"));
        assert!(msg.contains("--config"));
        assert!(msg.contains("same directory as the program"));
    }

    #[test]
    fn syntax_error_shows_position_line_and_marker() {
        let text = "{\n  \"telescopealiases\": {\n    \"a\": { \"TELESCOPE\": \"x\" }\n    \"b\": { \"TELESCOPE\": \"y\" }\n  }\n}\n";
        let msg = message(parse_text(text));
        assert!(msg.contains("invalid JSON in cfg.json at line 4"), "{msg}");
        assert!(msg.contains("expected `,` or `}`"), "{msg}");
        assert!(
            msg.contains("4 |     \"b\": { \"TELESCOPE\": \"y\" }"),
            "{msg}"
        );
        assert!(msg.contains("| "), "{msg}");
        assert!(msg.contains('^'));
        assert!(msg.contains("missing or extra comma"));
        assert!(
            !msg.contains(" at line 4 column"),
            "position is not repeated: {msg}"
        );
    }

    #[test]
    fn trailing_comma_and_truncated_files_are_explained() {
        let msg = message(parse_text("{\"telescopealiases\": {},}"));
        assert!(msg.contains("invalid JSON in cfg.json at line 1"), "{msg}");
        let msg = message(parse_text("{\"telescopealiases\": {"));
        assert!(msg.contains("invalid JSON"), "{msg}");
        assert!(msg.contains("EOF") || msg.contains("end of"), "{msg}");
        let msg = message(parse_text(""));
        assert!(msg.contains("invalid JSON"), "{msg}");
    }

    #[test]
    fn wrong_structure_is_listed_with_lines_and_the_expected_shape() {
        let text = r#"{
  "telescopealiases": {
    "ok": { "TELESCOPE": "a" },
    "bad/name": { "TELESCOPE": "b" },
    "empty": {},
    "text": "oops",
    "typo": { "TELESCOP": "c" },
    "list": { "TELESCOPE": [] },
    "lat": { "SITELAT": "north" },
    "far": { "SITELAT": 95 }
  }
}"#;
        let msg = message(parse_text(text));
        assert!(msg.contains("does not have the expected content"), "{msg}");
        assert!(msg.contains("telescopealiases.bad/name (line 4)"), "{msg}");
        assert!(msg.contains("directory name"), "{msg}");
        assert!(
            msg.contains("telescopealiases.empty (line 5): has no conditions"),
            "{msg}"
        );
        assert!(
            msg.contains("telescopealiases.text (line 6): expected an object"),
            "{msg}"
        );
        assert!(
            msg.contains("telescopealiases.typo.TELESCOP (line 7): unknown condition"),
            "{msg}"
        );
        assert!(
            msg.contains("telescopealiases.list.TELESCOPE (line 8)"),
            "{msg}"
        );
        assert!(
            msg.contains("telescopealiases.lat.SITELAT (line 9)"),
            "{msg}"
        );
        assert!(
            msg.contains("telescopealiases.far.SITELAT (line 10)"),
            "{msg}"
        );
        assert!(msg.contains("Expected structure:"), "{msg}");
        assert!(
            !msg.contains("telescopealiases.ok"),
            "valid aliases are not reported: {msg}"
        );
    }

    #[test]
    fn missing_or_misplaced_top_level_is_reported() {
        assert!(message(parse_text("{}")).contains("\"telescopealiases\" is missing"));
        assert!(message(parse_text("[]")).contains("\"telescopealiases\" is missing"));
        assert!(message(parse_text("{\"telescopealiases\": []}")).contains("must be an object"));
    }

    #[test]
    fn site_latitude_may_be_written_in_either_format() {
        let text = r#"{"telescopealiases": {
            "dms": {"SITELAT": "-30 28 12"},
            "decimal": {"sitelat": "-30.4702222222222"},
            "number": {"SITELAT": 35.3311666666667}
        }}"#;
        let config = parse_text(text).unwrap();
        let lat = |name: &str| {
            config
                .aliases
                .iter()
                .find(|a| a.name == name)
                .unwrap()
                .conditions
                .clone()
        };
        assert_eq!(lat("dms"), [Condition::SiteLat("-30 28 12".into())]);
        assert_eq!(lat("decimal"), [Condition::SiteLat("-30 28 12".into())]);
        assert_eq!(lat("number"), [Condition::SiteLat("35 19 52".into())]);
    }

    #[test]
    fn telescope_names_are_trimmed_and_lowercased() {
        let text = r#"{"telescopealiases": {"x": {"Telescope": [" SQA-55 ", "Sqa55"]}}}"#;
        let config = parse_text(text).unwrap();
        assert_eq!(
            config.aliases[0].conditions,
            [Condition::Telescope(vec!["sqa-55".into(), "sqa55".into()])]
        );
    }

    #[test]
    fn extra_top_level_keys_are_allowed() {
        assert!(parse_text(r#"{"telescopealiases": {}, "future": 1}"#).is_ok());
    }

    #[test]
    fn find_key_line_needs_a_key_followed_by_a_colon() {
        let text = "{\n  \"a\": 1,\n  \"b\": \"a\",\n  \"a\" : 2\n}";
        assert_eq!(find_key_line(text, "a", 1), Some(2));
        assert_eq!(find_key_line(text, "a", 3), Some(4));
        assert_eq!(find_key_line(text, "zzz", 1), None);
    }
}
