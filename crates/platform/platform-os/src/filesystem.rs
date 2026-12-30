//! Port of `libraries/fc/src/filesystem.cpp` and
//! `libraries/fc/include/fc/filesystem.hpp`.
//!
//! `fc::path` wraps `boost::filesystem::path`, so this module keeps
//! `std::path::{Path, PathBuf}` as the path type instead of adding another
//! wrapper. The class's members map like this:
//!
//! | `fc::path` | Rust |
//! |---|---|
//! | `path()`, `path(const std::string&)`, `path(const char*)` | [`PathBuf::new`], [`PathBuf::from`] |
//! | `operator/=`, `operator/` | [`PathBuf::push`], [`Path::join`] |
//! | `operator==`, `operator!=`, `operator<` | `PartialEq`, `Ord` |
//! | `replace_extension` | [`PathBuf::set_extension`] (Boost adds a leading dot) |
//! | `stem`, `extension`, `filename`, `parent_path` | [`Path::file_stem`], [`Path::extension`], [`Path::file_name`], [`Path::parent`] |
//! | `string`, `generic_string` | [`Path::to_string_lossy`] |
//! | `preferred_string` | [`PathExt::preferred_string`] |
//! | `to_native_ansi_path` | [`PathExt::to_native_ansi_path`] |
//! | `windows_string` | [`PathExt::windows_string`] |
//! | `is_relative`, `is_absolute` | [`Path::is_relative`], [`Path::is_absolute`] |
//! | `separator_char` | [`SEPARATOR_CHAR`] |
//!
//! Two of those differ in detail. Boost's `extension()` keeps the leading dot
//! (`.gz`), and Rust's drops it (`gz`). The C++ `string()` returns the raw
//! bytes, which on Linux need not be UTF-8; `to_string_lossy` is the
//! infallible text form, and `std::os::unix::ffi::OsStrExt::as_bytes` gives
//! the exact bytes.
//!
//! The namespace functions map onto `std::fs`, `std::env` and `std::path`.
//! The C++ throws `fc::exception`; these return [`io::Result`], except where
//! the C++ result is a plain `bool`.
//!
//! Not ported, and why:
//!
//! - The wide-string members: `path(const std::wstring&)`, `wstring`,
//!   `generic_wstring` and `preferred_wstring`. Linux paths are byte strings,
//!   Rust's `OsStr` is not UTF-16, and `std::os::unix::ffi::OsStrExt` gives the
//!   bytes directly.
//! - `to_variant` and `from_variant`: `fc::variant` belongs to `fc-base`,
//!   and this crate depends only on `std`.
//! - The Windows and macOS branches (`GetShortPathNameW`, `SHGetFolderPathW`,
//!   `Library/Application Support`). The target is x86_64 Linux.
//! - The function-local caches of `home_path`, `app_path` and `current_path`.
//!   The C++ computes each once; these ask the OS each time, which is the
//!   same value unless the process changes its directory or environment.
//! - The Windows drive-letter notion in `make_relative`: Linux `Component`s
//!   have no `Prefix`.
//!
//! Rattle's `std::path` is narrower than Rust's today: it has `components`,
//! `push`, `pop`, `set_extension` and `is_absolute`, but not `file_name`,
//! `parent`, `extension`, `file_stem`, `join` or `to_string_lossy`. This
//! module uses the Rust spellings, so those members have to land before the
//! Rattle build of this crate succeeds.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// `fc::path::separator_char`, which Boost computes from
/// `path("/").make_preferred()`.
pub const SEPARATOR_CHAR: char = std::path::MAIN_SEPARATOR;

/// The `fc::path` members that `std::path` does not have.
pub trait PathExt {
    /// `fc::path::preferred_string`: on POSIX, `make_preferred()` changes
    /// nothing, so this is `generic_string()`.
    fn preferred_string(&self) -> String;

    /// `fc::path::to_native_ansi_path`: on non-Windows the C++ converts the
    /// wide string back to UTF-8, so this is `generic_string()` too.
    fn to_native_ansi_path(&self) -> String;

    /// `fc::path::windows_string`: `generic_string()` with `/` replaced by
    /// `\`.
    fn windows_string(&self) -> String;
}

impl PathExt for &Path {
    fn preferred_string(&self) -> String {
        self.to_string_lossy().into_owned()
    }

    fn to_native_ansi_path(&self) -> String {
        self.to_string_lossy().into_owned()
    }

    fn windows_string(&self) -> String {
        self.to_string_lossy().replace('/', "\\")
    }
}

/// `fc::directory_iterator`: one directory's entries, in the OS's order.
///
/// The C++ default constructor is the end marker; [`end`](Self::end) is the
/// same, and an exhausted iterator compares equal to it.
pub struct DirectoryIterator {
    inner: Option<fs::ReadDir>,
}

impl DirectoryIterator {
    /// `directory_iterator(const fc::path&)`.
    pub fn new(path: &Path) -> io::Result<DirectoryIterator> {
        Ok(DirectoryIterator { inner: Some(fs::read_dir(path)?) })
    }

    /// The C++ default-constructed iterator, which is the end marker.
    pub fn end() -> DirectoryIterator {
        DirectoryIterator { inner: None }
    }
}

impl Iterator for DirectoryIterator {
    type Item = io::Result<PathBuf>;

    fn next(&mut self) -> Option<Self::Item> {
        let inner = self.inner.as_mut()?;
        match inner.next() {
            Some(Ok(entry)) => Some(Ok(entry.path())),
            Some(Err(error)) => Some(Err(error)),
            None => {
                self.inner = None;
                None
            }
        }
    }
}

impl PartialEq for DirectoryIterator {
    /// Two active iterators are never equal, as two `ReadDir`s are not; the
    /// end marker is equal to itself and to an exhausted iterator.
    fn eq(&self, other: &Self) -> bool {
        self.inner.is_none() && other.inner.is_none()
    }
}

impl Eq for DirectoryIterator {}

/// `fc::recursive_directory_iterator`: every entry below a directory.
///
/// Symlinked directories are not followed, which is Boost's default.
pub struct RecursiveDirectoryIterator {
    stack: Vec<fs::ReadDir>,
    /// A directory that was yielded and is entered on the next call, so that
    /// `level()` at the entry itself is the parent's, as in Boost.
    pending: Option<PathBuf>,
}

impl RecursiveDirectoryIterator {
    /// `recursive_directory_iterator(const fc::path&)`.
    pub fn new(path: &Path) -> io::Result<RecursiveDirectoryIterator> {
        Ok(RecursiveDirectoryIterator { stack: vec![fs::read_dir(path)?], pending: None })
    }

    /// The C++ default-constructed iterator, which is the end marker.
    pub fn end() -> RecursiveDirectoryIterator {
        RecursiveDirectoryIterator { stack: Vec::new(), pending: None }
    }

    /// `pop`: stop descending into the directory that the last entry came
    /// from. At a directory entry that has not been entered yet, it cancels
    /// the descent.
    pub fn pop(&mut self) {
        self.pending = None;
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }

    /// `level`: 0 in the directory given to [`new`](Self::new).
    pub fn level(&self) -> usize {
        self.stack.len().saturating_sub(1)
    }
}

impl Iterator for RecursiveDirectoryIterator {
    type Item = io::Result<PathBuf>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(directory) = self.pending.take() {
            match fs::read_dir(&directory) {
                Ok(inner) => self.stack.push(inner),
                Err(error) => return Some(Err(error)),
            }
        }
        loop {
            let directory = self.stack.last_mut()?;
            match directory.next() {
                Some(Ok(entry)) => {
                    let path = entry.path();
                    if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                        self.pending = Some(path.clone());
                    }
                    return Some(Ok(path));
                }
                Some(Err(error)) => return Some(Err(error)),
                None => {
                    self.stack.pop();
                }
            }
        }
    }
}

/// `fc::exists`.
pub fn exists(path: &Path) -> bool {
    path.exists()
}

/// `fc::is_directory`.
pub fn is_directory(path: &Path) -> bool {
    path.is_dir()
}

/// `fc::is_regular_file`.
pub fn is_regular_file(path: &Path) -> bool {
    path.is_file()
}

/// `fc::create_directories`.
pub fn create_directories(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

/// `fc::remove_all`. A path that does not exist is not an error, as with
/// `boost::filesystem::remove_all`.
pub fn remove_all(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// `fc::absolute`.
pub fn absolute(path: &Path) -> io::Result<PathBuf> {
    std::path::absolute(path)
}

/// `fc::make_relative`: the path that, appended to `from`, resolves to `to`.
pub fn make_relative(from: &Path, to: &Path) -> io::Result<PathBuf> {
    let from = absolute(from)?;
    let to = absolute(to)?;
    let mut from_parts = from.components();
    let mut to_parts = to.components();

    // Skip the common base.
    loop {
        let next_from = from_parts.clone().next();
        let next_to = to_parts.clone().next();
        match (next_from, next_to) {
            (Some(left), Some(right)) if left == right => {
                from_parts.next();
                to_parts.next();
            }
            _ => break,
        }
    }

    // Go back up to that base, then down the other branch.
    let mut relative = PathBuf::new();
    for component in from_parts {
        if component != Component::CurDir {
            relative.push("..");
        }
    }
    for component in to_parts {
        relative.push(component.as_os_str());
    }
    Ok(relative)
}

/// `fc::canonical`.
pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// `fc::file_size`.
pub fn file_size(path: &Path) -> io::Result<u64> {
    fs::metadata(path).map(|metadata| metadata.len())
}

/// `fc::directory_size`: the sum of every regular file below `path`.
pub fn directory_size(path: &Path) -> io::Result<u64> {
    if !is_directory(path) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a directory"));
    }
    let mut size = 0u64;
    for entry in RecursiveDirectoryIterator::new(path)? {
        let entry = entry?;
        if is_regular_file(&entry) {
            size = size.saturating_add(file_size(&entry)?);
        }
    }
    Ok(size)
}

/// `fc::remove`: `true` if something was removed, `false` if there was
/// nothing there. Like `boost::filesystem::remove`, it removes a file or an
/// empty directory.
pub fn remove(path: &Path) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        fs::remove_dir(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(true)
}

/// `fc::copy`. For a regular file this copies the contents; for a directory it
/// creates the destination, as `boost::filesystem::copy` without options does,
/// and does not copy its entries.
pub fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(from)?;
    if metadata.is_dir() {
        match fs::create_dir(to) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

/// `fc::rename`. If the OS rename fails, the C++ copies and then removes; so
/// does this, and the error keeps both reasons.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(original) => match copy(from, to).and_then(|()| remove(from).map(|_| ())) {
            Ok(()) => Ok(()),
            Err(inner) => Err(io::Error::new(
                inner.kind(),
                format!(
                    "Rename from '{}' to '{}' failed due to {}, trying to copy then remove: {}",
                    from.to_string_lossy(),
                    to.to_string_lossy(),
                    original,
                    inner
                ),
            )),
        },
    }
}

/// `fc::resize_file`: grow or truncate a file.
pub fn resize_file(path: &Path, size: u64) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(size)
}

/// `fc::chmod`, which translates an octal permission such as `0755` into the
/// `S_*` mode bits.
///
/// The C++ says that `setuid` and `setgid` are not implemented and translates
/// only the nine `rwx` bits, so this masks with `0o777`.
pub fn chmod(path: &Path, permissions: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mode = permissions & 0o777;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// `fc::create_hard_link`.
pub fn create_hard_link(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)
}

/// `fc::unique_path`: Boost's default model `%%%%-%%%%-%%%%-%%%%`, with a
/// random hex digit for each `%`.
///
/// The randomness comes from `/dev/urandom` when it can be read, and from the
/// clock and the process id otherwise. Like Boost's, it is not cryptographic.
pub fn unique_path() -> PathBuf {
    let value = random_u64();
    PathBuf::from(format!(
        "{:04x}-{:04x}-{:04x}-{:04x}",
        (value >> 48) & 0xffff,
        (value >> 32) & 0xffff,
        (value >> 16) & 0xffff,
        value & 0xffff
    ))
}

fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    if let Ok(mut source) = File::open("/dev/urandom") {
        if source.read_exact(&mut bytes).is_ok() {
            return u64::from_ne_bytes(bytes);
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() ^ u64::from(elapsed.subsec_nanos()))
        .unwrap_or(0);
    now ^ (u64::from(std::process::id()) << 32) ^ 0x9e37_79b9_7f4a_7c15
}

/// `fc::temp_directory_path`.
pub fn temp_directory_path() -> PathBuf {
    env::temp_dir()
}

/// `fc::home_path`: `$HOME`, or the password database's home directory.
pub fn home_path() -> io::Result<PathBuf> {
    match env::var_os("HOME") {
        Some(home) if !home.is_empty() => Ok(PathBuf::from(home)),
        _ => home_dir_from_passwd().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "The HOME environment variable is not set")
        }),
    }
}

/// On Linux the C++ calls `getpwuid(getuid())` when `HOME` is unset.
#[allow(deprecated)]
fn home_dir_from_passwd() -> Option<PathBuf> {
    env::home_dir()
}

/// `fc::app_path`: on Linux, the home directory.
pub fn app_path() -> io::Result<PathBuf> {
    home_path()
}

/// `fc::current_path`: the C++ caches the process's working directory in a
/// static; this asks for it each time.
pub fn current_path() -> io::Result<PathBuf> {
    env::current_dir()
}

/// `fc::temp_file_base`: a temporary path removed on drop, until it is
/// released.
pub struct TempFileBase {
    path: Option<PathBuf>,
}

impl TempFileBase {
    fn with_path(path: PathBuf) -> TempFileBase {
        TempFileBase { path: Some(path) }
    }

    /// `path()`: the C++ throws after a release, so this returns `NotFound`.
    pub fn path(&self) -> io::Result<&Path> {
        self.path.as_deref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "Temporary directory has been released.")
        })
    }

    /// `remove()`: removes what is left, eating errors as the C++ does, and
    /// releases.
    pub fn remove(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = remove_all(&path);
        }
    }

    /// `release()`: keep the path after the drop.
    pub fn release(&mut self) {
        self.path = None;
    }

    /// `operator bool`.
    pub fn is_valid(&self) -> bool {
        self.path.is_some()
    }
}

impl Drop for TempFileBase {
    fn drop(&mut self) {
        self.remove();
    }
}

/// `fc::temp_file`: a unique name in a directory, optionally created empty.
pub struct TempFile {
    base: TempFileBase,
}

impl TempFile {
    /// `temp_file(const fc::path& tempFolder, bool create)`.
    pub fn new(folder: &Path, create: bool) -> io::Result<TempFile> {
        let path = folder.join(unique_path());
        if exists(&path) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("Name collision: {}", path.to_string_lossy()),
            ));
        }
        if create {
            File::create(&path)?;
        }
        Ok(TempFile { base: TempFileBase::with_path(path) })
    }

    /// The C++ default for `tempFolder`: [`temp_directory_path`].
    pub fn in_temp_directory(create: bool) -> io::Result<TempFile> {
        TempFile::new(&temp_directory_path(), create)
    }

    /// `path()`.
    pub fn path(&self) -> io::Result<&Path> {
        self.base.path()
    }

    /// `remove()`.
    pub fn remove(&mut self) {
        self.base.remove();
    }

    /// `release()`.
    pub fn release(&mut self) {
        self.base.release();
    }
}

/// `fc::temp_directory`: a unique directory in a directory, removed on drop.
pub struct TempDirectory {
    base: TempFileBase,
}

impl TempDirectory {
    /// `temp_directory(const fc::path& tempFolder)`.
    pub fn new(folder: &Path) -> io::Result<TempDirectory> {
        let path = folder.join(unique_path());
        if exists(&path) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("Name collision: {}", path.to_string_lossy()),
            ));
        }
        create_directories(&path)?;
        Ok(TempDirectory { base: TempFileBase::with_path(path) })
    }

    /// The C++ default for `tempFolder`: [`temp_directory_path`].
    pub fn in_temp_directory() -> io::Result<TempDirectory> {
        TempDirectory::new(&temp_directory_path())
    }

    /// `path()`.
    pub fn path(&self) -> io::Result<&Path> {
        self.base.path()
    }

    /// `remove()`.
    pub fn remove(&mut self) {
        self.base.remove()
    }

    /// `release()`.
    pub fn release(&mut self) {
        self.base.release()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn creates_reads_writes_truncates_and_removes_files() {
        let temp = TempDirectory::in_temp_directory().unwrap();
        let root = temp.path().unwrap();
        let file = root.join("data.bin");

        fs::write(&file, b"hello").unwrap();
        assert!(exists(&file));
        assert!(is_regular_file(&file));
        assert!(!is_directory(&file));
        assert_eq!(fs::read(&file).unwrap(), b"hello");
        assert_eq!(file_size(&file).unwrap(), 5);

        resize_file(&file, 2).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"he");
        resize_file(&file, 4).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"he\0\0");

        assert!(remove(&file).unwrap());
        assert!(!remove(&file).unwrap());
        assert!(!exists(&file));
    }

    #[test]
    fn iterates_directories() {
        let temp = TempDirectory::in_temp_directory().unwrap();
        let root = temp.path().unwrap().to_path_buf();
        fs::write(root.join("one.txt"), b"1").unwrap();
        fs::write(root.join("two.txt"), b"22").unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(root.join("nested").join("three.txt"), b"333").unwrap();

        let mut names: Vec<String> = DirectoryIterator::new(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["nested".to_string(), "one.txt".to_string(), "two.txt".to_string()]);

        let mut found: Vec<PathBuf> = RecursiveDirectoryIterator::new(&root)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        found.sort();
        assert_eq!(found.len(), 4);
        assert!(found.contains(&root.join("nested").join("three.txt")));

        // An exhausted iterator equals the C++ end iterator.
        let mut iterator = DirectoryIterator::new(&root).unwrap();
        while iterator.next().is_some() {}
        assert!(iterator == DirectoryIterator::end());

        // level() starts at 0, and pop() goes back up.
        let mut recursive = RecursiveDirectoryIterator::new(&root).unwrap();
        assert_eq!(recursive.level(), 0);
        let _ = recursive.next();
        recursive.pop();
        assert_eq!(recursive.level(), 0);
    }

    #[test]
    fn path_helpers_match_boost_on_unix() {
        let path = Path::new("/tmp/example/file.tar.gz");
        assert_eq!(path.parent().unwrap(), Path::new("/tmp/example"));
        assert_eq!(path.file_name().unwrap(), "file.tar.gz");
        assert_eq!(path.file_stem().unwrap(), "file.tar");
        assert_eq!(path.extension().unwrap(), "gz");
        assert_eq!(path.preferred_string(), "/tmp/example/file.tar.gz");
        assert_eq!(path.to_native_ansi_path(), "/tmp/example/file.tar.gz");
        assert_eq!(Path::new("a/b").windows_string(), "a\\b");
        assert_eq!(SEPARATOR_CHAR, '/');

        let mut joined = PathBuf::from("/tmp");
        joined.push("example");
        assert_eq!(joined, Path::new("/tmp/example"));
        assert_eq!(Path::new("/tmp").join("example"), joined);
        assert!(joined.is_absolute());
        assert!(Path::new("example").is_relative());
    }

    #[test]
    fn resolves_and_relativizes_paths() {
        let relative = make_relative(Path::new("/a/b/c"), Path::new("/a/d/e")).unwrap();
        assert_eq!(relative, Path::new("../../d/e"));
        let inside = make_relative(Path::new("/a/b"), Path::new("/a/b/c/d")).unwrap();
        assert_eq!(inside, Path::new("c/d"));

        let current = current_path().unwrap();
        assert!(current.is_absolute());
        assert_eq!(canonical(&current).unwrap(), canonical(&current).unwrap());
        assert!(absolute(Path::new("relative")).unwrap().is_absolute());
    }

    #[test]
    fn sums_directory_sizes_recursively() {
        let temp = TempDirectory::in_temp_directory().unwrap();
        let root = temp.path().unwrap().to_path_buf();
        fs::write(root.join("a"), vec![0u8; 10]).unwrap();
        fs::create_dir(root.join("deep")).unwrap();
        fs::write(root.join("deep").join("b"), vec![0u8; 32]).unwrap();
        assert_eq!(directory_size(&root).unwrap(), 42);
        assert!(directory_size(&root.join("a")).is_err());
    }

    #[test]
    fn copies_renames_links_and_chmods() {
        let temp = TempDirectory::in_temp_directory().unwrap();
        let root = temp.path().unwrap().to_path_buf();
        let source = root.join("source.txt");
        let copied = root.join("copy.txt");
        let renamed = root.join("renamed.txt");
        let linked = root.join("linked.txt");

        fs::write(&source, b"data").unwrap();
        copy(&source, &copied).unwrap();
        assert_eq!(fs::read(&copied).unwrap(), b"data");

        rename(&copied, &renamed).unwrap();
        assert!(!exists(&copied));
        assert_eq!(fs::read(&renamed).unwrap(), b"data");

        create_hard_link(&renamed, &linked).unwrap();
        assert_eq!(fs::read(&linked).unwrap(), b"data");

        chmod(&linked, 0o600).unwrap();
        let mode = fs::metadata(&linked).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn temp_files_and_directories_clean_up() {
        let temp = TempDirectory::in_temp_directory().unwrap();
        let root = temp.path().unwrap().to_path_buf();

        let file = TempFile::new(&root, true).unwrap();
        let path = file.path().unwrap().to_path_buf();
        assert!(path.exists());
        assert_eq!(path.parent().unwrap(), root);
        drop(file);
        assert!(!path.exists());

        // Removing twice is safe: the second call has nothing left to do.
        let mut removed = TempFile::new(&root, true).unwrap();
        removed.remove();
        removed.remove();
        assert!(removed.path().is_err());
        drop(removed);

        let mut released = TempFile::new(&root, true).unwrap();
        let kept = released.path().unwrap().to_path_buf();
        released.release();
        assert!(released.path().is_err());
        drop(released);
        assert!(kept.exists());
        fs::remove_file(&kept).unwrap();

        let directory = TempDirectory::new(&root).unwrap();
        let path = directory.path().unwrap().to_path_buf();
        assert!(is_directory(&path));
        drop(directory);
        assert!(!path.exists());
    }

    #[test]
    fn unique_paths_differ() {
        let first = unique_path();
        let second = unique_path();
        assert_ne!(first, second);
        assert_eq!(first.components().count(), 1);
    }
}
