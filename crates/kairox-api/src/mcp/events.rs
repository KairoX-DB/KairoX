//! The tools for events and alarms. They ask the event and alarm routes,
//! so an account sees only the streams its rules name, and get the reason
//! as text where the KairoX Events add-on is not installed.

use super::args;
use super::tools::Many;
use super::{Answer, Rest};
use crate::now_ms;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::{Map, Value as J, json};
use std::collections::BTreeMap;

const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 500;
/// Times an alarm was active that `alarm_history` lists.
const MAX_OCCURRENCES: usize = 100;
/// Longest text of one field; senders may attach whole reports.
const MAX_TEXT: usize = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchEvents {
    #[serde(default)]
    streams: Many,
    start: Option<String>,
    end: Option<String>,
    text: Option<String>,
    #[serde(default)]
    sources: Many,
    #[serde(default)]
    categories: Many,
    #[serde(default)]
    types: Many,
    #[serde(default)]
    users: Many,
    severity_min: Option<u16>,
    severity_max: Option<u16>,
    #[serde(default)]
    attributes: BTreeMap<String, J>,
    #[serde(default)]
    oldest_first: bool,
    limit: Option<usize>,
    after: Option<String>,
    time_zone: Option<String>,
}

pub async fn search_events(rest: &Rest, a: SearchEvents) -> Result<J, String> {
    let tz = args::zone(a.time_zone.as_deref())?;
    let (start, end) = range(a.start.as_deref().unwrap_or("now-24h"), a.end.as_deref(), &tz)?;
    let mut filter = json!({
        "streams": a.streams, "sources": a.sources, "categories": a.categories, "types": a.types, "users": a.users,
        "severity_min": a.severity_min, "severity_max": a.severity_max, "text": a.text, "attributes": a.attributes,
    });
    set_range(&mut filter, start, end);
    let q = json!({
        "filter": filter,
        "order": if a.oldest_first { "oldest_first" } else { "newest_first" },
        "limit": a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT),
        "after": a.after,
        "partial": true,
    });
    let r = rest.post("/api/v1/events/query", &q).await?;
    let events: Vec<J> = list(&r.body["events"]).iter().map(|e| event(e, &tz)).collect();
    let mut o = json!({"start": args::text(start, &tz), "end": end_text(end, &tz), "events": events});
    if let Some(next) = r.body["next"].as_str() {
        o["truncated"] = json!(if events.is_empty() {
            "nothing found in the part searched so far; to go on, repeat the call with this value of after"
        } else {
            "there may be more events; to go on, repeat the call with this value of after, or narrow the search"
        });
        o["after"] = json!(next);
    } else if events.is_empty() && r.body["partial"] != true {
        o["note"] = json!(nothing(rest, "no events match in this time range").await);
    }
    Ok(incomplete(o, &r))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListOpenAlarms {
    #[serde(default)]
    streams: Many,
    #[serde(default)]
    sources: Many,
    #[serde(default)]
    types: Many,
    severity_min: Option<u16>,
    #[serde(default)]
    only_unacknowledged: bool,
    #[serde(default)]
    include_set_aside: bool,
    limit: Option<usize>,
    time_zone: Option<String>,
}

pub async fn list_open_alarms(rest: &Rest, a: ListOpenAlarms) -> Result<J, String> {
    // Not `partial`: with the database away an error is better than a list
    // that looks as if all were well.
    const PATH: &str = "/api/v1/alarms/active";
    let tz = args::zone(a.time_zone.as_deref())?;
    let mut state = Map::new();
    if a.only_unacknowledged {
        state.insert("acknowledged".into(), json!(false));
    }
    let query = |state: &Map<String, J>, limit: usize| {
        let filter = json!({
            "streams": a.streams, "sources": a.sources, "types": a.types, "severity_min": a.severity_min, "state": state,
        });
        json!({"filter": filter, "limit": limit})
    };
    // What the Alarms page hides at first too: say how many there are.
    let mut all = None;
    if !a.include_set_aside {
        all = rest.post(PATH, &query(&state, 1)).await?.body["total"].as_u64();
        state.extend(["shelved", "suppressed", "out_of_service"].map(|f| (f.to_string(), json!(false))));
    }
    let r = rest.post(PATH, &query(&state, a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT))).await?;
    let alarms: Vec<J> = list(&r.body["alarms"]).iter().map(|x| open_alarm(x, &tz)).collect();
    let total = r.body["total"].as_u64().unwrap_or(0);
    let mut o = json!({"now": args::text(now_ms(), &tz), "open": total, "alarms": alarms});
    let hidden = all.unwrap_or(total).saturating_sub(total);
    if hidden > 0 {
        o["set_aside"] = json!(format!(
            "{hidden} more open alarms are shelved, suppressed or out of service; include_set_aside shows them"
        ));
    }
    if total == 0 && hidden == 0 {
        o["note"] = json!(nothing(rest, "no open alarm matches").await);
    } else if (alarms.len() as u64) < total {
        o["truncated"] = json!(format!("{} of {total} shown, the most severe first", alarms.len()));
    }
    Ok(incomplete(o, &r))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlarmHistory {
    stream: String,
    alarm: String,
    start: Option<String>,
    end: Option<String>,
    limit: Option<usize>,
    time_zone: Option<String>,
}

pub async fn alarm_history(rest: &Rest, a: AlarmHistory) -> Result<J, String> {
    let tz = args::zone(a.time_zone.as_deref())?;
    let (start, end) = range(a.start.as_deref().unwrap_or("now-30d"), a.end.as_deref(), &tz)?;
    let mut q = json!({"stream": a.stream, "alarm": a.alarm});
    set_range(&mut q, start, end);
    let r = rest.post("/api/v1/alarms/history", &q).await?;
    let (times, steps) = (list(&r.body["occurrences"]), list(&r.body["steps"]));
    let mut o = json!({
        "stream": a.stream, "alarm": a.alarm, "start": args::text(start, &tz), "end": end_text(end, &tz),
    });
    if steps.is_empty() {
        let why = "no steps of this alarm in this time range; take stream and alarm exactly as list_open_alarms or search_events (categories: alarm) show them, or try an earlier start";
        o["note"] = json!(nothing(rest, why).await);
        return Ok(incomplete(o, &r));
    }
    let seconds: Vec<f64> = times.iter().filter_map(|t| t["seconds_active"].as_f64()).collect();
    o["times_active"] = json!(times.len());
    o["seconds_active_total"] = json!(seconds.iter().sum::<f64>());
    o["seconds_active_longest"] = json!(seconds.iter().copied().reduce(f64::max));
    if times.iter().any(|t| t["cleared"].is_null() && t["lost"].is_null()) {
        o["note"] =
            json!("an occurrence without cleared had not ended by the end of this range; the totals leave it out");
    }
    // Newest first, as the steps are.
    let shown = times.iter().rev().take(MAX_OCCURRENCES);
    o["occurrences"] = shown.map(|t| tidy(t, &["raised", "acknowledged", "cleared", "lost"], &tz)).collect();
    let limit = a.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    o["steps"] = steps.iter().take(limit).map(|s| step(s, &tz)).collect();
    let mut cut = Vec::new();
    if times.len() > MAX_OCCURRENCES {
        cut.push(format!("the newest {MAX_OCCURRENCES} of {} occurrences shown", times.len()));
    }
    if steps.len() > limit {
        cut.push(format!("the newest {limit} of {} steps shown", steps.len()));
    }
    if r.body["complete"] == false {
        cut.push("the range has more steps than one answer holds: the oldest are missing, also in the totals; use a shorter range".into());
    }
    if !cut.is_empty() {
        o["truncated"] = json!(cut.join("; "));
    }
    Ok(incomplete(o, &r))
}

/// Start and end in milliseconds. No end: up to now, and what a source
/// whose clock is ahead has sent.
fn range(start: &str, end: Option<&str>, tz: &TimeZone) -> Result<(i64, Option<i64>), String> {
    let now = now_ms();
    let start = args::time(start, now, tz)?;
    let end = end.filter(|e| e.trim() != "now").map(|e| args::time(e, now, tz)).transpose()?;
    if end.unwrap_or(now) < start {
        return Err("end is before start".into());
    }
    Ok((start, end))
}

/// The add-on counts in microseconds, and includes the end.
fn set_range(o: &mut J, start: i64, end: Option<i64>) {
    o["from"] = json!(start.saturating_mul(1000));
    if let Some(e) = end {
        o["to"] = json!(e.saturating_mul(1000).saturating_add(999));
    }
}

fn end_text(end: Option<i64>, tz: &TimeZone) -> String {
    args::text(end.unwrap_or_else(now_ms), tz)
}

fn list(v: &J) -> &[J] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Why there is nothing, with the names that exist: a wrong stream name
/// looks the same as a quiet day.
async fn nothing(rest: &Rest, why: &str) -> String {
    let Ok(r) = rest.get("/api/v1/events/streams").await else { return why.into() };
    let names: Vec<&str> = list(&r.body["streams"]).iter().filter_map(|s| s["name"].as_str()).collect();
    match names.len() {
        0 => format!("{why}; there are no event streams that this account may read"),
        n if n > 100 => format!("{why}; {n} streams exist, such as {}", names[..100].join(", ")),
        _ => format!("{why}; the streams are {}", names.join(", ")),
    }
}

/// Say so when events are missing because the database is away.
fn incomplete(mut o: J, r: &Answer) -> J {
    if r.body["partial"] == true {
        o["partial"] = json!(r.body["problem"].as_str().unwrap_or("some events could not be searched"));
    }
    o
}

/// A record without its empty fields, with readable times and no field
/// longer than [`MAX_TEXT`].
fn tidy(v: &J, times: &[&str], tz: &TimeZone) -> J {
    let empty = |v: &J| v.is_null() || *v == json!("") || *v == json!({}) || *v == json!([]);
    let one = |(k, v): (&String, &J)| {
        let v = match v {
            J::String(s) if times.contains(&k.as_str()) => match s.parse::<Timestamp>() {
                Ok(t) => json!(args::text(t.as_millisecond(), tz)),
                Err(_) => v.clone(),
            },
            J::Object(o) => {
                o.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), short(v))).collect::<Map<_, _>>().into()
            }
            _ => short(v),
        };
        (k.clone(), v)
    };
    v.as_object().into_iter().flatten().filter(|(_, v)| !empty(v)).map(one).collect::<Map<_, _>>().into()
}

fn short(v: &J) -> J {
    let text = match v {
        J::String(s) => s.clone(),
        J::Array(_) | J::Object(_) => v.to_string(),
        _ => return v.clone(),
    };
    let n = text.chars().count();
    if n <= MAX_TEXT {
        return v.clone();
    }
    let start: String = text.chars().take(MAX_TEXT).collect();
    json!(format!("{start}... ({} more characters)", n - MAX_TEXT))
}

fn without(mut v: J, fields: &[&str]) -> J {
    if let Some(o) = v.as_object_mut() {
        o.retain(|k, _| !fields.contains(&k.as_str()));
    }
    v
}

/// An event. A step of an alarm names the alarm and what happened to it.
fn event(e: &J, tz: &TimeZone) -> J {
    let mut o = without(tidy(e, &["time"], tz), &["time_us", "received", "alarm"]);
    for k in ["alarm", "action", "limit", "unit", "comment"] {
        if let Some(v) = e["alarm"].get(k).filter(|v| !v.is_null()) {
            o[k] = short(v);
        }
    }
    o
}

fn step(s: &J, tz: &TimeZone) -> J {
    let mut o = without(tidy(s, &["time"], tz), &["time_us", "received", "id", "stream", "alarm"]);
    if let Some(since) = s["state"]["active_since"].as_str().and_then(|t| t.parse::<Timestamp>().ok()) {
        o["state"]["active_since"] = json!(args::text(since.as_millisecond(), tz));
    }
    o
}

/// An open alarm; flags that say nothing special are left out.
fn open_alarm(a: &J, tz: &TimeZone) -> J {
    let mut o = without(tidy(a, &["active_since", "acknowledged_at", "changed"], tz), &["open"]);
    if let Some(o) = o.as_object_mut() {
        let usual = |k: &str| match k {
            "shelved" | "suppressed" | "out_of_service" => Some(false),
            "enabled" => Some(true),
            _ => None,
        };
        o.retain(|k, v| usual(k).is_none_or(|u| *v != json!(u)));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_short_and_readable() {
        let tz = args::zone(Some("Asia/Kolkata")).unwrap();
        let long = "é".repeat(MAX_TEXT + 7);
        let e = json!({
            "time": "2026-12-30T08:30:00.125001Z", "time_us": 1, "received": "x", "id": "a", "stream": "dcs1", "user": "",
            "message": long, "attributes": {"old": 400, "report": [long]}, "value": false, "severity": null,
            "alarm": {"alarm": "T.High", "action": "raised", "state": {"active": true}},
        });
        let r = event(&e, &tz);
        assert_eq!(r["time"], "2026-12-30T14:00:00.125+05:30");
        assert_eq!((&r["alarm"], &r["action"], &r["value"]), (&json!("T.High"), &json!("raised"), &json!(false)));
        assert!(r["message"].as_str().unwrap().ends_with("é... (7 more characters)"));
        assert_eq!(r["attributes"]["old"], 400);
        assert!(r["attributes"]["report"].as_str().unwrap().len() < 1200);
        for k in ["time_us", "received", "user", "severity"] {
            assert!(r.get(k).is_none(), "{k}: {r}");
        }
        let a = json!({"alarm": "x", "active": true, "acknowledged": false, "shelved": false, "suppressed": true, "enabled": true, "open": true});
        assert_eq!(
            open_alarm(&a, &tz),
            json!({"alarm": "x", "active": true, "acknowledged": false, "suppressed": true})
        );
    }
}
