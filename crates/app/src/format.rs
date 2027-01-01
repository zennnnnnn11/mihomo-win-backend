//! Decimal network units and local desktop time.
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

fn amount(bytes: u64) -> (u128, &'static str) {
    let mut divisor = 1;
    let mut units = ["B", "KB", "MB", "GB", "TB", "PB"].into_iter();
    loop {
        let tenths = (u128::from(bytes) * 10 + divisor / 2) / divisor;
        let Some(unit) = units.next() else {
            return (tenths, "EB");
        };
        if tenths < 10_000 {
            return (tenths, unit);
        }
        divisor *= 1000;
    }
}

fn quantity(tenths: u128, unit: &str) -> String {
    if unit == "B" {
        format!("{} B", tenths / 10)
    } else {
        format!("{}.{} {unit}", tenths / 10, tenths % 10)
    }
}

pub(crate) fn bytes(value: u64) -> String {
    let (tenths, unit) = amount(value);
    quantity(tenths, unit)
}

pub(crate) fn quota(used: u64, total: u64) -> (String, String) {
    let (n, unit) = amount(used);
    let (limit, scale) = amount(total);
    let left = if unit != scale || total == 0 {
        quantity(n, unit)
    } else if unit == "B" {
        (n / 10).to_string()
    } else {
        format!("{}.{}", n / 10, n % 10)
    };
    let right = if total == 0 {
        "—".into()
    } else if limit % 10 == 0 {
        format!("{} {scale}", limit / 10)
    } else {
        quantity(limit, scale)
    };
    (left, right)
}

fn local(value: OffsetDateTime) -> Option<OffsetDateTime> {
    let utc = value.checked_to_offset(UtcOffset::UTC)?;
    utc.checked_to_offset(UtcOffset::local_offset_at(utc).unwrap_or(UtcOffset::UTC))
}
fn unix(seconds: u64) -> Option<OffsetDateTime> {
    local(OffsetDateTime::from_unix_timestamp(seconds.try_into().ok()?).ok()?)
}
fn day(t: OffsetDateTime) -> String {
    format!("{:04}.{:02}.{:02}", t.year(), u8::from(t.month()), t.day())
}
pub(crate) fn date(seconds: u64) -> String {
    unix(seconds).map_or_else(|| "—".into(), day)
}
pub(crate) fn timestamp(ms: u64) -> String {
    unix(ms / 1000).map_or_else(
        || "—".into(),
        |t| format!("{:02}:{:02}:{:02}", t.hour(), t.minute(), t.second()),
    )
}
pub(crate) fn timestamp_zone(ms: u64) -> Option<String> {
    unix(ms / 1000).map(|t| offset_label(t.offset()))
}
fn offset_label(offset: UtcOffset) -> String {
    if offset.is_utc() {
        return "UTC".into();
    }
    let sign = if offset.is_negative() { '-' } else { '+' };
    let hours = offset.whole_hours().unsigned_abs();
    match offset.minutes_past_hour().unsigned_abs() {
        0 => format!("UTC{sign}{hours}"),
        minutes => format!("UTC{sign}{hours}:{minutes:02}"),
    }
}
pub(crate) fn updated(timestamp: Option<&str>) -> String {
    timestamp
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .and_then(local)
        .map_or_else(
            || "暂无更新时间".into(),
            |t| format!("更新于 {}  {:02}:{:02}", day(t), t.hour(), t.minute()),
        )
}

pub(crate) fn rate(value: u64) -> String {
    format!("{}/s", bytes(value))
}

pub(crate) fn duration(start: u64, end: u64) -> String {
    let Some(delta) = end.checked_sub(start) else {
        return "—".into();
    };
    let seconds = delta / 1000;
    if seconds == 0 {
        format!("{delta} 毫秒")
    } else if seconds < 60 {
        format!("{seconds} 秒")
    } else if seconds < 3600 {
        format!("{} 分 {} 秒", seconds / 60, seconds % 60)
    } else {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }
}

pub(crate) fn date_time(ms: u64) -> String {
    if let Some(zone) = timestamp_zone(ms) {
        format!("{} {}  {zone}", date(ms / 1000), timestamp(ms))
    } else {
        "—".into()
    }
}

pub(crate) fn log_line(entry: &mihomo_backend::controller::LogEntry) -> String {
    use mihomo_backend::controller::LogSeverity;
    let level = match entry.severity {
        LogSeverity::Debug => "DEBUG",
        LogSeverity::Info => "INFO",
        LogSeverity::Warning => "WARNING",
        LogSeverity::Error => "ERROR",
        LogSeverity::Fatal => "FATAL",
    };
    format!(
        "[{}] [{level}] {}",
        timestamp(entry.received_at_unix_ms),
        entry.payload
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_units_roll_after_rounding() {
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(999_949), "999.9 KB");
        assert_eq!(bytes(999_950), "1.0 MB");
        assert_eq!(bytes(999_999_999), "1.0 GB");
        assert_eq!(bytes(u64::MAX), "18.4 EB");
        assert_eq!(
            quota(12_300_000, 1_000_000_000),
            ("12.3 MB".into(), "1 GB".into())
        );
        assert_eq!(quota(765, 0), ("765 B".into(), "—".into()));
    }
    #[test]
    fn equivalent_instants_share_a_desktop_date() {
        let text = updated(Some("2024-01-01T00:30:00+08:00"));
        assert_eq!(text, updated(Some("2023-12-31T16:30:00Z")));
        assert!(text.contains(&date(1_704_040_200)));
        assert_eq!(date(u64::MAX), "—");
    }
    #[test]
    fn offset_labels_keep_sign_and_minutes() -> Result<(), time::error::ComponentRange> {
        assert_eq!(offset_label(UtcOffset::UTC), "UTC");
        for (hours, minutes, label) in [
            (8, 0, "UTC+8"),
            (-5, 0, "UTC-5"),
            (5, 30, "UTC+5:30"),
            (5, 45, "UTC+5:45"),
            (-3, -30, "UTC-3:30"),
            (0, 5, "UTC+0:05"),
            (0, -30, "UTC-0:30"),
        ] {
            assert_eq!(offset_label(UtcOffset::from_hms(hours, minutes, 0)?), label);
        }
        Ok(())
    }
}

#[test]
fn log_lines_preserve_every_level_and_the_full_payload() {
    use mihomo_backend::controller::{LogEntry, LogSeverity};
    for (severity, name) in [
        (LogSeverity::Debug, "DEBUG"),
        (LogSeverity::Info, "INFO"),
        (LogSeverity::Warning, "WARNING"),
        (LogSeverity::Error, "ERROR"),
        (LogSeverity::Fatal, "FATAL"),
    ] {
        let payload = "完整日志".repeat(500);
        let line = LogEntry {
            severity,
            payload: payload.clone(),
            received_at_unix_ms: 1000,
        };
        assert_eq!(
            log_line(&line),
            format!("[{}] [{name}] {payload}", timestamp(1000))
        );
    }
    assert_eq!(duration(100, 1), "—");
    assert_eq!(duration(100, 150), "50 毫秒");
    assert_eq!(duration(0, 90_061_000), "25:01:01");
}
