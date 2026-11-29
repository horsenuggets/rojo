//! Payload-free descriptions of refused filesystem comparisons.
//!
//! Refusals must say which check failed without disclosing what the files contain.
//! Summaries therefore carry only entry kinds, byte lengths, entry counts and child
//! names. Hashes are deliberately excluded, since small files can be brute-forced.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Component, Path};

use crate::VfsSnapshot;

const COMPONENT_LIMIT: usize = 255;
/// Includes quoting and escaping, not just the raw UTF-8 path length.
const DIAGNOSTIC_PATH_LIMIT: usize = 1024;
const INVALID_COMPONENT: &str = "<invalid>";
/// Bound retained names as well as their displayed inventory.
const NAME_LIMIT: usize = 8;
const TRUNCATED_PATH: &str = "...";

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

/// Relative child names, retaining only the first `NAME_LIMIT` samples and a count.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NameList {
    samples: Vec<String>,
    total: usize,
}

impl NameList {
    /// Construct a diagnostic name only if it will be retained.
    pub fn record(&mut self, name: impl FnOnce() -> String) {
        self.total += 1;
        if self.samples.len() < NAME_LIMIT {
            self.samples.push(name());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub fn samples(&self) -> &[String] {
        &self.samples
    }

    pub fn total(&self) -> usize {
        self.total
    }
}

// Recovery snapshots may contain raw journal keys that materialization has not
// validated yet. Sanitize only the diagnostic, leaving comparison inputs untouched.
fn diagnostic_component(name: &str) -> &str {
    if name.len() > COMPONENT_LIMIT
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return INVALID_COMPONENT;
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => name,
        _ => INVALID_COMPONENT,
    }
}

pub(crate) fn diagnostic_path<'a>(components: impl IntoIterator<Item = &'a str>) -> String {
    let mut path = String::new();
    // Reserve space for quotes and a truncation marker even when escaping expands
    // a valid name. No intermediate string ever contains an unbounded raw key.
    let mut displayed = 2;
    for component in components {
        let component = diagnostic_component(component);
        let separator = usize::from(!path.is_empty());
        let length: usize = component
            .chars()
            .flat_map(char::escape_debug)
            .map(char::len_utf8)
            .sum();
        if displayed + separator + length > DIAGNOSTIC_PATH_LIMIT - TRUNCATED_PATH.len() - 1 {
            if separator != 0 {
                path.push('/');
            }
            path.push_str(TRUNCATED_PATH);
            break;
        }
        if separator != 0 {
            path.push('/');
        }
        path.push_str(component);
        displayed += separator + length;
    }
    path
}

impl fmt::Display for NameList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, name) in self.samples.iter().enumerate() {
            if index > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{name:?}")?;
        }
        if self.total > self.samples.len() {
            write!(f, " and {} more", self.total - self.samples.len())?;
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
                changes.diff(&mut Vec::new(), before, after);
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
    fn diff<'a>(
        &mut self,
        components: &mut Vec<&'a str>,
        before: &'a BTreeMap<String, VfsSnapshot>,
        after: &'a BTreeMap<String, VfsSnapshot>,
    ) {
        for (name, expected) in before {
            components.push(name);
            match (expected, after.get(name)) {
                (_, None) => self
                    .missing
                    .record(|| diagnostic_path(components.iter().copied())),
                (
                    VfsSnapshot::Dir { children: before },
                    Some(VfsSnapshot::Dir { children: after }),
                ) => self.diff(components, before, after),
                (expected, Some(found)) if expected != found => {
                    self.changed
                        .record(|| diagnostic_path(components.iter().copied()));
                }
                _ => {}
            }
            components.pop();
        }
        for name in after.keys().filter(|name| !before.contains_key(*name)) {
            components.push(name);
            self.added
                .record(|| diagnostic_path(components.iter().copied()));
            components.pop();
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
        let mut list = NameList::default();
        for index in 0..NAME_LIMIT {
            list.record(|| index.to_string());
        }
        assert!(!list.to_string().contains("more"));
    }

    #[test]
    fn omitted_names_never_invoke_their_formatting_closures() {
        let mut names = NameList::default();
        let mut calls = 0;
        assert!(names.is_empty());
        for index in 0..10_000 {
            names.record(|| {
                calls += 1;
                index.to_string()
            });
        }
        assert_eq!(calls, NAME_LIMIT);
        assert_eq!(names.samples().len(), NAME_LIMIT);
        assert_eq!(names.total(), 10_000);
        assert!(!names.is_empty());
        assert_eq!(names.clone(), names);
        assert_eq!(
            names.to_string(),
            "\"0\", \"1\", \"2\", \"3\", \"4\", \"5\", \"6\", \"7\" and 9992 more"
        );
    }

    #[test]
    fn borrowed_directory_stack_keeps_changed_sibling_paths_exact() {
        let before = VfsSnapshot::dir([
            ("a", VfsSnapshot::dir([("leaf", VfsSnapshot::file("old"))])),
            ("b", VfsSnapshot::dir([("leaf", VfsSnapshot::file("same"))])),
            ("c", VfsSnapshot::file("old")),
        ]);
        let after = VfsSnapshot::dir([
            ("a", VfsSnapshot::dir([("leaf", VfsSnapshot::file("new"))])),
            ("b", VfsSnapshot::dir([("leaf", VfsSnapshot::file("same"))])),
            ("c", VfsSnapshot::file("new")),
        ]);
        let SnapshotMismatch::Tree { changed, .. } =
            SnapshotMismatch::between(Some(&before), Some(&after))
        else {
            panic!("Expected changed leaves.");
        };
        assert_eq!(changed.samples(), ["a/leaf", "c"]);
        assert_eq!(changed.total(), 2);
    }

    #[test]
    fn large_tree_differences_retain_only_the_first_eight_names_per_category() {
        let before = VfsSnapshot::dir((0..10_000).flat_map(|index| {
            [
                (format!("changed{index:05}"), VfsSnapshot::file("old")),
                (format!("missing{index:05}"), VfsSnapshot::empty_file()),
                (format!("same{index:05}"), VfsSnapshot::empty_dir()),
            ]
        }));
        let after = VfsSnapshot::dir((0..10_000).flat_map(|index| {
            [
                (format!("added{index:05}"), VfsSnapshot::empty_dir()),
                (format!("changed{index:05}"), VfsSnapshot::file("new")),
                (format!("same{index:05}"), VfsSnapshot::empty_dir()),
            ]
        }));
        let reason = SnapshotMismatch::between(Some(&before), Some(&after));
        let SnapshotMismatch::Tree {
            added,
            missing,
            changed,
            ..
        } = &reason
        else {
            panic!("Expected tree differences.");
        };
        for (prefix, names) in [("added", added), ("missing", missing), ("changed", changed)] {
            assert_eq!(names.samples().len(), NAME_LIMIT);
            assert_eq!(names.total(), 10_000);
            assert_eq!(
                names.samples(),
                (0..8)
                    .map(|index| format!("{prefix}{index:05}"))
                    .collect::<Vec<_>>()
            );
            assert!(names.to_string().ends_with(" and 9992 more"));
        }
        assert!(reason
            .to_string()
            .contains("expected directory with 20000 files and 10000 directories"));
    }

    #[test]
    fn raw_child_components_are_sanitized_before_diagnostic_paths_are_built() {
        const SECRET: &str = "SENTINEL-RAW-KEY";
        for name in [
            String::new(),
            ".".into(),
            "..".into(),
            format!("../{SECRET}"),
            format!("safe/{SECRET}"),
            format!("safe\\{SECRET}"),
            format!("\0{SECRET}"),
            format!("\n{SECRET}"),
            format!("\u{1b}{SECRET}"),
            format!("{}{SECRET}", "x".repeat(256)),
        ] {
            let raw = VfsSnapshot::dir([(name.clone(), VfsSnapshot::empty_file())]);
            let empty = VfsSnapshot::empty_dir();
            for (before, after) in [(&raw, &empty), (&empty, &raw)] {
                let message = SnapshotMismatch::between(Some(before), Some(after)).to_string();
                assert!(message.contains("\"<invalid>\""), "{}", message);
                assert!(!message.contains(SECRET), "{}", message);
            }
            let before = VfsSnapshot::dir([(
                name.clone(),
                VfsSnapshot::dir([("leaf", VfsSnapshot::file("old"))]),
            )]);
            let after =
                VfsSnapshot::dir([(name, VfsSnapshot::dir([("leaf", VfsSnapshot::file("new"))]))]);
            let message = SnapshotMismatch::between(Some(&before), Some(&after)).to_string();
            assert!(
                message.contains("changed \"<invalid>/leaf\""),
                "{}",
                message
            );
            assert!(!message.contains(SECRET), "{}", message);
        }
    }

    #[test]
    fn deep_diagnostic_paths_have_a_fixed_display_bound() {
        let mut before = VfsSnapshot::file("old");
        let mut after = VfsSnapshot::file("new");
        for _ in 0..64 {
            let name = "é\"".repeat(80);
            before = VfsSnapshot::dir([(name.clone(), before)]);
            after = VfsSnapshot::dir([(name, after)]);
        }
        let SnapshotMismatch::Tree { changed, .. } =
            SnapshotMismatch::between(Some(&before), Some(&after))
        else {
            panic!("Expected a changed leaf.");
        };
        assert!(changed.to_string().len() <= 1024);
        assert!(changed.to_string().ends_with("...\""));
    }

    #[test]
    fn valid_child_names_remain_quoted_and_escaped() {
        let name = "quote\" apostrophe' café";
        let tree = VfsSnapshot::dir([(name, VfsSnapshot::empty_file())]);
        let message =
            SnapshotMismatch::between(Some(&VfsSnapshot::empty_dir()), Some(&tree)).to_string();
        assert!(message.contains(&format!("added {name:?};")), "{}", message);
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
