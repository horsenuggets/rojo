//! A plan is published by replacing one outside-project directory entry, never by
//! opening its old inode for writing. Retained ancestors keep publication and cleanup
//! from following a substituted directory symlink. This is not filesystem CAS against
//! arbitrary external writers moving directories or changing mount points.

use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
#[path = "plan_output_unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "plan_output_windows.rs"]
mod platform;

pub(super) struct PlanOutput {
    anchor: platform::Directory,
    name: OsString,
    path: PathBuf,
}

impl PlanOutput {
    pub(super) fn acquire(path: &Path, root: &Path) -> anyhow::Result<Self> {
        let path = super::resolve_path(path)?;
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            anyhow::bail!("The plan path \"{}\" has no file name.", path.display());
        };
        let parent = fs_err::canonicalize(parent)?;
        let root = fs_err::canonicalize(root)?;
        let path = parent.join(name);
        anyhow::ensure!(
            !path.starts_with(&root),
            "Refused to write the plan to \"{}\", which is inside the project folder \"{}\". Choose a path outside the project.",
            path.display(),
            root.display()
        );
        let anchor = platform::Directory::open(&parent)?;
        let output = Self {
            anchor,
            name: name.into(),
            path,
        };
        output.anchor.validate()?;
        output.anchor.validate_destination(&output.name)?;
        Ok(output)
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn validate_inputs(
        &self,
        input: Option<(&Path, &Path)>,
        baseline: &memofs::VfsObservation,
    ) -> anyhow::Result<()> {
        // Keep the original identity protected even if the local input is retargeted,
        // and recheck its current resolution without decoding or reading its contents.
        let current_input = input
            .map(|(path, _)| fs_err::canonicalize(path))
            .transpose()?;
        let inputs: Vec<_> = input
            .into_iter()
            .flat_map(|(path, initial)| [path, initial])
            .chain(current_input.as_deref())
            .collect();
        let canonical = match fs_err::canonicalize(&self.path) {
            Ok(path) => Some(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        anyhow::ensure!(
            !is_protected_entry(&self.path, canonical.as_deref(), &inputs, baseline),
            "Refused to write the plan to \"{}\", which identifies a protected input entry. Choose a path other than the local input or an initially read project file.",
            self.path.display()
        );
        Ok(())
    }

    pub(super) fn write(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.anchor.write(&self.name, bytes, || {})
    }
}

// Compare directory entries, not file IDs. Atomic publication may safely replace a
// different hard-link entry without touching the input's bytes.
fn is_protected_entry(
    path: &Path,
    canonical: Option<&Path>,
    inputs: &[&Path],
    baseline: &memofs::VfsObservation,
) -> bool {
    use crate::syncback::relocation_transaction::same_canonical_spelling;

    let matches = |protected: &Path| {
        same_canonical_spelling(path, protected)
            || canonical.is_some_and(|canonical| same_canonical_spelling(canonical, protected))
    };
    inputs.iter().any(|path| matches(path))
        || baseline
            .read_file_paths()
            .any(|(entry, canonical)| matches(entry) || matches(canonical))
}

fn invalid_destination() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Refused to write the plan to a nonregular file or through a symbolic link, including a dangling symbolic link.",
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn fixture(base: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let project = base.join("project");
        let parent = base.join("outside/src");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::create_dir_all(&parent).unwrap();
        fs::write(project.join("src/Old.luau"), b"source").unwrap();
        fs::write(project.join("default.project.json"), b"declaration").unwrap();
        (project, parent.clone(), parent.join("plan.json"))
    }

    fn assert_project_unchanged(project: &Path) {
        assert_eq!(fs::read(project.join("src/Old.luau")).unwrap(), b"source");
        assert_eq!(
            fs::read(project.join("default.project.json")).unwrap(),
            b"declaration"
        );
        assert_eq!(fs::read_dir(project).unwrap().count(), 2);
        assert_eq!(fs::read_dir(project.join("src")).unwrap().count(), 1);
    }

    #[test]
    fn protection_uses_sealed_read_entries_not_listed_or_later_files() {
        use memofs::{InMemoryFs, Vfs, VfsSnapshot};

        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot(
                "outside",
                VfsSnapshot::dir([
                    ("read", VfsSnapshot::file("private source")),
                    ("unread", VfsSnapshot::empty_file()),
                ]),
            )
            .unwrap();
        let vfs = Vfs::new(backend);
        vfs.set_watch_enabled(false);
        vfs.begin_observation().unwrap();
        vfs.read_dir("outside").unwrap().for_each(drop);
        vfs.read("outside/read").unwrap();
        let baseline = vfs.finish_observation().unwrap();
        vfs.read("outside/unread").unwrap();
        drop(vfs);
        for (entry, canonical, expected) in [
            ("outside/read", None, true),
            ("alias", Some("outside/read"), true),
            ("outside/unread", Some("outside/unread"), false),
            ("outside/hardlink", Some("outside/hardlink"), false),
            ("outside/absent", None, false),
            ("input.rbxl", None, true),
            ("input-alias", Some("input.rbxl"), true),
        ] {
            assert_eq!(
                is_protected_entry(
                    Path::new(entry),
                    canonical.map(Path::new),
                    &[Path::new("input.rbxl")],
                    &baseline
                ),
                expected,
                "{entry}"
            );
        }
    }

    #[test]
    fn protection_rechecks_destination_resolution_before_publication() {
        let directory = tempfile::tempdir().unwrap();
        let (project, parent, path) = fixture(directory.path());
        let input = fs::canonicalize(project.join("src/Old.luau")).unwrap();
        let baseline = memofs::VfsObservation::default();
        let output = PlanOutput::acquire(&path, &project).unwrap();
        output
            .validate_inputs(Some((&input, &input)), &baseline)
            .unwrap();
        if !symlink_file(&input, &path) {
            return;
        }
        let error = output
            .validate_inputs(Some((&input, &input)), &baseline)
            .unwrap_err();
        assert!(error.to_string().contains("protected input entry"));
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
        assert_project_unchanged(&project);
    }

    #[test]
    fn protection_rechecks_a_retargeted_local_input_without_reading_payloads() {
        let directory = tempfile::tempdir().unwrap();
        let (project, parent, path) = fixture(directory.path());
        let initial = fs::canonicalize(project.join("src/Old.luau")).unwrap();
        let input = parent.join("input.rbxl");
        if !symlink_file(&initial, &input) {
            return;
        }
        fs::write(&path, b"unread plan destination").unwrap();
        let baseline = memofs::VfsObservation::default();
        let output = PlanOutput::acquire(&path, &project).unwrap();
        output
            .validate_inputs(Some((&input, &initial)), &baseline)
            .unwrap();
        fs::remove_file(&input).unwrap();
        assert!(symlink_file(&path, &input));
        let error = output
            .validate_inputs(Some((&input, &initial)), &baseline)
            .unwrap_err();
        assert!(error.to_string().contains("protected input entry"));
        assert_eq!(fs::read(&path).unwrap(), b"unread plan destination");
        assert_project_unchanged(&project);
    }

    #[cfg(windows)]
    #[test]
    fn protection_matches_equivalent_windows_canonical_prefixes() {
        let baseline = memofs::VfsObservation::default();
        assert!(is_protected_entry(
            Path::new(r"C:\outside\input.rbxl"),
            None,
            &[Path::new(r"\\?\C:\outside\input.rbxl")],
            &baseline
        ));
        assert!(!is_protected_entry(
            Path::new(r"C:\outside\hardlink.rbxl"),
            None,
            &[Path::new(r"\\?\C:\outside\input.rbxl")],
            &baseline
        ));
    }

    #[test]
    fn replaces_hard_links_to_sources_and_declarations_repeatedly() {
        for target in ["src/Old.luau", "default.project.json"] {
            let directory = tempfile::tempdir().unwrap();
            let (project, parent, path) = fixture(directory.path());
            fs::hard_link(project.join(target), &path).unwrap();
            #[cfg(windows)]
            let attributes = project_attributes(&project);
            let output = PlanOutput::acquire(&path, &project).unwrap();
            for bytes in [b"first".as_slice(), b"second".as_slice()] {
                output.write(bytes).unwrap();
                assert_eq!(fs::read(&path).unwrap(), bytes);
                assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
                assert_project_unchanged(&project);
                #[cfg(windows)]
                assert_eq!(project_attributes(&project), attributes);
            }
        }
    }

    #[cfg(windows)]
    fn project_attributes(project: &Path) -> [u32; 2] {
        use std::os::windows::fs::MetadataExt;

        ["src/Old.luau", "default.project.json"].map(|target| {
            fs::metadata(project.join(target))
                .unwrap()
                .file_attributes()
        })
    }

    #[cfg(windows)]
    fn assert_sharing_refusal(result: io::Result<()>) {
        let error = result.expect_err("The retained handle must prevent substitution.");
        assert!(
            error.kind() == io::ErrorKind::PermissionDenied
                || error.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32),
            "Unexpected substitution error. {error}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_ancestor_handles_block_renames_until_output_is_dropped() {
        for ancestor_depth in [0, 1, 2] {
            let directory = tempfile::tempdir().unwrap();
            let (project, parent, path) = fixture(directory.path());
            let attributes = project_attributes(&project);
            let ancestor = parent.ancestors().nth(ancestor_depth).unwrap();
            let detached = directory.path().with_extension("detached");
            let output = PlanOutput::acquire(&path, &project).unwrap();
            assert_sharing_refusal(fs::rename(ancestor, &detached));
            output
                .anchor
                .write(&output.name, b"intended plan", || {
                    assert_sharing_refusal(fs::rename(ancestor, &detached));
                })
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"intended plan");
            assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
            assert_project_unchanged(&project);
            assert_eq!(project_attributes(&project), attributes);
            drop(output);
            fs::rename(ancestor, &detached).unwrap();
            fs::rename(&detached, ancestor).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_staging_handle_blocks_substitution_and_cleans_retained_errors() {
        for target in ["src/Old.luau", "default.project.json"] {
            for fail_publication in [false, true] {
                let directory = tempfile::tempdir().unwrap();
                let (project, parent, path) = fixture(directory.path());
                let path = path.with_file_name("plan-\u{10437}-\u{8a08}\u{753b}.json");
                let attributes = project_attributes(&project);
                let replacement = parent.join("replacement");
                fs::hard_link(project.join(target), &replacement).unwrap();
                let output = PlanOutput::acquire(&path, &project).unwrap();
                let bytes = b"{\"intended\":true}\n";
                let result = output.anchor.write(&output.name, bytes, || {
                    let staged: Vec<_> = fs::read_dir(&parent)
                        .unwrap()
                        .map(|entry| entry.unwrap().path())
                        .filter(|path| {
                            path.file_name()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with(".rojo-plan-")
                        })
                        .collect();
                    assert_eq!(staged.len(), 1);
                    let staged = &staged[0];
                    assert_sharing_refusal(fs::rename(staged, parent.join("stolen")));
                    assert_sharing_refusal(fs::remove_file(staged));
                    assert_sharing_refusal(fs::rename(&replacement, staged));
                    assert!(fs::hard_link(project.join(target), staged).is_err());
                    let writer = fs::OpenOptions::new().write(true).open(staged);
                    assert_sharing_refusal(writer.map(drop));
                    assert_project_unchanged(&project);
                    assert_eq!(project_attributes(&project), attributes);
                    if fail_publication {
                        fs::create_dir(&path).unwrap();
                    }
                });
                if fail_publication {
                    assert!(result.is_err());
                    assert!(path.is_dir());
                    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
                } else {
                    result.as_ref().unwrap();
                    assert_eq!(fs::read(&path).unwrap(), bytes);
                }
                // Keep the result alive while checking cleanup and managed hardlinks.
                assert_eq!(fs::read_dir(&parent).unwrap().count(), 2);
                assert!(!parent.join("stolen").exists());
                assert_project_unchanged(&project);
                assert_eq!(project_attributes(&project), attributes);
                drop(result);
            }
        }
    }

    #[test]
    fn refuses_nonregular_destinations_before_and_after_acquisition() {
        let directory = tempfile::tempdir().unwrap();
        let (project, parent, path) = fixture(directory.path());
        fs::create_dir(&path).unwrap();
        assert!(PlanOutput::acquire(&path, &project).is_err());
        fs::remove_dir(&path).unwrap();
        let output = PlanOutput::acquire(&path, &project).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(output.write(b"plan").is_err());
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
        assert_project_unchanged(&project);
    }

    #[cfg(any(unix, windows))]
    fn symlink_file(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        let result = std::os::unix::fs::symlink(target, link);
        #[cfg(windows)]
        let result = std::os::windows::fs::symlink_file(target, link);
        match result {
            Ok(()) => true,
            #[cfg(windows)]
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                eprintln!("Symbolic link fixture requires Windows symlink privilege.");
                false
            }
            Err(error) => panic!("Cannot create symbolic link fixture. {error}"),
        }
    }

    #[test]
    fn final_symlink_substitution_after_acquisition_is_refused_without_writes() {
        for target in ["src/Old.luau", "default.project.json"] {
            let directory = tempfile::tempdir().unwrap();
            let (project, parent, path) = fixture(directory.path());
            let output = PlanOutput::acquire(&path, &project).unwrap();
            if !symlink_file(&project.join(target), &path) {
                return;
            }
            assert!(output.write(b"plan").is_err());
            assert!(fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
            assert_project_unchanged(&project);
        }
    }

    #[test]
    fn final_symlink_substitution_at_publication_replaces_only_the_link() {
        for target in ["src/Old.luau", "default.project.json"] {
            let directory = tempfile::tempdir().unwrap();
            let (project, parent, path) = fixture(directory.path());
            // Probe privileges before entering the infallible publication hook.
            if !symlink_file(&project.join(target), &path) {
                return;
            }
            fs::remove_file(&path).unwrap();
            let output = PlanOutput::acquire(&path, &project).unwrap();
            output
                .anchor
                .write(&output.name, b"plan", || {
                    assert!(symlink_file(&project.join(target), &path));
                })
                .unwrap();
            assert!(fs::symlink_metadata(&path).unwrap().file_type().is_file());
            assert_eq!(fs::read(&path).unwrap(), b"plan");
            assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
            assert_project_unchanged(&project);
        }
    }

    #[test]
    fn ancestor_substitution_at_publication_is_refused_or_pinned_without_leftovers() {
        for ancestor_depth in [0, 1] {
            let directory = tempfile::tempdir().unwrap();
            let (project, parent, path) = fixture(directory.path());
            let ancestor = parent.ancestors().nth(ancestor_depth).unwrap();
            let detached = directory.path().join("detached");
            let output = PlanOutput::acquire(&path, &project).unwrap();
            let mut swapped = false;
            let result = output.anchor.write(&output.name, b"plan", || {
                match fs::rename(ancestor, &detached) {
                    Ok(()) => {
                        swapped = true;
                        #[cfg(unix)]
                        std::os::unix::fs::symlink(&project, ancestor).unwrap();
                        #[cfg(windows)]
                        std::os::windows::fs::symlink_dir(&project, ancestor).unwrap();
                    }
                    #[cfg(windows)]
                    Err(error)
                        if error.kind() == io::ErrorKind::PermissionDenied
                            || error.raw_os_error()
                                == Some(
                                    windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32,
                                ) => {}
                    Err(error) => panic!("Cannot substitute output ancestor. {error}"),
                }
            });
            if swapped {
                assert!(result.is_err());
                let detached_parent = if ancestor_depth == 0 {
                    detached.clone()
                } else {
                    detached.join("src")
                };
                assert_eq!(fs::read_dir(detached_parent).unwrap().count(), 0);
                #[cfg(unix)]
                fs::remove_file(ancestor).unwrap();
                #[cfg(windows)]
                fs::remove_dir(ancestor).unwrap();
                fs::rename(&detached, ancestor).unwrap();
            } else {
                // Windows holds every ancestor without delete sharing, so the attempted
                // swap fails while ordinary publication still succeeds.
                result.unwrap();
                assert_eq!(fs::read(&path).unwrap(), b"plan");
                assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
            }
            assert_project_unchanged(&project);
        }
    }

    #[test]
    fn destination_directory_substitution_cleans_temporary_even_while_error_is_retained() {
        let directory = tempfile::tempdir().unwrap();
        let (project, parent, path) = fixture(directory.path());
        let output = PlanOutput::acquire(&path, &project).unwrap();
        let result = output.anchor.write(&output.name, b"plan", || {
            fs::create_dir(&path).unwrap();
        });
        assert!(result.is_err());
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
        assert_project_unchanged(&project);
    }

    #[cfg(unix)]
    #[test]
    fn special_file_destinations_are_refused_without_opening_them() {
        use std::os::unix::net::UnixListener;

        let directory = tempfile::tempdir().unwrap();
        let (project, parent, path) = fixture(directory.path());
        let output = PlanOutput::acquire(&path, &project).unwrap();
        #[cfg(target_os = "linux")]
        {
            rustix::fs::mkfifoat(
                rustix::fs::CWD,
                &path,
                rustix::fs::Mode::from_raw_mode(0o600),
            )
            .unwrap();
            assert!(PlanOutput::acquire(&path, &project).is_err());
            assert!(output.write(b"plan").is_err());
            fs::remove_file(&path).unwrap();
        }
        let _listener = UnixListener::bind(&path).unwrap();
        assert!(PlanOutput::acquire(&path, &project).is_err());
        assert!(output.write(b"plan").is_err());
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
        assert_project_unchanged(&project);
    }
}
