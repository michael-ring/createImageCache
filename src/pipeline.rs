//! Steps 2 to 10, image by image.
//!
//! The work needed for an image is decided first, from its jpg: no jpg means
//! every step runs and the jpg is written; a jpg whose metadata has every key
//! means nothing is done; a jpg that lacks keys gives its content back to the
//! structure, and only the steps for the missing values do work. Each jpg is
//! finished, metadata included, before the next image is started.

use std::path::Path;
use std::time::Duration;

use crate::catalog::{self, Image, ImageKey, StepLog, ALL_STEPS};
use crate::config::Config;
use crate::fields::{Field, Meta};
use crate::fits;
use crate::preview::{self, Outcome};
use crate::progress::{Progress, Step};
use crate::scan::ImageKind;
use crate::scope::{self, Router};
use crate::solve::Solver;
use crate::stretch::StretchSelection;
use crate::target::dir_name;

/// What to do with the images found.
pub struct Options<'a> {
    /// Where the jpgs go. Without it only the metadata steps run.
    pub targetdir: Option<&'a Path>,
    pub selection: StretchSelection,
    pub dry_run: bool,
    /// How long a single plate solve may take.
    pub solve_timeout: Duration,
}

/// What a run did.
#[derive(Debug, Default)]
pub struct Report {
    /// Errors reported through the observer.
    pub errors: usize,
    pub outcome: Outcome,
}

/// Reports problems as they happen and counts the errors.
struct Sink<'o> {
    observe: &'o mut dyn FnMut(Progress<'_>),
    errors: usize,
}

impl Sink<'_> {
    fn error(&mut self, err: &anyhow::Error) {
        self.errors += 1;
        (self.observe)(Progress::Error(&format!("{err:#}")));
    }

    fn log(&mut self, log: StepLog) {
        for err in &log.errors {
            self.error(err);
        }
        for warning in &log.warnings {
            (self.observe)(Progress::Warning(warning));
        }
    }
}

/// Runs everything for the images below `base`.
///
/// Errors on one file or directory are reported through `observe` and counted;
/// they never stop the run. `config_path` is only used in messages.
pub fn run(
    base: &Path,
    config: &Config,
    config_path: &Path,
    options: &Options<'_>,
    mut solver: Solver,
    observe: &mut dyn FnMut(Progress<'_>),
) -> Report {
    let mut loaded = catalog::load(base);
    let mut sink = Sink { observe, errors: 0 };
    for err in std::mem::take(&mut loaded.errors) {
        sink.error(&err);
    }
    let mut router = Router::new(config);
    let mut outcome = Outcome::default();
    for (key, image) in loaded.images {
        if image.kind == ImageKind::Fits {
            let mut run = ImageRun {
                options,
                solver: &mut solver,
                router: &mut router,
                outcome: &mut outcome,
                sink: &mut sink,
            };
            run.process(&key, image);
        }
    }
    for err in router.errors(config_path) {
        sink.error(&err);
    }
    Report {
        errors: sink.errors,
        outcome,
    }
}

/// `<alias>/<object>` of the first FITS image below `base` that has both, or
/// `None`. The object is written as in the target directory name, and the
/// separator is always `/`. Only the JSON files and the FITS headers are read,
/// never pixels.
///
/// Bias, flat, dark and snapshot frames are passed over, and so is an image
/// whose telescope matches no alias or several, or that has no usable object
/// (the normal run reports those).
pub fn detect_alias_object(base: &Path, config: &Config) -> Option<String> {
    let loaded = catalog::load(base);
    for image in loaded.images.into_values() {
        if image.kind != ImageKind::Fits || fits::is_skipped_file(&image.path) {
            continue;
        }
        let mut meta = image.meta;
        if !Router::can_route(&meta) {
            // A header that cannot be read just leaves the fields empty.
            let _ = fits::fill_from_file(&mut meta, &image.path);
        }
        let found = scope::resolve(config, meta.get(Field::Telescope), meta.get(Field::SiteLat));
        let scope::Resolution::Found(alias) = found else {
            continue;
        };
        if let Some(object) = meta.get(Field::Object).and_then(dir_name) {
            return Some(format!("{}/{object}", alias.name));
        }
    }
    None
}
struct ImageRun<'r, 'a, 'o> {
    options: &'r Options<'a>,
    solver: &'r mut Solver,
    router: &'r mut Router<'a>,
    outcome: &'r mut Outcome,
    sink: &'r mut Sink<'o>,
}

impl ImageRun<'_, '_, '_> {
    /// Runs `steps` on `meta`; returns whether one of them failed.
    fn steps(&mut self, steps: &[Step], path: &Path, meta: &mut Meta, failed: bool) -> bool {
        let mut log = StepLog::default();
        let failed = catalog::run_steps(
            steps,
            path,
            meta,
            self.solver,
            &mut *self.sink.observe,
            &mut log,
            failed,
            self.options.solve_timeout,
        );
        self.sink.log(log);
        failed
    }

    fn process(&mut self, key: &ImageKey, image: Image) {
        let Image { path, mut meta, .. } = image;
        // Bias, flat, dark and snapshot frames get no preview and no output.
        if fits::is_skipped_file(&path) {
            return;
        }
        (self.sink.observe)(Progress::Started(&path));

        // The directory of the jpg depends on telescope, site and object. When
        // the JSON does not tell, the header does, and that is the one step that
        // has to come before the jpg can be looked at.
        let mut remaining: &[Step] = &ALL_STEPS;
        let mut failed = false;
        if !Router::can_route(&meta) {
            failed = self.steps(&ALL_STEPS[..1], &path, &mut meta, false);
            remaining = &ALL_STEPS[1..];
        }
        let planned = self.router.route(&path, &key.stem, &meta);
        let Some(targetdir) = self.options.targetdir else {
            self.steps(remaining, &path, &mut meta, failed);
            return;
        };
        let Some(mut planned) = planned else {
            return;
        };

        let work = preview::inspect(targetdir, &planned, self.options.selection);
        if work.is_done() {
            self.outcome.up_to_date += work.current;
            (self.sink.observe)(Progress::UpToDate);
            return;
        }
        work.fill(&mut planned.meta);
        if !self.options.dry_run {
            self.steps(remaining, &path, &mut planned.meta, failed);
        }
        let sink = &mut *self.sink;
        preview::apply(
            targetdir,
            &planned,
            work,
            self.options.dry_run,
            self.outcome,
            &mut |event| (sink.observe)(Progress::Preview(event)),
        );
        for err in std::mem::take(&mut self.outcome.errors) {
            self.sink.error(&err);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, CONFIG_FILE_NAME};
    use crate::jpegmeta::{read_comments, replace_comment};
    use crate::stretch::StretchMethod;
    use crate::testutil::{test_data, TempDir};

    fn run_collecting(base: &Path, target: &Path, dry_run: bool) -> (Report, Vec<String>) {
        let config_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(CONFIG_FILE_NAME);
        let config = config::load(&config_path).unwrap();
        let options = Options {
            targetdir: Some(target),
            selection: StretchSelection::One(StretchMethod::AutoMtf),
            dry_run,
            solve_timeout: Duration::from_secs(crate::solve::DEFAULT_TIMEOUT_SECS),
        };
        let mut events = Vec::new();
        let report = run(
            base,
            &config,
            &config_path,
            &options,
            Solver::Unavailable,
            &mut |event| {
                events.push(match event {
                    Progress::Started(_) => "started".to_string(),
                    Progress::StepStarted(step) => format!("running {}", step.number()),
                    Progress::Step(report) => format!(
                        "step {} {}",
                        report.step.number(),
                        report.skipped.unwrap_or("done")
                    ),
                    Progress::UpToDate => "up to date".to_string(),
                    Progress::Preview(preview::Event::Started(_)) => "preview started".to_string(),
                    Progress::Preview(preview::Event::Saved(path)) => {
                        format!("saved {}", path.file_name().unwrap().to_string_lossy())
                    }
                    Progress::Preview(preview::Event::Finished { .. }) => {
                        "preview finished".to_string()
                    }
                    Progress::Warning(text) => format!("warning {text}"),
                    Progress::Error(text) => format!("error {text}"),
                });
            },
        );
        (report, events)
    }

    /// A FITS file that has only a header, with the given `IMAGETYP`.
    fn write_header_only(path: &Path, image_type: &str) {
        let mut text = String::new();
        for card in [
            "SIMPLE  =                    T".to_string(),
            "BITPIX  =                   16".to_string(),
            "NAXIS   =                    0".to_string(),
            format!("IMAGETYP= '{image_type}'"),
            "TELESCOP= 'CDK14'".to_string(),
            "OBJECT  = 'NGC 2467'".to_string(),
            "END".to_string(),
        ] {
            text.push_str(&format!("{card:<80}"));
        }
        let mut bytes = text.into_bytes();
        bytes.resize(2880, b' ');
        std::fs::write(path, bytes).unwrap();
    }
    #[test]
    fn bias_flat_dark_and_snapshot_frames_are_not_processed_but_lights_are() {
        let base = TempDir::new("skip-in");
        let target = TempDir::new("skip-out");
        for kind in ["BIAS", "Flat", "DARK", "SNAPSHOT"] {
            write_header_only(&base.path().join(format!("{kind}.fits")), kind);
        }
        let (report, events) = run_collecting(base.path(), target.path(), false);
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(report.errors, 0);
        assert!(std::fs::read_dir(target.path()).unwrap().next().is_none());
        // A light frame in the same directory is still looked at.
        write_header_only(&base.path().join("LIGHT.fits"), "LIGHT");
        let (_, events) = run_collecting(base.path(), target.path(), true);
        assert_eq!(
            events.first().map(String::as_str),
            Some("started"),
            "{events:?}"
        );
        assert_eq!(events.iter().filter(|e| *e == "started").count(), 1);
    }
    #[test]
    fn detect_alias_object_finds_alias_and_object_of_the_first_usable_frame() {
        let config_path = Path::new(env!("CARGO_MANIFEST_DIR")).join(CONFIG_FILE_NAME);
        let config = config::load(&config_path).unwrap();
        let alias = |dir: &Path| detect_alias_object(dir, &config);
        assert_eq!(
            alias(&test_data().join("speedy")).as_deref(),
            Some("speedy/Abell 85")
        );
        assert_eq!(
            alias(&test_data().join("cdk14")).as_deref(),
            Some("cdk14/NGC 2467")
        );
        // Nothing to find: an empty tree, and a tree with only a dark frame.
        let base = TempDir::new("detect");
        assert_eq!(alias(base.path()), None);
        write_header_only(&base.path().join("dark.fits"), "DARK");
        assert_eq!(alias(base.path()), None);
        // A light frame whose telescope is known is detected from its header.
        write_header_only(&base.path().join("light.fits"), "LIGHT");
        assert_eq!(alias(base.path()).as_deref(), Some("cdk14/NGC 2467"));
    }
    /// One frame of `test/speedy` in a directory of its own.
    fn one_frame(base: &TempDir) -> std::path::PathBuf {
        let source = test_data()
            .join("speedy")
            .join("Abell 85")
            .join("2025-12-07");
        let mut frames: Vec<_> = std::fs::read_dir(source)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "fits"))
            .collect();
        frames.sort();
        let frame = frames.remove(0);
        std::fs::copy(&frame, base.path().join(frame.file_name().unwrap())).unwrap();
        frame
    }

    #[test]
    fn each_jpg_is_finished_before_the_next_step_and_a_second_run_does_no_work() {
        let base = TempDir::new("pipeline-base");
        let target = TempDir::new("pipeline-target");
        one_frame(&base);

        let (first, events) = run_collecting(base.path(), target.path(), false);
        assert_eq!(first.errors, 0, "{events:?}");
        assert_eq!(first.outcome.written, 1);
        // The header comes first because the directory depends on it; the jpg and
        // its tag come after the last metadata step.
        assert_eq!(events.first().map(String::as_str), Some("started"));
        assert_eq!(events[1], "running 5");
        let last = events.len() - 1;
        assert_eq!(events[last - 2], "preview started");
        assert!(events[last - 1].starts_with("saved ") && events[last - 1].ends_with(".jpg"));
        assert_eq!(events[last], "preview finished");
        let jpg = walk_jpgs(target.path());
        assert_eq!(jpg.len(), 1);
        let tag: serde_json::Value =
            serde_json::from_str(&read_comments(&std::fs::read(&jpg[0]).unwrap()).unwrap()[0])
                .unwrap();
        assert_eq!(tag["Telescope"], "Lacerta FN1506c");
        assert!(tag["HFR"].is_number(), "pixel measurements are in the tag");

        let (second, events) = run_collecting(base.path(), target.path(), false);
        assert_eq!(second.errors, 0);
        assert_eq!((second.outcome.written, second.outcome.up_to_date), (0, 1));
        assert_eq!(
            events,
            ["started", "running 5", "step 5 done", "up to date"]
        );
    }

    #[test]
    fn a_jpg_with_missing_keys_gets_them_and_only_the_missing_work_is_done() {
        let base = TempDir::new("pipeline-retag-base");
        let target = TempDir::new("pipeline-retag-target");
        one_frame(&base);
        let (first, _) = run_collecting(base.path(), target.path(), false);
        assert_eq!(first.outcome.written, 1);
        let jpg = walk_jpgs(target.path()).remove(0);
        let bytes = std::fs::read(&jpg).unwrap();
        let mut tag: serde_json::Value =
            serde_json::from_str(&read_comments(&bytes).unwrap()[0]).unwrap();
        let hfr = tag["HFR"].clone();
        // Drop a key that nothing in the JSON or the header supplies, and one
        // that the pixel step does.
        tag.as_object_mut().unwrap().remove("Mpsas");
        tag.as_object_mut().unwrap().remove("ADUMean");
        std::fs::write(
            &jpg,
            replace_comment(&bytes, &serde_json::to_string(&tag).unwrap()).unwrap(),
        )
        .unwrap();

        let (second, events) = run_collecting(base.path(), target.path(), true);
        assert_eq!(second.outcome.would_update, std::slice::from_ref(&jpg));
        assert!(
            !events.iter().any(|e| e.starts_with("running 7")),
            "{events:?}"
        );

        let (third, events) = run_collecting(base.path(), target.path(), false);
        assert_eq!(third.errors, 0, "{events:?}");
        assert_eq!((third.outcome.written, third.outcome.updated), (0, 1));
        // The pixel step has only the ADUMean to find; the values that the jpg
        // knew are used, not measured again.
        assert!(
            events.contains(&"step 6 nothing to fill".to_string()),
            "{events:?}"
        );
        let fixed: serde_json::Value =
            serde_json::from_str(&read_comments(&std::fs::read(&jpg).unwrap()).unwrap()[0])
                .unwrap();
        assert!(fixed.get("Mpsas").is_some());
        assert!(fixed["ADUMean"].is_number());
        assert_eq!(fixed["HFR"], hfr);
    }

    fn walk_jpgs(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(walk_jpgs(&path));
            } else if path.extension().is_some_and(|e| e == "jpg") {
                found.push(path);
            }
        }
        found
    }
}
