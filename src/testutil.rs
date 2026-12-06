//! Test helpers. Everything a test writes goes under `std::env::temp_dir()`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::catalog::{self, Catalog};
use crate::solve::Solver;

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// A unique directory under the system temp dir, removed on drop even when the
/// test fails.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> TempDir {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "createimagecache-{label}-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        TempDir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The read-only real data in the repository's `test/` directory.
pub fn test_data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("test")
}

/// Whether a Seiza star catalog is installed on this machine, so that tests
/// that plate solve real frames can run. Without one they skip themselves.
pub fn catalogs_installed() -> bool {
    seiza::data_paths::star_data(None).is_ok()
}

/// The catalog of `test/`, built once and shared by the tests that need it:
/// building it measures the `speedy` frames from pixels, which takes seconds.
/// Plate solving is only tried when the Seiza catalogs are installed; without
/// them the solved fields stay empty and nothing is reported as an error.
pub fn real_catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let solver = if catalogs_installed() {
            Solver::Ready
        } else {
            Solver::Unavailable
        };
        catalog::build(&test_data(), solver, |_| {})
    })
}
