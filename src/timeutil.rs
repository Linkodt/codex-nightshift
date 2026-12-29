//! Timezone-aware helpers for the overnight sleep window.
//!
//! All stored timestamps are UTC; local time is only used to interpret the
//! user's configured sleep window ("23:00" → "07:30") and for display.

use anyhow::{anyhow, bail, Context, Result};
use chrono::{
    DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone,
    Timelike, Utc,
};
use chrono_tz::Tz;
use std::str::FromStr;

/// Parse `HH:MM` (24-hour).
pub fn parse_hm(s: &str) -> Result<NaiveTime> {
    let s = s.trim();
    NaiveTime::parse_from_str(s, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M:%S"))
        .map_err(|_| anyhow!("invalid time {s:?}: expected HH:MM (24h)"))
}

pub fn parse_tz(name: &str) -> Result<Tz> {
    let name = name.trim();
    if name.eq_ignore_ascii_case("system") || name.is_empty() {
        return Ok(detect_system_tz());
    }
    Tz::from_str(name)
        .map_err(|_| anyhow!("unknown timezone {name:?} (use an IANA name like Asia/Shanghai)"))
}

/// Best-effort detection of the operating system timezone. Falls back to UTC
/// when nothing can be identified; the config's `timezone` key overrides it.
pub fn detect_system_tz() -> Tz {
    if let Ok(tz_env) = std::env::var("TZ") {
        let cleaned = tz_env.trim().trim_start_matches(':');
        if let Ok(tz) = Tz::from_str(cleaned) {
            return tz;
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let s = target.to_string_lossy();
        if let Some(i) = s.find("zoneinfo/") {
            if let Ok(tz) = Tz::from_str(&s[i + "zoneinfo/".len()..]) {
                return tz;
            }
        }
    }
    if let Ok(contents) = std::fs::read_to_string("/etc/timezone") {
        if let Ok(tz) = Tz::from_str(contents.trim()) {
            return tz;
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let s = target.to_string_lossy();
        if let Some(rest) = s.rsplit('/').next() {
            if let Ok(tz) = Tz::from_str(rest) {
                return tz;
            }
        }
    }
    // Last resort: match the current numeric offset against the IANA database.
    let offset_secs = Local::now().offset().fix().local_minus_utc();
    let mut fallback: Option<Tz> = None;
    for name in chrono_tz::TZ_VARIANTS {
        let now = Utc::now().with_timezone(&name);
        if now.offset().fix().local_minus_utc() == offset_secs {
            // Prefer a common zone over obscure aliases, but any match beats UTC.
            if fallback.is_none()
                || matches!(
                    name.name(),
                    "Asia/Shanghai" | "UTC" | "America/New_York" | "Europe/London"
                )
            {
                fallback = Some(name);
            }
        }
    }
    fallback.unwrap_or(Tz::UTC)
}

/// Resolve a local naive date/time in `tz` to UTC, handling DST gaps and
/// overlaps deterministically: a skipped local time moves forward to the next
/// valid wall-clock time; an ambiguous local time uses its earliest instant.
pub fn resolve_local(tz: Tz, date: NaiveDate, time: NaiveTime) -> DateTime<Utc> {
    let mut naive = date.and_time(time);
    for _ in 0..4 {
        match tz.from_local_datetime(&naive) {
            chrono::LocalResult::Single(dt) => return dt.with_timezone(&Utc),
            chrono::LocalResult::Ambiguous(earliest, _latest) => {
                return earliest.with_timezone(&Utc)
            }
            chrono::LocalResult::None => {
                // Local time does not exist that day (spring-forward gap).
                naive += Duration::hours(1);
            }
        }
    }
    tz.from_utc_datetime(&naive).with_timezone(&Utc)
}

/// The bounds of the current or next night window, in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NightWindow {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// True when `now` is inside the window.
    pub active_now: bool,
}

fn bounds_for_date(
    tz: Tz,
    date: NaiveDate,
    start: NaiveTime,
    end: NaiveTime,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let s = resolve_local(tz, date, start);
    let end_date = if end <= start {
        date + Duration::days(1)
    } else {
        date
    };
    let e = resolve_local(tz, end_date, end);
    (s, e)
}

/// Return the night window that contains `now`, or the next one if `now` is
/// daytime. Handles windows that cross midnight and DST transitions.
pub fn upcoming_night(now: DateTime<Utc>, tz: Tz, start: NaiveTime, end: NaiveTime) -> NightWindow {
    let today = now.with_timezone(&tz).date_naive();

    // An active window may have started yesterday (cross-midnight window).
    for delta in [-1i64, 0, 1] {
        let date = today + Duration::days(delta);
        let (s, e) = bounds_for_date(tz, date, start, end);
        if now >= s && now < e {
            return NightWindow {
                start: s,
                end: e,
                active_now: true,
            };
        }
    }
    for delta in [0i64, 1, 2] {
        let date = today + Duration::days(delta);
        let (s, e) = bounds_for_date(tz, date, start, end);
        if s > now {
            return NightWindow {
                start: s,
                end: e,
                active_now: false,
            };
        }
    }
    // Unreachable for well-formed windows; keep a sane fallback.
    let (s, e) = bounds_for_date(tz, today + Duration::days(1), start, end);
    NightWindow {
        start: s,
        end: e,
        active_now: false,
    }
}

/// Parse a timestamp. RFC 3339 is preferred; naive forms are interpreted in UTC.
pub fn parse_utc(s: &str) -> Result<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%SZ",
        "%Y-%m-%dT%H:%M:%S%.fZ",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            return Ok(Utc.from_utc_datetime(&naive));
        }
    }
    if let Ok(dt) = DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%z") {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(secs) = s.parse::<i64>() {
        if let Some(dt) = DateTime::from_timestamp(secs, 0) {
            return Ok(dt);
        }
    }
    bail!("cannot parse timestamp {s:?}")
}

/// Parse a user supplied `--now` value: RFC 3339 in any offset, or a naive
/// date/time interpreted in the configured timezone.
pub fn parse_now(s: &str, tz: Tz) -> Result<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }
    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y-%m-%d"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            return Ok(resolve_local(tz, naive.date(), naive.time()));
        }
        if let Ok(date) = NaiveDate::parse_from_str(s, fmt) {
            return Ok(resolve_local(
                tz,
                date,
                NaiveTime::from_hms_opt(0, 0, 0).unwrap(),
            ));
        }
    }
    parse_utc(s).with_context(|| format!("cannot parse --now value {s:?}"))
}

pub fn fmt_local(dt: DateTime<Utc>, tz: Tz) -> String {
    dt.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string()
}

pub fn fmt_local_full(dt: DateTime<Utc>, tz: Tz) -> String {
    dt.with_timezone(&tz)
        .format("%Y-%m-%d %H:%M:%S %Z")
        .to_string()
}

pub fn local_date(dt: DateTime<Utc>, tz: Tz) -> NaiveDate {
    dt.with_timezone(&tz).date_naive()
}

/// Human display for a duration like "6h 32m".
pub fn fmt_duration(d: Duration) -> String {
    let mins = d.num_minutes().max(0);
    if mins < 60 {
        format!("{mins}m")
    } else {
        format!("{}h {}m", mins / 60, mins % 60)
    }
}

/// Parse durations like `90m`, `6h`, `1h30m`.
pub fn parse_duration(s: &str) -> Result<Duration> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() {
        bail!("empty duration");
    }
    let mut total_secs = 0i64;
    let mut num = String::new();
    let mut unit: Option<char> = None;
    let mut rest = s.as_str();
    while !rest.is_empty() {
        let c = rest.chars().next().unwrap();
        if c.is_ascii_digit() {
            num.push(c);
            rest = &rest[1..];
            continue;
        }
        if unit.is_some() && num.is_empty() {
            rest = &rest[1..];
            continue;
        }
        if num.is_empty() {
            bail!("invalid duration {s:?}");
        }
        let n: i64 = num.parse()?;
        num.clear();
        let seconds_per = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            _ => bail!("invalid duration unit {c:?} in {s:?}"),
        };
        total_secs += n * seconds_per;
        unit = Some(c);
        rest = &rest[1..];
    }
    if !num.is_empty() {
        total_secs += num.parse::<i64>()? * 60;
    }
    if total_secs <= 0 {
        bail!("duration must be positive: {s:?}");
    }
    Ok(Duration::seconds(total_secs))
}

pub fn iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn midnight_local(d: NaiveDate, tz: Tz) -> DateTime<Utc> {
    resolve_local(tz, d, NaiveTime::from_hms_opt(0, 0, 0).unwrap())
}

/// Local wall-clock hour of `dt` in `tz` (0-23).
pub fn hour_local(dt: DateTime<Utc>, tz: Tz) -> u32 {
    dt.with_timezone(&tz).hour()
}

pub fn weekday_label(d: NaiveDate) -> &'static str {
    match d.weekday().num_days_from_monday() {
        0 => "Monday",
        1 => "Tuesday",
        2 => "Wednesday",
        3 => "Thursday",
        4 => "Friday",
        5 => "Saturday",
        _ => "Sunday",
    }
}
