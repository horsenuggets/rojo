use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, Write},
    mem::zeroed,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, GetFileType, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
};

pub(super) struct Directory {
    path: PathBuf,
    ancestors: Vec<File>,
}

fn information(file: &File, directory: bool) -> anyhow::Result<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: The owned file handle and output structure remain valid for both APIs.
    let info = unsafe {
        let mut info = zeroed();
        if GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        anyhow::ensure!(
            GetFileType(file.as_raw_handle()) == FILE_TYPE_DISK,
            "The plan output requires a disk file or directory."
        );
        info
    };
    anyhow::ensure!(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory,
        "The plan output refuses reparse points and unexpected file types."
    );
    Ok(info)
}

impl Directory {
    pub(super) fn open(path: &Path) -> anyhow::Result<Self> {
        let mut directory = Self {
            path: path.into(),
            ancestors: Vec::new(),
        };
        // Pin from the volume/share root downwards. No path-based operation below can
        // subsequently be redirected by renaming any ancestor or replacing it with a
        // junction. Opening only the final parent would not protect its ancestors.
        for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let file = OpenOptions::new()
                .access_mode(0)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(ancestor)?;
            information(&file, true)?;
            directory.ancestors.push(file);
        }
        directory.validate()?;
        Ok(directory)
    }

    pub(super) fn validate(&self) -> anyhow::Result<()> {
        for file in &self.ancestors {
            information(file, true)?;
        }
        Ok(())
    }

    pub(super) fn validate_destination(&self, name: &OsStr) -> anyhow::Result<()> {
        // A plan is a directory entry, never an NTFS alternate data stream.
        anyhow::ensure!(
            !name.encode_wide().any(|unit| unit == u16::from(b':')),
            "The plan output refuses alternate data streams."
        );
        match std::fs::symlink_metadata(self.path.join(name)) {
            Ok(metadata)
                if metadata.is_file()
                    && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 =>
            {
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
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
        let mut temporary = tempfile::Builder::new()
            .prefix(".rojo-plan-")
            .tempfile_in(&self.path)?;
        temporary.write_all(bytes)?;
        temporary.as_file().sync_all()?;
        self.validate_destination(name)?;
        before_publish();
        self.validate()?;
        anyhow::ensure!(
            information(temporary.as_file(), false)?.nNumberOfLinks == 1,
            "The plan temporary file is no longer a fresh regular file."
        );
        // tempfile uses MoveFileExW with MOVEFILE_REPLACE_EXISTING on Windows. This
        // replaces the destination entry (including a late symlink), not its inode or
        // link target. Path-based publication is safe here because every ancestor is
        // retained without FILE_SHARE_DELETE until publication and cleanup finish.
        // Keep cleanup local instead of retaining the temporary in an anyhow error.
        temporary
            .persist(self.path.join(name))
            .map_err(|error| error.error)?;
        Ok(())
    }
}
