//! Step 2: find image files.

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Fits,
    Xisf,
}

impl ImageKind {
    /// Decides by extension, ignoring case.
    pub fn of(path: &Path) -> Option<ImageKind> {
        let ext = path.extension()?;
        if ext.eq_ignore_ascii_case("fits") {
            Some(ImageKind::Fits)
        } else if ext.eq_ignore_ascii_case("xisf") {
            Some(ImageKind::Xisf)
        } else {
            None
        }
    }
}

#[derive(Debug)]
pub struct Found {
    pub path: PathBuf,
    pub kind: ImageKind,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub images: Vec<Found>,
    pub errors: Vec<anyhow::Error>,
}

/// Walks `base` and lists every `.fits` and `.xisf` file.
///
/// Symbolic links are not followed and are not listed, so a link cannot pull
/// in files from outside the tree or loop.
pub fn find_images(base: &Path) -> Scan {
    let mut scan = Scan::default();
    for entry in WalkDir::new(base).follow_links(false).sort_by_file_name() {
        match entry {
            Ok(entry) if entry.file_type().is_file() => {
                if let Some(kind) = ImageKind::of(entry.path()) {
                    scan.images.push(Found {
                        path: entry.into_path(),
                        kind,
                    });
                }
            }
            Ok(_) => {}
            Err(err) => scan
                .errors
                .push(anyhow::Error::new(err).context("walking directory tree")),
        }
    }
    scan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{test_data, TempDir};
    use std::collections::BTreeSet;

    #[test]
    fn finds_all_test_images_in_two_directories() {
        let scan = find_images(&test_data());
        assert!(scan.errors.is_empty());
        assert_eq!(scan.images.len(), 13);
        assert!(scan.images.iter().all(|i| i.kind == ImageKind::Fits));
        let dirs: BTreeSet<_> = scan.images.iter().filter_map(|i| i.path.parent()).collect();
        assert_eq!(dirs.len(), 2);
    }

    #[test]
    fn extensions_are_matched_ignoring_case() {
        let tmp = TempDir::new("scan-case");
        for name in ["a.FITS", "b.Xisf", "c.jpg", "d.fits.txt"] {
            std::fs::write(tmp.path().join(name), b"").unwrap();
        }
        let scan = find_images(tmp.path());
        let mut names: Vec<_> = scan
            .images
            .iter()
            .map(|i| i.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["a.FITS", "b.Xisf"]);
        assert_eq!(scan.images[1].kind, ImageKind::Xisf);
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_not_followed() {
        let outside = TempDir::new("scan-outside");
        std::fs::write(outside.path().join("hidden.fits"), b"").unwrap();
        let tree = TempDir::new("scan-tree");
        std::fs::write(tree.path().join("real.fits"), b"").unwrap();
        std::os::unix::fs::symlink(outside.path(), tree.path().join("linkdir")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("hidden.fits"),
            tree.path().join("link.fits"),
        )
        .unwrap();

        let scan = find_images(tree.path());
        assert_eq!(scan.images.len(), 1);
        assert!(scan.images[0].path.ends_with("real.fits"));
    }
}
