//! The JSON plan that `rojo syncback --plan` writes instead of changing the project.
//!
//! A plan describes paths, byte lengths, counts and metadata keys only. It never holds
//! file contents, metadata values or hashes, since small files can be brute-forced
//! from a hash.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Component, Path},
};

use memofs::VfsSnapshot;
use serde::Serialize;

use super::{fs_snapshot::DocumentPreview, relocation_transaction::Replacement};

const PLAN_VERSION: u32 = 1;

/// Every change a guarded document write would make, relative to the project folder.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncbackPlan {
    version: u32,
    project_file: String,
    /// Files the write creates or whose bytes change, with their new byte lengths.
    added_files: Vec<PlannedFile>,
    added_dirs: Vec<String>,
    /// Files the write removes, including those a directory replaces.
    removed_files: Vec<String>,
    /// Directories the write removes, including those a file replaces.
    removed_dirs: Vec<String>,
    /// Shared attributes files the write establishes, with their new byte lengths.
    shared_edits: Vec<PlannedFile>,
    /// The disjoint trees the write replaces as one transaction.
    replacement_roots: Vec<PlannedRoot>,
    metadata: MetadataChange,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct PlannedFile {
    path: String,
    bytes: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct PlannedRoot {
    path: String,
    preimage: Preimage,
    changed: bool,
}

/// The observed tree a replacement root starts from. Counts include the root itself.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Preimage {
    kind: PreimageKind,
    files: usize,
    dirs: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum PreimageKind {
    Absent,
    File,
    Directory,
}

/// Native document metadata keys whose values change, without any of the values.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct MetadataChange {
    changed: bool,
    present_before: bool,
    present_after: bool,
    keys_added: Vec<String>,
    keys_removed: Vec<String>,
    keys_modified: Vec<String>,
}

#[derive(Default)]
struct TreeChanges {
    added_files: BTreeSet<PlannedFile>,
    added_dirs: BTreeSet<String>,
    removed_files: BTreeSet<String>,
    removed_dirs: BTreeSet<String>,
}

impl SyncbackPlan {
    /// Builds a plan from a staged document write and the native document metadata
    /// before and after it.
    pub(crate) fn new(
        preview: &DocumentPreview,
        metadata_before: Option<&crate::NativeDocumentMetadata>,
        metadata_after: Option<&crate::NativeDocumentMetadata>,
    ) -> io::Result<Self> {
        build(
            &preview.root,
            &preview.project,
            &preview.entries,
            &preview.shared_edits,
            metadata_before.map(|metadata| metadata.entries()),
            metadata_after.map(|metadata| metadata.entries()),
        )
    }

    /// Pretty JSON with a trailing newline. Every collection is sorted, so the same
    /// plan always produces the same bytes.
    pub(crate) fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

fn build(
    root: &Path,
    project: &Path,
    entries: &[Replacement],
    shared_edits: &[(std::path::PathBuf, usize)],
    metadata_before: Option<&[[String; 2]]>,
    metadata_after: Option<&[[String; 2]]>,
) -> io::Result<SyncbackPlan> {
    let mut changes = TreeChanges::default();
    let mut replacement_roots = Vec::new();
    for entry in entries {
        let path = relative(root, &entry.path)?;
        diff(
            &path,
            entry.expected.as_ref(),
            entry.desired.as_ref(),
            &mut changes,
        )?;
        replacement_roots.push(PlannedRoot {
            preimage: preimage(entry.expected.as_ref())?,
            changed: entry.expected != entry.desired,
            path,
        });
    }
    replacement_roots.sort_by(|a, b| a.path.cmp(&b.path));
    let mut shared = shared_edits
        .iter()
        .map(|(path, bytes)| {
            Ok(PlannedFile {
                path: relative(root, path)?,
                bytes: *bytes,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    shared.sort();
    Ok(SyncbackPlan {
        version: PLAN_VERSION,
        project_file: relative(root, project)?,
        added_files: changes.added_files.into_iter().collect(),
        added_dirs: changes.added_dirs.into_iter().collect(),
        removed_files: changes.removed_files.into_iter().collect(),
        removed_dirs: changes.removed_dirs.into_iter().collect(),
        shared_edits: shared,
        replacement_roots,
        metadata: metadata_change(metadata_before, metadata_after),
    })
}

/// Renders a path under `root` with `/` separators, refusing anything else.
fn relative(root: &Path, path: &Path) -> io::Result<String> {
    let outside = || {
        io::Error::other(format!(
            "Cannot plan \"{}\", which is not a UTF-8 path inside the project folder",
            path.display()
        ))
    };
    let suffix = path.strip_prefix(root).map_err(|_| outside())?;
    let mut parts = Vec::new();
    for component in suffix.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str().ok_or_else(outside)?),
            _ => return Err(outside()),
        }
    }
    if parts.is_empty() {
        return Err(outside());
    }
    Ok(parts.join("/"))
}

/// A snapshot entry the plan understands. Snapshots may gain kinds the plan cannot
/// describe, so those refuse rather than being left out.
enum Node<'a> {
    File(&'a [u8]),
    Dir(&'a BTreeMap<String, VfsSnapshot>),
}

fn node(snapshot: &VfsSnapshot) -> io::Result<Node<'_>> {
    match snapshot {
        VfsSnapshot::File { contents } => Ok(Node::File(contents)),
        VfsSnapshot::Dir { children } => Ok(Node::Dir(children)),
        _ => Err(io::Error::other(
            "Cannot plan a filesystem entry that is neither a file nor a directory",
        )),
    }
}

fn diff(
    path: &str,
    expected: Option<&VfsSnapshot>,
    desired: Option<&VfsSnapshot>,
    changes: &mut TreeChanges,
) -> io::Result<()> {
    let child = |name: &str| format!("{path}/{name}");
    let expected = expected.map(node).transpose()?;
    let desired = desired.map(node).transpose()?;
    match (expected, desired) {
        (None, None) => {}
        (Some(Node::File(old)), Some(Node::File(new))) => {
            if old != new {
                changes.added_files.insert(PlannedFile {
                    path: path.to_owned(),
                    bytes: new.len(),
                });
            }
        }
        (Some(Node::Dir(old)), Some(Node::Dir(new))) => {
            let names: BTreeSet<_> = old.keys().chain(new.keys()).collect();
            for name in names {
                diff(&child(name), old.get(name), new.get(name), changes)?;
            }
        }
        (Some(old), Some(new)) => {
            // A kind change removes the whole old tree before creating the new one.
            remove(path, old, changes)?;
            add(path, new, changes)?;
        }
        (None, Some(new)) => add(path, new, changes)?,
        (Some(old), None) => remove(path, old, changes)?,
    }
    Ok(())
}

fn add(path: &str, new: Node<'_>, changes: &mut TreeChanges) -> io::Result<()> {
    match new {
        Node::File(contents) => {
            changes.added_files.insert(PlannedFile {
                path: path.to_owned(),
                bytes: contents.len(),
            });
        }
        Node::Dir(children) => {
            changes.added_dirs.insert(path.to_owned());
            for (name, snapshot) in children {
                diff(&format!("{path}/{name}"), None, Some(snapshot), changes)?;
            }
        }
    }
    Ok(())
}

fn remove(path: &str, old: Node<'_>, changes: &mut TreeChanges) -> io::Result<()> {
    match old {
        Node::File(_) => {
            changes.removed_files.insert(path.to_owned());
        }
        Node::Dir(children) => {
            changes.removed_dirs.insert(path.to_owned());
            for (name, snapshot) in children {
                diff(&format!("{path}/{name}"), Some(snapshot), None, changes)?;
            }
        }
    }
    Ok(())
}

fn preimage(snapshot: Option<&VfsSnapshot>) -> io::Result<Preimage> {
    fn count(snapshot: &VfsSnapshot, files: &mut usize, dirs: &mut usize) -> io::Result<()> {
        match node(snapshot)? {
            Node::File(_) => *files += 1,
            Node::Dir(children) => {
                *dirs += 1;
                for child in children.values() {
                    count(child, files, dirs)?;
                }
            }
        }
        Ok(())
    }
    let (mut files, mut dirs) = (0, 0);
    let kind = match snapshot {
        None => PreimageKind::Absent,
        Some(snapshot) => {
            count(snapshot, &mut files, &mut dirs)?;
            match node(snapshot)? {
                Node::File(_) => PreimageKind::File,
                Node::Dir(_) => PreimageKind::Directory,
            }
        }
    };
    Ok(Preimage { kind, files, dirs })
}

fn group_metadata(entries: Option<&[[String; 2]]>) -> BTreeMap<&str, Vec<&str>> {
    let mut keys: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for [key, value] in entries.unwrap_or_default() {
        keys.entry(key).or_default().push(value);
    }
    keys
}

/// Groups values by key, so a key is modified when its ordered values change.
fn metadata_change(
    before: Option<&[[String; 2]]>,
    after: Option<&[[String; 2]]>,
) -> MetadataChange {
    let (old, new) = (group_metadata(before), group_metadata(after));
    let mut change = MetadataChange {
        changed: before != after,
        present_before: before.is_some(),
        present_after: after.is_some(),
        ..Default::default()
    };
    for (key, values) in &new {
        match old.get(key) {
            None => change.keys_added.push((*key).to_owned()),
            Some(previous) if previous != values => change.keys_modified.push((*key).to_owned()),
            Some(_) => {}
        }
    }
    change.keys_removed = old
        .keys()
        .filter(|key| !new.contains_key(*key))
        .map(|key| (*key).to_owned())
        .collect();
    change
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn replacement(
        path: &str,
        expected: Option<VfsSnapshot>,
        desired: Option<VfsSnapshot>,
    ) -> Replacement {
        Replacement {
            path: PathBuf::from("/project").join(path),
            expected,
            desired,
        }
    }

    fn entries(pairs: &[(&str, &str)]) -> Vec<[String; 2]> {
        pairs
            .iter()
            .map(|(key, value)| [(*key).to_owned(), (*value).to_owned()])
            .collect()
    }

    fn sample() -> SyncbackPlan {
        build(
            Path::new("/project"),
            Path::new("/project/default.project.json"),
            &[
                replacement(
                    "src",
                    Some(VfsSnapshot::dir([
                        ("same.luau", VfsSnapshot::file("same")),
                        ("edited.luau", VfsSnapshot::file("old")),
                        ("gone.luau", VfsSnapshot::file("gone")),
                        ("Becomes", VfsSnapshot::file("file")),
                        (
                            "Old",
                            VfsSnapshot::dir([("inner.luau", VfsSnapshot::file("x"))]),
                        ),
                    ])),
                    Some(VfsSnapshot::dir([
                        ("same.luau", VfsSnapshot::file("same")),
                        ("edited.luau", VfsSnapshot::file("newer")),
                        (
                            "Becomes",
                            VfsSnapshot::dir([("init.luau", VfsSnapshot::file("abc"))]),
                        ),
                        ("New", VfsSnapshot::empty_dir()),
                    ])),
                ),
                replacement(
                    "default.project.json",
                    Some(VfsSnapshot::file("{}")),
                    Some(VfsSnapshot::file("{}")),
                ),
                replacement("Added.luau", None, Some(VfsSnapshot::file("12345"))),
            ],
            &[(PathBuf::from("/project/.gitattributes"), 7)],
            Some(&entries(&[("kept", "a"), ("edited", "1"), ("gone", "z")])),
            Some(&entries(&[
                ("kept", "a"),
                ("edited", "2"),
                ("new", "SECRET"),
            ])),
        )
        .unwrap()
    }

    #[test]
    fn tree_diffs_list_every_created_changed_and_removed_path_in_order() {
        let plan = sample();
        assert_eq!(plan.project_file, "default.project.json");
        assert_eq!(
            plan.added_files,
            [
                ("Added.luau", 5),
                ("src/Becomes/init.luau", 3),
                ("src/edited.luau", 5)
            ]
            .map(|(path, bytes)| PlannedFile {
                path: path.to_owned(),
                bytes
            })
        );
        assert_eq!(plan.added_dirs, ["src/Becomes", "src/New"]);
        assert_eq!(
            plan.removed_files,
            ["src/Becomes", "src/Old/inner.luau", "src/gone.luau"]
        );
        assert_eq!(plan.removed_dirs, ["src/Old"]);
        assert_eq!(
            plan.shared_edits,
            [PlannedFile {
                path: ".gitattributes".to_owned(),
                bytes: 7
            }]
        );
        let roots: Vec<_> = plan
            .replacement_roots
            .iter()
            .map(|root| (root.path.as_str(), &root.preimage, root.changed))
            .collect();
        assert_eq!(
            roots,
            [
                (
                    "Added.luau",
                    &Preimage {
                        kind: PreimageKind::Absent,
                        files: 0,
                        dirs: 0
                    },
                    true
                ),
                (
                    "default.project.json",
                    &Preimage {
                        kind: PreimageKind::File,
                        files: 1,
                        dirs: 0
                    },
                    false
                ),
                (
                    "src",
                    &Preimage {
                        kind: PreimageKind::Directory,
                        files: 5,
                        dirs: 2
                    },
                    true
                ),
            ]
        );
    }

    #[test]
    fn plans_never_hold_contents_or_metadata_values() {
        let json = String::from_utf8(sample().to_json().unwrap()).unwrap();
        for payload in ["same", "newer", "abc", "12345", "SECRET", "\"z\""] {
            assert!(!json.contains(payload), "{payload} leaked into {json}");
        }
        assert!(json.ends_with("}\n"));
        assert_eq!(sample().to_json().unwrap(), json.as_bytes());
    }

    /// Walks absent, empty and keyed metadata on both sides of the change.
    #[test]
    fn metadata_changes_report_keys_and_presence_only() {
        let cases: [Option<Vec<[String; 2]>>; 6] = [
            None,
            Some(Vec::new()),
            Some(entries(&[("a", "1")])),
            Some(entries(&[("a", "2")])),
            Some(entries(&[("a", "1"), ("a", "2")])),
            Some(entries(&[("a", "1"), ("b", "1")])),
        ];
        for before in &cases {
            for after in &cases {
                let change = metadata_change(before.as_deref(), after.as_deref());
                assert_eq!(change.changed, before != after);
                assert_eq!(change.present_before, before.is_some());
                assert_eq!(change.present_after, after.is_some());
                let keys = |entries: &Option<Vec<[String; 2]>>| -> BTreeSet<String> {
                    entries
                        .iter()
                        .flatten()
                        .map(|[key, _]| key.clone())
                        .collect()
                };
                let (old, new) = (keys(before), keys(after));
                assert_eq!(
                    change.keys_added,
                    new.difference(&old).cloned().collect::<Vec<_>>()
                );
                assert_eq!(
                    change.keys_removed,
                    old.difference(&new).cloned().collect::<Vec<_>>()
                );
                for key in &change.keys_modified {
                    assert!(old.contains(key) && new.contains(key));
                }
                // Same keys with different values or duplicates are modifications.
                if !change.changed {
                    assert!(change.keys_modified.is_empty());
                }
            }
        }
        let change = metadata_change(
            Some(&entries(&[("a", "1")])),
            Some(&entries(&[("a", "1"), ("a", "2")])),
        );
        assert_eq!(change.keys_modified, ["a"]);
        // Reordering distinct keys changes the document but no single key.
        let change = metadata_change(
            Some(&entries(&[("a", "1"), ("b", "1")])),
            Some(&entries(&[("b", "1"), ("a", "1")])),
        );
        assert!(change.changed && change.keys_modified.is_empty());
    }

    #[test]
    fn paths_outside_the_project_or_not_normal_are_refused() {
        let root = Path::new("/project");
        assert_eq!(
            relative(root, Path::new("/project/a/b.luau")).unwrap(),
            "a/b.luau"
        );
        for path in ["/elsewhere/a", "/project", "/project/../a"] {
            assert!(relative(root, Path::new(path)).is_err(), "{path}");
        }
    }
}
