//! Versioned snapshots. A stale selection can never target another window's row.
mod groups;
use super::{
    Extensions, Profile, data_lock,
    migration::{self, DATA_DIR, user_data_dir},
};
use crate::storage::{atomic_json, read_json};
pub(crate) use groups::Destination;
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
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
        store.validate_groups()?;
        Ok(Some(store))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.profiles.is_empty() && self.groups.is_empty() && self.extra.is_empty()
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
            groups: Vec::new(),
            extra: Extensions::new(),
        }
    }
}

pub struct Profiles {
    pub base: PathBuf,
    store: Store,
}

#[derive(PartialEq)]
enum Revision {
    Latest,
    Displayed,
}

fn stale_selection() -> io::Error {
    io::Error::other("连接列表已更新，请重新选择后操作。")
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

    pub fn save(&mut self, index: Option<usize>, mut profile: Profile) -> io::Result<()> {
        let Some(index) = index else {
            return self.add_to(None, profile);
        };
        self.update(Revision::Displayed, |store| {
            let current = store.profiles.get_mut(index).ok_or_else(stale_selection)?;
            // The connection form edits endpoint settings, never membership.
            profile.group = current.group.take();
            *current = profile;
            Ok(())
        })
    }

    pub fn remove(&mut self, index: usize) -> io::Result<()> {
        self.update(Revision::Displayed, |store| {
            if index >= store.profiles.len() {
                return Err(stale_selection());
            }
            store.profiles.remove(index);
            Ok(())
        })
    }

    fn update<T>(
        &mut self,
        revision: Revision,
        edit: impl FnOnce(&mut Store) -> io::Result<T>,
    ) -> io::Result<T> {
        let _lock = data_lock(&self.base)?;
        let mut store = Store::read(&self.base)?.unwrap_or_default();
        // Only independent appends can safely rebase. All row and group
        // indices must still designate the exact snapshot the user saw.
        if revision == Revision::Displayed && self.store != store {
            self.store = store;
            return Err(stale_selection());
        }
        let result = edit(&mut store)?;
        if store != self.store || revision == Revision::Latest {
            store.write(&self.base)?;
        }
        self.store = store;
        Ok(result)
    }
}
