//! Small helpers shared by the fixture and its tests.
//!
//! Nothing here comes from a C++ file; they replace facilities of the C++
//! test environment that Rust's standard library does not have.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A fresh, empty directory for one test or fixture.
///
/// The C++ fixture uses `fc::temp_directory(graphene::utilities::temp_directory_path())`.
/// This prefers `$PARITY_VECTORS_TMP`, then the system temporary directory,
/// and falls back to `.build/parity-vectors-tmp` under the current directory
/// when the temporary directory is unusable (it can be full or read-only).
/// The caller removes it; [`DatabaseFixture`](crate::database_fixture::DatabaseFixture)
/// does so on drop.
pub fn scratch_dir(tag: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let bases: Vec<PathBuf> = std::env::var("PARITY_VECTORS_TMP")
        .map(PathBuf::from)
        .into_iter()
        .chain([std::env::temp_dir()])
        .chain([std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".build")
            .join("parity-vectors-tmp")])
        .collect();
    let mut last_error = None;
    // A nanosecond timestamp alone can repeat when many fixtures start in
    // parallel; a process-wide atomic sequence makes every name distinct.
    for _ in 0..1024 {
        let seq = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let name = format!("parity-vectors-{tag}-{}-{stamp}-{seq}", std::process::id());
        for base in &bases {
            let dir = base.join(&name);
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    // A directory can be created on a full file system; check
                    // that a file can be written too.
                    let probe = dir.join(".probe");
                    match std::fs::write(&probe, b"ok") {
                        Ok(()) => {
                            let _ = std::fs::remove_file(&probe);
                            return dir;
                        }
                        Err(error) => {
                            last_error = Some(error);
                            let _ = std::fs::remove_dir_all(&dir);
                        }
                    }
                }
                Err(error) => last_error = Some(error),
            }
        }
    }
    panic!("no writable scratch directory: {last_error:?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_dirs_are_unique_and_writable() {
        let first = scratch_dir("test");
        let second = scratch_dir("test");
        assert_ne!(first, second);
        std::fs::write(first.join("file"), b"x").unwrap();
        assert!(first.exists());
        std::fs::remove_dir_all(&first).unwrap();
        std::fs::remove_dir_all(&second).unwrap();
    }
}
