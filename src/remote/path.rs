//! Remote paths always use '/', including OpenSSH drive paths on Windows.
use super::Platform;

pub fn join(parent: &str, name: &str) -> String {
    format!("{}/{name}", parent.trim_end_matches('/'))
}

pub fn parent(path: &str, platform: Platform) -> &str {
    let trimmed = path.trim_end_matches('/');
    let drive_root = |path: &str| {
        platform == Platform::Windows
            && drive(path.strip_prefix('/').unwrap_or(path))
            && path.ends_with(':')
    };
    if drive_root(trimmed) {
        return path;
    }
    match trimmed.rsplit_once('/') {
        Some((prefix, _)) if drive_root(prefix) => &path[..prefix.len() + 1],
        Some((prefix, _)) if !prefix.is_empty() => prefix,
        _ => "/",
    }
}

pub(super) fn drive(path: &str) -> bool {
    matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
}

pub fn windows_path(path: &str) -> String {
    let mut path = path.replace('\\', "/");
    if drive(&path) {
        path.insert(0, '/');
    }
    if path.len() == 3 && path.starts_with('/') && drive(&path[1..]) {
        path.push('/');
    }
    path
}

#[test]
fn posix_paths_and_windows_drives() {
    assert_eq!(join("/", "示例"), "/示例");
    assert_eq!(join("/srv/a", "x"), "/srv/a/x");
    assert_eq!(parent("/srv/a", Platform::Linux), "/srv");
    assert_eq!(parent("/srv", Platform::Linux), "/");
    assert_eq!(parent("/", Platform::Linux), "/");
    assert_eq!(parent("/C:/", Platform::Linux), "/");
    assert_eq!(parent("/C:/", Platform::Windows), "/C:/");
    assert_eq!(parent("/C:/Users", Platform::Windows), "/C:/");
    assert_eq!(windows_path(r"D:\Users\Alex"), "/D:/Users/Alex");
}
