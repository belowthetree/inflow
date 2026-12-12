//! Time-zone resolution and left-closed local-calendar windows for memory stats.
//!
//! Memory stores UTC; the user's zone is used only for display, day/month
//! buckets, `active_days` and rolling window boundaries. Windows are always
//! `[from, to)` and are cut on the user's local calendar, so a window can hold
//! 23 or 25 real hours across a DST transition.
//!
//! The crate intentionally has no IANA database dependency: explicit zone names
//! resolve through the same built-in EU/US/AU rules the Python fallback uses,
//! and an unknown name is a stable `memory_invalid_query` instead of silently
//! becoming UTC. `system` first honours `INFOWORLD_TIME_ZONE`/`TZ` and then the
//! current local offset, which is reported as a `UTC±HH:MM` name.

use chrono::{
    DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, Offset, SecondsFormat, TimeDelta,
    TimeZone, Utc, Weekday,
};
use inflow_domain::{ErrorCode, IwError, Result};

/// The longest rolling window accepted by [`window_bounds`].
pub const MAX_WINDOW_DAYS: u32 = 3650;

const GAP_SEARCH_MINUTES: u32 = 180;

/// A resolved zone plus the stable name written into memory results.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryTimeZone {
    name: String,
    kind: ZoneKind,
}

#[derive(Debug, Clone, PartialEq)]
enum ZoneKind {
    Fixed(FixedOffset),
    Rule(RuleZone),
}

#[derive(Debug, Clone, PartialEq)]
struct RuleZone {
    standard: FixedOffset,
    daylight: FixedOffset,
    rule: RuleKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleKind {
    None,
    Eu,
    Us,
    Au,
}

impl MemoryTimeZone {
    /// The name reported to callers (`Asia/Shanghai`, `UTC`, `UTC+08:00`, ...).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    fn offset_at(&self, instant: DateTime<Utc>) -> FixedOffset {
        match &self.kind {
            ZoneKind::Fixed(offset) => *offset,
            ZoneKind::Rule(rule) => rule.offset_at(instant),
        }
    }
}

/// Convert a UTC instant to the local calendar day used for bucketing.
#[must_use]
pub fn local_day(instant: DateTime<Utc>, zone: &MemoryTimeZone) -> NaiveDate {
    instant.with_timezone(&zone.offset_at(instant)).date_naive()
}

/// Convert a UTC instant to the local wall clock (no offset attached).
#[must_use]
pub fn local_wall_time(instant: DateTime<Utc>, zone: &MemoryTimeZone) -> NaiveDateTime {
    instant
        .with_timezone(&zone.offset_at(instant))
        .naive_local()
}

/// Resolve `system` or an explicit zone name to a usable zone.
///
/// `system` first honours `INFOWORLD_TIME_ZONE`/`TZ`, then the current local
/// offset. An explicit IANA-looking name outside the built-in rule table (and
/// outside the UTC aliases) is `memory_invalid_query`; it is never treated as
/// UTC by default.
pub fn resolve_time_zone(value: &str) -> Result<MemoryTimeZone> {
    let candidate = value.trim();
    if candidate.is_empty() || candidate.eq_ignore_ascii_case("system") {
        return resolve_system_time_zone();
    }
    if is_utc_alias(candidate) {
        return Ok(utc_zone());
    }
    if let Some(zone) = builtin_zone(candidate)? {
        return Ok(zone);
    }
    Err(IwError::new(
        ErrorCode::MemoryInvalidQuery,
        "time_zone must be 'system' or a resolvable IANA zone name",
    )
    .with_detail("field", "time_zone"))
}

/// Convert a local wall time to UTC with explicit gap/overlap rules.
///
/// An overlapping local time (DST end) resolves to the earlier instant, matching
/// `fold=0`. A non-existent local time (DST start) shifts forward to the first
/// existing local time, so a window boundary never lands inside a gap.
pub fn local_to_utc(local: NaiveDateTime, zone: &MemoryTimeZone) -> Result<DateTime<Utc>> {
    match &zone.kind {
        ZoneKind::Fixed(offset) => Ok(truncate_micros(instant_for_local(local, *offset)?)),
        ZoneKind::Rule(rule) => {
            if let Some(found) = rule.resolve_local(local)? {
                return Ok(truncate_micros(found));
            }
            let mut shifted = local;
            for _ in 0..GAP_SEARCH_MINUTES {
                shifted = shifted
                    .checked_add_signed(TimeDelta::minutes(1))
                    .ok_or_else(|| IwError::internal("local time is out of range"))?;
                if let Some(found) = rule.resolve_local(shifted)? {
                    return Ok(truncate_micros(found));
                }
            }
            // Defensive: a zone whose transitions never re-open is treated as
            // its standard-offset interpretation rather than inventing a time.
            instant_for_local(local, rule.standard).map(truncate_micros)
        }
    }
}

/// Subtract `days` local calendar days, keeping the local wall time.
///
/// The wall clock is preserved and re-resolved in the same zone, so the elapsed
/// UTC time can differ from `days * 24h` across a DST transition.
pub fn utc_subtract_days(
    instant: DateTime<Utc>,
    days: u32,
    zone: &MemoryTimeZone,
) -> Result<DateTime<Utc>> {
    let local = local_wall_time(instant, zone);
    let target_date = local
        .date()
        .checked_sub_signed(TimeDelta::days(i64::from(days)))
        .ok_or_else(|| IwError::internal("local date is out of range"))?;
    local_to_utc(target_date.and_time(local.time()), zone)
}

/// Return the left-closed `[start, end)` window ending at `as_of`.
pub fn window_bounds(
    as_of: DateTime<Utc>,
    window_days: u32,
    zone: &MemoryTimeZone,
) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    if !(1..=MAX_WINDOW_DAYS).contains(&window_days) {
        return Err(IwError::validation(
            "window_days",
            format!("window_days must be between 1 and {MAX_WINDOW_DAYS}"),
        ));
    }
    let end = truncate_micros(as_of);
    let start = utc_subtract_days(end, window_days, zone)?;
    Ok((start, end))
}

/// Return the equal-length window immediately before the current one.
pub fn previous_window_bounds(
    as_of: DateTime<Utc>,
    window_days: u32,
    zone: &MemoryTimeZone,
) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    let (start, _end) = window_bounds(as_of, window_days, zone)?;
    Ok((utc_subtract_days(start, window_days, zone)?, start))
}

/// Count distinct local calendar days that contain at least one instant.
#[must_use]
pub fn active_day_count(
    values: impl IntoIterator<Item = DateTime<Utc>>,
    zone: &MemoryTimeZone,
) -> usize {
    let mut days = std::collections::BTreeSet::new();
    for value in values {
        days.insert(local_day(value, zone));
    }
    days.len()
}

/// Normalise a timestamp to the microsecond granularity used by storage.
#[must_use]
pub fn truncate_micros(value: DateTime<Utc>) -> DateTime<Utc> {
    Utc.timestamp_micros(value.timestamp_micros())
        .single()
        .unwrap_or(value)
}

/// Format a UTC instant as `YYYY-MM-DDTHH:MM:SS.ffffff+00:00`.
#[must_use]
pub fn format_utc_micros(value: DateTime<Utc>) -> String {
    truncate_micros(value).to_rfc3339_opts(SecondsFormat::Micros, false)
}

/// Parse RFC3339 text and normalise it to UTC microseconds.
pub fn parse_utc_micros(text: &str) -> Result<DateTime<Utc>> {
    match DateTime::parse_from_rfc3339(text) {
        Ok(parsed) => Ok(truncate_micros(parsed.with_timezone(&Utc))),
        Err(_) => Err(IwError::validation(
            "timestamp",
            "timestamp must be a valid RFC3339 timestamp",
        )),
    }
}

fn resolve_system_time_zone() -> Result<MemoryTimeZone> {
    for variable in ["INFOWORLD_TIME_ZONE", "TZ"] {
        let Ok(raw) = std::env::var(variable) else {
            continue;
        };
        let candidate = raw.trim();
        if candidate.is_empty() {
            continue;
        }
        if is_utc_alias(candidate) {
            return Ok(utc_zone());
        }
        if let Some(zone) = builtin_zone(candidate)? {
            return Ok(zone);
        }
    }
    // No IANA database is available, so the local fallback is the current
    // offset; the resolved name makes that limitation explicit.
    let offset = chrono::Local::now().offset().fix();
    Ok(MemoryTimeZone {
        name: offset_label(offset.local_minus_utc()),
        kind: ZoneKind::Fixed(offset),
    })
}

fn utc_zone() -> MemoryTimeZone {
    MemoryTimeZone {
        name: "UTC".to_owned(),
        kind: ZoneKind::Fixed(Utc.fix()),
    }
}

fn is_utc_alias(candidate: &str) -> bool {
    matches!(
        candidate.to_ascii_uppercase().as_str(),
        "UTC" | "GMT" | "ETC/UTC" | "Z"
    )
}

fn offset_label(seconds: i32) -> String {
    if seconds == 0 {
        return "UTC".to_owned();
    }
    let sign = if seconds > 0 { '+' } else { '-' };
    let total = seconds.unsigned_abs();
    format!("UTC{sign}{:02}:{:02}", total / 3600, (total % 3600) / 60)
}

fn builtin_zone(name: &str) -> Result<Option<MemoryTimeZone>> {
    let rule = match name {
        "Europe/London" => Some((0, 3_600, RuleKind::Eu)),
        "Europe/Berlin" | "Europe/Paris" => Some((3_600, 7_200, RuleKind::Eu)),
        "America/New_York" => Some((-18_000, -14_400, RuleKind::Us)),
        "America/Chicago" => Some((-21_600, -18_000, RuleKind::Us)),
        "Asia/Shanghai" => Some((28_800, 28_800, RuleKind::None)),
        "Asia/Tokyo" => Some((32_400, 32_400, RuleKind::None)),
        "Australia/Sydney" => Some((36_000, 39_600, RuleKind::Au)),
        _ => None,
    };
    match rule {
        Some((standard, daylight, kind)) => Ok(Some(MemoryTimeZone {
            name: name.to_owned(),
            kind: ZoneKind::Rule(RuleZone::new(standard, daylight, kind)?),
        })),
        None => Ok(None),
    }
}

fn fixed_offset(seconds: i32) -> Result<FixedOffset> {
    FixedOffset::east_opt(seconds)
        .ok_or_else(|| IwError::internal("invalid built-in time-zone offset"))
}

fn instant_for_local(local: NaiveDateTime, offset: FixedOffset) -> Result<DateTime<Utc>> {
    local
        .checked_sub_signed(TimeDelta::seconds(i64::from(offset.local_minus_utc())))
        .map(|utc| Utc.from_utc_datetime(&utc))
        .ok_or_else(|| IwError::internal("local time is out of range"))
}

impl RuleZone {
    fn new(standard: i32, daylight: i32, rule: RuleKind) -> Result<Self> {
        Ok(Self {
            standard: fixed_offset(standard)?,
            daylight: fixed_offset(daylight)?,
            rule,
        })
    }

    fn offset_at(&self, instant: DateTime<Utc>) -> FixedOffset {
        match self.rule {
            RuleKind::None => self.standard,
            RuleKind::Eu => {
                let (start, end) = eu_transitions(instant.year());
                if start <= instant && instant < end {
                    self.daylight
                } else {
                    self.standard
                }
            }
            RuleKind::Us => {
                let (start, end) = us_transitions(instant.year(), self.standard, self.daylight);
                if start <= instant && instant < end {
                    self.daylight
                } else {
                    self.standard
                }
            }
            RuleKind::Au => {
                let (start, end) = au_transitions(instant.year(), self.standard, self.daylight);
                if instant >= start || instant < end {
                    self.daylight
                } else {
                    self.standard
                }
            }
        }
    }

    /// Resolve one local wall time to the earliest matching UTC instant.
    ///
    /// A wall time has zero (gap), one or two (overlap) valid interpretations;
    /// the minimum instant implements the design's `fold=0` overlap rule.
    fn resolve_local(&self, local: NaiveDateTime) -> Result<Option<DateTime<Utc>>> {
        let mut best: Option<DateTime<Utc>> = None;
        for candidate in [self.standard, self.daylight] {
            let Ok(instant) = instant_for_local(local, candidate) else {
                continue;
            };
            if self.offset_at(instant).local_minus_utc() != candidate.local_minus_utc() {
                continue;
            }
            best = match best {
                Some(existing) if existing <= instant => Some(existing),
                _ => Some(instant),
            };
        }
        Ok(best)
    }
}

fn naive_utc(year: i32, month: u32, day: u32, hour: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, 0, 0))
        .unwrap_or(NaiveDateTime::MIN)
}

fn utc_datetime(naive: NaiveDateTime) -> DateTime<Utc> {
    Utc.from_utc_datetime(&naive)
}

fn eu_transitions(year: i32) -> (DateTime<Utc>, DateTime<Utc>) {
    let start = utc_datetime(naive_utc(
        year,
        3,
        last_weekday(year, 3, Weekday::Sun).day(),
        1,
    ));
    let end = utc_datetime(naive_utc(
        year,
        10,
        last_weekday(year, 10, Weekday::Sun).day(),
        1,
    ));
    (start, end)
}

fn us_transitions(
    year: i32,
    standard: FixedOffset,
    daylight: FixedOffset,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let start_wall = naive_utc(year, 3, nth_weekday(year, 3, Weekday::Sun, 2).day(), 2)
        .checked_sub_signed(TimeDelta::seconds(i64::from(standard.local_minus_utc())))
        .unwrap_or(NaiveDateTime::MIN);
    let end_wall = naive_utc(year, 11, nth_weekday(year, 11, Weekday::Sun, 1).day(), 2)
        .checked_sub_signed(TimeDelta::seconds(i64::from(daylight.local_minus_utc())))
        .unwrap_or(NaiveDateTime::MIN);
    (utc_datetime(start_wall), utc_datetime(end_wall))
}

fn au_transitions(
    year: i32,
    standard: FixedOffset,
    daylight: FixedOffset,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let start_wall = naive_utc(year, 10, nth_weekday(year, 10, Weekday::Sun, 1).day(), 2)
        .checked_sub_signed(TimeDelta::seconds(i64::from(standard.local_minus_utc())))
        .unwrap_or(NaiveDateTime::MIN);
    let end_wall = naive_utc(year, 4, nth_weekday(year, 4, Weekday::Sun, 1).day(), 3)
        .checked_sub_signed(TimeDelta::seconds(i64::from(daylight.local_minus_utc())))
        .unwrap_or(NaiveDateTime::MIN);
    (utc_datetime(start_wall), utc_datetime(end_wall))
}

fn nth_weekday(year: i32, month: u32, weekday: Weekday, nth: u32) -> NaiveDate {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(NaiveDate::MIN);
    let offset = (i64::from(weekday.num_days_from_monday())
        - i64::from(first.weekday().num_days_from_monday()))
    .rem_euclid(7);
    first
        .checked_add_signed(TimeDelta::days(
            offset + i64::from(nth.saturating_sub(1)) * 7,
        ))
        .unwrap_or(NaiveDate::MIN)
}

fn last_weekday(year: i32, month: u32, weekday: Weekday) -> NaiveDate {
    let first_next = match month {
        12 => NaiveDate::from_ymd_opt(year + 1, 1, 1),
        other => NaiveDate::from_ymd_opt(year, other + 1, 1),
    }
    .unwrap_or(NaiveDate::MAX);
    let last = first_next
        .checked_sub_signed(TimeDelta::days(1))
        .unwrap_or(NaiveDate::MIN);
    let offset = (i64::from(last.weekday().num_days_from_monday())
        - i64::from(weekday.num_days_from_monday()))
    .rem_euclid(7);
    last.checked_sub_signed(TimeDelta::days(offset))
        .unwrap_or(NaiveDate::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(year, month, day)
            .and_then(|date| date.and_hms_opt(hour, minute, 0))
            .map(|naive| Utc.from_utc_datetime(&naive))
            .expect("valid test timestamp")
    }

    #[test]
    fn eu_transitions_are_the_last_sunday_at_0100_utc() {
        let (start, end) = eu_transitions(2026);
        assert_eq!(start, utc(2026, 3, 29, 1, 0));
        assert_eq!(end, utc(2026, 10, 25, 1, 0));
        let (start, end) = eu_transitions(2025);
        assert_eq!(start, utc(2025, 3, 30, 1, 0));
        assert_eq!(end, utc(2025, 10, 26, 1, 0));
    }

    #[test]
    fn us_transitions_are_second_and_first_sunday_at_0200_local() {
        let (start, end) = us_transitions(
            2026,
            FixedOffset::east_opt(-18_000).expect("standard offset"),
            FixedOffset::east_opt(-14_400).expect("daylight offset"),
        );
        assert_eq!(start, utc(2026, 3, 8, 7, 0));
        assert_eq!(end, utc(2026, 11, 1, 6, 0));
    }

    #[test]
    fn known_weekday_helpers_match_calendar_dates() {
        assert_eq!(
            last_weekday(2026, 3, Weekday::Sun),
            naive_utc(2026, 3, 29, 0).date()
        );
        assert_eq!(
            last_weekday(2026, 10, Weekday::Sun),
            naive_utc(2026, 10, 25, 0).date()
        );
        assert_eq!(
            nth_weekday(2026, 3, Weekday::Sun, 2),
            naive_utc(2026, 3, 8, 0).date()
        );
        assert_eq!(
            nth_weekday(2026, 11, Weekday::Sun, 1),
            naive_utc(2026, 11, 1, 0).date()
        );
        assert_eq!(
            nth_weekday(2026, 10, Weekday::Sun, 1),
            naive_utc(2026, 10, 4, 0).date()
        );
        assert_eq!(
            nth_weekday(2026, 4, Weekday::Sun, 1),
            naive_utc(2026, 4, 5, 0).date()
        );
    }
}
