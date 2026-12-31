//! The saved profile and the probe use exactly the same validated draft.
use super::{
    auth,
    endpoint::Fields,
    jumps,
    layout::{ACCEPT, CANCEL, FIRST, Layout, Panel, ROW, TOP, checked},
    probe::{DETAILS, Probe, TEST},
    runtime::{self, Decision, Page},
};
use crate::{
    config::{Endpoint, Platform, Profile},
    remote,
    win::*,
};
use std::{io, path::Path, ptr::null_mut};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

const PLATFORM: usize = 3;
const ADVANCED: usize = 18;
const PATH: i32 = 104;
const BASE_ROWS: i32 = 8;

struct Connection<'a> {
    previous: Option<&'a Profile>,
    platform: Platform,
    expanded: bool,
    jumps: Vec<Endpoint>,
    base: &'a Path,
    probe: Probe,
    result: Option<Profile>,
}

pub(crate) unsafe fn profile(
    owner: HWND,
    base: &Path,
    previous: Option<&Profile>,
) -> Option<Profile> {
    let mut page = Connection {
        previous,
        platform: previous.map_or_default(|p| p.platform),
        expanded: false,
        jumps: previous.map_or_default(|p| p.jumps.clone()),
        base,
        probe: Probe::Idle,
        result: None,
    };
    let title = if previous.is_some() {
        "编辑连接"
    } else {
        "新建连接"
    };
    runtime::show(owner, title, &mut page);
    page.result
}

impl Page for Connection<'_> {
    fn layout(&self) -> Layout {
        Layout::endpoint(BASE_ROWS + if self.expanded { jumps::ROWS } else { 0 })
    }

    unsafe fn create(&self, panel: &Panel) {
        let y = |row| TOP + ROW * row;
        let (user, path) = self.platform.defaults();
        panel.caption(y(0), "主机系统");
        let combo = panel.combo(PLATFORM, y(0), 110);
        for name in ["Linux", "Windows"] {
            SendMessageW(combo, CB_ADDSTRING, 0, wide(name).as_ptr() as isize);
        }
        SendMessageW(
            combo,
            CB_SETCURSEL,
            usize::from(self.platform == Platform::Windows),
            0,
        );
        panel.field(FIRST, y(1), "名称", self.previous.map_or("", |p| &p.name));
        let endpoint = self.endpoint();
        endpoint.create(panel, y(2), user);
        panel.field(
            PATH as u16,
            y(5),
            "远程路径",
            self.previous.map_or(path, |p| &p.path),
        );
        auth::create(panel, y(6), endpoint.previous);
        panel.button(ADVANCED, "高级设置  ▾", [18, y(7), 116, 30]);
        jumps::create(panel, y(BASE_ROWS), &self.jumps);
        Probe::create(panel, y(7));
        panel.footer(TEST, "连通测试", BS_PUSHBUTTON);
        panel.save_cancel();
        self.probe.render(panel.hwnd, &self.hint(panel.hwnd));
    }

    unsafe fn command(&mut self, hwnd: HWND, wp: WPARAM) -> io::Result<Decision> {
        match wp {
            ACCEPT => {
                self.result = Some(self.read(hwnd)?);
                return Ok(Decision::Close);
            }
            ADVANCED => self.expand(hwnd),
            TEST => self.probe.start(hwnd, self.read(hwnd)?, self.base)?,
            DETAILS => {
                if let Probe::Failed(message) = &self.probe {
                    error(hwnd, message)
                }
            }
            _ if wp & 0xffff == PLATFORM && wp >> 16 == CBN_SELCHANGE as usize => {
                self.switch_platform(hwnd);
                self.reset(hwnd);
            }
            _ => {
                if jumps::changed(hwnd, wp, &mut self.jumps)
                    || auth::changed(hwnd, wp, self.endpoint().previous)?
                {
                    self.reset(hwnd);
                }
            }
        }
        Ok(Decision::Stay)
    }

    unsafe fn timer(&mut self, hwnd: HWND, id: usize) {
        if id == TEST {
            self.probe.poll(hwnd);
        }
    }

    unsafe fn clear(&self, hwnd: HWND) {
        auth::clear(hwnd);
    }
}

impl Connection<'_> {
    fn endpoint(&self) -> Fields<'_> {
        Fields {
            first: FIRST + 1,
            previous: self.previous.map(|p| &p.target),
        }
    }

    unsafe fn read(&self, hwnd: HWND) -> io::Result<Profile> {
        let path = text(GetDlgItem(hwnd, PATH));
        let path = if path.is_empty() {
            self.platform.defaults().1.into()
        } else if self.platform == Platform::Windows {
            remote::windows_path(&path)
        } else {
            path
        };
        let name = text(GetDlgItem(hwnd, FIRST.into())).trim().to_owned();
        let mut profile = Profile::new(name, self.endpoint().read(hwnd)?, path, self.platform)?;
        if checked(hwnd, jumps::ENABLE) {
            if self.jumps.is_empty() {
                return Err(io::Error::other("请添加至少一台 SSH 跳板，或取消勾选。"));
            }
            profile.jumps.clone_from(&self.jumps);
        }
        Ok(profile)
    }

    unsafe fn switch_platform(&mut self, hwnd: HWND) {
        let platform = if SendMessageW(GetDlgItem(hwnd, PLATFORM as i32), CB_GETCURSEL, 0, 0) == 1 {
            Platform::Windows
        } else {
            Platform::Linux
        };
        let (old_user, old_path) = self.platform.defaults();
        let (user, path) = platform.defaults();
        self.platform = platform;
        self.endpoint().change_user_default(hwnd, old_user, user);
        let field = GetDlgItem(hwnd, PATH);
        if text(field) == old_path {
            label(field, path);
        }
    }

    unsafe fn hint(&self, hwnd: HWND) -> String {
        match (checked(hwnd, jumps::ENABLE), self.jumps.len()) {
            (false, 0) => String::new(),
            (false, _) => "保存后将移除跳板配置。".into(),
            (true, 0) => "请按连接顺序添加跳板。".into(),
            (true, count) => format!("共 {count} 跳，按列表顺序连接。"),
        }
    }

    unsafe fn reset(&mut self, hwnd: HWND) {
        self.probe.reset(hwnd, &self.hint(hwnd));
    }

    unsafe fn expand(&mut self, hwnd: HWND) {
        self.expanded = !self.expanded;
        let expanded = self.expanded;
        let layout = self.layout();
        let s = |n| scale(hwnd, n);
        let mut bounds = RECT::default();
        GetWindowRect(hwnd, &mut bounds);
        let height = s(layout.height());
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut top = bounds.top;
        if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
            top = top.min(info.rcWork.bottom - height).max(info.rcWork.top);
        }
        SendMessageW(hwnd, WM_SETREDRAW, 0, 0);
        SetWindowPos(
            hwnd,
            null_mut(),
            bounds.left,
            top,
            bounds.right - bounds.left,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        label(
            GetDlgItem(hwnd, ADVANCED as i32),
            if expanded {
                "高级设置  ▴"
            } else {
                "高级设置  ▾"
            },
        );
        jumps::show(hwnd, expanded);

        for id in [TEST, ACCEPT, CANCEL] {
            layout.move_footer(hwnd, id);
        }
        SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
        RedrawWindow(
            hwnd,
            null_mut(),
            null_mut(),
            RDW_ERASE | RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }
}
