//! Pre-order traversal for operations that cannot skip unrepresentable names.
//! A directory is always rechecked with LSTAT before descent, never followed as a link.
use super::{Remote, Result, failure, join};
use crate::filename::require_leaf;
use ssh2::FileStat;
use std::path::Path;

/// Batch planning reuses complete READDIR records. A direct copy opens files
/// immediately and must first recheck the kind and metadata of each source.
#[derive(Clone, Copy)]
pub(crate) enum MetadataSource {
    Listing,
    Refresh,
}

pub(crate) const MAX_DEPTH: usize = 256;

pub(crate) fn check_depth(depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(failure("目录嵌套超过 256 层。"));
    }
    Ok(())
}

impl Remote {
    /// Both paths come from checked leaf components. Visitors receive parents
    /// before children and can retain metadata for reverse-order restoration.
    pub(crate) fn walk(
        &self,
        base: &str,
        root: String,
        metadata: MetadataSource,
        check: &mut dyn FnMut() -> Result<()>,
        visit: &mut dyn FnMut(&str, &str, FileStat) -> Result<()>,
    ) -> Result<()> {
        require_leaf(&root)?;
        let mut pending = vec![(root, 0, None::<FileStat>)];
        while let Some((relative, depth, listed)) = pending.pop() {
            check()?;
            check_depth(depth)?;
            let source = join(base, &relative);
            // A complete file record saves one network round trip per file.
            let stat = match (metadata, listed) {
                (MetadataSource::Listing, Some(s))
                    if s.is_file() && s.size.is_some() && s.mtime.is_some() =>
                {
                    s
                }
                _ => self.sftp.lstat(Path::new(&source))?,
            };
            let dir = stat.is_dir();
            if !dir && !stat.is_file() {
                return Err(failure(format!("无法传输链接或特殊文件：{source}")));
            }
            visit(&relative, &source, stat)?;
            if !dir {
                continue;
            }
            let (children, skipped) = self.entries_checked(&source, check)?;
            if skipped > 0 {
                return Err(failure("目录包含无法传输的文件名。"));
            }
            for entry in children.into_iter().rev() {
                pending.push((join(&relative, &entry.name), depth + 1, Some(entry.stat)));
            }
        }
        Ok(())
    }
}
