//! Steps 3 to 8: the per-image metadata structure and what fills it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fields::Meta;
use crate::fits;
use crate::format::stem_of;
use crate::jsonmeta;
use crate::measure;
use crate::progress::{Progress, Step, StepReport};
use crate::scan::{find_images, ImageKind};
use crate::sky;
use crate::solve::{self, Outcome, Solver};

/// An image is identified by its directory and file stem, so equal stems in
/// different directories stay separate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ImageKey {
    pub dir: PathBuf,
    pub stem: String,
}

#[derive(Debug)]
pub struct Image {
    pub path: PathBuf,
    pub kind: ImageKind,
    pub meta: Meta,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub images: BTreeMap<ImageKey, Image>,
    pub errors: Vec<anyhow::Error>,
    /// Things that went less well than hoped but are not errors, such as a
    /// frame the plate solver could not solve. Only the tests read them; the
    /// pipeline reports warnings as they happen.
    #[cfg_attr(not(test), allow(dead_code))]
    pub warnings: Vec<String>,
}

/// Runs steps 2 to 4: scan `base` and load the JSON metadata of every
/// directory that holds images. The steps that read the files themselves run
/// per image, see [`run_steps`].
///
/// Errors on one file or directory are collected in `errors`; they never stop
/// the run.
pub fn load(base: &Path) -> Catalog {
    let scan = find_images(base);
    let mut catalog = Catalog {
        errors: scan.errors,
        ..Catalog::default()
    };
    let mut dirs = BTreeSet::new();
    for found in scan.images {
        let dir = found.path.parent().unwrap_or(Path::new("")).to_path_buf();
        let stem = found
            .path
            .file_name()
            .map(|name| stem_of(&name.to_string_lossy()).to_string())
            .unwrap_or_default();
        dirs.insert(dir.clone());
        catalog.images.insert(
            ImageKey { dir, stem },
            Image {
                path: found.path,
                kind: found.kind,
                meta: Meta::default(),
            },
        );
    }
    for dir in &dirs {
        catalog.load_json(dir);
    }
    catalog
}

/// Steps 2 to 8 for every image at once, as the tests want them.
#[cfg(test)]
pub fn build(base: &Path, solver: Solver, observe: impl FnMut(Progress<'_>)) -> Catalog {
    let mut catalog = load(base);
    catalog.fill_from_files(solver, observe);
    catalog
}

impl Catalog {
    fn load_json(&mut self, dir: &Path) {
        let files = match metadata_files(dir) {
            Ok(files) => files,
            Err(err) => {
                self.errors.push(err);
                return;
            }
        };
        for file in files {
            let entries = match jsonmeta::read_entries(&file) {
                Ok(entries) => entries,
                Err(err) => {
                    self.errors.push(err);
                    continue;
                }
            };
            for entry in &entries {
                let Some(stem) = jsonmeta::entry_stem(entry) else {
                    continue;
                };
                let key = ImageKey {
                    dir: dir.to_path_buf(),
                    stem: stem.to_string(),
                };
                if let Some(image) = self.images.get_mut(&key) {
                    jsonmeta::apply_entry(entry, &mut image.meta);
                }
            }
        }
    }

    /// Runs all four steps on every FITS image.
    #[cfg(test)]
    fn fill_from_files(&mut self, mut solver: Solver, mut observe: impl FnMut(Progress<'_>)) {
        for image in self.images.values_mut() {
            if image.kind != ImageKind::Fits {
                continue;
            }
            observe(Progress::Started(&image.path));
            let mut log = StepLog::default();
            run_steps(
                &ALL_STEPS,
                &image.path,
                &mut image.meta,
                &mut solver,
                &mut observe,
                &mut log,
                false,
                Duration::from_secs(solve::DEFAULT_TIMEOUT_SECS),
            );
            self.errors.extend(log.errors);
            self.warnings.extend(log.warnings);
        }
    }
}

/// The steps that read the image file, in the order they run.
pub const ALL_STEPS: [Step; 4] = [Step::Header, Step::SunMoon, Step::Pixels, Step::PlateSolve];

/// What the steps of one image complained about.
#[derive(Debug, Default)]
pub struct StepLog {
    pub errors: Vec<anyhow::Error>,
    /// Things that went less well than hoped but are not errors, such as a
    /// frame the plate solver could not solve. Only the tests read them; the
    /// pipeline reports warnings as they happen.
    #[cfg_attr(not(test), allow(dead_code))]
    pub warnings: Vec<String>,
}

/// Fills the empty fields of `meta` from the image file with `steps`: the FITS
/// header, then the Sun and Moon angles, the pixel data and the plate
/// solution. A step that finds nothing to fill is reported as skipped and does
/// not open the file.
///
/// Every step in `steps` is reported. After a failure the rest are reported as
/// skipped, so no step is ever missing from the output. `failed` says that an
/// earlier call already failed. `timeout` is how long a plate solve may take.
/// Returns whether a step failed.
#[allow(clippy::too_many_arguments)]
pub fn run_steps(
    steps: &[Step],
    path: &Path,
    meta: &mut Meta,
    solver: &mut Solver,
    observe: &mut dyn FnMut(Progress<'_>),
    log: &mut StepLog,
    mut failed: bool,
    timeout: Duration,
) -> bool {
    for &step in steps {
        if failed {
            observe(Progress::Step(StepReport {
                step,
                elapsed: std::time::Duration::ZERO,
                filled: 0,
                skipped: Some(EARLIER_STEP_FAILED),
                note: None,
            }));
            continue;
        }
        let result = match step {
            Step::Header => {
                let skipped = (!fits::needs_header(meta)).then_some(NOTHING_TO_FILL);
                timed(step, meta, skipped, observe, |meta| {
                    fits::fill_from_file(meta, path).map(|()| None)
                })
            }
            Step::SunMoon => {
                let skipped = (!sky::needs_angles(meta)).then_some(NOTHING_TO_FILL);
                timed(step, meta, skipped, observe, |meta| {
                    sky::fill_from_file(meta, path).map(|()| None)
                })
            }
            Step::Pixels => {
                let skipped = (!measure::needs_pixels(meta)).then_some(NOTHING_TO_FILL);
                timed(step, meta, skipped, observe, |meta| {
                    measure::fill_from_file(meta, path).map(|()| None)
                })
            }
            Step::PlateSolve => {
                let skipped = if *solver == Solver::Unavailable {
                    Some("the catalogs are not installed")
                } else {
                    (!solve::needs_solving(meta)).then_some(NOTHING_TO_FILL)
                };
                let mut outcome = Outcome::Skipped;
                let result = timed(step, meta, skipped, observe, |meta| {
                    outcome = solve::fill_from_file(meta, path, solver, timeout)?;
                    Ok(outcome.note())
                });
                if let Some(warning) = outcome.warning(path) {
                    log.warnings.push(warning);
                }
                result
            }
        };
        if let Err(err) = result {
            log.errors.push(err);
            failed = true;
        }
    }
    failed
}

const NOTHING_TO_FILL: &str = "nothing to fill";
const EARLIER_STEP_FAILED: &str = "an earlier step failed";

/// Runs one step, times it and reports it. A step that has `skipped` set is not
/// run. `work` returns a remark for the report; its error is passed on after
/// the step has been reported as failed.
fn timed(
    step: Step,
    meta: &mut Meta,
    skipped: Option<&'static str>,
    observe: &mut dyn FnMut(Progress<'_>),
    work: impl FnOnce(&mut Meta) -> anyhow::Result<Option<String>>,
) -> anyhow::Result<()> {
    if skipped.is_some() {
        observe(Progress::Step(StepReport {
            step,
            elapsed: std::time::Duration::ZERO,
            filled: 0,
            skipped,
            note: None,
        }));
        return Ok(());
    }
    let before = meta.filled_count();
    observe(Progress::StepStarted(step));
    let started = Instant::now();
    let result = work(meta);
    let elapsed = started.elapsed();
    let (note, outcome) = match result {
        Ok(note) => (note, Ok(())),
        Err(err) => (Some("failed, see the error".to_string()), Err(err)),
    };
    observe(Progress::Step(StepReport {
        step,
        elapsed,
        filled: meta.filled_count() - before,
        skipped: None,
        note,
    }));
    outcome
}

/// The `ImageMetaData*.json` files that sit directly in `dir`, sorted by name.
fn metadata_files(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    use anyhow::Context;
    let mut files = Vec::new();
    for entry in
        std::fs::read_dir(dir).with_context(|| format!("listing directory {}", dir.display()))?
    {
        let entry = entry.with_context(|| format!("listing directory {}", dir.display()))?;
        let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
        if is_file && jsonmeta::is_metadata_file(&entry.file_name().to_string_lossy()) {
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::Field;
    use crate::testutil::{catalogs_installed, real_catalog, TempDir};

    fn image_named<'a>(catalog: &'a Catalog, needle: &str) -> &'a Image {
        catalog
            .images
            .iter()
            .find(|(key, _)| key.stem.contains(needle))
            .map(|(_, image)| image)
            .unwrap_or_else(|| panic!("no image containing {needle}"))
    }

    #[test]
    fn real_test_data_fills_every_field_that_has_a_source() {
        let catalog = real_catalog();
        assert!(catalog.errors.is_empty(), "{:?}", catalog.errors);
        assert_eq!(catalog.images.len(), 13);
        // `speedy` has no ImageMetaData*.json, so its ADU and star fields are
        // computed from pixels. The guiding fields come only from the JSON, and
        // `Mpsas` only from a header keyword the `speedy` files lack.
        let empty: BTreeSet<&str> = catalog
            .images
            .values()
            .flat_map(|image| {
                Field::ALL
                    .iter()
                    .filter(|field| image.meta.is_empty(**field))
                    .map(|field| field.name())
            })
            .collect();
        let mut expected: BTreeSet<&str> = [
            "GuidingRMSArcSec",
            "GuidingRMSDECArcSec",
            "GuidingRMSRAArcSec",
            "Mpsas",
            // Set when the image is routed to its directory, not by the catalog.
            "Alias",
        ]
        .into_iter()
        .collect();
        if !catalogs_installed() {
            // Without the Seiza catalogs nothing can be plate solved.
            expected.extend(["SolvedRA", "SolvedDEC", "SolvedRotation"]);
        }
        assert_eq!(empty, expected);
    }

    #[test]
    fn json_wins_and_fits_fills_the_rest() {
        let catalog = real_catalog();
        let oiii = image_named(catalog, "OIII_2750_1200.00_2026-11-30_02-09-11");
        // From JSON.
        assert_eq!(
            oiii.meta.get(Field::ExposureStart),
            Some("2026-11-30 02:09:11")
        );
        assert_eq!(oiii.meta.get(Field::HFR), Some("3.48"));
        assert_eq!(oiii.meta.get(Field::DetectedStars), Some("3145"));
        // From the FITS header.
        assert_eq!(oiii.meta.get(Field::Telescope), Some("CDK14"));
        assert_eq!(oiii.meta.get(Field::Object), Some("NGC 2467"));
        assert_eq!(oiii.meta.get(Field::SiteLat), Some("-30 31 34"));
        assert_eq!(oiii.meta.get(Field::SiteLong), Some("-70 51 11"));
        assert_eq!(oiii.meta.get(Field::Mpsas), Some("20.73"));

        let sii = image_named(catalog, "Sii_100_600.00_2025-12-07_22-50-44");
        assert_eq!(
            sii.meta.get(Field::ExposureStart),
            Some("2025-12-07 22:50:44")
        );
        assert_eq!(sii.meta.get(Field::CameraTemp), Some("0.00"));
        assert_eq!(sii.meta.get(Field::SiteLong), Some("-99 23 31"));
        assert!(sii.meta.is_empty(Field::Mpsas));
    }

    #[test]
    fn same_stem_in_two_directories_stays_separate() {
        let tmp = TempDir::new("catalog-stems");
        for dir in ["a", "b"] {
            std::fs::create_dir_all(tmp.path().join(dir)).unwrap();
            std::fs::write(tmp.path().join(dir).join("img.fits"), b"").unwrap();
        }
        std::fs::write(
            tmp.path().join("a").join("ImageMetaData.json"),
            r#"[{"FilePath": "D:\\x\\img.fits", "FilterName": "Ha"},
                {"FilePath": "D:\\x\\other.fits", "FilterName": "Lum"}]"#,
        )
        .unwrap();

        let catalog = build(tmp.path(), Solver::Unavailable, |_| {});
        let a = &catalog.images[&ImageKey {
            dir: tmp.path().join("a"),
            stem: "img".into(),
        }];
        let b = &catalog.images[&ImageKey {
            dir: tmp.path().join("b"),
            stem: "img".into(),
        }];
        assert_eq!(a.meta.get(Field::FilterName), Some("Ha"));
        assert!(b.meta.is_empty(Field::FilterName));
        // The two empty files are not FITS files: one error each, run continues.
        assert_eq!(catalog.errors.len(), 2);
    }

    #[test]
    fn a_broken_json_file_does_not_stop_the_run() {
        let tmp = TempDir::new("catalog-badjson");
        std::fs::write(tmp.path().join("ImageMetaData.json"), "{ nope").unwrap();
        std::fs::write(tmp.path().join("x.xisf"), b"").unwrap();
        let catalog = build(tmp.path(), Solver::Unavailable, |_| {});
        assert_eq!(catalog.errors.len(), 1);
        assert_eq!(catalog.images.len(), 1);
        let image = catalog.images.values().next().unwrap();
        assert!(Field::ALL.iter().all(|field| image.meta.is_empty(*field)));
    }

    #[test]
    fn progress_is_reported_once_per_fits_file_in_order() {
        let tmp = TempDir::new("catalog-progress");
        for name in ["b.fits", "a.fits", "c.xisf", "notes.txt"] {
            std::fs::write(tmp.path().join(name), b"").unwrap();
        }
        let mut seen = Vec::new();
        let catalog = build(tmp.path(), Solver::Unavailable, |progress| {
            if let Progress::Started(path) = progress {
                seen.push(path.file_name().unwrap().to_string_lossy().into_owned());
            }
        });
        // The xisf file is found but its header is not read yet, so it is not
        // worked on; the empty fits files fail, one error each.
        assert_eq!(seen, ["a.fits", "b.fits"]);
        assert_eq!(catalog.images.len(), 3);
        assert_eq!(catalog.errors.len(), 2);
    }

    /// Every step report of a build, with the file it belongs to.
    fn reports(dir: &Path, solver: Solver) -> (Catalog, Vec<(String, StepReport)>) {
        let mut current = String::new();
        let mut reports = Vec::new();
        let catalog = build(dir, solver, |progress| match progress {
            Progress::Started(path) => {
                current = path.file_name().unwrap().to_string_lossy().into_owned();
            }
            Progress::StepStarted(_) => {}
            Progress::Step(report) => reports.push((current.clone(), report)),
            _ => {}
        });
        (catalog, reports)
    }

    #[test]
    fn a_failing_header_is_reported_and_the_later_steps_say_they_were_skipped() {
        let tmp = TempDir::new("catalog-steps-fail");
        std::fs::write(tmp.path().join("broken.fits"), b"not fits").unwrap();
        let (catalog, reports) = reports(tmp.path(), Solver::Ready);
        assert_eq!(catalog.errors.len(), 1);
        // All four steps are reported, so none is ever missing from the output.
        let steps: Vec<Step> = reports.iter().map(|(_, r)| r.step).collect();
        assert_eq!(
            steps,
            [Step::Header, Step::SunMoon, Step::Pixels, Step::PlateSolve]
        );
        let header = &reports[0].1;
        assert_eq!(header.skipped, None);
        assert_eq!(header.note.as_deref(), Some("failed, see the error"));
        assert_eq!(header.filled, 0);
        for (_, report) in &reports[1..] {
            assert_eq!(report.skipped, Some("an earlier step failed"), "{report:?}");
            assert_eq!(report.filled, 0);
        }
    }

    #[test]
    fn a_step_announces_itself_before_it_runs_and_a_skipped_step_does_not() {
        let tmp = TempDir::new("catalog-steps-started");
        std::fs::write(tmp.path().join("broken.fits"), b"not fits").unwrap();
        let mut events = Vec::new();
        build(tmp.path(), Solver::Unavailable, |progress| {
            events.push(match progress {
                Progress::Started(_) => "file".to_string(),
                Progress::StepStarted(step) => format!("start {}", step.number()),
                Progress::Step(report) => format!("done {}", report.step.number()),
                other => panic!("unexpected {other:?}"),
            });
        });
        // Step 5 starts, then finishes; steps 6 to 8 are only reported.
        assert_eq!(
            events,
            ["file", "start 5", "done 5", "done 6", "done 7", "done 8"]
        );
    }

    #[test]
    fn a_real_frame_reports_steps_5_to_8_with_times_and_what_each_filled() {
        let dir = crate::testutil::test_data()
            .join("speedy")
            .join("Abell 85")
            .join("2025-12-07");
        let mut first = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "fits"))
            .collect::<Vec<_>>();
        first.sort();
        let tmp = TempDir::new("catalog-steps-real");
        std::fs::copy(&first[0], tmp.path().join(first[0].file_name().unwrap())).unwrap();

        let installed = catalogs_installed();
        let solver = if installed {
            Solver::Ready
        } else {
            Solver::Unavailable
        };
        let (catalog, reports) = reports(tmp.path(), solver);
        assert!(catalog.errors.is_empty(), "{:?}", catalog.errors);
        let steps: Vec<Step> = reports.iter().map(|(_, r)| r.step).collect();
        assert_eq!(
            steps,
            [Step::Header, Step::SunMoon, Step::Pixels, Step::PlateSolve]
        );
        let by = |step: Step| &reports.iter().find(|(_, r)| r.step == step).unwrap().1;

        // Step 5 reads the header and fills many fields, including the angles,
        // so step 6 has nothing left to do.
        assert!(by(Step::Header).filled >= 15, "{:?}", by(Step::Header));
        assert!(by(Step::Header).elapsed > std::time::Duration::ZERO);
        assert_eq!(by(Step::SunMoon).skipped, Some("nothing to fill"));
        // No JSON for this frame, so all nine pixel fields are computed.
        assert_eq!(by(Step::Pixels).filled, 9);
        assert_eq!(by(Step::Pixels).skipped, None);
        assert!(by(Step::Pixels).elapsed > by(Step::Header).elapsed);
        let solve = by(Step::PlateSolve);
        if installed {
            assert_eq!(solve.filled, 3);
            assert!(
                solve.note.as_deref().unwrap().starts_with("hinted solve"),
                "{solve:?}"
            );
        } else {
            assert_eq!(solve.skipped, Some("the catalogs are not installed"));
        }
    }
}
