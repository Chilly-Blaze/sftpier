//! Format the visible selection once, in display order, then publish it as
//! a single Unicode clipboard transaction.
use super::{App, ids::*};
use crate::win::*;
use windows_sys::Win32::Foundation::HWND;

fn lines<'a>(parent: Option<&str>, names: impl Iterator<Item = &'a str>) -> String {
    let mut result = String::new();
    for name in names {
        if !result.is_empty() {
            result.push_str("\r\n");
        }
        if let Some(path) = parent {
            result.push_str(path.trim_end_matches('/'));
            result.push('/');
        }
        result.push_str(name);
    }
    result
}

impl App {
    pub(super) unsafe fn copy_paths(&self, hwnd: HWND, id: u16) {
        let Some(dir) = &self.directory else { return };
        let (parent, note) = match id {
            COPY_ABSOLUTE => (Some(dir.path.as_str()), "已复制绝对路径"),
            COPY_NAME => (None, "已复制文件名"),
            _ => return,
        };
        let names = selected(self.controls.list)
            .into_iter()
            .filter_map(|i| self.entry(i).map(|entry| entry.name.as_str()));
        let value = lines(parent, names);
        if value.is_empty() {
            return;
        }
        if clipboard::write(hwnd, &value) {
            self.status(note, STATUS_TEXT_SUCCESS);
        } else {
            self.status("无法写入剪贴板，请重试。", FAILURE);
        }
    }
}

#[test]
fn copy_paths_preserves_unicode_display_order_and_single_root_separator() {
    let render = |parent| lines(parent, ["项目", "Z 1.txt"].into_iter());
    assert_eq!(render(None), "项目\r\nZ 1.txt");
    assert_eq!(render(Some("/")), "/项目\r\n/Z 1.txt");
    assert_eq!(render(Some("/C:/")), "/C:/项目\r\n/C:/Z 1.txt");
    assert_eq!(render(Some("/srv/a")), "/srv/a/项目\r\n/srv/a/Z 1.txt");
}
