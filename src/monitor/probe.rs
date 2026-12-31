//! Collect bounded output from one authenticated SSH channel.
use crate::{
    config::Platform,
    remote::{Result, command::powershell, failure},
};
use ssh2::{ExtendedData, Session};
use std::io::{self, Read};

const LINUX: &str = r#"printf 'sftpier-monitor-v1\n'
awk '/^cpu / {print "cpu", $2, $3, $4, $5, $6, $7, $8, $9; exit}' /proc/stat
awk '/^MemTotal:/ {t=$2} /^MemAvailable:/ {a=$2} END {if(t && a!="") print "mem", t, a}' /proc/meminfo
LC_ALL=C df -Pk / | awk 'NR==2 {print "disk", $2, $3}'
awk '{sub(/\..*/, "", $1); print "up", $1}' /proc/uptime
exit 0"#;

const WINDOWS: &str = r#"$ErrorActionPreference = 'SilentlyContinue'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::ASCII
'sftpier-monitor-v1'
$cpu = Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter "Name='_Total'"
if ($null -ne $cpu.PercentProcessorTime) { "cpu $($cpu.PercentProcessorTime)" }
$os = Get-CimInstance Win32_OperatingSystem
if ($os) {
    "mem $($os.TotalVisibleMemorySize) $($os.FreePhysicalMemory)"
    if ($os.LastBootUpTime) { "up $([long]((Get-Date) - $os.LastBootUpTime).TotalSeconds)" }
}
$volume = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$env:SystemDrive'"
if ($volume.Size) { "disk $($volume.Size) $($volume.Size - $volume.FreeSpace)" }
exit 0"#;

pub(super) fn command(platform: Platform) -> String {
    match platform {
        Platform::Linux => LINUX.into(),
        Platform::Windows => powershell(WINDOWS),
    }
}

pub(super) fn collect(session: &Session, command: &str) -> Result<Vec<u8>> {
    // Limit data from remote shell profiles, diagnostic streams, and exec output.
    const LIMIT: u64 = 8192;
    let mut channel = session.channel_session()?;
    channel.handle_extended_data(ExtendedData::Merge)?;
    channel.exec(command)?;
    let mut output = Vec::new();
    io::copy(&mut (&mut channel).take(LIMIT + 1), &mut output)?;
    if output.len() as u64 > LIMIT {
        return Err(failure("监控输出过长。"));
    }
    channel.wait_close()?;
    if channel.exit_status()? != 0 {
        return Err(failure("远程监控命令执行失败。"));
    }
    Ok(output)
}
