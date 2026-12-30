//! Ingest parsers. Network listeners live in `kairox-api`; this crate only
//! turns bytes into [`kairox_core::WriteBatch`]es so parsers can be fuzzed
//! and benchmarked on their own.
//!
//! Graphite is intentionally not supported (ADR 0003). Plant protocols
//! (OPC UA, MQTT, ...) arrive through connectors (ADR 0004).

pub mod compression;
pub mod json;

/// Longest metric name, tag name or tag value, in bytes. Cassandra partition
/// keys are limited to 64 KiB and the tag index key holds all three, so
/// longer strings would be rejected by the backend after the write was
/// acknowledged.
pub const MAX_NAME_BYTES: usize = 4096;
/// Longest text value, in bytes.
pub const MAX_TEXT_BYTES: usize = 65_536;
/// Most tags on one series.
pub const MAX_TAGS: usize = 256;

/// Check the limits above; `what` names the field in the error.
pub(crate) fn check_len(what: &str, s: &str) -> Result<(), String> {
    if s.len() > MAX_NAME_BYTES {
        return Err(format!("{what} is longer than {MAX_NAME_BYTES} bytes"));
    }
    Ok(())
}

/// Parse a number only if nothing is lost by it: "0042" has zeros a number
/// would drop, and a number holds at most 17 digits (19 for a whole one).
pub fn lossless_number(s: &str) -> Option<kairox_core::Value> {
    let n = parse_number(s)?;
    let digits = s.trim_start_matches(['+', '-']);
    let mut c = digits.chars();
    if c.next() == Some('0') && c.next().is_some_and(|c| c.is_ascii_digit()) {
        return None;
    }
    let mantissa = digits.split(['e', 'E']).next().unwrap_or("");
    let significant = mantissa.trim_start_matches(['0', '.']).chars().filter(char::is_ascii_digit).count();
    if matches!(n, kairox_core::Value::Double(_)) && significant > 17 {
        return None;
    }
    Some(n)
}

/// Parse a number; NaN and infinities are rejected like in KairosDB.
pub fn parse_number(s: &str) -> Option<kairox_core::Value> {
    use kairox_core::Value;
    s.parse::<i64>()
        .map(Value::Long)
        .ok()
        .or_else(|| s.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::Double))
}
