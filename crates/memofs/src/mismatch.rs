//! Payload-free descriptions of refused filesystem comparisons.
//!
//! Refusals must say which check failed without disclosing what the files contain.
//! Summaries therefore carry only entry kinds, byte lengths, entry counts and child
//! names. Hashes are deliberately excluded, since small files can be brute-forced.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;

use crate::VfsSnapshot;

/// Long name lists would bury the reason itself, so only this many are shown.
const NAME_LIMIT: usize = 8;

/// One side of a refused comparison, described without its contents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntrySummary {
    Absent,
    /// A file, with its byte length when the comparison read it.
    File(Option<usize>),
    /// A directory, with its recursive file and directory counts when listed.
    Dir(Option<(usize, usize)>),
}

impl EntrySummary {
    pub fn of(snapshot: Option<&VfsSnapshot>) -> Self {
        match snapshot {
            None => Self::Absent,
            Some(VfsSnapshot::File { contents }) => Self::File(Some(contents.len())),
            Some(VfsSnapshot::Dir { children }) => Self::Dir(Some(count(children))),
        }
    }

    pub fn of_bytes(bytes: Option<&[u8]>) -> Self {
        bytes.map_or(Self::Absent, |bytes| Self::File(Some(bytes.len())))
    }
}

fn count(children: &BTreeMap<String, VfsSnapshot>) -> (usize, usize) {
    children
        .values()
        .fold((0, 0), |(files, dirs), child| match child {
            VfsSnapshot::File { .. } => (files + 1, dirs),
            VfsSnapshot::Dir { children } => {
                let (nested_files, nested_dirs) = count(children);
                (files + nested_files, dirs + nested_dirs + 1)
            }
        })
}

fn plural(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

impl fmt::Display for EntrySummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent => write!(f, "absent"),
            Self::File(None) => write!(f, "file"),
            Self::File(Some(bytes)) => write!(f, "file of {}", plural(*bytes, "byte", "bytes")),
            Self::Dir(None) => write!(f, "directory"),
            Self::Dir(Some((files, dirs))) => write!(
                f,
                "directory with {} and {}",
                plural(*files, "file", "files"),
                plural(*dirs, "directory", "directories")
            ),
        }
    }
}

/// Relative child names, displayed quoted and capped at `NAME_LIMIT`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NameList(pub Vec<String>);

impl NameList {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for NameList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, name) in self.0.iter().take(NAME_LIMIT).enumerate() {
            if index > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{name:?}")?;
        }
        if self.0.len() > NAME_LIMIT {
            write!(f, " and {} more", self.0.len() - NAME_LIMIT)?;
        }
        Ok(())
    }
}

/// Why an expected entry state differs from the one found, grouped by the condition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SnapshotMismatch {
    Bytes {
        expected: EntrySummary,
        found: EntrySummary,
    },
    Tree {
        expected: EntrySummary,
        found: EntrySummary,
        added: NameList,
        missing: NameList,
        changed: NameList,
    },
    Kind {
        expected: EntrySummary,
        found: EntrySummary,
    },
    /// Exactly one side is absent.
    Presence {
        expected: EntrySummary,
        found: EntrySummary,
    },
}

impl SnapshotMismatch {
    pub fn between(expected: Option<&VfsSnapshot>, found: Option<&VfsSnapshot>) -> Self {
        let (expected_summary, found_summary) =
            (EntrySummary::of(expected), EntrySummary::of(found));
        match (expected, found) {
            (Some(VfsSnapshot::File { .. }), Some(VfsSnapshot::File { .. })) => Self::Bytes {
                expected: expected_summary,
                found: found_summary,
            },
            (
                Some(VfsSnapshot::Dir { children: before }),
                Some(VfsSnapshot::Dir { children: after }),
            ) => {
                let mut changes = TreeChanges::default();
                changes.diff("", before, after);
                Self::Tree {
                    expected: expected_summary,
                    found: found_summary,
                    added: changes.added,
                    missing: changes.missing,
                    changed: changes.changed,
                }
            }
            (Some(_), Some(_)) => Self::Kind {
                expected: expected_summary,
                found: found_summary,
            },
            _ => Self::Presence {
                expected: expected_summary,
                found: found_summary,
            },
        }
    }

    pub fn of_bytes(expected: Option<&[u8]>, found: Option<&[u8]>) -> Self {
        let (expected, found) = (
            EntrySummary::of_bytes(expected),
            EntrySummary::of_bytes(found),
        );
        match (expected, found) {
            (EntrySummary::File(_), EntrySummary::File(_)) => Self::Bytes { expected, found },
            _ => Self::Presence { expected, found },
        }
    }
}

#[derive(Default)]
struct TreeChanges {
    added: NameList,
    missing: NameList,
    changed: NameList,
}

impl TreeChanges {
    // Report the shallowest added or missing entry, and the leaves whose bytes or kind
    // changed, so a refusal names the edit without listing every descendant.
    fn diff(
        &mut self,
        prefix: &str,
        before: &BTreeMap<String, VfsSnapshot>,
        after: &BTreeMap<String, VfsSnapshot>,
    ) {
        for (name, expected) in before {
            let path = format!("{prefix}{name}");
            match (expected, after.get(name)) {
                (_, None) => self.missing.0.push(path),
                (
                    VfsSnapshot::Dir { children: before },
                    Some(VfsSnapshot::Dir { children: after }),
                ) => self.diff(&format!("{path}/"), before, after),
                (expected, Some(found)) if expected != found => self.changed.0.push(path),
                _ => {}
            }
        }
        for name in after.keys().filter(|name| !before.contains_key(*name)) {
            self.added.0.push(format!("{prefix}{name}"));
        }
    }
}

impl fmt::Display for SnapshotMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (expected, found) = match self {
            Self::Bytes { expected, found } => {
                write!(f, "file bytes changed")?;
                (expected, found)
            }
            Self::Tree {
                expected,
                found,
                added,
                missing,
                changed,
            } => {
                write!(f, "directory tree changed")?;
                for (label, names) in [("added", added), ("missing", missing), ("changed", changed)]
                {
                    if !names.is_empty() {
                        write!(f, "; {label} {names}")?;
                    }
                }
                (expected, found)
            }
            Self::Kind { expected, found } => {
                write!(f, "entry kind changed")?;
                (expected, found)
            }
            Self::Presence { expected, found } => {
                if *expected == EntrySummary::Absent {
                    write!(f, "unexpected entry present")?;
                } else {
                    write!(f, "expected entry missing")?;
                }
                (expected, found)
            }
        };
        write!(f, "; expected {expected}, found {found}")
    }
}

/// The refusal for a compare-and-write whose current bytes no longer match.
pub fn persistence_changed(
    path: &Path,
    expected: Option<&[u8]>,
    found: Option<&[u8]>,
) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        format!(
            "Filesystem changed before persistence at {} ({})",
            path.display(),
            SnapshotMismatch::of_bytes(expected, found)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_count_kinds_and_lengths() {
        let tree = VfsSnapshot::dir([
            ("a", VfsSnapshot::file("x")),
            ("b", VfsSnapshot::dir([("c", VfsSnapshot::file("yz"))])),
        ]);
        assert_eq!(
            EntrySummary::of(Some(&tree)).to_string(),
            "directory with 2 files and 1 directory"
        );
        assert_eq!(
            EntrySummary::of(Some(&VfsSnapshot::file("x"))).to_string(),
            "file of 1 byte"
        );
        assert_eq!(EntrySummary::of(None).to_string(), "absent");
    }

    #[test]
    fn bytes_reason() {
        let reason = SnapshotMismatch::of_bytes(Some(&[0; 120]), Some(&[0; 98]));
        assert_eq!(
            reason.to_string(),
            "file bytes changed; expected file of 120 bytes, found file of 98 bytes"
        );
    }

    #[test]
    fn tree_reason_names_added_missing_and_changed_children() {
        let before = VfsSnapshot::dir([
            ("kept", VfsSnapshot::file("same")),
            ("gone", VfsSnapshot::file("old")),
            ("sub", VfsSnapshot::dir([("leaf", VfsSnapshot::file("a"))])),
        ]);
        let after = VfsSnapshot::dir([
            ("kept", VfsSnapshot::file("same")),
            ("new", VfsSnapshot::empty_dir()),
            ("sub", VfsSnapshot::dir([("leaf", VfsSnapshot::file("b"))])),
        ]);
        assert_eq!(
            SnapshotMismatch::between(Some(&before), Some(&after)).to_string(),
            "directory tree changed; added \"new\"; missing \"gone\"; changed \"sub/leaf\"; \
             expected directory with 3 files and 1 directory, found directory with 2 files and \
             2 directories"
        );
    }

    #[test]
    fn kind_and_presence_reasons() {
        let file = VfsSnapshot::file("abc");
        let dir = VfsSnapshot::empty_dir();
        assert_eq!(
            SnapshotMismatch::between(Some(&file), Some(&dir)).to_string(),
            "entry kind changed; expected file of 3 bytes, found directory with 0 files and 0 \
             directories"
        );
        assert_eq!(
            SnapshotMismatch::between(None, Some(&file)).to_string(),
            "unexpected entry present; expected absent, found file of 3 bytes"
        );
        assert_eq!(
            SnapshotMismatch::between(Some(&file), None).to_string(),
            "expected entry missing; expected file of 3 bytes, found absent"
        );
    }

    #[test]
    fn child_names_are_capped() {
        let before = VfsSnapshot::empty_dir();
        let after = VfsSnapshot::dir(
            (0..12).map(|index| (format!("n{index:02}"), VfsSnapshot::empty_file())),
        );
        let message = SnapshotMismatch::between(Some(&before), Some(&after)).to_string();
        assert!(message.contains(
            "added \"n00\", \"n01\", \"n02\", \"n03\", \"n04\", \"n05\", \"n06\", \"n07\" and 4 more;"
        ));
        assert!(!message.contains("n08"));
        let list = NameList((0..8).map(|index| index.to_string()).collect());
        assert!(!list.to_string().contains("more"));
    }

    #[test]
    fn persistence_refusal_keeps_kind_and_prefix() {
        let error = persistence_changed(Path::new("/p"), Some(b"disk"), None);
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(
            error.to_string(),
            "Filesystem changed before persistence at /p (expected entry missing; expected file \
             of 4 bytes, found absent)"
        );
    }
}
