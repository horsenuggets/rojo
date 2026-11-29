use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{
    EntrySummary, IoResultExt, Metadata, NameList, ReadDir, SnapshotMismatch, Vfs, VfsInner,
    VfsSnapshot,
};

/// Immutable evidence from an explicitly scoped set of Vfs reads.
///
/// Paths use the exact backend namespace supplied to the read operations. This is not
/// a recursive filesystem snapshot. Unread files and unlisted directories cannot be
/// synthesized, and validation never traverses beyond the recorded shallow listings.
#[derive(Clone, Debug, Default)]
pub struct VfsObservation {
    entries: BTreeMap<PathBuf, Evidence>,
    validation_exclusions: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
struct Evidence {
    present: bool,
    exists: Option<bool>,
    metadata: Option<Metadata>,
    bytes: Option<Arc<Vec<u8>>>,
    children: Option<Vec<PathBuf>>,
    canonical: Option<Option<PathBuf>>,
}

#[derive(Default)]
pub(crate) struct ObservationRecorder {
    observation: VfsObservation,
    // The first disagreement is kept so the sealing refusal can still explain it.
    inconsistent: Option<(PathBuf, Mismatch)>,
}

/// One kind of recorded evidence, named in repeated-read disagreements.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    Existence,
    Kind,
    Bytes,
    Listing,
    Canonical,
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Existence => "existence",
            Self::Kind => "entry kind",
            Self::Bytes => "file bytes",
            Self::Listing => "directory listing",
            Self::Canonical => "canonical path",
        })
    }
}

/// Why recorded evidence contradicts itself or the current backend state.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Mismatch {
    Repeated(Field),
    EarlierDisagreement,
    MissingFromParentListing,
    AncestorAbsent,
    AncestorIsFile,
    ListedChildAbsent,
    Existence {
        expected: bool,
    },
    /// Kind or byte disagreements, summarized without contents.
    Entry(SnapshotMismatch),
    Listing {
        expected: usize,
        found: Option<usize>,
        added: NameList,
        missing: NameList,
    },
    Canonical {
        expected: bool,
        found: bool,
    },
}

fn presence(present: bool) -> &'static str {
    if present {
        "present"
    } else {
        "absent"
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repeated(field) => write!(f, "repeated reads disagreed on {field}"),
            Self::EarlierDisagreement => {
                write!(f, "an earlier read in this observation disagreed")
            }
            Self::MissingFromParentListing => {
                write!(f, "observed present, but missing from its parent's listing")
            }
            Self::AncestorAbsent => {
                write!(f, "observed absent, but a descendant was observed present")
            }
            Self::AncestorIsFile => {
                write!(
                    f,
                    "observed as a file, but a descendant was observed present"
                )
            }
            Self::ListedChildAbsent => {
                write!(f, "listed by its parent directory, but observed absent")
            }
            Self::Existence { expected } => write!(
                f,
                "existence changed; expected {}, found {}",
                presence(*expected),
                presence(!expected)
            ),
            Self::Entry(mismatch) => write!(f, "{mismatch}"),
            Self::Listing {
                expected,
                found,
                added,
                missing,
            } => {
                write!(f, "directory listing changed")?;
                for (label, names) in [("added", added), ("missing", missing)] {
                    if !names.is_empty() {
                        write!(f, "; {label} {names}")?;
                    }
                }
                let entries = |count: usize| {
                    format!("{count} {}", if count == 1 { "entry" } else { "entries" })
                };
                match found {
                    Some(found) => write!(
                        f,
                        "; expected {}, found {}",
                        entries(*expected),
                        entries(*found)
                    ),
                    None => write!(f, "; expected {}, found absent", entries(*expected)),
                }
            }
            Self::Canonical { expected, found } if expected == found => {
                write!(f, "canonical path now resolves elsewhere")
            }
            Self::Canonical { expected, found } => write!(
                f,
                "canonical path changed; expected {}, found {}",
                presence(*expected),
                presence(*found)
            ),
        }
    }
}

/// Evidence a synthesized answer needed but no read in the scope recorded.
#[derive(Clone, Copy, Debug)]
enum Missing {
    Bytes,
    Canonical,
    Kind,
    Listing,
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bytes => "file bytes were not recorded",
            Self::Canonical => "canonical path for a present entry was not recorded",
            Self::Kind => "entry kind was not recorded",
            Self::Listing => "directory listing was not recorded",
        })
    }
}

fn changed(path: &Path, reason: Mismatch) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        format!(
            "Filesystem observation changed at \"{}\" ({reason}).",
            path.display()
        ),
    )
}

fn unobserved(path: &Path, missing: Missing) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "Insufficient filesystem evidence for \"{}\" ({missing}).",
            path.display()
        ),
    )
}

fn kind(metadata: Option<Metadata>) -> EntrySummary {
    match metadata {
        None => EntrySummary::Absent,
        Some(metadata) if metadata.is_file() => EntrySummary::File(None),
        Some(_) => EntrySummary::Dir(None),
    }
}

// Both listings are sorted, so large directories stay cheap to compare on refusal.
fn names(paths: &[PathBuf], others: &[PathBuf]) -> NameList {
    let mut names = NameList::default();
    for path in paths
        .iter()
        .filter(|path| others.binary_search(path).is_err())
    {
        names.record(|| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            crate::mismatch::diagnostic_path([name.to_str().unwrap_or("")])
        });
    }
    names
}

fn merge<T: PartialEq>(target: &mut Option<T>, value: Option<T>) -> bool {
    match (target.as_ref(), value) {
        (Some(old), Some(new)) => old == &new,
        (None, Some(new)) => {
            *target = Some(new);
            true
        }
        _ => true,
    }
}

impl ObservationRecorder {
    fn record(&mut self, path: &Path, evidence: Evidence) -> io::Result<()> {
        if self.inconsistent.is_some() {
            return Err(changed(path, Mismatch::EarlierDisagreement));
        }
        if let Some(old) = self.observation.entries.get_mut(path) {
            // Merge in the same order as before, stopping at the first disagreement,
            // so the refusal names exactly the field that failed.
            let field =
                if old.present != evidence.present || !merge(&mut old.exists, evidence.exists) {
                    Some(Field::Existence)
                } else if !merge(&mut old.metadata, evidence.metadata) {
                    Some(Field::Kind)
                } else if !merge(&mut old.bytes, evidence.bytes) {
                    Some(Field::Bytes)
                } else if !merge(&mut old.children, evidence.children) {
                    Some(Field::Listing)
                } else if !merge(&mut old.canonical, evidence.canonical) {
                    Some(Field::Canonical)
                } else {
                    None
                };
            if let Some(field) = field {
                let reason = Mismatch::Repeated(field);
                self.inconsistent = Some((path.to_owned(), reason.clone()));
                return Err(changed(path, reason));
            }
        } else {
            self.observation.entries.insert(path.to_owned(), evidence);
        }
        Ok(())
    }

    fn finish(self) -> io::Result<VfsObservation> {
        if let Some((path, reason)) = self.inconsistent {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "Filesystem observation contains inconsistent reads ({reason} at \"{}\").",
                    path.display()
                ),
            ));
        }
        // A listing can contradict a read made before or after it, even when neither
        // operation was repeated. Check those cross-operation claims before sealing.
        for (path, evidence) in &self.observation.entries {
            if evidence.present {
                if self.observation.absent_from_parent(path) {
                    return Err(changed(path, Mismatch::MissingFromParentListing));
                }
                for parent in path.ancestors().skip(1) {
                    if let Some(entry) = self.observation.entries.get(parent) {
                        if !entry.present {
                            return Err(changed(parent, Mismatch::AncestorAbsent));
                        }
                        if entry.metadata.is_some_and(|metadata| metadata.is_file()) {
                            return Err(changed(parent, Mismatch::AncestorIsFile));
                        }
                    }
                }
            }
            if let Some(children) = &evidence.children {
                for child in children {
                    if self.observation.is_absent(child) {
                        return Err(changed(child, Mismatch::ListedChildAbsent));
                    }
                }
            }
        }
        Ok(self.observation)
    }
}

impl VfsObservation {
    /// Exclude coordinator-owned state from validation only. Captured bytes and tree
    /// synthesis remain unchanged; this never grants evidence for unread content.
    pub fn excluding_validation_subtree(mut self, path: PathBuf) -> Self {
        self.validation_exclusions.push(path);
        self
    }

    fn validates_path(&self, path: &Path) -> bool {
        !self
            .validation_exclusions
            .iter()
            .any(|excluded| path.starts_with(excluded))
    }

    fn is_absent(&self, path: &Path) -> bool {
        self.entries.get(path).is_some_and(|entry| !entry.present) || self.absent_from_parent(path)
    }

    fn absent_from_parent(&self, path: &Path) -> bool {
        // Never infer absence across `..` or other namespace-changing components.
        if !matches!(path.components().next_back(), Some(Component::Normal(_))) {
            return false;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        if let Some(entry) = self.entries.get(parent) {
            if let Some(children) = &entry.children {
                if children
                    .binary_search_by(|child| child.as_path().cmp(path))
                    .is_ok()
                {
                    return false;
                }
                if let Some(Some(canonical)) = self
                    .entries
                    .get(path)
                    .and_then(|entry| entry.canonical.as_ref())
                {
                    let parent = entry.canonical.as_ref().and_then(|value| value.as_ref());
                    if children.iter().any(|child| {
                        child == canonical
                            || parent
                                .zip(child.file_name())
                                .is_some_and(|(parent, name)| parent.join(name) == *canonical)
                    }) {
                        return false;
                    }
                }
                return true;
            }
        }
        self.absent_from_parent(parent)
    }

    /// Return captured raw bytes, without decoding, normalization, or backend I/O.
    /// Missing paths return NotFound; present but unread paths return InvalidInput.
    pub fn file_bytes(&self, path: &Path) -> io::Result<Arc<Vec<u8>>> {
        if self.is_absent(path) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Observed path is absent.",
            ));
        }
        self.entries
            .get(path)
            .and_then(|entry| entry.bytes.clone())
            .ok_or_else(|| unobserved(path, Missing::Bytes))
    }

    /// Return the observed kind, or proven absence. Existence alone does not prove kind.
    pub fn metadata(&self, path: &Path) -> io::Result<Option<Metadata>> {
        if self.is_absent(path) {
            return Ok(None);
        }
        self.entries
            .get(path)
            .and_then(|entry| entry.metadata)
            .map(Some)
            .ok_or_else(|| unobserved(path, Missing::Kind))
    }

    /// Iterate the entry and canonical paths of files whose bytes were read in this
    /// observation, without exposing contents or performing backend I/O. Shallow
    /// listings, metadata-only reads and later backend changes add no read files.
    pub fn read_file_paths(&self) -> impl Iterator<Item = (&Path, &Path)> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.bytes.is_some())
            .map(|(path, entry)| {
                let canonical = entry
                    .canonical
                    .as_ref()
                    .and_then(|path| path.as_deref())
                    .expect("Read files have captured canonical paths.");
                (path.as_path(), canonical)
            })
    }

    /// Return the canonical path recorded when an observed entry was read.
    pub fn canonical_path(&self, path: &Path) -> io::Result<PathBuf> {
        self.entries
            .get(path)
            .and_then(|entry| entry.canonical.clone().flatten())
            .ok_or_else(|| unobserved(path, Missing::Canonical))
    }

    /// Synthesize a complete tree exclusively from captured evidence.
    /// Every listed child needs raw bytes or a complete, recursively observed listing.
    pub fn snapshot_tree(&self, path: &Path) -> io::Result<Option<VfsSnapshot>> {
        let Some(metadata) = self.metadata(path)? else {
            return Ok(None);
        };
        if metadata.is_file() {
            return Ok(Some(VfsSnapshot::file(
                self.file_bytes(path)?.as_ref().clone(),
            )));
        }
        let children = self
            .entries
            .get(path)
            .and_then(|entry| entry.children.as_ref())
            .ok_or_else(|| unobserved(path, Missing::Listing))?;
        let mut snapshots = BTreeMap::new();
        for child in children {
            let name = child
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Observed name is not UTF-8.")
                })?;
            let snapshot = self
                .snapshot_tree(child)?
                .ok_or_else(|| changed(child, Mismatch::ListedChildAbsent))?;
            snapshots.insert(name.to_owned(), snapshot);
        }
        Ok(Some(VfsSnapshot::Dir {
            children: snapshots,
        }))
    }

    /// Compare recorded bytes, kinds, shallow listings, existence and canonical paths.
    /// This does not add watches, record more evidence, or read ignored descendants.
    /// Like ordinary filesystem reads, validation is not an atomic filesystem lock.
    pub fn validate(&self, vfs: &Vfs) -> io::Result<()> {
        let inner = vfs.inner.read().unwrap();
        let backend = inner.backend.as_ref();
        for (path, entry) in &self.entries {
            if !self.validates_path(path) {
                continue;
            }
            if let Some(expected) = entry.exists {
                let present = backend.exists(path).with_not_found()?.unwrap_or(false);
                if present != expected {
                    return Err(changed(path, Mismatch::Existence { expected }));
                }
            }
            if let Some(metadata) = entry.metadata {
                let found = backend.metadata(path).with_not_found()?;
                if found != Some(metadata) {
                    let (expected, found) = (kind(Some(metadata)), kind(found));
                    let mismatch = if found == EntrySummary::Absent {
                        SnapshotMismatch::Presence { expected, found }
                    } else {
                        SnapshotMismatch::Kind { expected, found }
                    };
                    return Err(changed(path, Mismatch::Entry(mismatch)));
                }
            }
            if let Some(bytes) = &entry.bytes {
                let found = backend.read(path).with_not_found()?;
                if found.as_ref() != Some(bytes.as_ref()) {
                    let mismatch =
                        SnapshotMismatch::of_bytes(Some(bytes.as_slice()), found.as_deref());
                    return Err(changed(path, Mismatch::Entry(mismatch)));
                }
            }
            if let Some(children) = &entry.children {
                let actual = backend.read_dir(path).with_not_found()?;
                let Some(actual) = actual else {
                    return Err(changed(
                        path,
                        Mismatch::Listing {
                            expected: children.len(),
                            found: None,
                            added: NameList::default(),
                            missing: NameList::default(),
                        },
                    ));
                };
                let mut paths = actual
                    .map(|entry| entry.map(|entry| entry.path))
                    .collect::<io::Result<Vec<_>>>()?;
                paths.retain(|path| self.validates_path(path));
                paths.sort();
                let expected: Vec<_> = children
                    .iter()
                    .filter(|path| self.validates_path(path))
                    .cloned()
                    .collect();
                if paths != expected {
                    return Err(changed(
                        path,
                        Mismatch::Listing {
                            expected: expected.len(),
                            found: Some(paths.len()),
                            added: names(&paths, &expected),
                            missing: names(&expected, &paths),
                        },
                    ));
                }
            }
            if let Some(canonical) = &entry.canonical {
                let found = backend.canonicalize(path).with_not_found()?;
                if &found != canonical {
                    return Err(changed(
                        path,
                        Mismatch::Canonical {
                            expected: canonical.is_some(),
                            found: found.is_some(),
                        },
                    ));
                }
            }
        }
        Ok(())
    }
}

impl Vfs {
    /// Begin one observation scope. Nested scopes return AlreadyExists.
    /// Backend I/O can run in parallel; only evidence insertion is serialized.
    pub fn begin_observation(&self) -> io::Result<()> {
        let mut inner = self.inner.write().unwrap();
        if inner.observer.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Observation is already active.",
            ));
        }
        inner.observer = Some(Mutex::new(ObservationRecorder::default()));
        Ok(())
    }

    /// Return paths already observed in the active scope, without backend I/O.
    pub fn observation_paths(&self) -> io::Result<Vec<PathBuf>> {
        let inner = self.inner.read().unwrap();
        let observer = inner.observer.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "No observation is active.")
        })?;
        let recorder = observer
            .lock()
            .map_err(|_| io::Error::other("Observation recorder was poisoned."))?;
        Ok(recorder.observation.entries.keys().cloned().collect())
    }

    /// Return directories already observed in the active scope, without backend I/O.
    pub fn observation_directories(&self) -> io::Result<Vec<PathBuf>> {
        let inner = self.inner.read().unwrap();
        let observer = inner.observer.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "No observation is active.")
        })?;
        let recorder = observer
            .lock()
            .map_err(|_| io::Error::other("Observation recorder was poisoned."))?;
        Ok(recorder
            .observation
            .entries
            .iter()
            .filter(|(_, entry)| entry.metadata.is_some_and(|metadata| metadata.is_dir()))
            .map(|(path, _)| path.clone())
            .collect())
    }

    /// Stop recording and seal the evidence, rejecting inconsistent reads.
    /// This always ends the scope, even on failure. Call validate explicitly to check
    /// current backend state. No backend reads are performed by this method.
    pub fn finish_observation(&self) -> io::Result<VfsObservation> {
        let recorder = self.inner.write().unwrap().observer.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "No observation is active.")
        })?;
        recorder
            .into_inner()
            .map_err(|_| io::Error::other("Observation recorder was poisoned."))?
            .finish()
    }
}

impl VfsInner {
    fn observe<T>(
        &self,
        path: &Path,
        result: &io::Result<T>,
        evidence: impl FnOnce(&T) -> Evidence,
    ) -> io::Result<()> {
        let Some(observer) = &self.observer else {
            return Ok(());
        };
        let mut evidence = match result {
            Ok(value) => evidence(value),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Evidence {
                exists: Some(false),
                ..Evidence::default()
            },
            Err(_) => return Ok(()),
        };
        if evidence.present && evidence.canonical.is_none() {
            // Bind aliases to the namespace used by the shallow directory listing.
            // Ordinary unobserved reads still take the allocation-free bypass above.
            evidence.canonical = Some(Some(self.backend.canonicalize(path)?));
        }
        observer
            .lock()
            .map_err(|_| io::Error::other("Observation recorder was poisoned."))?
            .record(path, evidence)
    }

    pub(crate) fn read_contents(&self, path: &Path) -> io::Result<Arc<Vec<u8>>> {
        let result = self.backend.read(path).map(Arc::new);
        self.observe(path, &result, |bytes| Evidence {
            present: true,
            metadata: Some(Metadata { is_file: true }),
            bytes: Some(Arc::clone(bytes)),
            ..Evidence::default()
        })?;
        result
    }

    pub(crate) fn read_string_contents(&self, path: &Path) -> io::Result<Vec<u8>> {
        let result = self.backend.read(path);
        // Keep the allocation-free recorder bypass for ordinary string reads. During
        // capture, copy these exact bytes before the caller decodes or normalizes them.
        self.observe(path, &result, |bytes| Evidence {
            present: true,
            metadata: Some(Metadata { is_file: true }),
            bytes: Some(Arc::new(bytes.clone())),
            ..Evidence::default()
        })?;
        result
    }

    pub(crate) fn read_directory(&self, path: &Path) -> io::Result<ReadDir> {
        let result = self.backend.read_dir(path);
        if self.observer.is_none() {
            return result;
        }
        if result.is_err() {
            self.observe(path, &result, |_| unreachable!())?;
            return result;
        }
        // Consume the entire iterator now. Otherwise a caller stopping early would
        // accidentally turn a partial listing into evidence of absent siblings.
        // An iterator's NotFound error does not prove that the directory is absent.
        let entries = result?.collect::<io::Result<Vec<_>>>()?;
        self.observe(path, &Ok::<_, io::Error>(&entries), |entries| {
            let mut children: Vec<_> = entries.iter().map(|entry| entry.path.clone()).collect();
            children.sort();
            Evidence {
                present: true,
                metadata: Some(Metadata { is_file: false }),
                children: Some(children),
                ..Evidence::default()
            }
        })?;
        Ok(ReadDir {
            inner: Box::new(entries.into_iter().map(Ok)),
        })
    }

    pub(crate) fn observed_exists(&self, path: &Path) -> io::Result<bool> {
        let result = self.backend.exists(path);
        self.observe(path, &result, |present| Evidence {
            present: *present,
            exists: Some(*present),
            ..Evidence::default()
        })?;
        result
    }

    pub(crate) fn observed_metadata(&self, path: &Path) -> io::Result<Metadata> {
        let result = self.backend.metadata(path);
        self.observe(path, &result, |metadata| Evidence {
            present: true,
            metadata: Some(*metadata),
            ..Evidence::default()
        })?;
        result
    }

    pub(crate) fn observed_canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let result = self.backend.canonicalize(path);
        if result
            .as_ref()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            self.observe(path, &Ok::<_, io::Error>(()), |_| Evidence {
                canonical: Some(None),
                ..Evidence::default()
            })?;
        } else {
            self.observe(path, &result, |canonical| Evidence {
                present: true,
                canonical: Some(Some(canonical.clone())),
                ..Evidence::default()
            })?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InMemoryFs, VfsBackend};

    fn observed(snapshot: VfsSnapshot, read: impl FnOnce(&Vfs)) -> (InMemoryFs, Vfs) {
        let mut backend = InMemoryFs::new();
        backend.load_snapshot("root", snapshot).unwrap();
        let vfs = Vfs::new(backend.clone());
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        read(&vfs);
        (backend, vfs)
    }

    fn assert_refusal(error: io::Error, kind: io::ErrorKind, message: &str) {
        assert_eq!(error.kind(), kind);
        assert_eq!(error.to_string(), message);
    }

    #[test]
    fn repeated_reads_name_the_disagreeing_field() {
        let (mut backend, vfs) = observed(VfsSnapshot::file("first"), |vfs| {
            vfs.read("root").unwrap();
        });
        backend.write(Path::new("root"), b"second").unwrap();
        assert_refusal(
            vfs.read("root").unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root\" (repeated reads disagreed on file bytes).",
        );
        assert_refusal(
            vfs.metadata("root").unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root\" (an earlier read in this observation \
             disagreed).",
        );
        assert_refusal(
            vfs.finish_observation().unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation contains inconsistent reads (repeated reads disagreed on \
             file bytes at \"root\").",
        );
    }

    #[test]
    fn validation_names_existence_kind_and_bytes_changes() {
        let (mut backend, vfs) = observed(VfsSnapshot::file("first"), |vfs| {
            assert!(vfs.exists("root").unwrap());
        });
        let observation = vfs.finish_observation().unwrap();
        backend.remove_file(Path::new("root")).unwrap();
        assert_refusal(
            observation.validate(&vfs).unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root\" (existence changed; expected present, \
             found absent).",
        );

        let (mut backend, vfs) = observed(VfsSnapshot::file("first"), |vfs| {
            vfs.metadata("root").unwrap();
        });
        let observation = vfs.finish_observation().unwrap();
        backend.remove_file(Path::new("root")).unwrap();
        backend.create_dir(Path::new("root")).unwrap();
        assert_refusal(
            observation.validate(&vfs).unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root\" (entry kind changed; expected file, \
             found directory).",
        );

        let (mut backend, vfs) = observed(VfsSnapshot::file("first"), |vfs| {
            vfs.read("root").unwrap();
        });
        let observation = vfs.finish_observation().unwrap();
        backend.write(Path::new("root"), b"seventh").unwrap();
        assert_refusal(
            observation.validate(&vfs).unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root\" (file bytes changed; expected file of 5 \
             bytes, found file of 7 bytes).",
        );
    }

    #[test]
    fn validation_names_listing_and_canonical_changes() {
        let tree = VfsSnapshot::dir([
            ("a", VfsSnapshot::empty_file()),
            ("b", VfsSnapshot::empty_file()),
        ]);
        let (mut backend, vfs) = observed(tree.clone(), |vfs| {
            vfs.read_dir("root").unwrap();
        });
        let observation = vfs.finish_observation().unwrap();
        backend.remove_file(Path::new("root/b")).unwrap();
        backend.write(Path::new("root/c"), b"").unwrap();
        assert_refusal(
            observation.validate(&vfs).unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root\" (directory listing changed; added \"c\"; \
             missing \"b\"; expected 2 entries, found 2 entries).",
        );

        let (mut backend, vfs) = observed(tree, |vfs| {
            vfs.canonicalize("root/a").unwrap();
        });
        let observation = vfs.finish_observation().unwrap();
        backend.remove_file(Path::new("root/a")).unwrap();
        assert_refusal(
            observation.validate(&vfs).unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root/a\" (canonical path changed; expected \
             present, found absent).",
        );
    }

    #[test]
    fn large_listing_refusals_bound_retained_names_and_report_exact_counts() {
        let paths = (0..10_000)
            .map(|index| Path::new("root").join(format!("child{index:05}")))
            .collect::<Vec<_>>();
        let names = names(&paths, &[]);
        assert_eq!(names.samples().len(), 8);
        assert_eq!(names.total(), 10_000);
        assert_eq!(
            names.samples(),
            (0..8)
                .map(|index| format!("child{index:05}"))
                .collect::<Vec<_>>()
        );
        assert!(names.to_string().ends_with(" and 9992 more"));
        let tree = VfsSnapshot::dir(
            (0..10_000).map(|index| (format!("old{index:05}"), VfsSnapshot::empty_file())),
        );
        let (mut backend, vfs) = observed(tree, |vfs| {
            vfs.read_dir("root").unwrap();
        });
        let observation = vfs.finish_observation().unwrap();
        for index in 0..10_000 {
            backend
                .remove_file(&Path::new("root").join(format!("old{index:05}")))
                .unwrap();
            backend
                .write(&Path::new("root").join(format!("new{index:05}")), b"")
                .unwrap();
        }
        let error = observation.validate(&vfs).unwrap_err();
        let list = |prefix: &str| {
            (0..8)
                .map(|index| format!("\"{prefix}{index:05}\""))
                .collect::<Vec<_>>()
                .join(", ")
        };
        assert_refusal(
            error,
            io::ErrorKind::WouldBlock,
            &format!(
                "Filesystem observation changed at \"root\" (directory listing changed; added \
                 {} and 9992 more; missing {} and 9992 more; expected 10000 entries, found \
                 10000 entries).",
                list("new"),
                list("old")
            ),
        );
    }

    #[test]
    fn listing_diagnostics_bound_oversized_names_and_keep_valid_escaping() {
        let name = "quote\" café";
        let paths = [
            Path::new("root").join(name),
            Path::new("root").join(format!("{}SENTINEL-RAW-KEY", "x".repeat(4096))),
        ];
        let names = names(&paths, &[]);
        assert_eq!(names.samples(), [name, "<invalid>"]);
        assert_eq!(names.total(), 2);
        assert_eq!(names.to_string(), format!("{name:?}, \"<invalid>\""));
        assert!(!names.to_string().contains("SENTINEL"));
    }

    #[test]
    fn sealing_names_cross_read_contradictions() {
        let tree = VfsSnapshot::dir([("a", VfsSnapshot::empty_file())]);
        let (mut backend, vfs) = observed(tree.clone(), |vfs| {
            vfs.read_dir("root").unwrap();
        });
        backend.write(Path::new("root/b"), b"").unwrap();
        vfs.read("root/b").unwrap();
        assert_refusal(
            vfs.finish_observation().unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root/b\" (observed present, but missing from \
             its parent's listing).",
        );

        let (mut backend, vfs) = observed(tree.clone(), |vfs| {
            vfs.read_dir("root").unwrap();
        });
        backend.remove_file(Path::new("root/a")).unwrap();
        assert!(vfs.read("root/a").is_err());
        assert_refusal(
            vfs.finish_observation().unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root/a\" (listed by its parent directory, but \
             observed absent).",
        );

        let (mut backend, vfs) = observed(VfsSnapshot::file("x"), |vfs| {
            vfs.read("root").unwrap();
        });
        backend.remove_file(Path::new("root")).unwrap();
        backend
            .load_snapshot("root", VfsSnapshot::dir([("a", VfsSnapshot::empty_file())]))
            .unwrap();
        vfs.read("root/a").unwrap();
        assert_refusal(
            vfs.finish_observation().unwrap_err(),
            io::ErrorKind::WouldBlock,
            "Filesystem observation changed at \"root\" (observed as a file, but a descendant \
             was observed present).",
        );
    }

    #[test]
    fn insufficient_evidence_names_the_missing_read() {
        let (_, vfs) = observed(
            VfsSnapshot::dir([("a", VfsSnapshot::empty_file())]),
            |vfs| {
                vfs.metadata("root").unwrap();
                vfs.metadata("root/a").unwrap();
            },
        );
        let observation = vfs.finish_observation().unwrap();
        assert_refusal(
            observation.file_bytes(Path::new("root/a")).unwrap_err(),
            io::ErrorKind::InvalidInput,
            "Insufficient filesystem evidence for \"root/a\" (file bytes were not recorded).",
        );
        assert_refusal(
            observation.snapshot_tree(Path::new("root")).unwrap_err(),
            io::ErrorKind::InvalidInput,
            "Insufficient filesystem evidence for \"root\" (directory listing was not recorded).",
        );
        let (_, vfs) = observed(VfsSnapshot::empty_file(), |vfs| {
            assert!(vfs.exists("root").unwrap());
        });
        let observation = vfs.finish_observation().unwrap();
        assert_refusal(
            observation.metadata(Path::new("root")).unwrap_err(),
            io::ErrorKind::InvalidInput,
            "Insufficient filesystem evidence for \"root\" (entry kind was not recorded).",
        );
    }

    #[test]
    fn read_file_paths_use_only_sealed_reads_without_backend_io_or_contents() {
        let (mut backend, vfs) = observed(
            VfsSnapshot::dir([
                ("read", VfsSnapshot::file("private payload")),
                ("listed", VfsSnapshot::file("unread payload")),
                ("metadata", VfsSnapshot::empty_file()),
            ]),
            |vfs| {
                vfs.read_dir("root").unwrap().for_each(drop);
                vfs.metadata("root/metadata").unwrap();
                vfs.canonicalize("root/listed").unwrap();
                vfs.read("root/read").unwrap();
                assert!(!vfs.exists("root/missing").unwrap());
            },
        );
        let observation = vfs.finish_observation().unwrap();
        backend.remove_file(Path::new("root/read")).unwrap();
        backend.write(Path::new("root/later"), b"later").unwrap();
        drop(vfs);
        drop(backend);
        // The API borrows paths only, even after its entire backend has gone away.
        for _ in 0..2 {
            assert_eq!(
                observation.read_file_paths().collect::<Vec<_>>(),
                [(Path::new("root/read"), Path::new("root/read"))]
            );
        }
    }

    #[test]
    fn canonical_path_requires_captured_present_evidence_without_backend_reads() {
        let (mut backend, vfs) = observed(
            VfsSnapshot::dir([("read", VfsSnapshot::empty_file())]),
            |vfs| {
                vfs.read("root/read").unwrap();
                assert!(vfs.canonicalize("root/absent").is_err());
                assert!(!vfs.exists("root/missing").unwrap());
            },
        );
        let observation = vfs.finish_observation().unwrap();
        backend.remove_file(Path::new("root/read")).unwrap();
        for name in ["absent", "missing", "unread"] {
            // Later files cannot supply evidence missing from the sealed observation.
            let path = Path::new("root").join(name);
            backend.write(&path, b"secret").unwrap();
            assert_refusal(
                observation.canonical_path(&path).unwrap_err(),
                io::ErrorKind::InvalidInput,
                &format!(
                    "Insufficient filesystem evidence for \"{}\" (canonical path for a \
                     present entry was not recorded).",
                    path.display()
                ),
            );
        }
        assert_eq!(
            observation.canonical_path(Path::new("root/read")).unwrap(),
            Path::new("root/read")
        );
    }

    #[test]
    fn refusals_never_disclose_planted_payloads() {
        const SECRET: &str = "SENTINEL-PAYLOAD-7f3a";
        let mut messages = Vec::new();
        let (mut backend, vfs) = observed(VfsSnapshot::file(SECRET), |vfs| {
            vfs.read("root").unwrap();
        });
        let observation = vfs.finish_observation().unwrap();
        backend
            .write(Path::new("root"), format!("{SECRET}{SECRET}").as_bytes())
            .unwrap();
        messages.push(observation.validate(&vfs).unwrap_err().to_string());
        vfs.begin_observation().unwrap();
        vfs.read("root").unwrap();
        backend.write(Path::new("root"), SECRET.as_bytes()).unwrap();
        messages.push(vfs.read("root").unwrap_err().to_string());
        messages.push(vfs.finish_observation().unwrap_err().to_string());
        messages.push(
            backend
                .write_atomic(Path::new("root"), b"new", Some(b"other"))
                .unwrap_err()
                .to_string(),
        );
        let expected = VfsSnapshot::dir([("leaf", VfsSnapshot::file("old"))]);
        backend
            .load_snapshot(
                "box",
                VfsSnapshot::dir([(
                    "tree",
                    VfsSnapshot::dir([("leaf", VfsSnapshot::file(SECRET))]),
                )]),
            )
            .unwrap();
        messages.push(
            backend
                .move_no_replace(Path::new("box/tree"), Path::new("box/moved"), &expected)
                .unwrap_err()
                .to_string(),
        );
        messages.push(
            crate::persistence_changed(Path::new("root"), Some(b"old"), Some(SECRET.as_bytes()))
                .to_string(),
        );
        assert_eq!(messages.len(), 6);
        for message in messages {
            assert!(!message.contains(SECRET), "{}", message);
            assert!(!message.contains("SENTINEL"), "{}", message);
        }
    }
}
