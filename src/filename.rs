//! Names shared by the UI, local filesystem and SFTP. Check one component
//! before joining so a remote name cannot redirect a local destination.
use std::{
    io,
    path::{Path, PathBuf},
};

pub fn valid_leaf(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0'])
}

pub fn require_leaf(name: &str) -> io::Result<()> {
    if valid_leaf(name) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请输入有效名称，名称不能包含斜杠。",
        ))
    }
}

pub(crate) fn copy_name(name: &str, directory: bool, index: u32) -> String {
    let (stem, ext) = if directory {
        (name, "")
    } else {
        name.rfind('.')
            .filter(|i| *i > 0)
            .map(|i| name.split_at(i))
            .unwrap_or((name, ""))
    };
    if index == 1 {
        format!("{stem}_copy{ext}")
    } else {
        format!("{stem}_copy_{index}{ext}")
    }
}

pub(crate) fn valid_windows_leaf(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "AUX" | "CON" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    valid_leaf(name)
        && !reserved
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
}

pub fn local_child(parent: &Path, name: &str) -> io::Result<PathBuf> {
    require_windows_leaf(name)?;
    Ok(parent.join(name))
}

pub(crate) fn require_windows_leaf(name: &str) -> io::Result<()> {
    if !valid_windows_leaf(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("该远程名称无法在 Windows 中保存：{name}"),
        ));
    }
    Ok(())
}

#[test]
fn only_single_path_components_are_names() {
    assert!(valid_leaf("实验 : 1"));
    for name in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
        assert!(!valid_leaf(name));
    }
}

#[test]
fn windows_names_cannot_escape_download_target() {
    for name in [
        "..",
        "x/y",
        "x\\y",
        "file:stream",
        "NUL.txt",
        "com¹.txt",
        "trailing.",
    ] {
        assert!(local_child(Path::new("place"), name).is_err(), "{name}");
    }
    assert_eq!(
        local_child(Path::new("place"), "项目.txt").unwrap(),
        Path::new("place").join("项目.txt")
    );
}
