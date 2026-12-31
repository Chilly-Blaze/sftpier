//! Build remote shell arguments independently of channel and session lifetimes.
use super::{Platform, Result, failure};
use crate::filename::valid_windows_leaf;
use base64::{Engine, engine::general_purpose::STANDARD};

pub(crate) fn quoted(platform: Platform, path: &str) -> Result<String> {
    match platform {
        Platform::Linux => Ok(format!("'{}'", path.replace('\'', "'\\''"))),
        Platform::Windows => {
            // Windows OpenSSH can use either cmd.exe or PowerShell as its shell.
            let path = path.strip_prefix('/').unwrap_or(path);
            if path.is_empty()
                || !path
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_. :/".contains(c))
            {
                return Err(failure("路径需要 SFTP 传输。"));
            }
            Ok(format!("\"{path}\""))
        }
    }
}

pub(crate) fn powershell(script: &str) -> String {
    let encoded = STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    format!("powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

pub(crate) fn windows_remove_command(path: &str, marker: Option<&str>) -> Option<String> {
    // SFTP spells drive paths as /D:/folder. Never resolve a relative path
    // against the shell's working directory or remove a drive root.
    let path = path.strip_prefix('/').unwrap_or(path);
    let (drive, tail) = path.split_once(":/")?;
    if drive.len() != 1
        || !drive.as_bytes()[0].is_ascii_alphabetic()
        || !tail.split('/').all(valid_windows_leaf)
    {
        return None;
    }
    // Keep the path out of PowerShell syntax, including typographic quotes.
    let data = STANDARD.encode(path.replace('/', "\\"));
    let guard = marker.map_or_else(String::new, |name| {
        format!(
            r#"if (-not [IO.File]::Exists("$path\{name}")) {{ [Console]::Write('skip'); exit 0 }}"#
        )
    });
    let script = format!(
        r#"$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
$path=[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{data}'))
{guard}
try {{
    Remove-Item -LiteralPath $path -Recurse -Force
}} catch {{
    [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
    [Console]::Write($_.Exception.Message)
    exit 1
}}"#
    );
    let command = powershell(&script);
    (command.len() <= 8000).then_some(command)
}

#[test]
fn windows_removal_requires_the_marker_and_uses_literal_paths() -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::{fs, path::Path, process::Command};
    for path in [
        "/",
        "/D:",
        "/D:/",
        "/D:/../folder",
        "/D:/x:stream",
        "/relative",
    ] {
        assert!(windows_remove_command(path, None).is_none(), "{path}");
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"));
    let base = workspace.join(".work").join(crate::storage::unique_id());
    fs::create_dir_all(&base)?;
    let folder = base.join("项目 [1] O'Neil $test");
    fs::create_dir(&folder)?;
    fs::write(folder.join("child.txt"), b"data")?;
    let sibling = base.join("项目 1 O'Neil $test");
    fs::create_dir(&sibling)?;
    let marker = ".sftpier-test.check";
    let path = crate::remote::windows_path(folder.to_str().unwrap());
    let command = windows_remove_command(&path, Some(marker)).unwrap();
    let run = || {
        let mut args = command.split_ascii_whitespace();
        Command::new(args.next().unwrap())
            .args(args)
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .output()
    };
    assert_eq!(run()?.stdout, b"skip");
    assert!(folder.is_dir());
    fs::write(folder.join(marker), b"")?;
    let result = run()?;
    assert!(result.status.success(), "{result:?}");
    assert!(!folder.try_exists()?);
    fs::remove_dir(sibling)?;
    fs::remove_dir(base)?;
    Ok(())
}
