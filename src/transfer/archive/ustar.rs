//! Decode a restricted USTAR stream against the preflighted manifest.
//! Only indices and bounded content reach a consumer, never a path from tar.
use crate::remote::{Result, failure, join};
use std::io::Read;

pub(in crate::transfer) const BLOCK: usize = 512;

pub(in crate::transfer) struct Member<'a> {
    pub name: &'a str,
    pub dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
}

struct Expected<'a> {
    member: Member<'a>,
    index: Option<usize>,
}

/// The expected paths are fixed before transfer. Sort once, then consume
/// the original plan index in place so a second occurrence cannot match.
pub(in crate::transfer) struct Manifest<'a> {
    entries: Vec<Expected<'a>>,
    remaining: usize,
}

impl<'a> Manifest<'a> {
    pub(in crate::transfer) fn new(members: impl Iterator<Item = Member<'a>>) -> Result<Self> {
        let mut entries: Vec<_> = members
            .enumerate()
            .map(|(index, member)| Expected {
                member,
                index: Some(index),
            })
            .collect();
        entries.sort_unstable_by_key(|entry| entry.member.name);
        if !entries.is_sorted_by(|a, b| a.member.name < b.member.name) {
            return Err(failure("打包清单条目重复。"));
        }
        Ok(Self {
            remaining: entries.len(),
            entries,
        })
    }

    pub(in crate::transfer) fn take(&mut self, name: &str) -> Option<(usize, &Member<'a>)> {
        let pos = self
            .entries
            .binary_search_by_key(&name, |entry| entry.member.name)
            .ok()?;
        let entry = &mut self.entries[pos];
        let index = entry.index.take()?;
        self.remaining -= 1;
        Some((index, &entry.member))
    }

    pub(in crate::transfer) fn is_empty(&self) -> bool {
        self.remaining == 0
    }

    pub(super) fn read(
        mut self,
        input: &mut dyn Read,
        check: &dyn Fn() -> Result<()>,
        consume: &mut dyn FnMut(usize, &mut dyn Read) -> Result<()>,
    ) -> Result<()> {
        let mut block = [0; BLOCK];
        while !self.is_empty() {
            check()?;
            input.read_exact(&mut block)?;
            let (name, dir, size, modified) = parse_header(&block)?;
            let (index, item) = self
                .take(&name)
                .ok_or_else(|| failure("打包流包含未知条目。"))?;
            if dir != item.dir
                || size != item.size
                || (!dir && item.modified.is_some_and(|t| t != modified))
            {
                return Err(failure("远端文件发生变化。"));
            }
            let mut content = (&mut *input).take(size);
            consume(index, &mut content)?;
            if content.limit() != 0 {
                return Err(failure("打包流条目不完整。"));
            }
            input.read_exact(&mut block[..padding(size)])?;
        }
        let mut end = [0; BLOCK * 2];
        input.read_exact(&mut end)?;
        if end != [0; BLOCK * 2] {
            return Err(failure("打包流未正常结束。"));
        }
        Ok(())
    }
}

pub(in crate::transfer) fn padding(size: u64) -> usize {
    (BLOCK - size as usize % BLOCK) % BLOCK
}

fn checksum(block: &[u8; BLOCK]) -> u64 {
    block[..148]
        .iter()
        .chain(&block[156..])
        .map(|b| *b as u64)
        .sum::<u64>()
        + 8 * 32
}

pub(in crate::transfer) fn header(
    path: &str,
    dir: bool,
    size: u64,
    mode: u32,
    modified: u64,
) -> Result<[u8; BLOCK]> {
    let mut block = [0; BLOCK];
    let name = if path.len() <= 100 {
        path
    } else {
        let split = path
            .match_indices('/')
            .find(|(i, _)| *i <= 155 && path.len() - i - 1 <= 100)
            .ok_or_else(|| failure("打包路径过长。"))?
            .0;
        block[345..345 + split].copy_from_slice(&path.as_bytes()[..split]);
        &path[split + 1..]
    };
    block[..name.len()].copy_from_slice(name.as_bytes());
    if size >= 1 << 33 || modified >= 1 << 33 {
        return Err(failure("超出 USTAR 限制。"));
    }
    block[100..107].copy_from_slice(format!("{:07o}", mode & 0o777).as_bytes());
    block[108..115].fill(b'0');
    block[116..123].fill(b'0');
    block[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    block[136..147].copy_from_slice(format!("{modified:011o}").as_bytes());
    block[156] = if dir { b'5' } else { b'0' };
    block[257..265].copy_from_slice(b"ustar\x0000");
    let sum = checksum(&block);
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Ok(block)
}

fn parse_header(block: &[u8; BLOCK]) -> Result<(String, bool, u64, u64)> {
    fn field(bytes: &[u8]) -> Result<&str> {
        Ok(std::str::from_utf8(
            bytes.split(|b| *b == 0).next().unwrap(),
        )?)
    }
    let octal = |bytes: &[u8]| -> Result<u64> { Ok(u64::from_str_radix(field(bytes)?.trim(), 8)?) };
    if !matches!(block[156], b'0' | 0 | b'5')
        || &block[257..262] != b"ustar"
        || octal(&block[148..156])? != checksum(block)
    {
        return Err(failure("无效或不支持的打包格式。"));
    }
    let prefix = field(&block[345..500])?;
    let name = field(&block[..100])?.trim_end_matches('/');
    let name = if prefix.is_empty() {
        name.into()
    } else {
        join(prefix, name)
    };
    Ok((
        name,
        block[156] == b'5',
        octal(&block[124..136])?,
        octal(&block[136..148])?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_indices_are_unique_and_consumed_once() {
        let file = |name| Member {
            name,
            dir: false,
            size: 0,
            modified: None,
        };
        assert!(Manifest::new(["b", "a", "b"].into_iter().map(file)).is_err());
        let mut pending = Manifest::new(["项目/b", "a", "A"].into_iter().map(file)).unwrap();
        assert!(pending.take("missing").is_none());
        assert_eq!(pending.take("a").unwrap().0, 1);
        assert!(pending.take("a").is_none());
        assert_eq!(pending.take("A").unwrap().0, 2);
        assert!(!pending.is_empty());
        assert_eq!(pending.take("项目/b").unwrap().0, 0);
        assert!(pending.is_empty());
        assert!(pending.take("项目/b").is_none());
    }

    #[test]
    fn manifest_rejects_mismatches_before_exposing_content() {
        for (name, dir, size, modified) in [
            ("../x", false, 4, 1),
            ("x", true, 0, 1),
            ("x", false, 3, 1),
            ("x", false, 4, 2),
        ] {
            let manifest = Manifest::new(std::iter::once(Member {
                name: "x",
                dir: false,
                size: 4,
                modified: Some(1),
            }))
            .unwrap();
            let block = header(name, dir, size, 0o600, modified).unwrap();
            assert!(
                manifest
                    .read(&mut block.as_slice(), &|| Ok(()), &mut |_, _| panic!(
                        "unverified name"
                    ))
                    .is_err()
            );
        }
    }

    #[test]
    fn validates_each_member_once_and_requires_the_terminator() {
        let make = || {
            Manifest::new(["α", "β"].into_iter().map(|name| Member {
                name,
                dir: false,
                size: 0,
                modified: None,
            }))
            .unwrap()
        };
        let entry = |name| header(name, false, 0, 0o600, 5).unwrap();
        let mut bytes = [entry("β"), entry("α"), [0; BLOCK], [0; BLOCK]].concat();
        let mut order = Vec::new();
        make()
            .read(&mut bytes.as_slice(), &|| Ok(()), &mut |i, _| {
                order.push(i);
                Ok(())
            })
            .unwrap();
        assert_eq!(order, [1, 0]);
        assert!(
            make()
                .read(&mut &bytes[..BLOCK * 3], &|| Ok(()), &mut |_, _| Ok(()))
                .is_err()
        );
        bytes[..BLOCK].copy_from_slice(&entry("α"));
        assert!(
            make()
                .read(&mut bytes.as_slice(), &|| Ok(()), &mut |_, _| Ok(()))
                .is_err()
        );
    }
}
