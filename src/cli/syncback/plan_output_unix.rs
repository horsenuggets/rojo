use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::Write,
    path::{Component, Path},
};

use rustix::fs::{self as at, AtFlags, FileType, Mode, OFlags};

const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) struct Directory {
    root: File,
    ancestors: Vec<(OsString, File)>,
}

fn same_entry(parent: &File, name: &OsStr, file: &File) -> anyhow::Result<()> {
    let entry = at::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    let opened = at::fstat(file)?;
    anyhow::ensure!(
        entry.st_dev == opened.st_dev
            && entry.st_ino == opened.st_ino
            && entry.st_mode == opened.st_mode,
        "The plan output directory or temporary file changed. Retry with a stable outside-project path."
    );
    Ok(())
}

impl Directory {
    pub(super) fn open(path: &Path) -> anyhow::Result<Self> {
        let mut directory = Self {
            root: File::from(at::open(Path::new("/"), DIRECTORY_FLAGS, Mode::empty())?),
            ancestors: Vec::new(),
        };
        for component in path.components() {
            match component {
                Component::RootDir => (),
                Component::Normal(name) => {
                    let file = File::from(at::openat(
                        directory.parent(),
                        name,
                        DIRECTORY_FLAGS,
                        Mode::empty(),
                    )?);
                    same_entry(directory.parent(), name, &file)?;
                    directory.ancestors.push((name.into(), file));
                }
                _ => anyhow::bail!("The plan output parent must be canonical and absolute."),
            }
        }
        directory.validate()?;
        Ok(directory)
    }

    fn parent(&self) -> &File {
        self.ancestors.last().map_or(&self.root, |(_, file)| file)
    }

    pub(super) fn validate(&self) -> anyhow::Result<()> {
        let mut parent = &self.root;
        for (name, directory) in &self.ancestors {
            same_entry(parent, name, directory)?;
            parent = directory;
        }
        Ok(())
    }

    pub(super) fn validate_destination(&self, name: &OsStr) -> anyhow::Result<()> {
        match at::statat(self.parent(), name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(entry) if FileType::from_raw_mode(entry.st_mode) == FileType::RegularFile => Ok(()),
            Err(rustix::io::Errno::NOENT) => Ok(()),
            Ok(_) => Err(super::invalid_destination().into()),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn write(
        &self,
        name: &OsStr,
        bytes: &[u8],
        before_publish: impl FnOnce(),
    ) -> anyhow::Result<()> {
        self.validate()?;
        self.validate_destination(name)?;
        let temporary_name: OsString =
            format!(".rojo-plan-{}.tmp", uuid::Uuid::new_v4().simple()).into();
        let file = File::from(at::openat(
            self.parent(),
            &temporary_name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        let temporary = Temporary {
            directory: self.parent(),
            file,
            name: temporary_name,
        };
        let mut file = &temporary.file;
        file.write_all(bytes)?;
        file.sync_all()?;
        self.validate_destination(name)?;
        before_publish();
        self.validate()?;
        let stat = at::fstat(file)?;
        anyhow::ensure!(
            FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile && stat.st_nlink == 1,
            "The plan temporary file is no longer a fresh regular file."
        );
        same_entry(self.parent(), &temporary.name, file)?;
        // Both names are resolved against the retained outside directory, including if
        // an ancestor changes after revalidation. renameat replaces a late final symlink
        // itself, never its target, and breaks any old destination hard link.
        at::renameat(self.parent(), &temporary.name, self.parent(), name)?;
        Ok(())
    }
}

struct Temporary<'a> {
    directory: &'a File,
    file: File,
    name: OsString,
}

impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        // The same descriptor also cleans a detached directory after a refused swap.
        // Do not delete a substituted temporary entry owned by another writer.
        if same_entry(self.directory, &self.name, &self.file).is_ok() {
            let _ = at::unlinkat(self.directory, &self.name, AtFlags::empty());
        }
    }
}
