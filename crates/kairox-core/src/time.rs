//! KairosDB relative time units.

use serde::Deserialize;

/// Earliest query time: 0001-01-01T00:00:00Z. Query times are clamped to
/// [`MIN_TIME`]..=[`MAX_TIME`] (time zones and calendars end there, and
/// bucket arithmetic stays far from `i64` overflow).
pub const MIN_TIME: i64 = -62_135_596_800_000;
/// Latest query time: 9999-12-31T23:59:59.999Z.
pub const MAX_TIME: i64 = 253_402_300_799_999;

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TimeUnit {
    Milliseconds,
    Seconds,
    Minutes,
    Hours,
    Days,
    Weeks,
    Months,
    Years,
}

impl TimeUnit {
    /// GUESS: months and years are fixed lengths (30 and 365 days). KairosDB
    /// uses calendar arithmetic in the query time zone for these; phase 1
    /// must match it (see docs/features.md, "Shared bucketing rules").
    pub fn millis(self) -> i64 {
        match self {
            TimeUnit::Milliseconds => 1,
            TimeUnit::Seconds => 1_000,
            TimeUnit::Minutes => 60_000,
            TimeUnit::Hours => 3_600_000,
            TimeUnit::Days => 86_400_000,
            TimeUnit::Weeks => 7 * 86_400_000,
            TimeUnit::Months => 30 * 86_400_000,
            TimeUnit::Years => 365 * 86_400_000,
        }
    }
}

/// `{"value": 1, "unit": "hours"}` in KairosDB query JSON.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelTime {
    pub value: i64,
    pub unit: TimeUnit,
}

impl RelTime {
    pub fn millis(self) -> i64 {
        self.value.saturating_mul(self.unit.millis())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_time_millis() {
        assert_eq!(RelTime { value: 2, unit: TimeUnit::Minutes }.millis(), 120_000);
        assert_eq!(RelTime { value: i64::MAX, unit: TimeUnit::Years }.millis(), i64::MAX);
    }
}
