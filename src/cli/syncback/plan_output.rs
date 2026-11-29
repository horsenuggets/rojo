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

    pub(super) fn write(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.anchor.write(&self.name, bytes, || {})
    }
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
    fn replaces_hard_links_to_sources_and_declarations_repeatedly() {
        for target in ["src/Old.luau", "default.project.json"] {
            let directory = tempfile::tempdir().unwrap();
            let (project, parent, path) = fixture(directory.path());
            fs::hard_link(project.join(target), &path).unwrap();
            let output = PlanOutput::acquire(&path, &project).unwrap();
            for bytes in [b"first".as_slice(), b"second".as_slice()] {
                output.write(bytes).unwrap();
                assert_eq!(fs::read(&path).unwrap(), bytes);
                assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
                assert_project_unchanged(&project);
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
