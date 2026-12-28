//! Times and time slots as an assistant writes them: `now-24h`,
//! `2026-12-01`, `15m`.

use jiff::tz::TimeZone;
use jiff::{Timestamp, civil};
use serde_json::{Value as J, json};

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// Slot widths `auto` picks from.
const NICE: [&str; 19] = [
    "1s", "5s", "10s", "30s", "1m", "5m", "10m", "15m", "30m", "1h", "2h", "3h", "6h", "12h", "1d", "1w", "1mo", "3mo",
    "1y",
];

/// A length of time: a number and a unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    value: i64,
    unit: &'static str,
    unit_ms: i64,
}

impl Span {
    pub fn parse(s: &str) -> Result<Span, String> {
        let s = s.trim();
        let at = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let (unit, unit_ms) = match s[at..].trim() {
            "ms" => ("milliseconds", 1),
            "s" => ("seconds", SECOND),
            "m" | "min" => ("minutes", MINUTE),
            "h" => ("hours", HOUR),
            "d" => ("days", DAY),
            "w" => ("weeks", 7 * DAY),
            "mo" => ("months", 30 * DAY),
            "y" => ("years", 365 * DAY),
            _ => {
                return Err(format!(
                    "'{s}' is not a length of time: write a number and s, m, h, d, w, mo or y, like 15m"
                ));
            }
        };
        match s[..at].parse::<i64>() {
            Ok(value) if value > 0 => Ok(Span { value, unit, unit_ms }),
            _ => Err(format!("'{s}' needs a whole number above 0 before the unit, like 15m")),
        }
    }

    /// About how long it is (months and years vary).
    pub fn millis(self) -> i64 {
        self.value.saturating_mul(self.unit_ms)
    }

    pub fn sampling(self) -> J {
        json!({"value": self.value, "unit": self.unit})
    }

    /// The narrowest round slot that splits `range` ms into at most `slots`.
    pub fn auto(range: i64, slots: i64) -> (&'static str, Span) {
        let fits = |s: &&str| Span::parse(s).is_ok_and(|w| range / w.millis() <= slots);
        let s = NICE.iter().find(|s| fits(s)).unwrap_or(&NICE[NICE.len() - 1]);
        (s, Span::parse(s).expect("a valid width"))
    }
}

pub fn zone(name: Option<&str>) -> Result<TimeZone, String> {
    match name {
        None | Some("") => Ok(TimeZone::UTC),
        Some(n) => TimeZone::get(n).map_err(|_| format!("'{n}' is not a time zone: use a name like Asia/Kolkata")),
    }
}

/// `now`, `now-24h`, `-24h`, epoch milliseconds, or a date with or without
/// a time. Without an offset the date is in `tz`.
pub fn time(s: &str, now: i64, tz: &TimeZone) -> Result<i64, String> {
    let s = s.trim();
    if s == "now" {
        return Ok(now);
    }
    if let Some(back) = s.strip_prefix("now-").or_else(|| s.strip_prefix('-')) {
        return Ok(now.saturating_sub(Span::parse(back)?.millis()));
    }
    if let Ok(ms) = s.parse::<i64>() {
        return if ms.abs() < 100_000_000_000 {
            Err(format!("'{s}' looks like seconds: epoch times are in milliseconds"))
        } else {
            Ok(ms)
        };
    }
    if let Ok(t) = s.parse::<Timestamp>() {
        return Ok(t.as_millisecond());
    }
    s.parse::<civil::DateTime>()
        .ok()
        .and_then(|d| tz.to_ambiguous_timestamp(d).compatible().ok())
        .map(|t| t.as_millisecond())
        .ok_or_else(|| format!("'{s}' is not a time: use now-24h, 2026-12-01 or 2026-12-01T08:00:00+05:30"))
}

/// The time as text in `tz`, with its offset.
pub fn text(ms: i64, tz: &TimeZone) -> String {
    let Ok(t) = Timestamp::from_millisecond(ms) else { return ms.to_string() };
    let format = if ms % 1000 == 0 { "%Y-%m-%dT%H:%M:%S%:z" } else { "%Y-%m-%dT%H:%M:%S%.3f%:z" };
    t.to_zoned_datetime(tz.clone()).strftime(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        let tz = zone(Some("Asia/Kolkata")).unwrap();
        let now = 1_800_000_000_000;
        let t = |s| time(s, now, &tz);
        assert_eq!(t("now"), Ok(now));
        assert_eq!(t("now-24h"), Ok(now - DAY));
        assert_eq!(t("-15m"), Ok(now - 15 * MINUTE));
        assert_eq!(t("1700000000000"), Ok(1_700_000_000_000));
        assert_eq!(t("1970-01-02"), Ok(DAY - 5 * HOUR - 30 * MINUTE), "midnight in the time zone");
        assert_eq!(t("1970-01-02T00:00"), t("1970-01-02"));
        assert_eq!(t("1970-01-02T00:00:00Z"), Ok(DAY));
        assert_eq!(t("1970-01-02T05:30:00+05:30"), Ok(DAY));
        for bad in ["", "yesterday", "now-", "now-5", "now-0h", "1700000000", "2026-13-01"] {
            assert!(t(bad).is_err(), "{bad}");
        }
        assert_eq!(text(DAY, &tz), "1970-01-02T05:30:00+05:30");
        assert_eq!(text(DAY + 7, &TimeZone::UTC), "1970-01-02T00:00:00.007+00:00");
        assert!(zone(Some("Mars/Base")).is_err());
    }

    #[test]
    fn slots() {
        assert_eq!(Span::parse("2mo").unwrap().sampling(), json!({"value": 2, "unit": "months"}));
        assert_eq!(Span::auto(DAY, 200).0, "10m");
        assert_eq!(Span::auto(365 * DAY, 200).0, "1w");
        assert_eq!(Span::auto(0, 200).0, "1s");
        assert_eq!(Span::auto(9999 * 365 * DAY, 200).0, "1y");
        assert!(Span::parse("5 fortnights").is_err());
    }
}
