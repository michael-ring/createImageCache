//! Step 9: find the scope alias of every image and the directory its jpg
//! preview belongs in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[cfg(test)]
use crate::catalog::Catalog;
use crate::config::{normalize_text, Alias, Condition, Config};
use crate::fields::{Field, Meta};
#[cfg(test)]
use crate::scan::ImageKind;
use crate::target::dir_name;

/// Which alias an image belongs to.
#[derive(Debug, PartialEq)]
pub enum Resolution<'a> {
    Found(&'a Alias),
    /// The image has no telescope name to look up.
    NoTelescope,
    /// No alias matches.
    Unmatched,
    /// More than one alias matches; the configuration has to tell them apart.
    Ambiguous(Vec<&'a Alias>),
}

fn matches(alias: &Alias, telescope: &str, site_lat: Option<&str>) -> bool {
    alias.conditions.iter().all(|condition| match condition {
        Condition::Telescope(names) => names.iter().any(|name| name == telescope),
        Condition::SiteLat(lat) => site_lat.is_some_and(|image| image.trim() == lat),
    })
}

/// Finds the alias for a telescope name and a site latitude (`DD MM SS`, as
/// stored in the metadata). Case and surrounding whitespace do not count.
pub fn resolve<'a>(
    config: &'a Config,
    telescope: Option<&str>,
    site_lat: Option<&str>,
) -> Resolution<'a> {
    let Some(telescope) = telescope.map(normalize_text).filter(|t| !t.is_empty()) else {
        return Resolution::NoTelescope;
    };
    let mut found: Vec<&Alias> = config
        .aliases
        .iter()
        .filter(|alias| matches(alias, &telescope, site_lat))
        .collect();
    match found.len() {
        0 => Resolution::Unmatched,
        1 => Resolution::Found(found.remove(0)),
        _ => Resolution::Ambiguous(found),
    }
}

/// A reason an image cannot be given a directory. Images with the same reason
/// are reported once.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Problem {
    NoTelescope,
    Unmatched {
        telescope: String,
        site_lat: Option<String>,
    },
    Ambiguous {
        telescope: String,
        site_lat: Option<String>,
        aliases: Vec<(String, Option<usize>)>,
    },
    NoObject,
    UnusableObject(String),
}

struct Occurrences {
    count: usize,
    example: PathBuf,
}

/// An image and the directory its preview belongs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedImage {
    pub path: PathBuf,
    /// File name without extension, made safe for any file system.
    pub stem: String,
    /// `<alias>/<Object>`, relative to the target directory.
    pub directory: PathBuf,
    /// The metadata structure of the image, embedded in its jpg.
    pub meta: Meta,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub struct Plan {
    /// Directory of each alias and object, relative to the target directory,
    /// with the number of images that go into it.
    pub directories: BTreeMap<PathBuf, usize>,
    /// Every image that got a directory, in catalog order.
    pub images: Vec<PlannedImage>,
    pub errors: Vec<anyhow::Error>,
}

fn quoted_lat(site_lat: &Option<String>) -> String {
    site_lat
        .as_ref()
        .map_or("unknown".to_string(), |lat| format!("\"{lat}\""))
}

fn describe(problem: &Problem, config_path: &Path) -> String {
    let file = config_path.display();
    match problem {
        Problem::NoTelescope => "no Telescope value in the JSON or the FITS header, so the \
                                 scope cannot be determined. Fix the metadata of"
            .to_string(),
        Problem::Unmatched {
            telescope,
            site_lat,
        } => format!(
            "no scope alias in {file} matches telescope \"{telescope}\" at site latitude {}.\n\
             Add the scope to \"telescopealiases\" in {file}, for example:\n    \
             \"<name>\": {{ \"TELESCOPE\": \"{telescope}\" }}\n\
             If this telescope name is used at several sites, add \"SITELAT\"{} as well. \
             Affected",
            quoted_lat(site_lat),
            site_lat
                .as_ref()
                .map_or(String::new(), |lat| format!(": \"{lat}\"")),
        ),
        Problem::Ambiguous {
            telescope,
            site_lat,
            aliases,
        } => {
            let list = aliases
                .iter()
                .map(|(name, line)| match line {
                    Some(line) => format!("\"{name}\" (line {line})"),
                    None => format!("\"{name}\""),
                })
                .collect::<Vec<_>>()
                .join(" and ");
            format!(
                "telescope \"{telescope}\" at site latitude {} matches several scope aliases \
                 in {file}: {list}.\nChange their conditions so exactly one of them matches, \
                 for example by adding or correcting \"SITELAT\". Affected",
                quoted_lat(site_lat)
            )
        }
        Problem::NoObject => "no Object value in the JSON or the FITS header, so no target \
                              directory name can be made. Fix the metadata of"
            .to_string(),
        Problem::UnusableObject(object) => format!(
            "the object name \"{object}\" has no characters left after removing those \
             that are not valid in a directory name. Fix the metadata of"
        ),
    }
}

fn error_of(problem: &Problem, occurrences: &Occurrences, config_path: &Path) -> anyhow::Error {
    let images = if occurrences.count == 1 {
        "1 image".to_string()
    } else {
        format!("{} images", occurrences.count)
    };
    anyhow::anyhow!(
        "{} {images}, for example {}",
        describe(problem, config_path),
        occurrences.example.display()
    )
}

/// Gives images their scope alias and target directory, one at a time.
///
/// Problems are collected and reported once per cause, with the number of
/// images affected and one example, not once per image.
pub struct Router<'a> {
    config: &'a Config,
    problems: BTreeMap<Problem, Occurrences>,
    /// Directory of each alias and object, relative to the target directory,
    /// with the number of images that go into it.
    pub directories: BTreeMap<PathBuf, usize>,
}

impl<'a> Router<'a> {
    pub fn new(config: &'a Config) -> Router<'a> {
        Router {
            config,
            problems: BTreeMap::new(),
            directories: BTreeMap::new(),
        }
    }

    fn note(&mut self, problem: Problem, path: &Path) {
        self.problems
            .entry(problem)
            .and_modify(|o| o.count += 1)
            .or_insert_with(|| Occurrences {
                count: 1,
                example: path.to_path_buf(),
            });
    }

    /// Whether the fields that decide the directory (telescope, site latitude
    /// and object) all have a value.
    pub fn can_route(meta: &Meta) -> bool {
        [Field::Telescope, Field::SiteLat, Field::Object]
            .iter()
            .all(|field| !meta.is_empty(*field))
    }

    /// The planned image for the file `path` whose file stem is `stem`, or
    /// `None` when its scope or object does not give a directory; the problem
    /// is remembered for [`Router::errors`].
    pub fn route(&mut self, path: &Path, stem: &str, meta: &Meta) -> Option<PlannedImage> {
        let telescope = meta.get(Field::Telescope);
        let site_lat = meta.get(Field::SiteLat);
        let alias = match resolve(self.config, telescope, site_lat) {
            Resolution::Found(alias) => alias,
            Resolution::NoTelescope => {
                self.note(Problem::NoTelescope, path);
                return None;
            }
            Resolution::Unmatched => {
                self.note(
                    Problem::Unmatched {
                        telescope: telescope.unwrap_or_default().to_string(),
                        site_lat: site_lat.map(str::to_string),
                    },
                    path,
                );
                return None;
            }
            Resolution::Ambiguous(aliases) => {
                self.note(
                    Problem::Ambiguous {
                        telescope: telescope.unwrap_or_default().to_string(),
                        site_lat: site_lat.map(str::to_string),
                        aliases: aliases.iter().map(|a| (a.name.clone(), a.line)).collect(),
                    },
                    path,
                );
                return None;
            }
        };
        let Some(object) = meta.get(Field::Object) else {
            self.note(Problem::NoObject, path);
            return None;
        };
        let Some(object_dir) = dir_name(object) else {
            self.note(Problem::UnusableObject(object.to_string()), path);
            return None;
        };
        let directory = Path::new(&alias.name).join(object_dir);
        *self.directories.entry(directory.clone()).or_insert(0) += 1;
        let mut meta = meta.clone();
        meta.set(Field::Alias, alias.name.clone());
        Some(PlannedImage {
            path: path.to_path_buf(),
            stem: dir_name(stem).unwrap_or_else(|| "image".to_string()),
            directory,
            meta,
        })
    }

    /// One error per cause of the problems found so far. `config_path` is only
    /// used in messages.
    pub fn errors(&self, config_path: &Path) -> Vec<anyhow::Error> {
        self.problems
            .iter()
            .map(|(problem, occurrences)| error_of(problem, occurrences, config_path))
            .collect()
    }
}

/// Gives every FITS image of a finished catalog its scope alias and target
/// directory.
#[cfg(test)]
pub fn plan(catalog: &Catalog, config: &Config, config_path: &Path) -> Plan {
    let mut router = Router::new(config);
    let mut plan = Plan::default();
    for (key, image) in catalog
        .images
        .iter()
        .filter(|(_, i)| i.kind == ImageKind::Fits)
    {
        plan.images
            .extend(router.route(&image.path, &key.stem, &image.meta));
    }
    plan.errors = router.errors(config_path);
    plan.directories = router.directories;
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Image, ImageKey};
    use crate::config::{self, CONFIG_FILE_NAME};
    use crate::testutil::real_catalog;

    fn real_config() -> Config {
        config::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join(CONFIG_FILE_NAME)).unwrap()
    }

    fn alias_name<'a>(resolution: &Resolution<'a>) -> Option<&'a str> {
        match resolution {
            Resolution::Found(alias) => Some(alias.name.as_str()),
            _ => None,
        }
    }

    #[test]
    fn telescope_names_match_ignoring_case_and_whitespace() {
        let config = real_config();
        for name in ["Lacerta FN1506c", "  lacerta fn1506C ", "LACERTA FN1506C"] {
            assert_eq!(
                alias_name(&resolve(&config, Some(name), None)),
                Some("speedy"),
                "{name}"
            );
        }
        assert_eq!(
            alias_name(&resolve(&config, Some("SQA55"), None)),
            Some("sharpy")
        );
        assert_eq!(
            alias_name(&resolve(&config, Some("sqa-55"), None)),
            Some("sharpy")
        );
        assert_eq!(
            alias_name(&resolve(&config, Some("305"), None)),
            Some("rh-305")
        );
        assert_eq!(
            alias_name(&resolve(&config, Some("TOA-150 Chile"), None)),
            Some("toa-150")
        );
    }

    #[test]
    fn site_latitude_tells_two_sites_of_the_same_telescope_apart() {
        let config = real_config();
        let chile = resolve(&config, Some("PW17"), Some("-30 28 12"));
        let new_mexico = resolve(&config, Some("cdk17"), Some("35 19 52"));
        assert_eq!(alias_name(&chile), Some("cdk17cl"));
        assert_eq!(alias_name(&new_mexico), Some("cdk17nm"));
    }

    #[test]
    fn a_latitude_condition_needs_the_exact_dd_mm_ss() {
        let config = real_config();
        // One second off, a different site, or no latitude at all.
        assert_eq!(
            resolve(&config, Some("PW17"), Some("-30 28 13")),
            Resolution::Unmatched
        );
        assert_eq!(
            resolve(&config, Some("PW17"), Some("-30 31 34")),
            Resolution::Unmatched
        );
        assert_eq!(resolve(&config, Some("PW17"), None), Resolution::Unmatched);
    }

    #[test]
    fn unknown_or_missing_telescope() {
        let config = real_config();
        assert_eq!(
            resolve(&config, Some("CDK15"), Some("-30 31 34")),
            Resolution::Unmatched
        );
        assert_eq!(resolve(&config, None, None), Resolution::NoTelescope);
        assert_eq!(resolve(&config, Some("   "), None), Resolution::NoTelescope);
        assert_eq!(
            alias_name(&resolve(&config, Some("CDK14"), None)),
            Some("cdk14")
        );
    }

    #[test]
    fn two_matching_aliases_are_ambiguous_and_named() {
        let text = r#"{
  "telescopealiases": {
    "first": { "TELESCOPE": "Scope" },
    "second": { "TELESCOPE": ["other", "SCOPE"] },
    "third": { "TELESCOPE": "else" }
  }
}"#;
        let config = config::parse(text, Path::new("c.json")).unwrap();
        let Resolution::Ambiguous(found) = resolve(&config, Some("scope"), None) else {
            panic!("expected an ambiguous match");
        };
        let names: Vec<_> = found.iter().map(|a| (a.name.as_str(), a.line)).collect();
        assert_eq!(names, [("first", Some(3)), ("second", Some(4))]);
    }

    fn fits_image(
        path: &str,
        telescope: Option<&str>,
        lat: Option<&str>,
        object: Option<&str>,
    ) -> (ImageKey, Image) {
        let mut meta = Meta::default();
        for (field, value) in [
            (Field::Telescope, telescope),
            (Field::SiteLat, lat),
            (Field::Object, object),
        ] {
            if let Some(value) = value {
                meta.set(field, value.to_string());
            }
        }
        let path = PathBuf::from(path);
        let key = ImageKey {
            dir: PathBuf::from("d"),
            stem: path.display().to_string(),
        };
        (
            key,
            Image {
                path,
                kind: ImageKind::Fits,
                meta,
            },
        )
    }

    fn catalog_of(images: Vec<(ImageKey, Image)>) -> Catalog {
        Catalog {
            images: images.into_iter().collect(),
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn images_are_grouped_by_alias_and_object_with_a_sanitized_name() {
        let config = real_config();
        let catalog = catalog_of(vec![
            fits_image("a.fits", Some("Lacerta FN1506c"), None, Some("Abell 85")),
            fits_image("b.fits", Some("lacerta fn1506c "), None, Some("Abell 85")),
            fits_image("c.fits", Some("SQA55"), None, Some("NGC 1976: Orion?")),
        ]);
        let plan = plan(&catalog, &config, Path::new("cfg.json"));
        assert!(plan.errors.is_empty(), "{:?}", plan.errors);
        let expected: BTreeMap<PathBuf, usize> = [
            (Path::new("speedy").join("Abell 85"), 2),
            (Path::new("sharpy").join("NGC 1976 Orion"), 1),
        ]
        .into_iter()
        .collect();
        assert_eq!(plan.directories, expected);
        assert_eq!(plan.images.len(), 3);
        assert_eq!(
            plan.images[0].directory,
            Path::new("speedy").join("Abell 85")
        );
    }

    #[test]
    fn problems_are_reported_once_per_cause_with_a_count_and_an_example() {
        let config = real_config();
        let catalog = catalog_of(vec![
            fits_image("u1.fits", Some("Mystery"), Some("10 00 00"), Some("M 1")),
            fits_image("u2.fits", Some("Mystery"), Some("10 00 00"), Some("M 2")),
            fits_image("n1.fits", None, None, Some("M 3")),
            fits_image("o1.fits", Some("SQA55"), None, None),
            fits_image("o2.fits", Some("SQA55"), None, Some("???")),
        ]);
        let plan = plan(&catalog, &config, Path::new("cfg.json"));
        assert!(plan.directories.is_empty());
        let messages: Vec<String> = plan.errors.iter().map(|e| format!("{e:#}")).collect();
        assert_eq!(messages.len(), 4, "{messages:#?}");
        let joined = messages.join("\n---\n");
        assert!(joined.contains("no scope alias in cfg.json matches telescope \"Mystery\" at site latitude \"10 00 00\""), "{joined}");
        assert!(
            joined.contains("\"<name>\": { \"TELESCOPE\": \"Mystery\" }"),
            "{joined}"
        );
        assert!(joined.contains("add \"SITELAT\": \"10 00 00\""), "{joined}");
        assert!(joined.contains("no Telescope value"), "{joined}");
        assert!(joined.contains("no Object value"), "{joined}");
        assert!(joined.contains("object name \"???\""), "{joined}");
        assert!(joined.contains("2 images, for example u1.fits"), "{joined}");
        assert!(joined.contains("1 image, for example n1.fits"), "{joined}");
    }

    #[test]
    fn an_ambiguous_match_points_to_both_aliases() {
        let text = "{\n  \"telescopealiases\": {\n    \"one\": { \"TELESCOPE\": \"S\" },\n    \"two\": { \"TELESCOPE\": \"s\" }\n  }\n}";
        let config = config::parse(text, Path::new("cfg.json")).unwrap();
        let catalog = catalog_of(vec![fits_image("x.fits", Some("S"), None, Some("M 1"))]);
        let plan = plan(&catalog, &config, Path::new("cfg.json"));
        let message = format!("{:#}", plan.errors[0]);
        assert!(
            message.contains(
                "matches several scope aliases in cfg.json: \"one\" (line 3) and \"two\" (line 4)"
            ),
            "{message}"
        );
        assert!(message.contains("exactly one"), "{message}");
    }

    #[test]
    fn xisf_images_are_not_resolved_because_their_headers_are_not_read_yet() {
        let config = real_config();
        let (key, mut image) = fits_image("x.xisf", None, None, None);
        image.kind = ImageKind::Xisf;
        let plan = plan(
            &catalog_of(vec![(key, image)]),
            &config,
            Path::new("cfg.json"),
        );
        assert!(plan.errors.is_empty());
        assert!(plan.directories.is_empty());
    }

    #[test]
    fn real_data_resolves_both_scopes_without_errors() {
        let config = real_config();
        let plan = plan(real_catalog(), &config, Path::new("createImageCache.json"));
        assert!(plan.errors.is_empty(), "{:?}", plan.errors);
        let expected: BTreeMap<PathBuf, usize> = [
            (Path::new("speedy").join("Abell 85"), 6),
            (Path::new("cdk14").join("NGC 2467"), 7),
        ]
        .into_iter()
        .collect();
        assert_eq!(plan.directories, expected);
        assert_eq!(plan.images.len(), 13);
        // Every routed image carries the alias of its directory in its metadata.
        for image in &plan.images {
            let alias = image.directory.components().next().unwrap();
            assert_eq!(
                image.meta.get(Field::Alias),
                alias.as_os_str().to_str(),
                "{}",
                image.stem
            );
        }
    }

    #[test]
    fn a_scope_missing_from_the_configuration_asks_for_a_new_alias() {
        // The shipped configuration names every scope of the test data, so use
        // one that leaves the `cdk14` frames without a match.
        let text = r#"{"telescopealiases": {"speedy": {"TELESCOPE": "Lacerta FN1506c"}}}"#;
        let config = config::parse(text, Path::new("createImageCache.json")).unwrap();
        let plan = plan(real_catalog(), &config, Path::new("createImageCache.json"));
        assert_eq!(plan.errors.len(), 1, "{:?}", plan.errors);
        let message = format!("{:#}", plan.errors[0]);
        assert!(
            message.contains("telescope \"CDK14\" at site latitude \"-30 31 34\""),
            "{message}"
        );
        assert!(message.contains("createImageCache.json"), "{message}");
        assert!(message.contains("7 images"), "{message}");
        assert_eq!(plan.directories.len(), 1);
    }
}
