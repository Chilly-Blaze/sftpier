//! Decode complete metric records without depending on SSH, timers or GDI.
use crate::config::Platform;

const HEADER: &str = "sftpier-monitor-v1";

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

impl Usage {
    pub(crate) fn percent(&self) -> u64 {
        (self.used as f64 * 100.0 / self.total as f64).round() as u64
    }

    fn from_fields(total: u64, value: u64, memory: bool, platform: Platform) -> Option<Self> {
        if total == 0 || value > total {
            return None;
        }
        // Both systems report available memory in KiB. Only Windows reports
        // disk usage in bytes. Store all capacities in bytes for the UI.
        let unit = if memory || platform == Platform::Linux {
            1024
        } else {
            1
        };
        let used = if memory { total - value } else { value };
        Some(Self {
            total: total.checked_mul(unit)?,
            used: used * unit,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Counters {
    total: u64,
    idle: u64,
}

impl Counters {
    fn read(mut fields: impl Iterator<Item = Option<u64>>) -> Option<Self> {
        let mut total = 0u64;
        let mut idle = 0;
        // Linux /proc/stat includes idle and iowait at indexes 3 and 4.
        for index in 0..8 {
            let ticks = fields.next()??;
            total = total.checked_add(ticks)?;
            if matches!(index, 3 | 4) {
                idle += ticks;
            }
        }
        Some(Self { total, idle })
    }

    fn percent_since(&self, previous: Self) -> Option<u64> {
        let total = self.total.checked_sub(previous.total)?;
        let idle = self.idle.checked_sub(previous.idle)?;
        let used = total.checked_sub(idle)?;
        (total != 0).then(|| Usage { total, used }.percent())
    }
}

pub(super) fn parse(
    output: &str,
    platform: Platform,
    previous: &mut Option<Counters>,
) -> Option<Sample> {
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
                if let Some(current) = Counters::read(numbers) {
                    counters = Some(current);
                }
            }
            "cpu" => result.cpu = numbers.next().flatten().filter(|&cpu| cpu <= 100),
            "mem" | "disk" => {
                let (Some(Some(total)), Some(Some(amount))) = (numbers.next(), numbers.next())
                else {
                    continue;
                };
                let Some(usage) = Usage::from_fields(total, amount, key == "mem", platform) else {
                    continue;
                };
                if key == "mem" {
                    result.memory = Some(usage);
                } else {
                    result.disk = Some(usage);
                }
            }
            "up" => result.uptime = numbers.next().flatten(),
            _ => {}
        }
    }
    if let Some((current, baseline)) = counters.zip(*previous) {
        result.cpu = current.percent_since(baseline);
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

    #[test]
    fn broken_counters_do_not_discard_other_metrics() {
        let mut previous = None;
        let input = "sftpier-monitor-v1\ncpu 18446744073709551615 1 2 3 4 5 6 7\nmem 18446744073709551615 1\ndisk 10 11\nup 0";
        let sample = parse(input, Platform::Linux, &mut previous).unwrap();
        assert_eq!(
            sample,
            Sample {
                uptime: Some(0),
                ..Sample::default()
            }
        );
        assert!(previous.is_none());
        assert!(
            parse(
                "sftpier-monitor-v1\ncpu 0 1",
                Platform::Linux,
                &mut previous
            )
            .is_none()
        );
        assert!(
            parse(
                "sftpier-monitor-v1\ncpu 101",
                Platform::Windows,
                &mut previous
            )
            .is_none()
        );
    }

    #[test]
    fn counter_resets_and_zero_intervals_need_a_fresh_sample() {
        let mut previous = None;
        let mut cpu = |line: &str| {
            let text = format!("sftpier-monitor-v1\ncpu {line} 0 0 0 0");
            parse(&text, Platform::Linux, &mut previous).unwrap().cpu
        };
        assert_eq!(cpu("15 1 0 4"), None);
        assert_eq!(cpu("15 1 0 4"), None);
        assert_eq!(cpu("1 0 0 1"), None);
        assert_eq!(cpu("2 0 0 4"), Some(25));
    }
}
