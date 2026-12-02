/*!
Implementation of a virtual filesystem with a configurable backend and file
watching.

memofs is currently an unstable minimum viable library. Its primary consumer is
[Rojo](https://github.com/rojo-rbx/rojo), a build system for Roblox.

## Current Features
* API similar to `std::fs`
* Configurable backends
    * `StdBackend`, which uses `std::fs` and the `notify` crate
    * `NoopBackend`, which always throws errors
    * `InMemoryFs`, a simple in-memory filesystem useful for testing

## Future Features
* Hash-based hierarchical memoization keys (hence the name)
* Configurable caching (write-through, write-around, write-back)
*/

mod in_memory_fs;
mod mismatch;
mod noop_backend;
mod observation;
mod relocation;
mod snapshot;
mod std_backend;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
mod watch_batch;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, RwLockWriteGuard};
use std::{io, str};

pub use in_memory_fs::InMemoryFs;
pub use mismatch::{persistence_changed, EntrySummary, NameList, SnapshotMismatch};
pub use noop_backend::NoopBackend;
pub use observation::VfsObservation;
pub use snapshot::VfsSnapshot;
pub use std_backend::StdBackend;

mod sealed {
    use super::*;

    /// Sealing trait for VfsBackend.
    pub trait Sealed {}

    impl Sealed for NoopBackend {}
    impl Sealed for StdBackend {}
    impl Sealed for InMemoryFs {}
}

/// Trait that transforms `io::Result<T>` into `io::Result<Option<T>>`.
///
/// `Ok(None)` takes the place of IO errors whose `io::ErrorKind` is `NotFound`.
pub trait IoResultExt<T> {
    fn with_not_found(self) -> io::Result<Option<T>>;
}

impl<T> IoResultExt<T> for io::Result<T> {
    fn with_not_found(self) -> io::Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(err) => {
                if err.kind() == io::ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(err)
                }
            }
        }
    }
}

/// Owns an exclusive backend lock until dropped. Disk locks are released by the OS
/// on process exit as well. Never delete the lock file while it may have waiters.
#[derive(Debug)]
#[must_use = "Dropping the guard immediately releases the filesystem lock"]
pub struct VfsLockGuard {
    pub(crate) _file: Option<std::fs::File>,
}

/// An opaque native filesystem identity that can be compared across observations.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct FileIdentity {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) created: std::time::SystemTime,
}

/// Backend that can be used to create a `Vfs`.
///
/// This trait is sealed and cannot not be implemented outside this crate.
pub trait VfsBackend: sealed::Sealed + Send + Sync + 'static {
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    fn write(&mut self, path: &Path, data: &[u8]) -> io::Result<()>;
    fn write_atomic(
        &mut self,
        path: &Path,
        data: &[u8],
        expected: Option<&[u8]>,
    ) -> io::Result<()> {
        let found = self.read(path).with_not_found()?;
        if found.as_deref() != expected {
            return Err(persistence_changed(path, expected, found.as_deref()));
        }
        self.write(path, data)
    }
    /// Capture every file and directory, including unmanaged children.
    /// Backends must reject symbolic links and special files.
    fn snapshot_tree(&self, path: &Path) -> io::Result<VfsSnapshot> {
        relocation::snapshot_tree(self, path)
    }

    /// Check the source, then move it without replacing any destination entry.
    /// Cross-filesystem moves fail, without copying. An external source edit can race
    /// validation on disk, so callers must validate the moved tree again. Destination
    /// exclusion is atomic; source-content comparison and rename are not a disk CAS.
    fn move_no_replace(
        &mut self,
        _source: &Path,
        _destination: &Path,
        _expected: &VfsSnapshot,
    ) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Backend cannot move entries",
        ))
    }

    /// Copy permissions between existing entries without changing their contents.
    fn copy_permissions(&mut self, _source: &Path, _destination: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Backend cannot copy permissions",
        ))
    }

    /// Flush an existing file or directory entry to stable storage. Directory flushes
    /// are platform dependent; see StdBackend's implementation.
    fn sync_path(&mut self, _path: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Backend cannot flush entries",
        ))
    }

    /// Acquire a blocking exclusive lock independent of the Vfs borrow. Implementations
    /// must not truncate existing files or follow links. Virtual backends may return a
    /// no-op guard when their coordinator already serializes access in this process.
    fn lock_exclusive(&self, _path: &Path) -> io::Result<VfsLockGuard> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Backend cannot lock entries",
        ))
    }

    fn exists(&self, path: &Path) -> io::Result<bool>;
    fn read_dir(&self, path: &Path) -> io::Result<ReadDir>;
    fn create_dir(&mut self, path: &Path) -> io::Result<()>;
    fn create_dir_all(&mut self, path: &Path) -> io::Result<()>;
    fn metadata(&self, path: &Path) -> io::Result<Metadata>;

    /// Observe a path's native identity without scanning its descendants or adding watches.
    /// `None` means the backend cannot establish an unambiguous identity.
    fn file_identity(&self, _path: &Path) -> io::Result<Option<FileIdentity>> {
        Ok(None)
    }

    fn remove_file(&mut self, path: &Path) -> io::Result<()>;
    fn remove_dir_all(&mut self, path: &Path) -> io::Result<()>;
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    /// Whether a path is absolute in this backend's namespace, not the host's.
    fn is_absolute_path(&self, path: &Path) -> bool {
        path.is_absolute()
    }

    fn event_receiver(&self) -> crossbeam_channel::Receiver<VfsEvent>;
    fn watch(&mut self, path: &Path) -> io::Result<()>;

    /// Restore coverage after a replacement or move, even when an ancestor is watched.
    fn refresh_watch(&mut self, path: &Path) -> io::Result<()> {
        self.watch(path)
    }

    fn unwatch(&mut self, path: &Path) -> io::Result<()>;
}

/// Vfs equivalent to [`std::fs::DirEntry`][std::fs::DirEntry].
///
/// [std::fs::DirEntry]: https://doc.rust-lang.org/stable/std/fs/struct.DirEntry.html
pub struct DirEntry {
    pub(crate) path: PathBuf,
}

impl DirEntry {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Vfs equivalent to [`std::fs::ReadDir`][std::fs::ReadDir].
///
/// [std::fs::ReadDir]: https://doc.rust-lang.org/stable/std/fs/struct.ReadDir.html
pub struct ReadDir {
    pub(crate) inner: Box<dyn Iterator<Item = io::Result<DirEntry>>>,
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next()
    }
}

/// Vfs equivalent to [`std::fs::Metadata`][std::fs::Metadata].
///
/// [std::fs::Metadata]: https://doc.rust-lang.org/stable/std/fs/struct.Metadata.html
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Metadata {
    pub(crate) is_file: bool,
}

impl Metadata {
    pub fn is_file(&self) -> bool {
        self.is_file
    }

    pub fn is_dir(&self) -> bool {
        !self.is_file
    }
}

/// Represents an event that a filesystem can raise that might need to be
/// handled.
#[derive(Debug)]
#[non_exhaustive]
pub enum VfsEvent {
    Create(PathBuf),
    Write(PathBuf),
    Remove(PathBuf),
    /// A rename linked by the native watcher, not inferred from matching contents.
    Rename {
        from: PathBuf,
        to: PathBuf,
        /// The destination identity when the native burst settled. Consumers must
        /// revalidate it before trusting linkage. Synthetic renames may omit it.
        identity: Option<FileIdentity>,
    },
    /// One settled watcher burst, delivered as a single channel message so consumers
    /// cannot split related events or combine them with another burst.
    Batch(Vec<VfsEvent>),
}

/// Contains implementation details of the Vfs, wrapped by `Vfs` and `VfsLock`,
/// the public interfaces to this type.
struct VfsInner {
    backend: Box<dyn VfsBackend>,
    observer: Option<Mutex<observation::ObservationRecorder>>,
    watch_enabled: bool,
}

impl VfsInner {
    fn read<P: AsRef<Path>>(&mut self, path: P) -> io::Result<Arc<Vec<u8>>> {
        let path = path.as_ref();
        let contents = self.read_contents(path)?;

        if self.watch_enabled {
            self.backend.watch(path)?;
        }

        Ok(contents)
    }

    fn string_from_contents(path: &Path, contents: &[u8]) -> io::Result<Arc<String>> {
        let contents_str = str::from_utf8(contents).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("File was not valid UTF-8: {}", path.display()),
            )
        })?;

        Ok(Arc::new(contents_str.into()))
    }

    fn exists<P: AsRef<Path>>(&self, path: P) -> io::Result<bool> {
        let path = path.as_ref();
        self.observed_exists(path)
    }

    fn write<P: AsRef<Path>, C: AsRef<[u8]>>(&mut self, path: P, contents: C) -> io::Result<()> {
        let path = path.as_ref();
        let contents = contents.as_ref();
        self.backend.write(path, contents)
    }

    fn read_dir<P: AsRef<Path>>(&mut self, path: P) -> io::Result<ReadDir> {
        let path = path.as_ref();
        let dir = self.read_directory(path)?;

        if self.watch_enabled {
            self.backend.watch(path)?;
        }

        Ok(dir)
    }

    fn create_dir<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.backend.create_dir(path)
    }

    fn create_dir_all<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.backend.create_dir_all(path)
    }

    fn remove_file<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        let _ = self.backend.unwatch(path);
        self.backend.remove_file(path)
    }

    fn remove_dir_all<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        let _ = self.backend.unwatch(path);
        self.backend.remove_dir_all(path)
    }

    fn metadata<P: AsRef<Path>>(&self, path: P) -> io::Result<Metadata> {
        let path = path.as_ref();
        self.observed_metadata(path)
    }

    fn canonicalize<P: AsRef<Path>>(&self, path: P) -> io::Result<PathBuf> {
        let path = path.as_ref();
        self.observed_canonicalize(path)
    }

    fn event_receiver(&self) -> crossbeam_channel::Receiver<VfsEvent> {
        self.backend.event_receiver()
    }

    fn commit_event(&mut self, event: &VfsEvent) -> io::Result<()> {
        match event {
            VfsEvent::Create(path) => {
                // Atomic replacements invalidate direct file watches. A containing
                // directory creation can also follow a rename that already rearmed
                // its children, so restore its subtree coverage after retiring them.
                let _ = self.backend.unwatch(path);
                let _ = self.backend.refresh_watch(path);
            }
            VfsEvent::Remove(path) => {
                let _ = self.backend.unwatch(path);
            }
            VfsEvent::Rename { from, to, .. } => {
                let _ = self.backend.unwatch(from);
                let _ = self.backend.refresh_watch(to);
            }
            VfsEvent::Batch(events) => {
                for event in events {
                    self.commit_event(event)?;
                }
            }
            _ => {}
        }

        Ok(())
    }
}

/// A virtual filesystem with a configurable backend.
///
/// Read-only operations share a lock on the internal backend. Mutations and reads
/// that register watches take an exclusive lock. For performing large batches of
/// operations, it might be more performant to call `lock()`
/// and use [`VfsLock`](struct.VfsLock.html) instead.
pub struct Vfs {
    inner: RwLock<VfsInner>,
}

impl Vfs {
    /// Creates a new `Vfs` with the default backend, `StdBackend`.
    ///
    /// Returns an error if the filesystem watcher could not be initialized,
    /// which can happen in restricted or sandboxed environments.
    pub fn new_default() -> io::Result<Self> {
        Ok(Self::new(StdBackend::new()?))
    }

    /// Creates a new `Vfs` with the given backend.
    pub fn new<B: VfsBackend>(backend: B) -> Self {
        let lock = VfsInner {
            backend: Box::new(backend),
            observer: None,
            watch_enabled: true,
        };

        Self {
            inner: RwLock::new(lock),
        }
    }

    // Never upgrade a held read lock. Watching can change before the write lock is
    // acquired, so check it again while keeping I/O and registration atomic.
    fn read_with_watch<T>(
        &self,
        path: &Path,
        read: impl FnOnce(&VfsInner, &Path) -> io::Result<T>,
    ) -> io::Result<T> {
        let inner = self.inner.read().unwrap();
        if !inner.watch_enabled {
            return read(&inner, path);
        }
        drop(inner);

        let mut inner = self.inner.write().unwrap();
        let result = read(&inner, path)?;
        if inner.watch_enabled {
            inner.backend.watch(path)?;
        }
        Ok(result)
    }

    /// Manually lock the Vfs exclusively, useful for large batches of operations.
    pub fn lock(&self) -> VfsLock<'_> {
        VfsLock {
            inner: self.inner.write().unwrap(),
        }
    }

    /// Turns automatic file watching on or off. Enabled by default.
    ///
    /// Turning off file watching may be useful for single-use cases, especially
    /// on platforms like macOS where registering file watches has significant
    /// performance cost.
    pub fn set_watch_enabled(&self, enabled: bool) {
        let mut inner = self.inner.write().unwrap();
        inner.watch_enabled = enabled;
    }

    /// Returns whether reads automatically register filesystem watches.
    pub fn is_watch_enabled(&self) -> bool {
        self.inner.read().unwrap().watch_enabled
    }

    /// Read a file from the VFS, or the underlying backend if it isn't
    /// resident.
    ///
    /// Roughly equivalent to [`std::fs::read`][std::fs::read].
    ///
    /// [std::fs::read]: https://doc.rust-lang.org/stable/std/fs/fn.read.html
    #[inline]
    pub fn read<P: AsRef<Path>>(&self, path: P) -> io::Result<Arc<Vec<u8>>> {
        let path = path.as_ref();
        self.read_with_watch(path, |inner, path| inner.read_contents(path))
    }

    /// Read a file from the VFS (or from the underlying backend if it isn't
    /// resident) into a string.
    ///
    /// Roughly equivalent to [`std::fs::read_to_string`][std::fs::read_to_string].
    ///
    /// [std::fs::read_to_string]: https://doc.rust-lang.org/stable/std/fs/fn.read_to_string.html
    #[inline]
    pub fn read_to_string<P: AsRef<Path>>(&self, path: P) -> io::Result<Arc<String>> {
        let path = path.as_ref();
        let contents =
            self.read_with_watch(path, |inner, path| inner.read_string_contents(path))?;
        VfsInner::string_from_contents(path, &contents)
    }

    /// Read a file from the VFS (or the underlying backend if it isn't
    /// resident) into a string, and normalize its line endings to LF.
    ///
    /// Roughly equivalent to [`std::fs::read_to_string`][std::fs::read_to_string], but also performs
    /// line ending normalization.
    ///
    /// [std::fs::read_to_string]: https://doc.rust-lang.org/stable/std/fs/fn.read_to_string.html
    #[inline]
    pub fn read_to_string_lf_normalized<P: AsRef<Path>>(&self, path: P) -> io::Result<Arc<String>> {
        let path = path.as_ref();
        let contents = self.read_to_string(path)?;

        Ok(contents.replace("\r\n", "\n").into())
    }

    /// Write a file to the VFS and the underlying backend.
    ///
    /// Roughly equivalent to [`std::fs::write`][std::fs::write].
    ///
    /// [std::fs::write]: https://doc.rust-lang.org/stable/std/fs/fn.write.html
    #[inline]
    pub fn write<P: AsRef<Path>, C: AsRef<[u8]>>(&self, path: P, contents: C) -> io::Result<()> {
        let path = path.as_ref();
        let contents = contents.as_ref();
        self.inner.write().unwrap().write(path, contents)
    }

    /// Capture a tree without registering watches.
    pub fn snapshot_tree(&self, path: &Path) -> io::Result<VfsSnapshot> {
        self.inner.read().unwrap().backend.snapshot_tree(path)
    }

    /// Move a checked tree without replacing an existing destination.
    pub fn move_no_replace(
        &self,
        source: &Path,
        destination: &Path,
        expected: &VfsSnapshot,
    ) -> io::Result<()> {
        self.inner
            .write()
            .unwrap()
            .backend
            .move_no_replace(source, destination, expected)
    }

    /// Copy permissions through the backend without registering watches.
    pub fn copy_permissions(&self, source: &Path, destination: &Path) -> io::Result<()> {
        self.inner
            .write()
            .unwrap()
            .backend
            .copy_permissions(source, destination)
    }

    /// Flush a file or directory through the backend.
    pub fn sync_path(&self, path: &Path) -> io::Result<()> {
        self.inner.write().unwrap().backend.sync_path(path)
    }

    /// Hold backend exclusion across multiple operations, without holding a Vfs lock.
    pub fn lock_exclusive(&self, path: &Path) -> io::Result<VfsLockGuard> {
        self.inner.read().unwrap().backend.lock_exclusive(path)
    }

    /// Read all of the children of a directory.
    ///
    /// Roughly equivalent to [`std::fs::read_dir`][std::fs::read_dir].
    ///
    /// [std::fs::read_dir]: https://doc.rust-lang.org/stable/std/fs/fn.read_dir.html
    #[inline]
    pub fn read_dir<P: AsRef<Path>>(&self, path: P) -> io::Result<ReadDir> {
        let path = path.as_ref();
        self.read_with_watch(path, |inner, path| inner.read_directory(path))
    }

    /// Return whether the given path exists.
    ///
    /// Roughly equivalent to [`std::fs::exists`][std::fs::exists].
    ///
    /// [std::fs::exists]: https://doc.rust-lang.org/stable/std/fs/fn.exists.html
    #[inline]
    pub fn exists<P: AsRef<Path>>(&self, path: P) -> io::Result<bool> {
        let path = path.as_ref();
        self.inner.read().unwrap().exists(path)
    }

    /// Creates a directory at the provided location.
    ///
    /// Roughly equivalent to [`std::fs::create_dir`][std::fs::create_dir].
    /// Similiar to that function, this function will fail if the parent of the
    /// path does not exist.
    ///
    /// [std::fs::create_dir]: https://doc.rust-lang.org/stable/std/fs/fn.create_dir.html
    #[inline]
    pub fn create_dir<P: AsRef<Path>>(&self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.write().unwrap().create_dir(path)
    }

    /// Creates a directory at the provided location, recursively creating
    /// all parent components if they are missing.
    ///
    /// Roughly equivalent to [`std::fs::create_dir_all`][std::fs::create_dir_all].
    ///
    /// [std::fs::create_dir_all]: https://doc.rust-lang.org/stable/std/fs/fn.create_dir_all.html
    #[inline]
    pub fn create_dir_all<P: AsRef<Path>>(&self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.write().unwrap().create_dir_all(path)
    }

    /// Remove a file.
    ///
    /// Roughly equivalent to [`std::fs::remove_file`][std::fs::remove_file].
    ///
    /// [std::fs::remove_file]: https://doc.rust-lang.org/stable/std/fs/fn.remove_file.html
    #[inline]
    pub fn remove_file<P: AsRef<Path>>(&self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.write().unwrap().remove_file(path)
    }

    /// Remove a directory and all of its descendants.
    ///
    /// Roughly equivalent to [`std::fs::remove_dir_all`][std::fs::remove_dir_all].
    ///
    /// [std::fs::remove_dir_all]: https://doc.rust-lang.org/stable/std/fs/fn.remove_dir_all.html
    #[inline]
    pub fn remove_dir_all<P: AsRef<Path>>(&self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.write().unwrap().remove_dir_all(path)
    }

    /// Query metadata about the given path.
    ///
    /// Roughly equivalent to [`std::fs::metadata`][std::fs::metadata].
    ///
    /// [std::fs::metadata]: https://doc.rust-lang.org/stable/std/fs/fn.metadata.html
    #[inline]
    pub fn metadata<P: AsRef<Path>>(&self, path: P) -> io::Result<Metadata> {
        let path = path.as_ref();
        self.inner.read().unwrap().metadata(path)
    }

    /// Observe a path's current native identity without scanning or registering watches.
    #[inline]
    pub fn file_identity<P: AsRef<Path>>(&self, path: P) -> io::Result<Option<FileIdentity>> {
        self.inner
            .read()
            .unwrap()
            .backend
            .file_identity(path.as_ref())
    }

    /// Normalize a path via the underlying backend.
    ///
    /// Roughly equivalent to [`std::fs::canonicalize`][std::fs::canonicalize]. Relative paths are
    /// resolved against the backend's current working directory (if applicable) and errors are
    /// surfaced directly from the backend.
    ///
    /// [std::fs::canonicalize]: https://doc.rust-lang.org/stable/std/fs/fn.canonicalize.html
    #[inline]
    pub fn canonicalize<P: AsRef<Path>>(&self, path: P) -> io::Result<PathBuf> {
        let path = path.as_ref();
        self.inner.read().unwrap().canonicalize(path)
    }

    /// Retrieve a handle to the event receiver for this `Vfs`.
    #[inline]
    pub fn event_receiver(&self) -> crossbeam_channel::Receiver<VfsEvent> {
        self.inner.read().unwrap().event_receiver()
    }

    /// Commit an event to this `Vfs`.
    #[inline]
    pub fn commit_event(&self, event: &VfsEvent) -> io::Result<()> {
        self.inner.write().unwrap().commit_event(event)
    }
}

/// A locked handle to a [`Vfs`](struct.Vfs.html), created by `Vfs::lock`.
///
/// Implements roughly the same API as [`Vfs`](struct.Vfs.html).
pub struct VfsLock<'a> {
    inner: RwLockWriteGuard<'a, VfsInner>,
}

impl VfsLock<'_> {
    /// Return whether the given path exists, recording it in an active observation.
    #[inline]
    pub fn exists<P: AsRef<Path>>(&self, path: P) -> io::Result<bool> {
        self.inner.exists(path)
    }

    /// Turns automatic file watching on or off. Enabled by default.
    ///
    /// Turning off file watching may be useful for single-use cases, especially
    /// on platforms like macOS where registering file watches has significant
    /// performance cost.
    pub fn set_watch_enabled(&mut self, enabled: bool) {
        self.inner.watch_enabled = enabled;
    }

    /// Read a file from the VFS, or the underlying backend if it isn't
    /// resident.
    ///
    /// Roughly equivalent to [`std::fs::read`][std::fs::read].
    ///
    /// [std::fs::read]: https://doc.rust-lang.org/stable/std/fs/fn.read.html
    #[inline]
    pub fn read<P: AsRef<Path>>(&mut self, path: P) -> io::Result<Arc<Vec<u8>>> {
        let path = path.as_ref();
        self.inner.read(path)
    }

    /// Write a file to the VFS and the underlying backend.
    ///
    /// Roughly equivalent to [`std::fs::write`][std::fs::write].
    ///
    /// [std::fs::write]: https://doc.rust-lang.org/stable/std/fs/fn.write.html
    #[inline]
    pub fn write<P: AsRef<Path>, C: AsRef<[u8]>>(
        &mut self,
        path: P,
        contents: C,
    ) -> io::Result<()> {
        let path = path.as_ref();
        let contents = contents.as_ref();
        self.inner.write(path, contents)
    }

    /// Replaces one file atomically after checking its expected contents.
    /// External writers must still coordinate to exclude a check/replace race.
    pub fn write_atomic(
        &mut self,
        path: &Path,
        contents: &[u8],
        expected: Option<&[u8]>,
    ) -> io::Result<()> {
        self.inner.backend.write_atomic(path, contents, expected)
    }

    /// Capture a complete tree without registering watches.
    pub fn snapshot_tree(&self, path: &Path) -> io::Result<VfsSnapshot> {
        self.inner.backend.snapshot_tree(path)
    }

    /// Move a checked tree without replacing an existing destination.
    pub fn move_no_replace(
        &mut self,
        source: &Path,
        destination: &Path,
        expected: &VfsSnapshot,
    ) -> io::Result<()> {
        self.inner
            .backend
            .move_no_replace(source, destination, expected)
    }

    /// Copy permissions through the backend without registering watches.
    pub fn copy_permissions(&mut self, source: &Path, destination: &Path) -> io::Result<()> {
        self.inner.backend.copy_permissions(source, destination)
    }

    /// Flush a file or directory through the backend.
    pub fn sync_path(&mut self, path: &Path) -> io::Result<()> {
        self.inner.backend.sync_path(path)
    }

    pub fn lock_exclusive(&self, path: &Path) -> io::Result<VfsLockGuard> {
        self.inner.backend.lock_exclusive(path)
    }

    /// Read all of the children of a directory.
    ///
    /// Roughly equivalent to [`std::fs::read_dir`][std::fs::read_dir].
    ///
    /// [std::fs::read_dir]: https://doc.rust-lang.org/stable/std/fs/fn.read_dir.html
    #[inline]
    pub fn read_dir<P: AsRef<Path>>(&mut self, path: P) -> io::Result<ReadDir> {
        let path = path.as_ref();
        self.inner.read_dir(path)
    }

    /// Creates a directory at the provided location.
    ///
    /// Roughly equivalent to [`std::fs::create_dir`][std::fs::create_dir].
    /// Similiar to that function, this function will fail if the parent of the
    /// path does not exist.
    ///
    /// [std::fs::create_dir]: https://doc.rust-lang.org/stable/std/fs/fn.create_dir.html
    #[inline]
    pub fn create_dir<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.create_dir(path)
    }

    /// Creates a directory at the provided location, recursively creating
    /// all parent components if they are missing.
    ///
    /// Roughly equivalent to [`std::fs::create_dir_all`][std::fs::create_dir_all].
    ///
    /// [std::fs::create_dir_all]: https://doc.rust-lang.org/stable/std/fs/fn.create_dir_all.html
    #[inline]
    pub fn create_dir_all<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.create_dir_all(path)
    }

    /// Remove a file.
    ///
    /// Roughly equivalent to [`std::fs::remove_file`][std::fs::remove_file].
    ///
    /// [std::fs::remove_file]: https://doc.rust-lang.org/stable/std/fs/fn.remove_file.html
    #[inline]
    pub fn remove_file<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.remove_file(path)
    }

    /// Remove a directory and all of its descendants.
    ///
    /// Roughly equivalent to [`std::fs::remove_dir_all`][std::fs::remove_dir_all].
    ///
    /// [std::fs::remove_dir_all]: https://doc.rust-lang.org/stable/std/fs/fn.remove_dir_all.html
    #[inline]
    pub fn remove_dir_all<P: AsRef<Path>>(&mut self, path: P) -> io::Result<()> {
        let path = path.as_ref();
        self.inner.remove_dir_all(path)
    }

    /// Query metadata about the given path.
    ///
    /// Roughly equivalent to [`std::fs::metadata`][std::fs::metadata].
    ///
    /// [std::fs::metadata]: https://doc.rust-lang.org/stable/std/fs/fn.metadata.html
    #[inline]
    pub fn metadata<P: AsRef<Path>>(&mut self, path: P) -> io::Result<Metadata> {
        let path = path.as_ref();
        self.inner.metadata(path)
    }

    /// Check absoluteness in the underlying backend's namespace.
    #[inline]
    pub fn is_absolute_path(&self, path: &Path) -> bool {
        self.inner.backend.is_absolute_path(path)
    }

    /// Normalize a path via the underlying backend.
    #[inline]
    pub fn normalize<P: AsRef<Path>>(&mut self, path: P) -> io::Result<PathBuf> {
        let path = path.as_ref();
        self.inner.canonicalize(path)
    }

    /// Retrieve a handle to the event receiver for this `Vfs`.
    #[inline]
    pub fn event_receiver(&self) -> crossbeam_channel::Receiver<VfsEvent> {
        self.inner.event_receiver()
    }

    /// Commit an event to this `Vfs`.
    #[inline]
    pub fn commit_event(&mut self, event: &VfsEvent) -> io::Result<()> {
        self.inner.commit_event(event)
    }
}

#[cfg(test)]
mod test {
    use crate::{
        InMemoryFs, Metadata, NoopBackend, ReadDir, StdBackend, Vfs, VfsBackend, VfsEvent,
        VfsSnapshot,
    };
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    struct ReadProbe {
        block_watch: bool,
        fs: InMemoryFs,
        gate: Option<(
            crossbeam_channel::Sender<()>,
            crossbeam_channel::Receiver<()>,
        )>,
        calls: Arc<Mutex<Vec<String>>>,
        canonical_override: Arc<Mutex<Option<PathBuf>>>,
        directory_error: Option<io::ErrorKind>,
        read_paths: Arc<Mutex<Vec<PathBuf>>>,
        watch_error: bool,
    }

    impl super::sealed::Sealed for ReadProbe {}

    impl ReadProbe {
        fn new() -> Self {
            let mut fs = InMemoryFs::new();
            fs.load_snapshot("file", VfsSnapshot::file("hello\r\n"))
                .unwrap();
            fs.load_snapshot("invalid", VfsSnapshot::file(vec![0xff]))
                .unwrap();
            fs.load_snapshot("dir", VfsSnapshot::empty_dir()).unwrap();
            Self {
                block_watch: false,
                fs,
                gate: None,
                calls: Arc::new(Mutex::new(Vec::new())),
                canonical_override: Arc::new(Mutex::new(None)),
                directory_error: None,
                read_paths: Arc::new(Mutex::new(Vec::new())),
                watch_error: false,
            }
        }

        fn record(&self, operation: &str) {
            self.calls.lock().unwrap().push(operation.into());
            if (operation == "watch") == self.block_watch {
                if let Some((entered, release)) = &self.gate {
                    entered.send(()).unwrap();
                    release.recv().unwrap();
                }
            }
        }
    }

    impl VfsBackend for ReadProbe {
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.record("read");
            self.read_paths.lock().unwrap().push(path.to_owned());
            self.fs.read(path)
        }

        fn exists(&self, path: &Path) -> io::Result<bool> {
            self.record("exists");
            self.fs.exists(path)
        }

        fn read_dir(&self, path: &Path) -> io::Result<ReadDir> {
            self.record("read_dir");
            let dir = self.fs.read_dir(path)?;
            if let Some(kind) = self.directory_error {
                return Ok(ReadDir {
                    inner: Box::new(dir.chain(std::iter::once(Err(io::Error::new(
                        kind,
                        "Directory iteration failed.",
                    ))))),
                });
            }
            Ok(dir)
        }

        fn metadata(&self, path: &Path) -> io::Result<Metadata> {
            self.record("metadata");
            self.fs.metadata(path)
        }

        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            self.record("canonicalize");
            if let Some(canonical) = self.canonical_override.lock().unwrap().as_ref() {
                return Ok(canonical.clone());
            }
            self.fs.canonicalize(path)
        }

        fn write(&mut self, path: &Path, data: &[u8]) -> io::Result<()> {
            self.calls.lock().unwrap().push("write".into());
            self.fs.write(path, data)
        }

        fn create_dir(&mut self, path: &Path) -> io::Result<()> {
            self.fs.create_dir(path)
        }

        fn create_dir_all(&mut self, path: &Path) -> io::Result<()> {
            self.fs.create_dir_all(path)
        }

        fn remove_file(&mut self, path: &Path) -> io::Result<()> {
            self.fs.remove_file(path)
        }

        fn remove_dir_all(&mut self, path: &Path) -> io::Result<()> {
            self.fs.remove_dir_all(path)
        }

        fn event_receiver(&self) -> crossbeam_channel::Receiver<VfsEvent> {
            self.fs.event_receiver()
        }

        fn watch(&mut self, _path: &Path) -> io::Result<()> {
            self.record("watch");
            if self.watch_error {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Watch denied",
                ))
            } else {
                Ok(())
            }
        }

        fn unwatch(&mut self, _path: &Path) -> io::Result<()> {
            self.calls.lock().unwrap().push("unwatch".into());
            Ok(())
        }
    }

    fn read_operation(vfs: &Vfs, operation: usize) {
        match operation {
            0 => assert_eq!(vfs.read("file").unwrap().as_slice(), b"hello\r\n"),
            1 => assert_eq!(vfs.read_to_string("file").unwrap().as_str(), "hello\r\n"),
            2 => assert_eq!(
                vfs.read_to_string_lf_normalized("file").unwrap().as_str(),
                "hello\n"
            ),
            3 => assert_eq!(vfs.read_dir("dir").unwrap().count(), 0),
            4 => assert!(vfs.exists("file").unwrap()),
            5 => assert!(vfs.metadata("file").unwrap().is_file()),
            6 => assert_eq!(vfs.canonicalize("file").unwrap(), PathBuf::from("file")),
            _ => unreachable!(),
        }
    }

    #[test]
    fn read_only_operations_share_lock_during_backend_io() {
        for (watch_enabled, capture) in [false, true]
            .iter()
            .copied()
            .flat_map(|watch| [false, true].map(|capture| (watch, capture)))
        {
            let (entered_tx, entered_rx) = crossbeam_channel::unbounded();
            let (release_tx, release_rx) = crossbeam_channel::unbounded();
            let mut backend = ReadProbe::new();
            let calls = Arc::clone(&backend.calls);
            backend.gate = Some((entered_tx, release_rx));
            let vfs = Arc::new(Vfs::new(backend));
            vfs.set_watch_enabled(watch_enabled);
            if capture {
                vfs.begin_observation().unwrap();
            }
            let operations = if watch_enabled { 4..7 } else { 0..7 };
            let count = operations.len();

            let threads: Vec<_> = operations
                .map(|operation| {
                    let vfs = Arc::clone(&vfs);
                    thread::spawn(move || read_operation(&vfs, operation))
                })
                .collect();

            // Each worker must enter actual backend I/O before any read is released.
            // Release and join even on failure so serialization cannot hang the test.
            let shared =
                (0..count).all(|_| entered_rx.recv_timeout(Duration::from_secs(5)).is_ok());
            let read_locked = vfs.inner.try_read().is_ok();
            let write_blocked = vfs.inner.try_write().is_err();
            // Captured reads also bind a canonical path after their initial I/O.
            for _ in 0..count * 2 {
                release_tx.send(()).unwrap();
            }
            for worker in threads {
                worker.join().unwrap();
            }
            assert!(shared, "All read operations must coexist in backend I/O");
            assert!(read_locked, "Backend I/O must hold a shared lock");
            assert!(
                write_blocked,
                "Mutations must be excluded during backend I/O"
            );
            assert!(!calls.lock().unwrap().iter().any(|call| call == "watch"));
            if capture {
                vfs.finish_observation().unwrap();
            }
        }
    }

    #[test]
    fn watched_io_holds_exclusive_lock_through_registration() {
        for (operation, block_watch) in
            (0..4).flat_map(|operation| [false, true].map(|block_watch| (operation, block_watch)))
        {
            let (entered_tx, entered_rx) = crossbeam_channel::unbounded();
            let (release_tx, release_rx) = crossbeam_channel::unbounded();
            let mut backend = ReadProbe::new();
            let calls = Arc::clone(&backend.calls);
            backend.block_watch = block_watch;
            backend.gate = Some((entered_tx, release_rx));
            let vfs = Arc::new(Vfs::new(backend));
            let worker_vfs = Arc::clone(&vfs);
            let worker = thread::spawn(move || read_operation(&worker_vfs, operation));
            let entered = entered_rx.recv_timeout(Duration::from_secs(5)).is_ok();
            let read_blocked = vfs.inner.try_read().is_err();
            let write_blocked = vfs.inner.try_write().is_err();
            release_tx.send(()).unwrap();
            worker.join().unwrap();
            assert!(entered);
            assert!(read_blocked);
            assert!(write_blocked);
            vfs.write("file", "updated").unwrap();
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 3);
            assert_eq!(&calls[1..], &["watch", "write"]);
        }
    }

    #[test]
    fn explicit_vfs_lock_remains_exclusive_and_supports_batches() {
        let vfs = Vfs::new(ReadProbe::new());
        let mut locked = vfs.lock();
        locked.set_watch_enabled(false);
        assert!(vfs.inner.try_read().is_err());
        assert!(vfs.inner.try_write().is_err());
        locked.write("file", "updated").unwrap();
        assert_eq!(locked.read("file").unwrap().as_slice(), b"updated");
        assert!(locked.metadata("file").unwrap().is_file());
        assert_eq!(locked.read_dir("dir").unwrap().count(), 0);
        assert_eq!(locked.normalize("file").unwrap(), PathBuf::from("file"));
        drop(locked);
        assert_eq!(vfs.read_to_string("file").unwrap().as_str(), "updated");
    }

    #[test]
    fn watching_and_read_errors_preserve_order_and_enablement() {
        let mut backend = ReadProbe::new();
        backend.watch_error = true;
        let calls = Arc::clone(&backend.calls);
        let vfs = Vfs::new(backend);
        assert_eq!(
            vfs.read("file").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            vfs.read_to_string("invalid").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            vfs.read_dir("dir").err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        calls.lock().unwrap().clear();
        assert_eq!(
            vfs.read("missing").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(*calls.lock().unwrap(), ["read"]);

        vfs.set_watch_enabled(false);
        calls.lock().unwrap().clear();
        assert_eq!(
            vfs.read_to_string("invalid").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(vfs.read_to_string("file").unwrap().as_str(), "hello\r\n");
        assert_eq!(vfs.read_dir("dir").unwrap().count(), 0);
        assert_eq!(*calls.lock().unwrap(), ["read", "read", "read_dir"]);
        vfs.set_watch_enabled(true);
        assert_eq!(
            vfs.read("file").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn invalid_utf8_is_watched_and_remove_events_unwatch() {
        let backend = ReadProbe::new();
        let calls = Arc::clone(&backend.calls);
        let mut external_fs = backend.fs.clone();
        let vfs = Vfs::new(backend);
        assert_eq!(
            vfs.read_to_string("invalid").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(*calls.lock().unwrap(), ["read", "watch"]);
        calls.lock().unwrap().clear();

        let receiver = vfs.event_receiver();
        external_fs.raise_event(VfsEvent::Remove(PathBuf::from("file")));
        let event = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&event, VfsEvent::Remove(path) if path == Path::new("file")));
        vfs.commit_event(&event).unwrap();
        assert_eq!(*calls.lock().unwrap(), ["unwatch"]);
        assert!(vfs.exists("file").unwrap());
        vfs.remove_file("file").unwrap();
        assert!(!vfs.exists("file").unwrap());
    }

    #[test]
    fn committing_a_batch_rearms_created_and_moved_paths_and_retires_removals() {
        let backend = ReadProbe::new();
        let calls = Arc::clone(&backend.calls);
        let vfs = Vfs::new(backend);
        vfs.commit_event(&VfsEvent::Batch(vec![
            VfsEvent::Create(PathBuf::from("created")),
            VfsEvent::Remove(PathBuf::from("first")),
            VfsEvent::Batch(vec![
                VfsEvent::Write(PathBuf::from("written")),
                VfsEvent::Remove(PathBuf::from("second")),
            ]),
            VfsEvent::Rename {
                from: PathBuf::from("old"),
                to: PathBuf::from("new"),
                identity: None,
            },
        ]))
        .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            ["unwatch", "watch", "unwatch", "unwatch", "unwatch", "watch"]
        );
    }

    #[test]
    fn virtual_backends_have_no_native_file_identity() {
        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot("file", VfsSnapshot::file("hello"))
            .unwrap();
        assert_eq!(backend.file_identity(Path::new("file")).unwrap(), None);
        let vfs = Vfs::new(backend);
        assert_eq!(vfs.file_identity("file").unwrap(), None);
        assert_eq!(vfs.file_identity("missing").unwrap(), None);
        assert_eq!(
            Vfs::new(NoopBackend::new()).file_identity("file").unwrap(),
            None
        );
    }

    #[test]
    fn noop_errors_are_unchanged_without_watching() {
        let vfs = Vfs::new(NoopBackend::new());
        vfs.set_watch_enabled(false);
        assert_eq!(vfs.read("file").unwrap_err().kind(), io::ErrorKind::Other);
        assert_eq!(
            vfs.read_to_string("file").unwrap_err().kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            vfs.read_dir("dir").err().unwrap().kind(),
            io::ErrorKind::Other
        );
        assert_eq!(vfs.exists("file").unwrap_err().kind(), io::ErrorKind::Other);
        assert_eq!(
            vfs.metadata("file").unwrap_err().kind(),
            io::ErrorKind::Other
        );
        assert_eq!(
            vfs.canonicalize("file").unwrap_err().kind(),
            io::ErrorKind::Other
        );
    }

    #[test]
    fn absolute_paths_follow_the_backend_namespace() {
        let virtual_fs = Vfs::new(InMemoryFs::new());
        assert!(virtual_fs
            .lock()
            .is_absolute_path(Path::new("/project/file.lua")));
        assert!(!virtual_fs
            .lock()
            .is_absolute_path(Path::new("project/file.lua")));
        let native = Vfs::new(StdBackend::new().unwrap());
        for path in [
            Path::new("/project/file.lua"),
            Path::new("relative/file.lua"),
        ] {
            assert_eq!(native.lock().is_absolute_path(path), path.is_absolute());
        }
        #[cfg(windows)]
        {
            assert!(!native
                .lock()
                .is_absolute_path(Path::new(r"\project\file.lua")));
            assert!(!native
                .lock()
                .is_absolute_path(Path::new(r"C:project\file.lua")));
            assert!(native
                .lock()
                .is_absolute_path(Path::new(r"C:\project\file.lua")));
        }
    }

    #[test]
    fn observation_keeps_exact_raw_bytes_before_string_transformations() {
        for watch in [false, true] {
            let backend = ReadProbe::new();
            let reads = Arc::clone(&backend.read_paths);
            let vfs = Vfs::new(backend);
            vfs.set_watch_enabled(watch);
            vfs.begin_observation().unwrap();
            let bytes = vfs.read("file").unwrap();
            assert_eq!(vfs.read_to_string("file").unwrap().as_str(), "hello\r\n");
            assert_eq!(
                vfs.read_to_string_lf_normalized("file").unwrap().as_str(),
                "hello\n"
            );
            assert_eq!(
                vfs.read_to_string("invalid").unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            let observation = vfs.finish_observation().unwrap();
            let captured = observation.file_bytes(Path::new("file")).unwrap();
            assert!(Arc::ptr_eq(&bytes, &captured));
            assert_eq!(captured.as_slice(), b"hello\r\n");
            assert_eq!(
                observation
                    .file_bytes(Path::new("invalid"))
                    .unwrap()
                    .as_slice(),
                &[0xff]
            );
            assert_eq!(reads.lock().unwrap().len(), 4);
            observation.validate(&vfs).unwrap();
        }
    }

    #[test]
    fn observation_retains_observed_case_aliases_in_complete_parent_listings() {
        let directory = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        let original = root.join("UPPER.meta.jsonc");
        let alias = root.join("Upper.meta.jsonc");
        std::fs::write(&original, b"original").unwrap();
        let alias_exists = std::fs::metadata(&alias).is_ok();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        vfs.read_dir(&root)
            .unwrap()
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        vfs.read(&original).unwrap();
        if alias_exists {
            vfs.read(&alias).unwrap();
        } else {
            assert_eq!(
                vfs.read(&alias).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
        let observation = vfs.finish_observation().unwrap();
        observation.validate(&vfs).unwrap();
        assert_eq!(
            observation.snapshot_tree(&alias).unwrap(),
            alias_exists.then(|| VfsSnapshot::file(b"original".to_vec()))
        );
        std::fs::write(&original, b"concurrent").unwrap();
        assert!(observation.validate(&vfs).is_err());
    }

    #[test]
    fn observation_refuses_repeated_byte_drift_and_ends_failed_scopes() {
        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot("file", VfsSnapshot::file("first"))
            .unwrap();
        let vfs = Vfs::new(backend.clone());
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        assert_eq!(
            vfs.begin_observation().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        vfs.read("file").unwrap();
        backend.write(Path::new("file"), b"second").unwrap();
        assert_eq!(
            vfs.read("file").unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        backend.write(Path::new("file"), b"first").unwrap();
        assert_eq!(
            vfs.read("file").unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            vfs.finish_observation().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            vfs.finish_observation().unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        vfs.begin_observation().unwrap();
        vfs.read("file").unwrap();
        vfs.finish_observation().unwrap().validate(&vfs).unwrap();
    }

    #[test]
    fn observation_finish_does_not_reread_or_validate_later_state() {
        let backend = ReadProbe::new();
        let calls = Arc::clone(&backend.calls);
        let mut external = backend.fs.clone();
        let vfs = Vfs::new(backend);
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        vfs.read("file").unwrap();
        external.write(Path::new("file"), b"changed").unwrap();
        calls.lock().unwrap().clear();
        let observation = vfs.finish_observation().unwrap();
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(
            observation
                .file_bytes(Path::new("file"))
                .unwrap()
                .as_slice(),
            b"hello\r\n"
        );
        assert_eq!(
            observation.validate(&vfs).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        vfs.read("invalid").unwrap();
        assert_eq!(
            observation
                .metadata(Path::new("invalid"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn observation_captures_kinds_and_rejects_kind_drift() {
        for repeated in [false, true] {
            let mut backend = InMemoryFs::new();
            backend
                .load_snapshot("entry", VfsSnapshot::file("data"))
                .unwrap();
            let vfs = Vfs::new(backend.clone());
            vfs.set_watch_enabled(false);
            vfs.begin_observation().unwrap();
            vfs.metadata("entry").unwrap();
            backend.remove_file(Path::new("entry")).unwrap();
            backend.create_dir(Path::new("entry")).unwrap();
            if repeated {
                assert_eq!(
                    vfs.read_dir("entry").err().unwrap().kind(),
                    io::ErrorKind::WouldBlock
                );
                assert!(vfs.finish_observation().is_err());
            } else {
                let observation = vfs.finish_observation().unwrap();
                assert!(observation
                    .metadata(Path::new("entry"))
                    .unwrap()
                    .unwrap()
                    .is_file());
                assert!(observation.snapshot_tree(Path::new("entry")).is_err());
                assert_eq!(
                    observation.validate(&vfs).unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
            }
        }
    }

    #[test]
    fn observation_proves_absence_only_from_reads_or_complete_parent_listings() {
        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot(
                "root",
                VfsSnapshot::dir([
                    ("present", VfsSnapshot::file("data")),
                    ("nested", VfsSnapshot::empty_dir()),
                ]),
            )
            .unwrap();
        let vfs = Vfs::new(backend.clone());
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        // Deliberately do not consume the returned iterator.
        drop(vfs.read_dir("root").unwrap());
        assert!(vfs.exists("root/present").unwrap());
        assert!(!vfs.exists("missing_exists").unwrap());
        assert!(vfs.metadata("missing_metadata").is_err());
        assert!(vfs.read("missing_read").is_err());
        assert!(vfs.read_dir("missing_directory").is_err());
        assert!(vfs.canonicalize("missing_canonical").is_err());
        let observation = vfs.finish_observation().unwrap();
        for path in [
            "root/missing",
            "root/missing/deep/file",
            "missing_exists",
            "missing_metadata",
            "missing_read",
            "missing_directory",
            "missing_canonical",
        ] {
            assert_eq!(observation.metadata(Path::new(path)).unwrap(), None);
            assert_eq!(observation.snapshot_tree(Path::new(path)).unwrap(), None);
            assert_eq!(
                observation.file_bytes(Path::new(path)).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
        }
        for path in [
            "unobserved",
            "root/present",
            "root/nested/missing",
            "root/../outside",
            "missing_exists/unobserved",
        ] {
            assert_eq!(
                observation.metadata(Path::new(path)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        observation.validate(&vfs).unwrap();
        backend
            .write(Path::new("missing_exists"), b"created")
            .unwrap();
        assert!(observation.validate(&vfs).is_err());
    }

    #[test]
    fn validation_excludes_only_owned_state_without_granting_unread_tree_evidence() {
        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot(
                "root",
                VfsSnapshot::dir([
                    ("code", VfsSnapshot::file("source")),
                    (
                        ".rojo",
                        VfsSnapshot::dir([("unread", VfsSnapshot::file("private"))]),
                    ),
                ]),
            )
            .unwrap();
        let vfs = Vfs::new(backend.clone());
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        drop(vfs.read_dir("root").unwrap());
        vfs.read("root/code").unwrap();
        assert_eq!(
            vfs.observation_directories().unwrap(),
            [PathBuf::from("root")]
        );
        let observation = vfs
            .finish_observation()
            .unwrap()
            .excluding_validation_subtree(PathBuf::from("root/.rojo"));
        assert!(vfs.observation_directories().is_err());
        backend.remove_dir_all(Path::new("root/.rojo")).unwrap();
        observation.validate(&vfs).unwrap();
        backend.create_dir(Path::new("root/.rojo")).unwrap();
        backend
            .write(Path::new("root/.rojo/journal"), b"owned state")
            .unwrap();
        observation.validate(&vfs).unwrap();
        assert!(observation.snapshot_tree(Path::new("root")).is_err());
        assert!(observation
            .file_bytes(Path::new("root/.rojo/unread"))
            .is_err());
        backend
            .write(Path::new("root/other"), b"concurrent")
            .unwrap();
        assert!(observation.validate(&vfs).is_err());
    }

    #[test]
    fn observation_detects_sibling_creation_deletion_and_repeated_listing_drift() {
        for create in [false, true] {
            for repeated in [false, true] {
                let mut backend = InMemoryFs::new();
                backend
                    .load_snapshot(
                        "root",
                        VfsSnapshot::dir([("child", VfsSnapshot::file("data"))]),
                    )
                    .unwrap();
                let vfs = Vfs::new(backend.clone());
                vfs.set_watch_enabled(false);
                vfs.begin_observation().unwrap();
                drop(vfs.read_dir("root").unwrap());
                if create {
                    backend.write(Path::new("root/sibling"), b"new").unwrap();
                } else {
                    backend.remove_file(Path::new("root/child")).unwrap();
                }
                if repeated {
                    assert_eq!(
                        vfs.read_dir("root").err().unwrap().kind(),
                        io::ErrorKind::WouldBlock
                    );
                    assert!(vfs.finish_observation().is_err());
                } else {
                    assert_eq!(
                        vfs.finish_observation()
                            .unwrap()
                            .validate(&vfs)
                            .unwrap_err()
                            .kind(),
                        io::ErrorKind::WouldBlock
                    );
                }
            }
        }
    }

    #[test]
    fn observation_refuses_cross_operation_listing_inconsistency() {
        for listing_first in [false, true] {
            let mut backend = InMemoryFs::new();
            backend
                .load_snapshot("root", VfsSnapshot::empty_dir())
                .unwrap();
            let vfs = Vfs::new(backend.clone());
            vfs.set_watch_enabled(false);
            vfs.begin_observation().unwrap();
            if listing_first {
                drop(vfs.read_dir("root").unwrap());
                backend.write(Path::new("root/child"), b"new").unwrap();
                vfs.read("root/child").unwrap();
            } else {
                assert!(!vfs.exists("root/child").unwrap());
                backend.write(Path::new("root/child"), b"new").unwrap();
                drop(vfs.read_dir("root").unwrap());
            }
            assert_eq!(
                vfs.finish_observation().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
    }

    #[test]
    fn observation_never_reads_ignored_files_or_synthesizes_incomplete_trees() {
        let mut backend = ReadProbe::new();
        let tree = VfsSnapshot::dir([
            ("known", VfsSnapshot::file("known\r\n")),
            ("ignored", VfsSnapshot::file("private")),
            (
                "nested",
                VfsSnapshot::dir([("child", VfsSnapshot::file("nested"))]),
            ),
        ]);
        backend.fs.load_snapshot("root", tree.clone()).unwrap();
        let mut external = backend.fs.clone();
        let reads = Arc::clone(&backend.read_paths);
        let vfs = Vfs::new(backend);
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        drop(vfs.read_dir("root").unwrap());
        vfs.read("root/known").unwrap();
        vfs.metadata("root/ignored").unwrap();
        vfs.metadata("root/nested").unwrap();
        let incomplete = vfs.finish_observation().unwrap();
        assert!(incomplete.snapshot_tree(Path::new("root")).is_err());
        assert!(incomplete.snapshot_tree(Path::new("root/nested")).is_err());
        external
            .write(Path::new("root/ignored"), b"changed")
            .unwrap();
        incomplete.validate(&vfs).unwrap();
        assert_eq!(
            *reads.lock().unwrap(),
            [PathBuf::from("root/known"), PathBuf::from("root/known")]
        );
        external
            .write(Path::new("root/ignored"), b"private")
            .unwrap();
        vfs.begin_observation().unwrap();
        drop(vfs.read_dir("root").unwrap());
        drop(vfs.read_dir("root/nested").unwrap());
        for path in ["root/known", "root/ignored", "root/nested/child"] {
            vfs.read(path).unwrap();
        }
        let complete = vfs.finish_observation().unwrap();
        assert_eq!(
            complete.clone().snapshot_tree(Path::new("root")).unwrap(),
            Some(tree)
        );
        complete.validate(&vfs).unwrap();
    }

    #[test]
    fn observation_covers_explicit_vfs_lock_routes() {
        let vfs = Vfs::new(ReadProbe::new());
        vfs.begin_observation().unwrap();
        {
            let mut locked = vfs.lock();
            locked.set_watch_enabled(false);
            locked.read("file").unwrap();
            locked.metadata("invalid").unwrap();
            drop(locked.read_dir("dir").unwrap());
            assert!(!locked.exists("missing").unwrap());
            assert_eq!(locked.normalize("file").unwrap(), PathBuf::from("file"));
        }
        let observation = vfs.finish_observation().unwrap();
        assert_eq!(
            observation
                .file_bytes(Path::new("file"))
                .unwrap()
                .as_slice(),
            b"hello\r\n"
        );
        assert!(observation
            .metadata(Path::new("invalid"))
            .unwrap()
            .unwrap()
            .is_file());
        assert_eq!(
            observation.snapshot_tree(Path::new("dir")).unwrap(),
            Some(VfsSnapshot::empty_dir())
        );
        assert_eq!(observation.metadata(Path::new("missing")).unwrap(), None);
        observation.validate(&vfs).unwrap();
    }

    #[test]
    fn observation_checks_canonical_results_for_drift() {
        let vfs = Vfs::new(ReadProbe::new());
        vfs.begin_observation().unwrap();
        assert_eq!(
            vfs.canonicalize("dir/../file").unwrap(),
            PathBuf::from("file")
        );
        vfs.finish_observation().unwrap().validate(&vfs).unwrap();

        for repeated in [false, true] {
            let backend = ReadProbe::new();
            let canonical = Arc::clone(&backend.canonical_override);
            let vfs = Vfs::new(backend);
            vfs.set_watch_enabled(false);
            vfs.begin_observation().unwrap();
            vfs.canonicalize("file").unwrap();
            *canonical.lock().unwrap() = Some(PathBuf::from("different"));
            if repeated {
                assert_eq!(
                    vfs.canonicalize("file").unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                assert!(vfs.finish_observation().is_err());
            } else {
                assert_eq!(
                    vfs.finish_observation()
                        .unwrap()
                        .validate(&vfs)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::WouldBlock
                );
            }
        }
    }

    #[test]
    fn observation_materializes_listings_but_disabled_mode_keeps_iterator_errors_lazy() {
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::NotFound] {
            for locked in [false, true] {
                let mut backend = ReadProbe::new();
                backend.directory_error = Some(kind);
                let vfs = Vfs::new(backend);
                vfs.set_watch_enabled(false);
                let mut dir = if locked {
                    vfs.lock().read_dir("dir")
                } else {
                    vfs.read_dir("dir")
                }
                .unwrap();
                assert_eq!(dir.next().unwrap().err().unwrap().kind(), kind);
                vfs.begin_observation().unwrap();
                let result = if locked {
                    vfs.lock().read_dir("dir")
                } else {
                    vfs.read_dir("dir")
                };
                assert_eq!(result.err().unwrap().kind(), kind);
                let observation = vfs.finish_observation().unwrap();
                assert_eq!(
                    observation.metadata(Path::new("dir")).unwrap_err().kind(),
                    io::ErrorKind::InvalidInput
                );
            }
        }
        let vfs = Vfs::new(NoopBackend::new());
        vfs.begin_observation().unwrap();
        assert_eq!(
            vfs.metadata("file").unwrap_err().kind(),
            io::ErrorKind::Other
        );
        assert!(vfs
            .finish_observation()
            .unwrap()
            .metadata(Path::new("file"))
            .is_err());
    }

    /// https://github.com/rojo-rbx/rojo/issues/899
    #[test]
    fn read_to_string_lf_normalized_keeps_trailing_newline() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot("test", VfsSnapshot::file("bar\r\nfoo\r\n\r\n"))
            .unwrap();

        let vfs = Vfs::new(imfs);

        assert_eq!(
            vfs.read_to_string_lf_normalized("test").unwrap().as_str(),
            "bar\nfoo\n\n"
        );
    }

    /// https://github.com/rojo-rbx/rojo/issues/1200
    #[test]
    fn canonicalize_in_memory_success() {
        let mut imfs = InMemoryFs::new();
        let contents = "Lorem ipsum dolor sit amet.".to_string();

        imfs.load_snapshot("/test/file.txt", VfsSnapshot::file(contents.to_string()))
            .unwrap();

        let vfs = Vfs::new(imfs);

        assert_eq!(
            vfs.canonicalize("/test/nested/../file.txt").unwrap(),
            PathBuf::from("/test/file.txt")
        );
        assert_eq!(
            vfs.read_to_string(vfs.canonicalize("/test/nested/../file.txt").unwrap())
                .unwrap()
                .to_string(),
            contents.to_string()
        );
    }

    #[test]
    fn canonicalize_in_memory_missing_errors() {
        let imfs = InMemoryFs::new();
        let vfs = Vfs::new(imfs);

        let err = vfs.canonicalize("test").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn canonicalize_std_backend_success() {
        let contents = "Lorem ipsum dolor sit amet.".to_string();
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("file.txt");
        fs_err::write(&file_path, &contents).unwrap();

        let vfs = Vfs::new(StdBackend::new().unwrap());
        let canonicalized = vfs.canonicalize(&file_path).unwrap();
        assert_eq!(canonicalized, dunce::canonicalize(&file_path).unwrap());
        assert_eq!(
            vfs.read_to_string(&canonicalized).unwrap().to_string(),
            contents.to_string()
        );
    }

    #[test]
    #[cfg(windows)]
    fn canonicalize_std_backend_not_verbatim() {
        use std::path::{Component, Prefix};

        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("file.txt");
        fs_err::write(&file_path, "hello").unwrap();

        let vfs = Vfs::new(StdBackend::new().unwrap());
        let canonicalized = vfs.canonicalize(&file_path).unwrap();

        let is_verbatim = matches!(
            canonicalized.components().next(),
            Some(Component::Prefix(prefix)) if matches!(
                prefix.kind(),
                Prefix::Verbatim(_) | Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _)
            )
        );
        assert!(
            !is_verbatim,
            "expected a non-verbatim path, got {:?}",
            canonicalized
        );

        // Joining a relative parent path must preserve the `..` segment. On a
        // verbatim path Rust would drop it lexically, which is the root cause
        // of the bug.
        let joined = canonicalized.join("..").join("sibling");
        assert!(
            joined.components().any(|c| c == Component::ParentDir),
            "`..` should be preserved when joining onto {:?}",
            canonicalized
        );
    }

    #[test]
    fn canonicalize_std_backend_missing_errors() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("test");

        let vfs = Vfs::new(StdBackend::new().unwrap());
        let err = vfs.canonicalize(&file_path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
