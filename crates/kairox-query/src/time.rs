//! Time arithmetic shared by queries and aggregators: relative times and
//! sampling buckets, with calendar units in the query's time zone.
//!
//! Milliseconds to hours are fixed widths. Days and weeks are fixed in UTC
//! and calendar-based (DST-aware) in other zones. Months and years are
//! always calendar-based: a 1-month bucket starting on 31 January ends on
//! 28/29 February, like Joda-Time in KairosDB.

use jiff::civil::{Date, DateTime, Time};
use jiff::{Span, Timestamp, tz::TimeZone};
use kairox_core::{RelTime, TimeUnit};
use std::sync::Arc;

/// A query time zone: an IANA zone from the bundled tz database.
#[derive(Debug, Clone)]
pub struct Tz {
    name: Arc<str>,
    zone: TimeZone,
}

impl Tz {
    pub fn utc() -> Tz {
        Tz { name: "UTC".into(), zone: TimeZone::UTC }
    }

    pub fn is_utc(&self) -> bool {
        matches!(
            &*self.name,
            "UTC" | "Etc/UTC" | "Etc/UCT" | "UCT" | "Zulu" | "Etc/Zulu" | "Universal" | "Etc/Universal"
        )
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl PartialEq for Tz {
    fn eq(&self, other: &Tz) -> bool {
        self.name == other.name
    }
}

/// Parse a query `time_zone` (IANA name). `None` means UTC.
pub fn parse_tz(name: Option<&str>) -> Result<Tz, String> {
    match name {
        None | Some("") => Ok(Tz::utc()),
        Some(n) => {
            TimeZone::get(n).map(|zone| Tz { name: n.into(), zone }).map_err(|_| format!("invalid time zone '{n}'"))
        }
    }
}

fn to_local(tz: &Tz, ms: i64) -> DateTime {
    let t = Timestamp::from_millisecond(ms).unwrap_or(if ms < 0 { Timestamp::MIN } else { Timestamp::MAX });
    tz.zone.to_datetime(t)
}

/// Local time back to epoch ms. Inside a DST gap the time is moved forward
/// by the gap; in an overlap the earlier instant wins (Joda-Time behaviour).
fn from_local(tz: &Tz, t: DateTime) -> i64 {
    match tz.zone.to_ambiguous_timestamp(t).compatible() {
        Ok(ts) => ts.as_millisecond(),
        Err(_) => {
            if t.year() < 0 {
                Timestamp::MIN.as_millisecond()
            } else {
                Timestamp::MAX.as_millisecond()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalUnit {
    Day,
    Week,
    Month,
    Year,
}

impl CalUnit {
    fn approx_ms(self) -> i64 {
        match self {
            CalUnit::Day => 86_400_000,
            CalUnit::Week => 7 * 86_400_000,
            CalUnit::Month => 2_629_746_000,
            CalUnit::Year => 31_556_952_000,
        }
    }
}

/// `value` × `unit` as a step through time.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Fixed(i64),
    Calendar { unit: CalUnit, n: i64, tz: Tz },
}

impl Step {
    pub fn new(rel: RelTime, tz: &Tz) -> Result<Step, String> {
        if rel.value <= 0 {
            return Err("sampling value must be greater than 0".into());
        }
        // Longer steps leave the calendar (years 1 to 9999) after one step.
        if rel.millis() > kairox_core::time::MAX_TIME - kairox_core::time::MIN_TIME {
            return Err("sampling must be shorter than 10,000 years".into());
        }
        let utc = tz.is_utc();
        let cal = |unit| Step::Calendar { unit, n: rel.value, tz: tz.clone() };
        Ok(match rel.unit {
            TimeUnit::Days if !utc => cal(CalUnit::Day),
            TimeUnit::Weeks if !utc => cal(CalUnit::Week),
            TimeUnit::Months => cal(CalUnit::Month),
            TimeUnit::Years => cal(CalUnit::Year),
            _ => Step::Fixed(rel.millis()),
        })
    }

    /// Approximate length in ms (exact for fixed steps).
    pub fn approx_ms(&self) -> i64 {
        match self {
            Step::Fixed(w) => *w,
            Step::Calendar { unit, n, .. } => unit.approx_ms().saturating_mul(*n),
        }
    }

    /// `t` moved by `k` steps (k may be negative).
    pub fn add(&self, t: i64, k: i64) -> i64 {
        match self {
            Step::Fixed(w) => t.saturating_add(w.saturating_mul(k)),
            Step::Calendar { unit, n, tz } => {
                let local = to_local(tz, t);
                let total = n.saturating_mul(k);
                // Spans are bounded; beyond them the result is off the calendar anyway.
                let span = match unit {
                    CalUnit::Day => Span::new().try_days(total),
                    CalUnit::Week => Span::new().try_weeks(total),
                    CalUnit::Month => Span::new().try_months(total),
                    CalUnit::Year => Span::new().try_years(total),
                };
                // Months and years clamp the day: 31 Jan + 1 month = 28/29 Feb.
                match span.and_then(|sp| local.checked_add(sp)) {
                    Ok(m) => from_local(tz, m),
                    Err(_) => {
                        if k >= 0 {
                            i64::MAX / 2
                        } else {
                            i64::MIN / 2
                        }
                    }
                }
            }
        }
    }

    /// Start of the step unit containing `t`: a multiple of the width since
    /// the epoch for fixed steps, else the start of the day / ISO week
    /// (Monday) / month / year in the time zone.
    pub fn align(&self, t: i64) -> i64 {
        match self {
            Step::Fixed(w) => t - t.rem_euclid(*w),
            Step::Calendar { unit, tz, .. } => floor_to(*unit, tz, t),
        }
    }
}

/// The calendar unit KairosDB 1.3 anchors range buckets to: buckets start
/// at the beginning of the query start's day for sampling units up to days,
/// its week (Monday) for weeks, its month or its year. Confirmed against
/// KairosDB 1.3.0 by the golden tests.
pub fn anchor_unit(unit: TimeUnit) -> CalUnit {
    match unit {
        TimeUnit::Weeks => CalUnit::Week,
        TimeUnit::Months => CalUnit::Month,
        TimeUnit::Years => CalUnit::Year,
        _ => CalUnit::Day,
    }
}

/// Start of the day / ISO week (Monday) / month / year holding `t`, in `tz`.
pub fn floor_to(unit: CalUnit, tz: &Tz, t: i64) -> i64 {
    let d = to_local(tz, t).date();
    let start: Date = match unit {
        CalUnit::Day => d,
        CalUnit::Week => {
            let back = i64::from(d.weekday().to_monday_zero_offset());
            d.checked_sub(Span::new().days(back)).unwrap_or(d)
        }
        CalUnit::Month => d.first_of_month(),
        CalUnit::Year => d.first_of_year(),
    };
    from_local(tz, start.to_datetime(Time::midnight()))
}

/// `now` minus a relative time (calendar-aware for months and years).
pub fn relative(now: i64, rel: RelTime, tz: &Tz) -> i64 {
    match Step::new(RelTime { value: rel.value.max(1), unit: rel.unit }, tz) {
        Ok(step) if rel.value > 0 => step.add(now, -1),
        _ => now.saturating_sub(rel.millis()),
    }
}

/// Splits a sorted point stream into consecutive buckets of one step.
pub struct Buckets {
    step: Step,
    origin: i64,
}

impl Buckets {
    pub fn new(step: Step, origin: i64) -> Self {
        Buckets { step, origin }
    }

    /// `[start, end)` of the bucket holding `ts`.
    pub fn bucket(&self, ts: i64) -> (i64, i64) {
        match self.step {
            Step::Fixed(w) => {
                let k = (ts - self.origin).div_euclid(w);
                let s = self.origin + k * w;
                (s, s.saturating_add(w))
            }
            Step::Calendar { .. } => {
                let mut k = ts.saturating_sub(self.origin).div_euclid(self.step.approx_ms().max(1));
                // `add` saturates at the ends of the calendar: stop when a
                // step no longer moves, or these loops would never end.
                while self.step.add(self.origin, k) > ts
                    && self.step.add(self.origin, k - 1) < self.step.add(self.origin, k)
                {
                    k -= 1;
                }
                while self.step.add(self.origin, k + 1) <= ts
                    && self.step.add(self.origin, k + 1) > self.step.add(self.origin, k)
                {
                    k += 1;
                }
                (self.step.add(self.origin, k), self.step.add(self.origin, k + 1))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(s: &str) -> i64 {
        s.parse::<Timestamp>().unwrap().as_millisecond()
    }

    fn rel(value: i64, unit: TimeUnit) -> RelTime {
        RelTime { value, unit }
    }

    #[test]
    fn steps_beyond_the_calendar_end() {
        let tz = Tz::utc();
        assert!(Step::new(rel(253_402_300_800_000, TimeUnit::Months), &tz).is_err());
        assert!(Step::new(rel(i64::MAX, TimeUnit::Milliseconds), &tz).is_err());
        // Steps that run off the calendar still give a bucket, without looping.
        let step = Step::new(rel(9_000, TimeUnit::Years), &tz).unwrap();
        let b = Buckets::new(step.clone(), step.align(0));
        let (s, e) = b.bucket(0);
        assert!(s <= 0 && e > 0);
        let (s2, e2) = b.bucket(e);
        assert!(s2 >= s && e2 >= e);
    }

    #[test]
    fn fixed_buckets() {
        let b = Buckets::new(Step::new(rel(1, TimeUnit::Minutes), &Tz::utc()).unwrap(), 30_000);
        assert_eq!(b.bucket(30_000), (30_000, 90_000));
        assert_eq!(b.bucket(89_999), (30_000, 90_000));
        assert_eq!(b.bucket(10_000), (-30_000, 30_000));
    }

    #[test]
    fn month_buckets_are_calendar_months() {
        let step = Step::new(rel(1, TimeUnit::Months), &Tz::utc()).unwrap();
        let origin = step.align(ms("2024-01-15T10:00:00Z"));
        assert_eq!(origin, ms("2024-01-01T00:00:00Z"));
        let b = Buckets::new(step, origin);
        assert_eq!(b.bucket(ms("2024-02-29T23:59:59Z")), (ms("2024-02-01T00:00:00Z"), ms("2024-03-01T00:00:00Z")));
        assert_eq!(b.bucket(ms("2025-12-31T00:00:00Z")).0, ms("2025-12-01T00:00:00Z"));
    }

    #[test]
    fn days_follow_dst_in_time_zone() {
        let tz = parse_tz(Some("Europe/Berlin")).unwrap();
        let step = Step::new(rel(1, TimeUnit::Days), &tz).unwrap();
        // DST starts 2024-03-31 in Berlin: that day is 23 hours long.
        let origin = step.align(ms("2024-03-31T12:00:00+02:00"));
        assert_eq!(origin, ms("2024-03-31T00:00:00+01:00"));
        let (s, e) = Buckets::new(step, origin).bucket(ms("2024-03-31T20:00:00+02:00"));
        assert_eq!(e - s, 23 * 3_600_000);
    }

    #[test]
    fn weeks_start_monday_and_years() {
        let tz = parse_tz(Some("Asia/Kolkata")).unwrap();
        let w = Step::new(rel(1, TimeUnit::Weeks), &tz).unwrap();
        assert_eq!(w.align(ms("2024-05-09T12:00:00+05:30")), ms("2024-05-06T00:00:00+05:30"));
        let y = Step::new(rel(1, TimeUnit::Years), &Tz::utc()).unwrap();
        assert_eq!(y.align(ms("2024-05-09T12:00:00Z")), ms("2024-01-01T00:00:00Z"));
        assert!(parse_tz(Some("Mars/Base")).is_err());
    }

    #[test]
    fn relative_months() {
        let now = ms("2024-03-31T00:00:00Z");
        assert_eq!(relative(now, rel(1, TimeUnit::Months), &Tz::utc()), ms("2024-02-29T00:00:00Z"));
        assert_eq!(relative(now, rel(2, TimeUnit::Hours), &Tz::utc()), now - 7_200_000);
    }
}
