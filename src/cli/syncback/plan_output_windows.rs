use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, Write},
    mem::{offset_of, size_of, zeroed},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

use windows_sys::Win32::{
    Foundation::GENERIC_WRITE,
    Storage::FileSystem::{
        FileDispositionInfo, FileRenameInfo, GetFileInformationByHandle, GetFileType,
        SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    },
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

fn open_directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        // Metadata-only access does not participate in Windows share checking.
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

struct StagedPlan {
    file: File,
    published: bool,
}

impl StagedPlan {
    fn create(parent: &Path) -> io::Result<Self> {
        loop {
            let path = parent.join(format!(".rojo-plan-{}", uuid::Uuid::new_v4()));
            match OpenOptions::new()
                .write(true)
                .access_mode(DELETE | GENERIC_WRITE | FILE_READ_ATTRIBUTES)
                // Neither the name nor the contents may be replaced while publishing.
                .share_mode(FILE_SHARE_READ)
                .create_new(true)
                .open(path)
            {
                Ok(file) => {
                    return Ok(Self {
                        file,
                        published: false,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn publish(&mut self, path: &Path) -> anyhow::Result<()> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let name_bytes = (name.len() - 1) * size_of::<u16>();
        let buffer_size = (offset_of!(FILE_RENAME_INFO, FileName) + name.len() * size_of::<u16>())
            .max(size_of::<FILE_RENAME_INFO>());
        let buffer_size_u32 = u32::try_from(buffer_size)?;
        // usize storage provides the handle alignment required by FILE_RENAME_INFO,
        // including space for its variable-length UTF-16 tail and struct padding.
        let mut buffer = vec![0usize; buffer_size.div_ceil(size_of::<usize>())];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: The zeroed buffer is aligned and large enough for the SDK layout and
        // the complete filename. Both owned handles remain alive throughout the call.
        unsafe {
            (*info).Anonymous.ReplaceIfExists = true;
            (*info).RootDirectory = std::ptr::null_mut();
            (*info).FileNameLength = u32::try_from(name_bytes)?;
            std::ptr::copy_nonoverlapping(
                name.as_ptr(),
                std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
                name.len(),
            );
            if SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileRenameInfo,
                info.cast(),
                buffer_size_u32,
            ) == 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        self.published = true;
        Ok(())
    }
}

impl Drop for StagedPlan {
    fn drop(&mut self) {
        if !self.published {
            let info = FILE_DISPOSITION_INFO { DeleteFile: true };
            // SAFETY: The owned DELETE-capable handle and fixed-size input remain valid.
            // Never clean up or change attributes through a potentially substituted name.
            if unsafe {
                SetFileInformationByHandle(
                    self.file.as_raw_handle(),
                    FileDispositionInfo,
                    std::ptr::from_ref(&info).cast(),
                    size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            } == 0
            {
                log::warn!(
                    "Could not remove the staged plan file. {}",
                    io::Error::last_os_error()
                );
            }
        }
    }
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
            let file = open_directory(ancestor)?;
            information(&file, true)?;
            directory.ancestors.push(file);
        }
        directory.validate()?;
        Ok(directory)
    }

    pub(super) fn validate(&self) -> anyhow::Result<()> {
        for (path, file) in self
            .path
            .ancestors()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .zip(&self.ancestors)
        {
            let retained = information(file, true)?;
            let bound = information(&open_directory(path)?, true)?;
            anyhow::ensure!(
                retained.dwVolumeSerialNumber == bound.dwVolumeSerialNumber
                    && retained.nFileIndexHigh == bound.nFileIndexHigh
                    && retained.nFileIndexLow == bound.nFileIndexLow,
                "The plan output directory binding changed."
            );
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
        let mut temporary = StagedPlan::create(&self.path)?;
        temporary.file.write_all(bytes)?;
        temporary.file.sync_all()?;
        self.validate_destination(name)?;
        before_publish();
        self.validate()?;
        anyhow::ensure!(
            information(&temporary.file, false)?.nNumberOfLinks == 1,
            "The plan temporary file is no longer a fresh regular file."
        );
        // Rename the validated object, never reopen its temporary pathname. Win32
        // rejects a relative RootDirectory rename with ERROR_INVALID_PARAMETER, so use
        // the absolute destination whose ancestors are pinned against deletion. Only
        // its final entry is replaced, never a symlink target or hard-linked contents.
        temporary.publish(&self.path.join(name))
    }
}
