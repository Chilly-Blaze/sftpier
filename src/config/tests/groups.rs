use super::{CONNECTIONS, Profiles, fs, io, sandbox};
use crate::config::{Destination::*, Endpoint, Login, Platform, Profile};
use std::path::PathBuf;

fn profile(name: &str) -> Profile {
    let endpoint = Endpoint::new(
        "example".into(),
        22,
        "user".into(),
        Login::Key(PathBuf::new()),
        None,
    )
    .unwrap();
    Profile::new(name.into(), endpoint, "/".into(), Platform::Linux).unwrap()
}

fn order(profiles: &Profiles, group: Option<&str>) -> String {
    profiles
        .items()
        .iter()
        .filter(|p| p.group() == group)
        .map(|p| p.name.as_str())
        .collect()
}

#[test]
fn empty_groups_reopen_and_profile_edits_keep_membership() -> io::Result<()> {
    let base = sandbox();
    let mut book = Profiles::open_at(base.clone())?;
    let folder = book.save_group(None, " 开发 ")?;
    let mut book = Profiles::open_at(base.clone())?;
    assert_eq!(book.groups(), ["开发"]);
    book.add_to(Some(folder), profile("A"))?;
    book.save(Some(0), profile("B"))?;
    assert_eq!(order(&book, Some("开发")), "B");
    book.save_group(Some(folder), "生产")?;
    book.save_group(None, "Test")?;
    for name in ["Test", "test ", "  ", "a/b", ".."] {
        assert!(book.save_group(None, name).is_err());
    }
    assert!(book.save_group(Some(folder), "test").is_err());
    assert_eq!(order(&book, Some("生产")), "B");
    book.dissolve(folder)?;
    let book = Profiles::open_at(base.clone())?;
    assert_eq!(book.groups(), ["Test"]);
    assert_eq!(order(&book, None), "B");
    fs::remove_dir_all(base)
}

#[test]
fn moves_preserve_display_order_across_folders_and_reject_invalid_indices() -> io::Result<()> {
    let base = sandbox();
    let mut book = Profiles::open_at(base.clone())?;
    for name in ["A", "B", "C", "D"] {
        book.save(None, profile(name))?;
    }
    let folder = book.save_group(None, "工作")?;
    assert_eq!(book.relocate(&[0], After(2))?, 2..3);
    assert_eq!(order(&book, None), "BCAD");
    assert_eq!(book.relocate(&[3], Before(1))?, 1..2);
    assert_eq!(order(&book, None), "BDCA");
    book.relocate(&[3, 1], Group(Some(folder)))?;
    assert_eq!(order(&book, Some("工作")), "AD");
    assert_eq!(order(&book, None), "BC");
    book.relocate(&[0], After(2))?;
    assert_eq!(order(&book, Some("工作")), "ABD");
    book.relocate(&[2], Group(None))?;
    let mut book = Profiles::open_at(base.clone())?;
    assert_eq!(order(&book, None), "CB");
    let before = fs::read(base.join(CONNECTIONS))?;
    for (sources, target) in [
        (&[0, 0][..], Before(1)),
        (&[99], After(0)),
        (&[], Group(None)),
        (&[0], After(99)),
        (&[1], Group(Some(99))),
    ] {
        assert!(book.relocate(sources, target).is_err());
    }
    assert_eq!(fs::read(base.join(CONNECTIONS))?, before);
    assert!(!book.refresh()?);
    fs::remove_dir_all(base)
}

#[test]
fn a_stale_window_cannot_move_edit_or_dissolve_someone_elses_selection() -> io::Result<()> {
    let base = sandbox();
    let mut book = Profiles::open_at(base.clone())?;
    book.save(None, profile("A"))?;
    book.save(None, profile("B"))?;
    book.save_group(None, "组")?;
    let mut stale = Profiles::open_at(base.clone())?;
    book.relocate(&[0], Group(Some(0)))?;
    assert!(stale.relocate(&[0], After(1)).is_err());
    book.save_group(Some(0), "新组")?;
    assert!(stale.dissolve(0).is_err());
    book.relocate(&[1], Before(0))?;
    assert!(stale.save(Some(1), profile("X")).is_err());
    book.dissolve(0)?;
    assert!(stale.add_to(Some(0), profile("C")).is_err());
    assert_eq!(order(&stale, None), "AB");
    assert!(!book.refresh()?);
    fs::remove_dir_all(base)
}

#[test]
fn grouping_legacy_profiles_preserves_unknown_fields_and_connection_secrets() -> io::Result<()> {
    let base = sandbox();
    fs::create_dir_all(&base)?;
    let path = base.join(CONNECTIONS);
    let original = serde_json::json!({
        "preferences":{"extra":42},
        "profiles":[{"name":"旧版","user":"root","host":"a","secret":[1,2,3],"future":true}]
    });
    fs::write(&path, original.to_string())?;
    let mut book = Profiles::open_at(base.clone())?;
    assert!(book.groups().is_empty());
    book.save_group(None, "旧服务")?;
    book.relocate(&[0], Group(Some(0)))?;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    for field in ["/preferences", "/profiles/0/future", "/profiles/0/secret"] {
        assert_eq!(saved.pointer(field), original.pointer(field));
    }
    assert_eq!(saved["profiles"][0]["group"], "旧服务");
    assert_eq!(saved["groups"][0], "旧服务");
    fs::remove_dir_all(base)
}

#[test]
fn malformed_groups_cannot_replace_or_overwrite_the_last_readable_snapshot() -> io::Result<()> {
    let base = sandbox();
    let mut book = Profiles::open_at(base.clone())?;
    book.save_group(None, "Team")?;
    book.add_to(Some(0), profile("A"))?;
    let path = base.join(CONNECTIONS);
    let mut broken: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    for groups in [
        vec![],
        vec!["Team", " team "],
        vec!["Team", " "],
        vec!["Team", "a/b"],
    ] {
        broken["groups"] = serde_json::json!(groups);
        let bytes = serde_json::to_vec(&broken)?;
        fs::write(&path, &bytes)?;
        assert!(book.refresh().is_err());
        assert!(book.save(None, profile("B")).is_err());
        assert_eq!(book.group_of(0), Some(0));
        assert_eq!(book.groups(), ["Team"]);
        assert_eq!(fs::read(&path)?, bytes);
    }
    fs::remove_dir_all(base)
}
