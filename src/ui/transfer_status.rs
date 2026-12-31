//! Render typed phases. File names and translated messages are never parsed.
use super::metrics::bytes;
use crate::transfer::{Phase, Progress, Route};
use std::borrow::Cow;

pub(super) fn route(route: Option<Route>) -> &'static str {
    match route {
        Some(Route::Pull | Route::Push) => "主机直传 · ",
        Some(Route::Packed) => "打包中转 · ",
        Some(Route::Relay) => "本机中转 · ",
        None => "",
    }
}

pub(super) fn message(progress: &Progress, cancelled: bool) -> Cow<'_, str> {
    let p = progress;
    let item = match &p.phase {
        Phase::Cleaning => return "正在清理暂存…".into(),
        _ if cancelled => return "正在取消传输…".into(),
        Phase::Scanning => return "正在扫描文件和目录…".into(),
        Phase::Fallback => return "打包失败，改用 SFTP".into(),
        Phase::Archive => "打包传输",
        Phase::PackedRelay => "打包中转",
        _ if p.detail.is_some() => {
            return format!("{} / {} · SFTP 回退", bytes(p.bytes), bytes(p.total)).into();
        }
        Phase::Direct => "正在尝试主机直传…",
        Phase::Sftp(name) => name,
        Phase::Relay(name) => &format!("本机中转 · {name}"),
        Phase::Refreshing => "正在刷新目录…",
    };
    format!(
        "{} / {} · {} / {} · {}",
        p.done,
        p.count,
        bytes(p.bytes),
        bytes(p.total),
        item
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filename_cannot_switch_the_display_phase() {
        let mut p = Progress {
            phase: Phase::Sftp("打包传输 · 文件.txt".into()),
            count: 2,
            ..Progress::default()
        };
        assert!(message(&p, false).ends_with("打包传输 · 文件.txt"));
        assert_eq!(message(&p, true), "正在取消传输…");
        p.phase = Phase::Cleaning;
        assert_eq!(message(&p, true), "正在清理暂存…");
    }
}
