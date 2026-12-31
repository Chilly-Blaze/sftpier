//! Remove only files in our staging tree, including read-only downloads.
//! Windows junctions and symbolic links are leaves, never recurse through them.
use std::{fs, io, os::windows::fs::MetadataExt, path::Path};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
};

pub(crate) fn is_reparse_point(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

// Clearing FILE_ATTRIBUTE_READONLY on Windows leaves ACLs intact.
#[allow(clippy::permissions_set_readonly_false)]
pub(crate) fn remove_local_file(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    let mut permissions = meta.permissions();
    if !is_reparse_point(&meta) && permissions.readonly() {
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    fs::remove_file(path)
}

pub(crate) fn remove_staging(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if is_reparse_point(&meta) {
        if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            let _ = fs::remove_dir(path);
        } else {
            let _ = fs::remove_file(path);
        }
        return;
    }
    if !meta.is_dir() {
        let _ = remove_local_file(path);
        return;
    }
    if fs::remove_dir_all(path).is_ok() {
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            remove_staging(&entry.path());
        }
        let _ = fs::remove_dir(path);
    }
}
