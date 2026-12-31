//! A private Explorer download lives exactly as long as its IDataObject.
use crate::{file_io::remove_staging, filename::local_child, storage::unique_id};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) struct Staged {
    folder: PathBuf,
    pub(super) files: Vec<PathBuf>,
}

impl Staged {
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn ready(&self) -> bool {
        self.files.iter().all(|file| file.exists())
    }

    pub(crate) fn create<'a>(
        base: &Path,
        names: impl Iterator<Item = &'a str>,
    ) -> io::Result<Self> {
        let parent = base.join("drag");
        let folder = parent.join(unique_id());
        let files = names
            .map(|name| local_child(&folder, name))
            .collect::<io::Result<_>>()?;
        fs::create_dir_all(parent)?;
        fs::create_dir(&folder)?;
        Ok(Self { folder, files })
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        remove_staging(&self.folder);
    }
}

#[test]
fn invalid_names_do_not_create_files_and_read_only_copies_are_removed() {
    let base = crate::test_support::sandbox().unwrap();
    assert!(Staged::create(&base, ["valid", ".."].into_iter()).is_err());
    assert!(!base.join("drag").exists());
    let stage = Staged::create(&base, ["项目"].into_iter()).unwrap();
    fs::create_dir(&stage.files[0]).unwrap();
    let file = stage.files[0].join("只读.txt");
    fs::write(&file, b"test").unwrap();
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    let folder = stage.folder.clone();
    drop(stage);
    assert!(!folder.exists());
    fs::remove_dir_all(base).unwrap();
}
