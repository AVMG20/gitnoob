//! Small helpers shared by the graph, commit details, blame and the right panel: lane colours,
//! times ("3h ago", "15 Dec 2026, 14:02"). OWNER: work agent. Others may use the pub fns.
use gpui::{App, Hsla, rgb};

/// The muted 8-colour lane ring (blue, purple, green, orange, cyan, pink, yellow, red).
pub fn lane_color(i: usize, cx: &App) -> Hsla {
    const DARK: [u32; 8] = [0x74ade8, 0xb98ce0, 0x7ec699, 0xd19a66, 0x56b6c2, 0xe07aa8, 0xe5c07b, 0xe06c75];
    const LIGHT: [u32; 8] = [0x2f6fe4, 0x8a4fc7, 0x2f9e5b, 0xc06a1b, 0x1b8fa0, 0xc4407e, 0xa8790f, 0xc8323e];
    let dark = is_dark(cx);
    rgb(if dark { DARK[i % 8] } else { LIGHT[i % 8] }).into()
}

/// The lane colour a shade brighter (the line HEAD is on).
pub fn lane_bright(i: usize, cx: &App) -> Hsla {
    let c = lane_color(i, cx);
    if is_dark(cx) {
        Hsla { l: (c.l + (1. - c.l) * 0.22).min(0.95), ..c }
    } else {
        Hsla { l: c.l * 0.82, ..c }
    }
}

pub fn with_alpha(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Seconds east of UTC for the local zone at `t`.
fn offset_at(t: i64) -> i64 {
    #[cfg(unix)]
    unsafe {
        let tt: libc::time_t = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&tt, &mut tm).is_null() {
            return tm.tm_gmtoff as i64;
        }
        0
    }
    #[cfg(not(unix))]
    {
        let _ = t;
        0
    }
}

/// (year, month 1-12, day, hour, minute) in local time.
pub fn local_parts(t: i64) -> (i64, u32, u32, u32, u32) {
    let local = t + offset_at(t);
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, (secs / 3600) as u32, ((secs % 3600) / 60) as u32)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// "15 Dec 2026".
pub fn short_date(t: i64) -> String {
    let (y, m, d, _, _) = local_parts(t);
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

/// "15 Dec 2026, 14:02".
pub fn full_time(t: i64) -> String {
    let (y, m, d, h, min) = local_parts(t);
    format!("{d} {} {y}, {h:02}:{min:02}", MONTHS[(m - 1) as usize])
}

/// "just now", "5m ago", "3h ago", "6d ago", then the date.
pub fn relative_time(t: i64) -> String {
    let ago = now() - t;
    if ago < 60 {
        "just now".into()
    } else if ago < 3600 {
        format!("{}m ago", ago / 60)
    } else if ago < 86_400 {
        format!("{}h ago", ago / 3600)
    } else if ago < 30 * 86_400 {
        format!("{}d ago", ago / 86_400)
    } else {
        short_date(t)
    }
}

/// How old a commit is on a 0..1 scale (1 = today, 0 = a year or more), for blame shading.
pub fn freshness(t: i64) -> f32 {
    let ago = (now() - t).max(0) as f32;
    (1. - ago / (365. * 86_400.)).clamp(0., 1.)
}

/// Copies text to the clipboard.
pub fn copy(text: impl Into<String>, cx: &mut App) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn civil_dates() {
        // 2000-03-01 00:00 UTC is day 11017; whatever the zone, the year is 2000.
        let (y, _, _, _, _) = local_parts(951_868_800);
        assert_eq!(y, 2000);
    }
}

/// Whether the active theme is dark.
pub fn is_dark(cx: &App) -> bool {
    cx.global::<gpui_component::Theme>().is_dark()
}
