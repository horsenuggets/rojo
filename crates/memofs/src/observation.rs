use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{IoResultExt, Metadata, ReadDir, Vfs, VfsInner, VfsSnapshot};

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
    inconsistent: bool,
}

fn changed(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        format!("Filesystem observation changed at \"{}\".", path.display()),
    )
}

fn unobserved(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "Insufficient filesystem evidence for \"{}\".",
            path.display()
        ),
    )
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
        if self.inconsistent {
            return Err(changed(path));
        }
        if let Some(old) = self.observation.entries.get_mut(path) {
            if old.present != evidence.present
                || !merge(&mut old.exists, evidence.exists)
                || !merge(&mut old.metadata, evidence.metadata)
                || !merge(&mut old.bytes, evidence.bytes)
                || !merge(&mut old.children, evidence.children)
                || !merge(&mut old.canonical, evidence.canonical)
            {
                self.inconsistent = true;
                return Err(changed(path));
            }
        } else {
            self.observation.entries.insert(path.to_owned(), evidence);
        }
        Ok(())
    }

    fn finish(self) -> io::Result<VfsObservation> {
        if self.inconsistent {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Filesystem observation contains inconsistent reads.",
            ));
        }
        // A listing can contradict a read made before or after it, even when neither
        // operation was repeated. Check those cross-operation claims before sealing.
        for (path, evidence) in &self.observation.entries {
            if evidence.present {
                if self.observation.absent_from_parent(path) {
                    return Err(changed(path));
                }
                for parent in path.ancestors().skip(1) {
                    if self.observation.entries.get(parent).is_some_and(|entry| {
                        !entry.present || entry.metadata.is_some_and(|metadata| metadata.is_file())
                    }) {
                        return Err(changed(parent));
                    }
                }
            }
            if let Some(children) = &evidence.children {
                for child in children {
                    if self.observation.is_absent(child) {
                        return Err(changed(child));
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
            .ok_or_else(|| unobserved(path))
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
            .ok_or_else(|| unobserved(path))
    }

    /// Return the canonical path recorded when an observed entry was read.
    pub fn canonical_path(&self, path: &Path) -> io::Result<PathBuf> {
        self.entries
            .get(path)
            .and_then(|entry| entry.canonical.clone().flatten())
            .ok_or_else(|| unobserved(path))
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
            .ok_or_else(|| unobserved(path))?;
        let mut snapshots = BTreeMap::new();
        for child in children {
            let name = child
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Observed name is not UTF-8.")
                })?;
            let snapshot = self.snapshot_tree(child)?.ok_or_else(|| changed(child))?;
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
                    return Err(changed(path));
                }
            }
            if let Some(metadata) = entry.metadata {
                if backend.metadata(path).with_not_found()? != Some(metadata) {
                    return Err(changed(path));
                }
            }
            if let Some(bytes) = &entry.bytes {
                if backend.read(path).with_not_found()?.as_ref() != Some(bytes.as_ref()) {
                    return Err(changed(path));
                }
            }
            if let Some(children) = &entry.children {
                let actual = backend.read_dir(path).with_not_found()?;
                let Some(actual) = actual else {
                    return Err(changed(path));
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
                    return Err(changed(path));
                }
            }
            if let Some(canonical) = &entry.canonical {
                if &backend.canonicalize(path).with_not_found()? != canonical {
                    return Err(changed(path));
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
