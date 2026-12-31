//! Format file sizes and host samples in consistent binary units.
use super::App;
use crate::{config::Platform, monitor::Usage, win::*};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::DRAWITEMSTRUCT, WindowsAndMessaging::*},
};

impl App {
    pub(super) unsafe fn render_metrics(&self, update: Option<Option<crate::monitor::Sample>>) {
        let Some(dir) = &self.directory else { return };
        let (platform, disk) = match dir.platform {
            Platform::Linux => ("Linux", "根分区"),
            Platform::Windows => ("Windows", "系统盘"),
        };
        let state = match &update {
            None => "正在采集…",
            Some(None) => "监控数据不可用 · 将自动重试",
            Some(Some(_)) => "每 5 秒采样",
        };
        let sample = update.flatten().unwrap_or_default();
        let cpu = sample
            .cpu
            .map_or_else(|| "—".into(), |cpu| format!("{cpu}%"));
        let (memory, memory_usage) = usage("内存", sample.memory);
        let (disk, disk_usage) = usage(disk, sample.disk);
        let uptime = sample.uptime.map_or_else(
            || "—".into(),
            |seconds| {
                let hours = seconds / 3600;
                if hours >= 24 {
                    format!("{}天 {}小时", hours / 24, hours % 24)
                } else {
                    format!("{hours}小时 {}分", seconds / 60 % 60)
                }
            },
        );
        let summary = format!(
            "主机监控 · {platform}  |  {state}\nCPU\n{cpu}\n{memory}\n{memory_usage}\n{disk}\n{disk_usage}\n运行时间\n{uptime}"
        );
        if text(self.controls.metrics) != summary {
            label(self.controls.metrics, &summary);
            invalidate(self.controls.metrics);
        }
    }
}
const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];

fn size_unit(size: u64) -> usize {
    (size.max(1).ilog2() as usize / 10).min(UNITS.len() - 1)
}

// Both views need just one decimal digit. Keep the same ties-to-even rounding
// without pulling the general floating-point formatter into the executable.
fn scaled(size: u64, unit: usize) -> String {
    let divisor = 1u64 << (unit * 10);
    let tenths = (size as f64 * 10.0 / divisor as f64).round_ties_even() as u64;
    format!("{}.{}", tenths / 10, tenths % 10)
}

pub(super) fn bytes(size: u64) -> String {
    let unit = size_unit(size);
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{} {}", scaled(size, unit), UNITS[unit])
    }
}

fn usage(name: &str, value: Option<Usage>) -> (String, String) {
    let Some(Usage { used, total }) = value else {
        return (name.into(), "—".into());
    };
    let percent = (used as f64 * 100.0 / total as f64).round() as u64;
    let unit = size_unit(total).max(2);
    (
        format!("{name} {percent}%"),
        format!(
            "{} / {} {}",
            scaled(used, unit),
            scaled(total, unit),
            UNITS[unit]
        ),
    )
}

pub(super) unsafe fn draw_metrics(item: &DRAWITEMSTRUCT) {
    let width = item.rcItem.right - item.rcItem.left;
    let height = item.rcItem.bottom - item.rcItem.top;
    let dc = CreateCompatibleDC(item.hDC);
    if dc.is_null() {
        return;
    }
    let bitmap = CreateCompatibleBitmap(item.hDC, width, height);
    if bitmap.is_null() {
        DeleteDC(dc);
        return;
    }
    let previous = SelectObject(dc, bitmap);
    let bounds = RECT {
        right: width,
        bottom: height,
        ..Default::default()
    };
    fill(dc, &bounds, PANEL);
    let border = CreateSolidBrush(BORDER);
    FrameRect(dc, &bounds, border);
    DeleteObject(border);
    let s = |n| scale(item.hwndItem, n);
    let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
    let summary = text(item.hwndItem);
    let mut lines = summary.lines();
    let draw = |text, x, y, width, color| {
        paint_text(
            dc,
            &mut RECT {
                left: x,
                top: y,
                right: x + width,
                bottom: y + s(22),
            },
            text,
            font,
            color,
            DT_SINGLELINE | DT_VCENTER,
        );
    };
    let inner = bounds.right - bounds.left - s(24);
    let mut x = bounds.left + s(12);
    draw(
        lines.next().unwrap_or_default(),
        x,
        bounds.top + s(6),
        inner,
        MUTED,
    );
    for share in [14, 30, 32, 24] {
        let width = inner * share / 100;
        draw(
            lines.next().unwrap_or_default(),
            x,
            bounds.top + s(32),
            width - s(8),
            MUTED,
        );
        draw(
            lines.next().unwrap_or_default(),
            x,
            bounds.top + s(52),
            width - s(8),
            INK,
        );
        x += width;
    }
    BitBlt(
        item.hDC,
        item.rcItem.left,
        item.rcItem.top,
        width,
        height,
        dc,
        0,
        0,
        SRCCOPY,
    );
    SelectObject(dc, previous);
    DeleteObject(bitmap);
    DeleteDC(dc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_sizes_and_monitor_share_binary_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(1280), "1.2 KiB");
        assert_eq!(bytes(1792), "1.8 KiB");
        assert_eq!(bytes(1 << 20), "1.0 MiB");
        assert_eq!(bytes(u64::MAX), "16777216.0 TiB");
        let sample = Usage {
            used: 1 << 29,
            total: 1 << 31,
        };
        assert_eq!(
            usage("RAM", Some(sample)),
            ("RAM 25%".into(), "0.5 / 2.0 GiB".into())
        );
        assert_eq!(usage("RAM", None).1, "—");
    }
}
