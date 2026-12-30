//! Port of `libraries/utilities/tempdir.cpp` and
//! `libraries/utilities/include/graphene/utilities/tempdir.hpp`.
//!
//! [`temp_directory_path`] returns `$GRAPHENE_TEMPDIR` when it is set and
//! `<system temp>/graphene-tmp` otherwise, exactly like the C++ function. The
//! system temp directory is Rattle's `env::temp_dir` (`$TMPDIR`, or `/tmp`);
//! Boost's `temp_directory_path` also consults `TMP`, `TEMP` and friends
//! before falling back to `/tmp`.
//!
//! The C++ callers pair that path with the `fc::temp_directory` RAII helper
//! from `libraries/fc/src/filesystem.cpp`, which is owned by the `platform-os`
//! crate. [`TempDir`] and [`create_unique_directory`] reproduce that lifecycle
//! here because this crate owns the temp-directory policy and `platform-os` is
//! not migrated yet. One difference is documented on
//! [`create_unique_directory`]: C++ uses `fc::unique_path()`, whose random
//! leaf names Rattle's standard library cannot generate.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The subdirectory that [`temp_directory_path`] appends to the system temp
/// directory when `GRAPHENE_TEMPDIR` is unset.
pub const GRAPHENE_TMP_NAME: &str = "graphene-tmp";

/// [`temp_directory_path`] with the environment lookup separated out.
///
/// `override_dir` is the value of `GRAPHENE_TEMPDIR` (`None` when unset) and
/// `fallback` is `fc::temp_directory_path()`, the system temp directory.
pub fn temp_directory_path_from(override_dir: Option<&Path>, fallback: &Path) -> PathBuf {
    match override_dir {
        Some(dir) => PathBuf::from(dir),
        None => fallback.join(GRAPHENE_TMP_NAME),
    }
}

/// `fc::path temp_directory_path()` from `tempdir.cpp`.
pub fn temp_directory_path() -> PathBuf {
    let fallback = env::temp_dir();
    match env::var_os("GRAPHENE_TEMPDIR") {
        Some(dir) => {
            let dir = PathBuf::from(dir);
            temp_directory_path_from(Some(&dir), &fallback)
        }
        None => temp_directory_path_from(None, &fallback),
    }
}

/// Create a fresh directory under `base` and return its path.
///
/// `fc::temp_directory` asks `fc::unique_path()` for a random leaf name. The
/// Rattle standard library has no random source, so this tries
/// `graphene-tmp-0`, `graphene-tmp-1`, ... until `create_dir` succeeds. The
/// lifecycle is the same: the parent is created if needed (the C++
/// `create_directories`), and each returned path is a new, empty directory.
pub fn create_unique_directory(base: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(base)?;
    let mut attempt: u64 = 0;
    loop {
        let candidate = base.join(format!("graphene-tmp-{attempt}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) => {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    attempt = attempt.wrapping_add(1);
                    continue;
                }
                return Err(error);
            }
        }
    }
}

/// An owned temporary directory, removed when it goes out of scope.
///
/// This is the Rust equivalent of `fc::temp_directory`: the C++ destructor
/// calls `remove()`, which deletes the tree recursively. Failures while
/// deleting are ignored in [`Drop`], as they are in C++'s destructor; call
/// [`remove`](Self::remove) to observe them.
#[derive(Debug)]
pub struct TempDir {
    path: Option<PathBuf>,
}

impl TempDir {
    /// `temp_directory(fc::temp_directory_path())`: a fresh directory under
    /// [`temp_directory_path`].
    pub fn new() -> io::Result<TempDir> {
        TempDir::new_in(&temp_directory_path())
    }

    /// A fresh directory under `base`.
    pub fn new_in(base: &Path) -> io::Result<TempDir> {
        Ok(TempDir {
            path: Some(create_unique_directory(base)?),
        })
    }

    /// The directory's path.
    ///
    /// Panics after [`keep`](Self::keep), like the C++ `path()` after
    /// `release()`.
    pub fn path(&self) -> &Path {
        match &self.path {
            Some(path) => path,
            None => panic!("temporary directory has been released"),
        }
    }

    /// Give up ownership without deleting the directory (the C++
    /// `release()`).
    pub fn keep(mut self) -> PathBuf {
        match self.path.take() {
            Some(path) => path,
            None => panic!("temporary directory has been released"),
        }
    }

    /// Delete the directory now instead of at the end of the scope.
    pub fn remove(mut self) -> io::Result<()> {
        match self.path.take() {
            Some(path) => fs::remove_dir_all(path),
            None => Ok(()),
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_wins_over_the_fallback() {
        assert_eq!(
            temp_directory_path_from(Some(Path::new("/var/tmp/custom")), Path::new("/tmp")),
            PathBuf::from("/var/tmp/custom")
        );
    }

    #[test]
    fn fallback_appends_graphene_tmp() {
        assert_eq!(
            temp_directory_path_from(None, Path::new("/tmp")),
            PathBuf::from("/tmp/graphene-tmp")
        );
    }

    #[test]
    fn lifecycle_creates_and_removes() {
        let dir = TempDir::new_in(&env::temp_dir()).unwrap();
        let path = dir.path().to_path_buf();
        assert!(path.is_dir());

        fs::write(path.join("payload.txt"), b"hello").unwrap();
        assert!(path.join("payload.txt").is_file());

        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn unique_directories_do_not_collide() {
        let base = env::temp_dir().join("graphene-tmp-test-collide");
        let first = create_unique_directory(&base).unwrap();
        let second = create_unique_directory(&base).unwrap();
        assert_ne!(first, second);
        assert!(first.is_dir());
        assert!(second.is_dir());

        fs::remove_dir_all(&first).unwrap();
        fs::remove_dir_all(&second).unwrap();
        let _ = fs::remove_dir(&base);
    }

    #[test]
    fn keep_leaves_the_directory_behind() {
        let base = env::temp_dir().join("graphene-tmp-test-keep");
        let dir = TempDir::new_in(&base).unwrap();
        let path = dir.keep();
        assert!(path.is_dir());

        fs::remove_dir_all(&path).unwrap();
        let _ = fs::remove_dir(&base);
    }

    #[test]
    fn remove_reports_the_deletion() {
        let base = env::temp_dir().join("graphene-tmp-test-remove");
        let dir = TempDir::new_in(&base).unwrap();
        let path = dir.path().to_path_buf();
        dir.remove().unwrap();
        assert!(!path.exists());
        let _ = fs::remove_dir(&base);
    }
}
