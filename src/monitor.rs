use crate::{
    config::{Platform, Profile},
    remote::{HostPolicy, Result, authenticated_session, failure},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ssh2::{ExtendedData, Session};
use std::{
    io::{self, Read},
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

const INTERVAL: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(15);
const HEADER: &str = "sftpier-monitor-v1";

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub used: u64,
    pub total: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub cpu: Option<u64>,
    pub memory: Option<Usage>,
    pub disk: Option<Usage>,
    pub uptime: Option<u64>,
}

pub struct Monitor {
    pub updates: Receiver<Option<Sample>>,
    _stop: Sender<()>,
}

impl Monitor {
    pub fn start(
        profile: Profile,
        base: PathBuf,
        platform: Platform,
        lease: std::sync::Arc<std::os::windows::io::OwnedHandle>,
    ) -> Self {
        let (send, updates) = mpsc::channel();
        let (stop, stopped) = mpsc::channel();
        thread::spawn(move || {
            let _lease = lease;
            let command = match platform {
                Platform::Linux => LINUX.into(),
                Platform::Windows => {
                    let encoded = STANDARD.encode(
                        WINDOWS
                            .encode_utf16()
                            .flat_map(u16::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    format!(
                        "powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {encoded}"
                    )
                }
            };
            let mut session = None;
            let mut cpu = None;
            loop {
                let result = (|| {
                    if session.is_none() {
                        session = Some(authenticated_session(
                            &profile,
                            &base,
                            10_000,
                            HostPolicy::RequireKnown,
                        )?);
                    }
                    sample(session.as_ref().unwrap(), &command, platform, &mut cpu)
                })();
                let interval = match &result {
                    Ok(sample) if cpu.is_some() && sample.cpu.is_none() => Duration::from_secs(1),
                    Ok(_) => INTERVAL,
                    Err(_) => {
                        session = None;
                        cpu = None;
                        RETRY
                    }
                };
                if send.send(result.ok()).is_err()
                    || !matches!(
                        stopped.recv_timeout(interval),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    )
                {
                    break;
                }
            }
        });
        Self {
            updates,
            _stop: stop,
        }
    }
}

fn sample(
    session: &Session,
    command: &str,
    platform: Platform,
    previous_cpu: &mut Option<(u64, u64)>,
) -> Result<Sample> {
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
    parse(&String::from_utf8_lossy(&output), platform, previous_cpu)
        .ok_or_else(|| failure("远程主机未返回监控数据。"))
}

fn percent(used: u64, total: u64) -> Option<u64> {
    (used <= total && total != 0).then(|| (used as f64 * 100.0 / total as f64).round() as u64)
}

fn parse(output: &str, platform: Platform, previous: &mut Option<(u64, u64)>) -> Option<Sample> {
    let mut lines = output.lines();
    lines.find(|line| line.trim() == HEADER)?;
    let mut result = Sample::default();
    let mut counters = None;
    for line in lines {
        let mut fields = line.split_ascii_whitespace();
        let Some(key) = fields.next() else { continue };
        let mut numbers = fields.map(|value| value.parse::<u64>().ok());
        match key {
            "cpu" if platform == Platform::Linux => {
                let values = numbers.take(8).collect::<Option<Vec<_>>>();
                if let Some(values) = values
                    && values.len() == 8
                    && let Some(total) = values.iter().try_fold(0u64, |n, x| n.checked_add(*x))
                {
                    counters = Some((total, values[3] + values[4]));
                }
            }
            "cpu" => result.cpu = numbers.next().flatten().filter(|&cpu| cpu <= 100),
            "mem" | "disk" => {
                let (Some(Some(total)), Some(Some(amount))) = (numbers.next(), numbers.next())
                else {
                    continue;
                };
                if total == 0 || amount > total {
                    continue;
                }
                let unit = if key == "mem" || platform == Platform::Linux {
                    1024
                } else {
                    1
                };
                let Some(total_bytes) = total.checked_mul(unit) else {
                    continue;
                };
                let used = if key == "mem" { total - amount } else { amount };
                let usage = Some(Usage {
                    total: total_bytes,
                    used: used * unit,
                });
                if key == "mem" {
                    result.memory = usage;
                } else {
                    result.disk = usage;
                }
            }
            "up" => result.uptime = numbers.next().flatten(),
            _ => {}
        }
    }
    if let Some((total, idle)) = counters
        && let Some((old_total, old_idle)) = *previous
        && let (Some(delta), Some(idle_delta)) =
            (total.checked_sub(old_total), idle.checked_sub(old_idle))
        && let Some(used) = delta.checked_sub(idle_delta)
    {
        result.cpu = percent(used, delta);
    }
    *previous = counters;
    (counters.is_some() || result != Sample::default()).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_platform_counters_and_ignores_unavailable_fields() {
        let mut previous = None;
        let first = "login banner\nsftpier-monitor-v1\ncpu 100 0 50 800 50 0 0 0\nmem 2000 500\ndisk 900 300\nup 123\n";
        let result = parse(first, Platform::Linux, &mut previous).unwrap();
        assert_eq!(result.cpu, None);
        assert_eq!(
            result.memory,
            Some(Usage {
                used: 1_536_000,
                total: 2_048_000
            })
        );
        assert_eq!(result.disk.unwrap().used, 307_200);
        assert_eq!(result.uptime, Some(123));
        let second = "sftpier-monitor-v1\ncpu 110 0 60 870 60 0 0 0";
        assert_eq!(
            parse(second, Platform::Linux, &mut previous).unwrap().cpu,
            Some(20)
        );
        assert_eq!(
            parse(first, Platform::Linux, &mut previous).unwrap().cpu,
            None
        );
        let windows =
            "sftpier-monitor-v1\r\ncpu 48\r\nmem 1024 2048\r\ndisk 1000000 234567\r\nup 0\r\n";
        let result = parse(windows, Platform::Windows, &mut None).unwrap();
        assert_eq!(result.cpu, Some(48));
        assert_eq!(result.memory, None);
        assert_eq!(
            result.disk,
            Some(Usage {
                used: 234567,
                total: 1000000
            })
        );
        assert_eq!(result.uptime, Some(0));
        assert!(parse("access is denied", Platform::Windows, &mut None).is_none());
    }
}
