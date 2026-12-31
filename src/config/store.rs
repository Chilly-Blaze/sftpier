//! Versioned snapshots. A stale selection can never target another window's row.
use super::{
    Extensions, Profile, data_lock,
    migration::{self, DATA_DIR, user_data_dir},
};
use crate::storage::{atomic_json, read_json};
use serde::{Deserialize, Serialize};
#[cfg(any(test, feature = "verify-ui"))]
use std::fs;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) const CONNECTIONS: &str = "connections.json";
pub(super) const VERSION: u32 = 1;

#[derive(PartialEq, Serialize, Deserialize)]
pub(super) struct Store {
    #[serde(default)]
    schema_version: u32,
    profiles: Vec<Profile>,
    #[serde(flatten)]
    extra: Extensions,
}

impl Store {
    pub(super) fn read(base: &Path) -> io::Result<Option<Self>> {
        let path = base.join(CONNECTIONS);
        let Some(mut store) = read_json::<Self>(&path)? else {
            return Ok(None);
        };
        // Unversioned releases use the same profiles array. Upgrade in memory
        // and persist only on import or an explicit user change.
        match store.schema_version {
            0 => store.schema_version = VERSION,
            VERSION => {}
            version => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} 的配置版本 {version} 需要更新的轻栈。", path.display()),
                ));
            }
        }
        Ok(Some(store))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.profiles.is_empty() && self.extra.is_empty()
    }

    pub(super) fn write(&self, base: &Path) -> io::Result<()> {
        atomic_json(&base.join(CONNECTIONS), self)
    }
}

impl Default for Store {
    fn default() -> Self {
        Self {
            schema_version: VERSION,
            profiles: Vec::new(),
            extra: Extensions::new(),
        }
    }
}

pub struct Profiles {
    pub base: PathBuf,
    store: Store,
}

impl Profiles {
    pub fn open() -> io::Result<Self> {
        let legacy = std::env::current_exe()?.with_file_name(DATA_DIR);
        Self::open_migrating(user_data_dir()?, &legacy)
    }

    pub(super) fn open_migrating(base: PathBuf, legacy: &Path) -> io::Result<Self> {
        let store = match Store::read(&base)? {
            Some(store) => store,
            None if legacy.try_exists()? => migration::import(&base, legacy)?,
            None => Store::default(),
        };
        Ok(Self { base, store })
    }

    #[cfg(any(test, feature = "verify-ui"))]
    pub fn open_at(base: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&base)?;
        let store = Store::read(&base)?.unwrap_or_default();
        Ok(Self { base, store })
    }

    pub fn refresh(&mut self) -> io::Result<bool> {
        let store = Store::read(&self.base)?.unwrap_or_default();
        let changed = self.store != store;
        self.store = store;
        Ok(changed)
    }

    pub fn items(&self) -> &[Profile] {
        &self.store.profiles
    }

    pub fn save(&mut self, index: Option<usize>, profile: Profile) -> io::Result<()> {
        self.update(index, |rows| match index {
            Some(i) => rows[i] = profile,
            None => rows.push(profile),
        })
    }

    pub fn remove(&mut self, index: usize) -> io::Result<()> {
        self.update(Some(index), |rows| {
            rows.remove(index);
        })
    }

    fn update(
        &mut self,
        selection: Option<usize>,
        edit: impl FnOnce(&mut Vec<Profile>),
    ) -> io::Result<()> {
        let _lock = data_lock(&self.base)?;
        let mut store = Store::read(&self.base)?.unwrap_or_default();
        // Appends can safely rebase. Edits and removals refer to this exact snapshot.
        if selection.is_some_and(|i| self.store != store || i >= store.profiles.len()) {
            self.store = store;
            return Err(io::Error::other(
                "其他窗口已更新连接列表，请重新选择后操作。",
            ));
        }
        edit(&mut store.profiles);
        store.write(&self.base)?;
        self.store = store;
        Ok(())
    }
}
