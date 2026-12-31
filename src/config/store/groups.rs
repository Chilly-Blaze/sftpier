//! Group names are local to the connection book. Membership travels with
//! each profile, leaving its array position as the sole manual sort order.
use super::{Profile, Profiles, Revision, Store, stale_selection};
use crate::filename::require_leaf;
use std::{collections::BTreeSet, io, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Destination {
    Before(usize),
    After(usize),
    /// Append to a folder, or to the ungrouped list when dropped on blank space.
    Group(Option<usize>),
}

impl Store {
    pub(super) fn validate_groups(&self) -> io::Result<()> {
        let mut seen = BTreeSet::new();
        for name in &self.groups {
            require_leaf(name.trim())?;
            if !seen.insert(name.trim().to_lowercase()) {
                return Err(io::Error::other("已有同名分组。"));
            }
        }
        for profile in &self.profiles {
            if let Some(name) = &profile.group
                && !self.groups.contains(name)
            {
                return Err(io::Error::other(format!("找不到连接分组“{name}”。")));
            }
        }
        Ok(())
    }

    fn group_name(&self, index: Option<usize>) -> io::Result<Option<String>> {
        index
            .map(|i| self.groups.get(i).cloned().ok_or_else(stale_selection))
            .transpose()
    }

    fn change_membership(&mut self, index: usize, new: Option<String>) -> io::Result<()> {
        let old = self.groups.get(index).ok_or_else(stale_selection)?;
        for profile in &mut self.profiles {
            if profile.group.as_ref() == Some(old) {
                profile.group.clone_from(&new);
            }
        }
        if let Some(name) = new {
            self.groups[index] = name;
        } else {
            self.groups.remove(index);
        }
        Ok(())
    }

    fn insertion(&self, destination: Destination) -> io::Result<(usize, Option<String>)> {
        match destination {
            Destination::Group(index) => Ok((self.profiles.len(), self.group_name(index)?)),
            Destination::Before(i) | Destination::After(i) => {
                let target = self.profiles.get(i).ok_or_else(stale_selection)?;
                let after = matches!(destination, Destination::After(_));
                Ok((i + usize::from(after), target.group.clone()))
            }
        }
    }

    fn relocate(&mut self, sources: &[usize], target: Destination) -> io::Result<Range<usize>> {
        let (cut, group) = self.insertion(target)?;
        if sources.is_empty() {
            return Err(stale_selection());
        }
        // Keep the original indices until every selected profile has moved.
        // This also supports noncontiguous selections spanning several groups.
        let mut slots: Vec<_> = std::mem::take(&mut self.profiles)
            .into_iter()
            .map(Some)
            .collect();
        let mut moving = Vec::with_capacity(sources.len());
        for &index in sources {
            let mut profile = slots
                .get_mut(index)
                .and_then(Option::take)
                .ok_or_else(stale_selection)?;
            profile.group.clone_from(&group);
            moving.push(profile);
        }
        let mut rest = slots.into_iter();
        self.profiles.reserve(rest.len());
        self.profiles.extend(rest.by_ref().take(cut).flatten());
        let start = self.profiles.len();
        self.profiles.extend(moving);
        self.profiles.extend(rest.flatten());
        Ok(start..start + sources.len())
    }
}

impl Profiles {
    pub fn groups(&self) -> &[String] {
        &self.store.groups
    }

    pub fn group_of(&self, profile: usize) -> Option<usize> {
        let name = self.items().get(profile)?.group()?;
        self.groups().iter().position(|group| group == name)
    }

    pub fn save_group(&mut self, index: Option<usize>, name: &str) -> io::Result<usize> {
        let name = name.trim();
        require_leaf(name)?;
        let folded = name.to_lowercase();
        self.update(Revision::Displayed, |store| {
            if store
                .groups
                .iter()
                .enumerate()
                .any(|(i, group)| Some(i) != index && group.trim().to_lowercase() == folded)
            {
                return Err(io::Error::other("已有同名分组。"));
            }
            if let Some(i) = index {
                store.change_membership(i, Some(name.into()))?;
                Ok(i)
            } else {
                store.groups.push(name.into());
                Ok(store.groups.len() - 1)
            }
        })
    }

    pub fn dissolve(&mut self, index: usize) -> io::Result<()> {
        self.update(Revision::Displayed, |store| {
            store.change_membership(index, None)
        })
    }

    pub fn add_to(&mut self, group: Option<usize>, mut profile: Profile) -> io::Result<()> {
        let revision = if group.is_some() {
            Revision::Displayed
        } else {
            Revision::Latest
        };
        self.update(revision, |store| {
            profile.group = store.group_name(group)?;
            store.profiles.push(profile);
            Ok(())
        })
    }

    pub fn relocate(&mut self, sources: &[usize], target: Destination) -> io::Result<Range<usize>> {
        self.update(Revision::Displayed, |store| store.relocate(sources, target))
    }
}
