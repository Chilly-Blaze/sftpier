//! Host, port, username and login share the same field identifiers and
//! validation for a main connection and a hop. Only their starting row differs.
use super::{
    auth,
    layout::{ACCEPT, FIRST, Layout, Panel, ROW, TOP},
    runtime::{self, Decision, Page},
};
use crate::{
    config::Endpoint,
    win::{label, text},
};
use std::io;
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::GetDlgItem};

#[derive(Clone, Copy)]
pub(super) struct Fields<'a> {
    pub previous: Option<&'a Endpoint>,
    pub first: u16,
}

impl Fields<'_> {
    pub(super) unsafe fn create(self, panel: &Panel, y: i32, user: &str) {
        let port = self.previous.map_or(22, |p| p.port).to_string();
        panel.field(
            self.first,
            y,
            "主机 / IP",
            self.previous.map_or("", |p| &p.host),
        );
        panel.field(self.first + 1, y + ROW, "端口", &port);
        panel.field(
            self.first + 2,
            y + 2 * ROW,
            "用户名",
            self.previous.map_or(user, |p| &p.user),
        );
    }

    pub(super) unsafe fn change_user_default(self, hwnd: HWND, previous: &str, next: &str) {
        let field = GetDlgItem(hwnd, i32::from(self.first + 2));
        if text(field) == previous {
            label(field, next);
        }
    }

    pub(super) unsafe fn read(self, hwnd: HWND) -> io::Result<Endpoint> {
        let value = |offset: u16| {
            text(GetDlgItem(hwnd, i32::from(self.first + offset)))
                .trim()
                .to_owned()
        };
        Endpoint::new(
            value(0),
            port(&value(1))?,
            value(2),
            auth::read(hwnd),
            self.previous,
        )
    }
}

fn port(input: &str) -> io::Result<u16> {
    input
        .parse::<u16>()
        .ok()
        .filter(|&port| port > 0)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "端口必须介于 1 和 65535 之间。",
            )
        })
}

struct Hop<'a> {
    fields: Fields<'a>,
    result: Option<Endpoint>,
}

pub(super) unsafe fn edit(owner: HWND, previous: Option<&Endpoint>) -> Option<Endpoint> {
    let mut hop = Hop {
        fields: Fields {
            previous,
            first: FIRST,
        },
        result: None,
    };
    let title = if previous.is_some() {
        "编辑 SSH 跳板"
    } else {
        "添加 SSH 跳板"
    };
    runtime::show(owner, title, &mut hop);
    hop.result
}

impl Page for Hop<'_> {
    fn layout(&self) -> Layout {
        Layout::endpoint(4)
    }

    unsafe fn create(&self, panel: &Panel) {
        self.fields.create(panel, TOP, "root");
        auth::create(panel, TOP + ROW * 3, self.fields.previous);
        panel.save_cancel();
    }

    unsafe fn command(&mut self, hwnd: HWND, wp: WPARAM) -> io::Result<Decision> {
        if wp == ACCEPT {
            self.result = Some(self.fields.read(hwnd)?);
            return Ok(Decision::Close);
        }
        auth::changed(hwnd, wp, self.fields.previous)?;
        Ok(Decision::Stay)
    }

    unsafe fn clear(&self, hwnd: HWND) {
        auth::clear(hwnd);
    }
}

#[test]
fn targets_and_hops_require_a_nonzero_tcp_port() {
    for invalid in ["", "0", "-1", "65536", "ssh"] {
        assert!(port(invalid).is_err());
    }
    assert_eq!(port("1").unwrap(), 1);
    assert_eq!(port("65535").unwrap(), 65535);
}
