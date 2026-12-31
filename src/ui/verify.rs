//! Local acceptance scenarios. The release build never parses fixture arguments.
use super::{App, Startup};
use crate::{
    config::{Endpoint, Platform, Profile, Profiles},
    transfer::Transfer,
};
use std::{env, io};
use windows_sys::Win32::Foundation::HWND;
use zeroize::Zeroizing;

pub(super) struct Scenario {
    pub(super) profile: Profile,
    pub(super) view: String,
}

impl Startup {
    pub(super) fn open() -> io::Result<Self> {
        let mut args = env::args_os().skip(1);
        let (port, scenario) = match args.next().as_deref().and_then(|s| s.to_str()) {
            Some("--verify-ui") => (0, None),
            Some("--verify-server") => {
                let port = args
                    .next()
                    .and_then(|s| s.to_str()?.parse::<u16>().ok())
                    .filter(|&n| n != 0)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                let view = args
                    .next()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let platform = if view == "monitor-windows" {
                    Platform::Windows
                } else {
                    Platform::Linux
                };
                let profile = Profile::new(
                    "本地验收服务器".into(),
                    Endpoint::new(
                        "127.0.0.1".into(),
                        port,
                        "fixture".into(),
                        Zeroizing::new("loopback-fixture".into()),
                        None,
                    )?,
                    "/".into(),
                    platform,
                )?;
                (port, Some(Scenario { profile, view }))
            }
            _ => {
                return Ok(Self {
                    profiles: Profiles::open()?,
                    scenario: None,
                });
            }
        };
        let base = env::current_dir()?
            .join(".work")
            .join(format!("verify-ui-{port}-{}", std::process::id()));
        Ok(Self {
            profiles: Profiles::open_at(base)?,
            scenario,
        })
    }
}

impl App {
    pub(super) unsafe fn verify_ready(&mut self, hwnd: HWND, view: &str) {
        match view {
            "edit" | "edit-isolated" => self.open_file(hwnd, "SftPier-verify-edit.txt"),
            "transfers" => {
                if let Some(entry) = self
                    .directory
                    .as_ref()
                    .and_then(|dir| dir.entries.iter().find(|entry| entry.name == "archive.bin"))
                    .cloned()
                {
                    self.launch_transfer(
                        hwnd,
                        Transfer::Download {
                            entries: vec![entry],
                            source: "/".into(),
                            target: self.profiles.base.clone(),
                        },
                    );
                }
            }
            "unknown" => self.open_file(hwnd, "archive.bin"),
            "upload" => {
                let file = self.profiles.base.join("README.txt");
                if std::fs::write(&file, b"upload test").is_ok() {
                    self.launch_transfer(
                        hwnd,
                        Transfer::Upload {
                            paths: vec![file],
                            target: "/".into(),
                        },
                    );
                }
            }
            _ => {}
        }
    }
}
