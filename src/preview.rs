//! Step 10: write the jpg previews.
//!
//! One frame is read once and binned; every requested stretch is applied to the
//! same binned samples. An existing jpg is never replaced; when its metadata
//! lacks keys, only the metadata comment is rewritten. A run can be repeated
//! safely and only does what is missing.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use seiza_fits::FitsImage;
use seiza_image_io::{save_jpeg, JpegOptions};

use crate::fields::{Field, Meta};
use crate::jpegmeta::{insert_comment, read_comments, replace_comment};
use crate::jsonmeta::apply_entry;
use crate::scope::PlannedImage;
use crate::stretch::{
    bin_to_preview, reduction_factor, render, Preview, StretchMethod, StretchSelection,
};

/// JPEG quality of the previews, from 1 to 100.
const JPEG_QUALITY: u8 = 50;
const JPEG_EXTENSION: &str = "jpg";

/// What a preview run did.
#[derive(Debug, Default)]
pub struct Outcome {
    pub written: usize,
    /// Existing previews whose metadata was completed.
    pub updated: usize,
    /// Existing previews whose metadata has every key already.
    pub up_to_date: usize,
    /// What a dry run would create.
    pub would_write: Vec<PathBuf>,
    /// What a dry run would complete the metadata of.
    pub would_update: Vec<PathBuf>,
    pub errors: Vec<anyhow::Error>,
}

/// Progress of the preview run, so a slow frame (reading and stretching 60
/// megapixels takes seconds) is visible while it is being worked on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event<'a> {
    /// Real work on this frame begins. Frames whose previews all exist, and
    /// dry runs, produce no events.
    Started(&'a Path),
    /// A jpg was written, or got complete metadata. Sent once per file, after
    /// `Started` and before `Finished`.
    Saved(&'a Path),
    /// The work started by the matching `Started` is over, successful or not.
    Finished {
        elapsed: Duration,
        written: usize,
        /// Existing previews that got complete metadata.
        updated: usize,
        failed: usize,
    },
}

/// `<targetdir>/<alias>/<Object>/<stem>.jpg`, or `<stem>.<method>.jpg` when
/// several methods are compared, so the files of one frame sort together.
pub fn output_path(
    targetdir: &Path,
    image: &PlannedImage,
    selection: StretchSelection,
    method: StretchMethod,
) -> PathBuf {
    let name = match selection {
        StretchSelection::One(_) => format!("{}.{JPEG_EXTENSION}", image.stem),
        StretchSelection::All => format!("{}.{}.{JPEG_EXTENSION}", image.stem, method.name()),
    };
    targetdir.join(&image.directory).join(name)
}

/// Reads the pixels of `path` and reduces them to preview size: half the width
/// and height up to 30 megapixels, a quarter above.
fn load_preview(path: &Path) -> Result<Preview> {
    let image = FitsImage::open(path)
        .with_context(|| format!("reading pixel data of {}", path.display()))?;
    let samples = image.to_u16();
    let factor = reduction_factor(image.width, image.height);
    bin_to_preview(&samples, image.width, image.height, factor)
        .with_context(|| format!("reducing {} to preview size", path.display()))
}

/// A hidden file next to `path`, for a step of the write that is not final.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    path.with_file_name(format!(".{name}.{suffix}"))
}

/// Writes 8-bit gray as a jpg with `metadata` in its comment segment.
///
/// `save_jpeg` cannot write a comment, so it encodes to a temporary file, the
/// comment is added to those bytes, and the result is renamed to `path`. The
/// final name therefore never holds a jpg without its metadata, even when the
/// run is interrupted.
fn save_gray(
    path: &Path,
    pixels: &[u8],
    width: usize,
    height: usize,
    metadata: &str,
) -> Result<()> {
    let rgb: Vec<f32> = pixels
        .iter()
        .flat_map(|&value| {
            let level = f32::from(value) / 255.0;
            [level, level, level]
        })
        .collect();
    let options = JpegOptions {
        quality: JPEG_QUALITY,
        ..JpegOptions::default()
    };
    let encoded = sibling(path, "encoded");
    let tagged = sibling(path, "tagged");
    let result = (|| -> Result<()> {
        save_jpeg(&encoded, width, height, &rgb, &options).context("encoding the jpg")?;
        let bytes = std::fs::read(&encoded).context("reading the encoded jpg")?;
        let bytes = insert_comment(&bytes, metadata).context("embedding the metadata")?;
        std::fs::write(&tagged, bytes).context("writing the jpg")?;
        std::fs::rename(&tagged, path).context("moving the jpg into place")
    })();
    // Whatever happened, the two helper files are not wanted any more.
    let _ = std::fs::remove_file(&encoded);
    let _ = std::fs::remove_file(&tagged);
    result.with_context(|| format!("writing {}", path.display()))
}

/// Replaces the metadata comment of the existing jpg `path` with `metadata`.
///
/// Only the comment changes: the image data is copied byte for byte, so the
/// preview stays as it was and nothing is encoded again. The new file is
/// written next to the old one and renamed over it, so an interrupted run
/// leaves either the old jpg or the new one.
fn retag(path: &Path, metadata: &str) -> Result<()> {
    let temporary = sibling(path, "tagged");
    let result = (|| -> Result<()> {
        let bytes = std::fs::read(path).context("reading the jpg")?;
        let tagged = replace_comment(&bytes, metadata).context("replacing the metadata")?;
        std::fs::write(&temporary, tagged).context("writing the jpg")?;
        std::fs::rename(&temporary, path).context("moving the jpg into place")
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.with_context(|| format!("updating the metadata of {}", path.display()))
}

/// The metadata JSON of an existing jpg, or `None` when the file cannot be
/// read, is not a jpg, or has no comment holding a JSON object.
fn read_tag(path: &Path) -> Option<serde_json::Value> {
    let bytes = std::fs::read(path).ok()?;
    read_comments(&bytes)
        .ok()?
        .iter()
        .filter_map(|comment| serde_json::from_str::<serde_json::Value>(comment).ok())
        .find(serde_json::Value::is_object)
}

/// True when `tag` has every key of the metadata structure. A key with a null
/// value counts: it records that the value was looked for and not found.
fn is_complete(tag: &serde_json::Value) -> bool {
    Field::ALL
        .iter()
        .all(|field| tag.get(field.name()).is_some())
}

/// What the previews of one frame still need.
#[derive(Debug, Default)]
pub struct Work {
    /// Previews that do not exist yet.
    pub missing: Vec<(StretchMethod, PathBuf)>,
    /// Existing previews whose metadata lacks keys of the structure.
    pub outdated: Vec<PathBuf>,
    /// Existing previews whose metadata has every key.
    pub current: usize,
    /// The metadata found in the existing previews.
    tags: Vec<serde_json::Value>,
}

impl Work {
    /// True when every preview exists and has complete metadata.
    pub fn is_done(&self) -> bool {
        self.missing.is_empty() && self.outdated.is_empty()
    }

    /// Fills the empty fields of `meta` with what the existing previews know,
    /// so that only the values still missing have to be found again.
    pub fn fill(&self, meta: &mut Meta) {
        for tag in &self.tags {
            let mut known = Meta::default();
            apply_entry(tag, &mut known);
            for field in Field::ALL {
                if let Some(value) = known.get(*field).filter(|_| meta.is_empty(*field)) {
                    meta.set(*field, value.to_string());
                }
            }
        }
    }
}

/// Looks at the previews of `image` that already exist, to see what is left to
/// do. Reads only the jpgs, not the frame.
pub fn inspect(targetdir: &Path, image: &PlannedImage, selection: StretchSelection) -> Work {
    let mut work = Work::default();
    for method in selection.methods() {
        let path = output_path(targetdir, image, selection, method);
        if path.symlink_metadata().is_err() {
            work.missing.push((method, path));
            continue;
        }
        match read_tag(&path) {
            Some(tag) if is_complete(&tag) => {
                work.current += 1;
                work.tags.push(tag);
            }
            Some(tag) => {
                work.outdated.push(path);
                work.tags.push(tag);
            }
            None => work.outdated.push(path),
        }
    }
    work
}

/// Does the `work` of one frame, with the metadata in `image.meta`: writes the
/// missing previews, each with its metadata embedded as soon as it is encoded,
/// and brings the metadata of the outdated ones up to date.
///
/// With `dry_run` nothing is read or written; the files that would be created or
/// changed are listed in the outcome. `observe` is told when work on the frame
/// starts and ends; it hears nothing when there is no work or on a dry run.
pub fn apply(
    targetdir: &Path,
    image: &PlannedImage,
    work: Work,
    dry_run: bool,
    outcome: &mut Outcome,
    observe: &mut dyn FnMut(Event),
) {
    outcome.up_to_date += work.current;
    if work.is_done() {
        return;
    }
    if dry_run {
        outcome
            .would_write
            .extend(work.missing.into_iter().map(|(_, path)| path));
        outcome.would_update.extend(work.outdated);
        return;
    }
    observe(Event::Started(&image.path));
    let began = Instant::now();
    let (written, updated, failed) = (outcome.written, outcome.updated, outcome.errors.len());
    let metadata = image.meta.to_json();
    for path in &work.outdated {
        match retag(path, &metadata) {
            Ok(()) => {
                outcome.updated += 1;
                observe(Event::Saved(path));
            }
            Err(err) => outcome.errors.push(err),
        }
    }
    if !work.missing.is_empty() {
        if let Err(err) = write_missing(targetdir, image, work.missing, &metadata, outcome, observe)
        {
            outcome.errors.push(err);
        }
    }
    // Always closes `Started`, also when the frame could not be read.
    observe(Event::Finished {
        elapsed: began.elapsed(),
        written: outcome.written - written,
        updated: outcome.updated - updated,
        failed: outcome.errors.len() - failed,
    });
}

/// Reads the frame once and writes each of the `missing` previews.
fn write_missing(
    targetdir: &Path,
    image: &PlannedImage,
    missing: Vec<(StretchMethod, PathBuf)>,
    metadata: &str,
    outcome: &mut Outcome,
    observe: &mut dyn FnMut(Event),
) -> Result<()> {
    let preview = load_preview(&image.path)?;
    let folder = targetdir.join(&image.directory);
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("creating directory {}", folder.display()))?;
    for (method, path) in missing {
        // One failing stretch must not hide the others.
        let result = render(method, &preview)
            .with_context(|| format!("stretching {}", image.path.display()))
            .and_then(|pixels| save_gray(&path, &pixels, preview.width, preview.height, metadata));
        match result {
            Ok(()) => {
                outcome.written += 1;
                observe(Event::Saved(&path));
            }
            Err(err) => outcome.errors.push(err),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fields::Field;
    use crate::jpegmeta::read_comments;
    use crate::testutil::{test_data, TempDir};

    fn planned(path: PathBuf, stem: &str) -> PlannedImage {
        PlannedImage {
            path,
            stem: stem.to_string(),
            directory: Path::new("speedy").join("Abell 85"),
            meta: Meta::default(),
        }
    }

    fn speedy_frame() -> PlannedImage {
        let dir = test_data()
            .join("speedy")
            .join("Abell 85")
            .join("2025-12-07");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "fits"))
            .collect();
        files.sort();
        let path = files.remove(0);
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        planned(path, &stem)
    }

    /// Inspect and apply, as the pipeline does, returning the events as text.
    fn run_one(
        target: &Path,
        image: &PlannedImage,
        selection: StretchSelection,
        dry_run: bool,
        outcome: &mut Outcome,
    ) -> Vec<String> {
        let mut names = Vec::new();
        let work = inspect(target, image, selection);
        apply(target, image, work, dry_run, outcome, &mut |event| {
            names.push(match event {
                Event::Started(path) => format!("started {}", path.display()),
                Event::Saved(path) => format!("saved {}", path.display()),
                Event::Finished {
                    written,
                    updated,
                    failed,
                    ..
                } => format!("finished {written} {updated} {failed}"),
            });
        });
        names
    }

    const AUTO_MTF: StretchSelection = StretchSelection::One(StretchMethod::AutoMtf);

    #[test]
    fn paths_follow_alias_object_stem_and_name_the_method_only_when_comparing() {
        let image = planned(PathBuf::from("x.fits"), "x_1");
        let one = output_path(
            Path::new("out"),
            &image,
            StretchSelection::One(StretchMethod::Ghs),
            StretchMethod::Ghs,
        );
        assert_eq!(
            one,
            Path::new("out")
                .join("speedy")
                .join("Abell 85")
                .join("x_1.jpg")
        );
        let all = output_path(
            Path::new("out"),
            &image,
            StretchSelection::All,
            StretchMethod::AutoMtf,
        );
        assert_eq!(
            all,
            Path::new("out")
                .join("speedy")
                .join("Abell 85")
                .join("x_1.auto-mtf.jpg")
        );
    }

    #[test]
    fn a_dry_run_lists_the_files_and_writes_nothing() {
        let target = TempDir::new("preview-dry");
        let image = planned(PathBuf::from("/nonexistent/x.fits"), "x");
        let mut outcome = Outcome::default();
        let events = run_one(
            target.path(),
            &image,
            StretchSelection::All,
            true,
            &mut outcome,
        );
        assert!(events.is_empty(), "{events:?}");
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.would_write.len(), StretchMethod::ALL.len());
        assert_eq!(outcome.written, 0);
        assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_unreadable_frame_is_an_error_naming_the_file_and_still_closes_its_event() {
        let target = TempDir::new("preview-bad");
        let image = planned(PathBuf::from("/nonexistent/missing.fits"), "missing");
        let mut outcome = Outcome::default();
        let events = run_one(target.path(), &image, AUTO_MTF, false, &mut outcome);
        assert_eq!(
            events,
            [
                "started /nonexistent/missing.fits".to_string(),
                "finished 0 0 1".to_string()
            ]
        );
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.errors.len(), 1);
        assert!(format!("{:#}", outcome.errors[0]).contains("missing.fits"));
        assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_real_frame_is_written_with_its_tag_and_then_counts_as_up_to_date() {
        let target = TempDir::new("preview-real");
        let mut image = speedy_frame();
        image.meta.set(Field::Object, "Abell 85".to_string());
        image
            .meta
            .set(Field::Telescope, "Lacerta FN1506c".to_string());
        image.meta.set(Field::SiteLat, "31 32 52".to_string());
        image.meta.set(Field::Duration, "600.00".to_string());

        let mut first = Outcome::default();
        let events = run_one(target.path(), &image, AUTO_MTF, false, &mut first);
        let path = output_path(target.path(), &image, AUTO_MTF, StretchMethod::AutoMtf);
        assert!(first.errors.is_empty(), "{:?}", first.errors);
        assert_eq!((first.written, first.updated, first.up_to_date), (1, 0, 0));
        assert_eq!(
            events,
            [
                format!("started {}", image.path.display()),
                format!("saved {}", path.display()),
                "finished 1 0 0".to_string()
            ]
        );
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "a JPEG starts with FF D8");
        // 6224 by 4168 is 25.9 megapixels, up to the limit: half size.
        let read = seiza_image_io::open(&path).unwrap();
        assert_eq!((read.width, read.height), (3_112, 2_084));
        let mean = read.to_gray().iter().sum::<f32>() / (read.width * read.height) as f32;
        assert!((0.05..0.6).contains(&mean), "mean {mean}");

        // The structure is embedded as JSON in the comment, and nothing else is
        // left in the directory.
        let comments = read_comments(&bytes).unwrap();
        assert_eq!(comments, [image.meta.to_json()]);
        let json: serde_json::Value = serde_json::from_str(&comments[0]).unwrap();
        assert_eq!(json["Telescope"], "Lacerta FN1506c");
        assert_eq!(json["SiteLat"], "31 32 52");
        assert_eq!(json["Duration"].as_f64(), Some(600.0));
        assert!(json["Mpsas"].is_null());
        let folder = path.parent().unwrap();
        let names: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names.len(), 1, "no helper files remain: {names:?}");

        // Every key is there, even the empty ones, so the jpg is up to date and a
        // second run does no work and does not touch the file.
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        let mut second = Outcome::default();
        let events = run_one(target.path(), &image, AUTO_MTF, false, &mut second);
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(
            (second.written, second.updated, second.up_to_date),
            (0, 0, 1)
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn a_jpg_that_lacks_keys_is_retagged_with_its_old_values_kept() {
        let target = TempDir::new("preview-retag");
        let mut image = speedy_frame();
        image.meta.set(Field::Object, "Abell 85".to_string());
        let path = output_path(target.path(), &image, AUTO_MTF, StretchMethod::AutoMtf);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut original = Outcome::default();
        run_one(target.path(), &image, AUTO_MTF, false, &mut original);
        assert_eq!(original.written, 1);
        let encoded = std::fs::read(&path).unwrap();

        // An older version knew three fields only.
        let old_tag = r#"{"Object":"Abell 85","Duration":600.0,"HFR":3.4899,"SiteLat":"31 32 52"}"#;
        std::fs::write(&path, replace_comment(&encoded, old_tag).unwrap()).unwrap();

        let work = inspect(target.path(), &image, AUTO_MTF);
        assert!(work.missing.is_empty());
        assert_eq!(work.outdated, std::slice::from_ref(&path));
        assert_eq!(work.current, 0);

        // Its content comes back into the structure; new values are not
        // overwritten by it.
        let mut fresh = planned(image.path.clone(), &image.stem);
        fresh
            .meta
            .set(Field::Telescope, "Lacerta FN1506c".to_string());
        fresh.meta.set(Field::HFR, "2.00".to_string());
        work.fill(&mut fresh.meta);
        assert_eq!(fresh.meta.get(Field::Object), Some("Abell 85"));
        assert_eq!(fresh.meta.get(Field::Duration), Some("600.00"));
        assert_eq!(fresh.meta.get(Field::SiteLat), Some("31 32 52"));
        assert_eq!(fresh.meta.get(Field::HFR), Some("2.00"));

        let mut outcome = Outcome::default();
        let mut events = Vec::new();
        apply(target.path(), &fresh, work, false, &mut outcome, &mut |e| {
            events.push(
                format!("{e:?}")
                    .split(['(', ' '])
                    .next()
                    .unwrap()
                    .to_string(),
            );
        });
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!((outcome.written, outcome.updated), (0, 1));
        assert_eq!(events, ["Started", "Saved", "Finished"]);

        // Same picture, complete tag, and no helper files.
        let retagged = std::fs::read(&path).unwrap();
        let tag: serde_json::Value =
            serde_json::from_str(&read_comments(&retagged).unwrap()[0]).unwrap();
        assert!(is_complete(&tag));
        assert_eq!(tag["Duration"].as_f64(), Some(600.0));
        assert_eq!(
            &retagged[retagged.len() - 1000..],
            &encoded[encoded.len() - 1000..]
        );
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        assert!(inspect(target.path(), &fresh, AUTO_MTF).is_done());
    }

    #[test]
    fn a_dry_run_lists_outdated_jpgs_as_updates() {
        let target = TempDir::new("preview-dry-retag");
        let image = planned(PathBuf::from("/nonexistent/x.fits"), "x");
        let path = output_path(target.path(), &image, AUTO_MTF, StretchMethod::AutoMtf);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not even a jpg").unwrap();
        let mut outcome = Outcome::default();
        let events = run_one(target.path(), &image, AUTO_MTF, true, &mut outcome);
        assert!(events.is_empty());
        assert_eq!(outcome.would_update, std::slice::from_ref(&path));
        assert_eq!(std::fs::read(&path).unwrap(), b"not even a jpg");
    }

    #[test]
    fn a_file_that_is_not_a_jpg_is_reported_and_left_alone() {
        let target = TempDir::new("preview-garbage");
        let image = speedy_frame();
        let path = output_path(target.path(), &image, AUTO_MTF, StretchMethod::AutoMtf);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"keep me").unwrap();
        let mut outcome = Outcome::default();
        run_one(target.path(), &image, AUTO_MTF, false, &mut outcome);
        assert_eq!((outcome.written, outcome.updated), (0, 0));
        assert_eq!(outcome.errors.len(), 1);
        assert!(format!("{:#}", outcome.errors[0]).contains(".jpg"));
        assert_eq!(std::fs::read(&path).unwrap(), b"keep me");
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn only_the_missing_stretches_are_created() {
        let target = TempDir::new("preview-missing");
        let image = speedy_frame();
        let existing = output_path(
            target.path(),
            &image,
            StretchSelection::All,
            StretchMethod::Identity,
        );
        // A complete tag, so this one is up to date.
        let complete = Meta::default().to_json();
        std::fs::create_dir_all(existing.parent().unwrap()).unwrap();
        let jpeg = [0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02, 0xFF, 0xD9];
        std::fs::write(&existing, replace_comment(&jpeg, &complete).unwrap()).unwrap();
        let before = std::fs::read(&existing).unwrap();

        let mut outcome = Outcome::default();
        run_one(
            target.path(),
            &image,
            StretchSelection::All,
            false,
            &mut outcome,
        );
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert_eq!(outcome.written, StretchMethod::ALL.len() - 1);
        assert_eq!(outcome.up_to_date, 1);
        assert_eq!(std::fs::read(&existing).unwrap(), before);
    }

    #[test]
    fn a_tag_is_complete_when_it_has_every_key_even_with_null_values() {
        let full: serde_json::Value = serde_json::from_str(&Meta::default().to_json()).unwrap();
        assert!(is_complete(&full));
        let mut partial = full.clone();
        partial.as_object_mut().unwrap().remove("Mpsas");
        assert!(!is_complete(&partial));
        assert!(!is_complete(&serde_json::json!({})));
    }

    #[test]
    fn values_survive_the_trip_through_a_tag() {
        let mut meta = Meta::default();
        for (field, value) in [
            (Field::Duration, "600.00"),
            (Field::HFR, "3.48"),
            (Field::ADUMin, "381"),
            (Field::SiteLat, "-30 31 35"),
            (Field::ExposureStart, "2026-12-01 02:43:09"),
            (Field::Object, "NGC 2467"),
            (Field::CameraTemp, "-19.96"),
        ] {
            meta.set(field, value.to_string());
        }
        let tag: serde_json::Value = serde_json::from_str(&meta.to_json()).unwrap();
        let work = Work {
            tags: vec![tag],
            ..Work::default()
        };
        let mut back = Meta::default();
        work.fill(&mut back);
        assert_eq!(back, meta);
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn a_failed_write_leaves_no_jpg_and_no_helper_files() {
        let dir = TempDir::new("preview-fail");
        let path = dir.path().join("x.jpg");
        // Metadata too large for a JPEG comment: the encode succeeds, the tag fails.
        let too_big = "x".repeat(crate::jpegmeta::MAX_COMMENT_BYTES + 1);
        let err = save_gray(&path, &[0, 128, 255, 64], 2, 2, &too_big).unwrap_err();
        assert!(
            format!("{err:#}").contains("embedding the metadata"),
            "{err:#}"
        );
        assert!(format!("{err:#}").contains("x.jpg"), "{err:#}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
