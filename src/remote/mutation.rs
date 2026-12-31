//! Single-directory mutations. Reserve source and destination trees before I/O.
use super::{MetadataSource, Remote, Result, failure, join};
use crate::file_io;
use crate::filename::{copy_name, require_leaf};
use std::path::Path;

pub enum NewEntry {
    File,
    Folder,
}

pub enum Mutation {
    Create { name: String, kind: NewEntry },
    Rename { from: String, to: String },
    Copy(String),
    Delete(Vec<String>),
}

impl Remote {
    pub(crate) fn mutate(
        &self,
        directory: &str,
        action: Mutation,
    ) -> Result<(String, &'static str)> {
        match action {
            Mutation::Create { name, kind } => {
                require_leaf(&name)?;
                let path = join(directory, &name);
                let _lock = self.locks()?.tree(&path).lock()?;
                if self.exists(&path)? {
                    return Err(failure("目标名称已存在。"));
                }
                let action = match kind {
                    NewEntry::File => {
                        self.exclusive(&path, 0o644)?.close()?;
                        "已新建文件"
                    }
                    NewEntry::Folder => {
                        self.sftp.mkdir(Path::new(&path), 0o755)?;
                        "已新建文件夹"
                    }
                };
                Ok((name, action))
            }
            Mutation::Rename { from, to } => {
                require_leaf(&from)?;
                require_leaf(&to)?;
                if from == to {
                    return Ok((to, "名称保持原样"));
                }
                let source = join(directory, &from);
                let target = join(directory, &to);
                let _lock = self.locks()?.tree(&source).tree(&target).lock()?;
                if self.exists(&target)? {
                    return Err(failure("目标名称已存在。"));
                }
                self.publish_new(&source, &target)?;
                Ok((to, "已重命名"))
            }
            Mutation::Copy(name) => self.duplicate(directory, name),
            Mutation::Delete(names) => self.delete(directory, names),
        }
    }

    fn duplicate(&self, directory: &str, name: String) -> Result<(String, &'static str)> {
        require_leaf(&name)?;
        let source = join(directory, &name);
        let _source = self.locks()?.tree(&source).lock()?;
        let stat = self.sftp.lstat(Path::new(&source))?;
        for index in 1..=10_000 {
            let candidate = copy_name(&name, stat.is_dir(), index);
            let target = join(directory, &candidate);
            let _target = self.locks()?.tree(&target).lock()?;
            if self.exists(&target)? {
                continue;
            }
            self.copy_tree(directory, name, &target)?;
            return Ok((candidate, "已复制"));
        }
        Err(failure("无法分配副本名称。"))
    }

    fn copy_tree(&self, directory: &str, root: String, destination: &str) -> Result<()> {
        let mut created = Vec::new();
        let prefix = root.len();
        let result = self
            .walk(
                directory,
                root,
                MetadataSource::Refresh,
                &mut || Ok(()),
                &mut |relative, source, stat| {
                    let target = format!("{destination}{}", &relative[prefix..]);
                    if stat.is_dir() {
                        self.sftp.mkdir(Path::new(&target), 0o700)?;
                        created.push((target, stat));
                    } else {
                        let mut input = self.sftp.open(Path::new(source))?;
                        let mut output = self.exclusive(&target, 0o600)?;
                        created.push((target, stat));
                        file_io::copy(&mut input, &mut output, &|| Ok(()), &mut |_| {})?;
                        output.close()?;
                    }
                    Ok(())
                },
            )
            .and_then(|()| {
                for (path, stat) in created.iter().rev() {
                    self.set_attributes(Path::new(path), stat.perm, stat.atime, stat.mtime)?;
                }
                Ok(())
            });
        if result.is_err() {
            for (path, stat) in created.iter().rev() {
                let _ = if stat.is_dir() {
                    self.sftp.rmdir(Path::new(path))
                } else {
                    self.sftp.unlink(Path::new(path))
                };
            }
        }
        result
    }
}
