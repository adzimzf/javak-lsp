//! Removal of temporary directories a `static` holds.

use std::path::{Path, PathBuf};

/// Removes `path` when the test process ends. A `static` is never dropped,
/// so a `TempDir` kept in one would stay on the disk after every run.
/// `KEEP_TMP=1` keeps the directory for debugging.
fn remove_at_exit(path: &Path) {
    static PATHS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    unsafe extern "C" {
        fn atexit(callback: extern "C" fn()) -> i32;
    }
    extern "C" fn clean() {
        if std::env::var_os("KEEP_TMP").is_some_and(|value| value == "1") {
            return;
        }
        let paths = PATHS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for path in paths.iter() {
            let _ = std::fs::remove_dir_all(path);
        }
    }
    let mut paths = PATHS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if paths.is_empty() {
        // SAFETY: `clean` is a plain `extern "C"` function that lives for the
        // whole process.
        unsafe { atexit(clean) };
    }
    paths.push(path.to_owned());
}

/// `directory`, also removed when the test process ends.
pub(super) fn removed_at_exit(directory: tempfile::TempDir) -> tempfile::TempDir {
    remove_at_exit(directory.path());
    directory
}
