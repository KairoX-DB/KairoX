//! The tools: their descriptions for the model, and how each is answered
//! from the REST API.

use super::args::{self, Span};
use super::{Answer, Rest, events, render};
use crate::now_ms;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as J, json};
use std::collections::BTreeMap;

const QUERY: &str = "/api/v1/datapoints/query";
const QUERY_TAGS: &str = "/api/v1/datapoints/query/tags";

/// Slots `every: auto` aims for.
const AUTO_SLOTS: i64 = 200;
const DEFAULT_POINTS: usize = 500;
const MAX_POINTS: usize = 5000;
/// Series `latest_values` returns.
const MAX_LATEST: usize = 200;
/// Added to the slot that covers a whole range: more than a day of 25 hours.
const WHOLE_RANGE_MS: i64 = 2 * 86_400_000;
const MAX_NAMES: usize = 1000;
const MAX_ASSETS: usize = 100;
/// Newest values looked at for arrays among them.
const TYPE_SAMPLE: usize = 100;
/// Numbers of an array that `latest_values` shows.
const MAX_ARRAY: usize = 50;

/// `None`: no such tool. The error is text for the model.
pub async fn run(rest: &Rest, name: &str, args: J) -> Option<Result<J, String>> {
    Some(match name {
        "list_metrics" => with(args, async |a| list_metrics(rest, a).await).await,
        "describe_metric" => with(args, async |a| describe_metric(rest, a).await).await,
        "latest_values" => with(args, async |a| latest_values(rest, a).await).await,
        "query_metric" => with(args, async |a| query_metric(rest, a).await).await,
        "list_assets" => with(args, async |a| list_assets(rest, a).await).await,
        "list_annotations" => with(args, async |a| list_annotations(rest, a).await).await,
        "list_aggregators" => with(args, async |_: NoArgs| list_aggregators(rest).await).await,
        "search_events" => with(args, async |a| events::search_events(rest, a).await).await,
        "list_open_alarms" => with(args, async |a| events::list_open_alarms(rest, a).await).await,
        "alarm_history" => with(args, async |a| events::alarm_history(rest, a).await).await,
        "run_query" => with(args, async |a| run_query(rest, a).await).await,
        _ => return None,
    })
}

async fn with<A: DeserializeOwned>(args: J, f: impl AsyncFnOnce(A) -> Result<J, String>) -> Result<J, String> {
    match serde_json::from_value(args) {
        Ok(a) => f(a).await,
        Err(e) => Err(format!("Invalid arguments: {e}")),
    }
}

type Tags = BTreeMap<String, Many>;

/// A list of names; one alone may come without the brackets.
#[derive(Default, Deserialize, Serialize)]
#[serde(from = "OneOrMany")]
pub struct Many(Vec<String>);

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl From<OneOrMany> for Many {
    fn from(v: OneOrMany) -> Many {
        Many(match v {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(l) => l,
        })
    }
}

pub fn list() -> J {
    let tags = json!({
        "type": "object",
        "description": "Only series with these tag values, e.g. {\"city\": \"Pune\"} or {\"city\": [\"Pune\", \"Delhi\"]}",
        "additionalProperties": {"anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}]}
    });
    let names = |d: &str| json!({"anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}], "description": d});
    let streams = names(
        "Only these event streams, exact names. A stream is usually one plant or control system. Default: all you may read",
    );
    let severity =
        json!({"type": "integer", "minimum": 1, "maximum": 1000, "description": "1 to 1000; 1000 is the most severe"});
    let limit = |d: &str| json!({"type": "integer", "minimum": 1, "maximum": events::MAX_LIMIT, "description": d});
    let metric = json!({"type": "string", "description": "Exact metric name, from list_metrics"});
    let time_zone = json!({"type": "string", "description": "IANA name such as Asia/Kolkata, for dates without an offset, for where days start, and for the times in the answer. Default UTC"});
    let start = |d: &str| json!({"type": "string", "description": format!("now-24h, 2026-12-01, 2026-12-01T08:00:00+05:30 or epoch milliseconds. Default {d}")});
    let tool = |name: &str, title: &str, description: &str, properties: J, required: J| {
        json!({
            "name": name,
            "title": title,
            "description": description,
            "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false},
            "annotations": {"title": title, "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false},
        })
    };
    json!([
        tool(
            "list_metrics",
            "Find metrics",
            "Names of the metrics you may read. Start here: names are exact and cannot be guessed. Search with a word from the question, or without one to see what there is. locked_to_type names those that accept values of one data type only.",
            json!({
                "search": {"type": "string", "description": "Text in the name, in any case"},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_NAMES, "description": "Default 200"}
            }),
            json!([]),
        ),
        tool(
            "describe_metric",
            "Describe a metric",
            "Tag names and values of one metric, and the equipment it measures with its unit and description, when someone entered that under Assets. Also the data types of its recent values (number, bool, string, array) and its type lock, if it accepts only one. Call it before filtering or grouping by a tag.",
            json!({
                "metric": metric,
                "lookback": {"type": "string", "description": "Look at series with data in this time, e.g. 30d or 5y. Default 30d"}
            }),
            json!(["metric"]),
        ),
        tool(
            "latest_values",
            "Latest values",
            "The newest reading of every series of a metric, with its time and quality. For \"what is it now?\". Check the time: a sensor that stopped shows its last reading.",
            json!({
                "metric": metric,
                "tags": tags,
                "lookback": {"type": "string", "description": "How far back to look, e.g. 1h or 7d. Default 1h; longer reads more data"},
                "time_zone": time_zone
            }),
            json!(["metric"]),
        ),
        tool(
            "query_metric",
            "Query a metric",
            "Values of one metric over time, summarised per time slot. Each series is summarised on its own first; then the series are combined into one line, or into one line per value of the tags in group_by. Every line also has its lowest and highest slot. For one number over the whole range, use every=all. A line has values of one data type, named in type; calculations use only the numbers, so for text such as RUNNING or ERROR use last, count or raw.",
            json!({
                "metric": metric,
                "start": start("now-24h"),
                "end": start("now"),
                "tags": tags,
                "aggregator": {
                    "type": "string",
                    "enum": ["avg", "min", "max", "sum", "count", "first", "last", "dev", "percentile", "twa", "raw"],
                    "description": "What each slot shows. Default avg. twa is the average weighted by how long each value lasted, for readings at uneven times. first and last give the reading with its own time. raw returns the stored readings"
                },
                "percentile": {"type": "number", "exclusiveMinimum": 0, "maximum": 1, "description": "For aggregator percentile, e.g. 0.95"},
                "every": {"type": "string", "description": "Slot length: 5m, 1h, 1d, 1w, 1mo; all for one value over the whole range; auto (default) for about 200 slots"},
                "group_by": {"type": "array", "items": {"type": "string"}, "description": "Tag names: one line per value, e.g. [\"city\"]"},
                "combine_series": {
                    "type": "string",
                    "enum": ["avg", "min", "max", "sum", "count", "pool"],
                    "description": "How several series in a line become one value per slot. Default: the same as the aggregator for min, max and sum, the total for count, else avg. pool mixes all readings together first (always so for first, last and raw)"
                },
                "time_zone": time_zone,
                "newest_first": {"type": "boolean", "description": "Default false. With raw, max_points then keeps the newest readings"},
                "max_points": {"type": "integer", "minimum": 1, "maximum": MAX_POINTS, "description": "Most values in the answer; an array counts as many as it has numbers. Default 500"}
            }),
            json!(["metric"]),
        ),
        tool(
            "list_assets",
            "Find plant equipment",
            "Sites, areas, lines and machines (the ISA-95 asset tree) with their descriptions and the metrics and units bound to them. For questions that name equipment instead of a metric.",
            json!({
                "search": {"type": "string", "description": "Text in the name, path, description, an attribute or a bound metric"}
            }),
            json!([]),
        ),
        tool(
            "list_annotations",
            "Read notes",
            "Notes people attached to a moment or a time span, such as \"pump P3 replaced\". They often explain a jump or a gap.",
            json!({
                "metric": {"type": "string", "description": "Notes on this metric and on everything. Default: all notes you may read"},
                "start": start("now-7d"),
                "end": start("now"),
                "time_zone": time_zone
            }),
            json!([]),
        ),
        tool(
            "search_events",
            "Search events",
            "What happened in the plant: operator actions, setpoint changes, system messages and every step of an alarm, with who, where and the message. The newest first. Use it to explain a jump in a chart. To count many events, use query_metric on the metric events. Needs the KairoX Events add-on.",
            json!({
                "text": {"type": "string", "description": "Words that are in the message, in any case"},
                "streams": streams,
                "start": start("now-24h"),
                "end": start("now"),
                "sources": names("Exact names of the devices or tags the events came from"),
                "categories": names("Exact, as the senders chose them, e.g. action; alarm for steps of alarms"),
                "types": names("Exact, as the senders chose them, e.g. SetpointChange"),
                "users": names("Exact names of the people who did it"),
                "severity_min": severity,
                "severity_max": severity,
                "attributes": {"type": "object", "description": "Extra fields with exactly these values, e.g. {\"batch\": \"B-17\"}"},
                "oldest_first": {"type": "boolean", "description": "Default false"},
                "limit": limit("Most events in the answer. Default 50"),
                "after": {"type": "string", "description": "To go on where a truncated answer stopped: its after, with the other arguments unchanged"},
                "time_zone": time_zone
            }),
            json!([]),
        ),
        tool(
            "list_open_alarms",
            "List open alarms",
            "The alarms that are open now, the most severe first: active, or ended but not yet acknowledged. Each has its message, source, severity, the reading and the limit it crossed, since when it is active and who acknowledged it. If acknowledged is missing, the sender does not report it. Needs the KairoX Events add-on.",
            json!({
                "streams": streams,
                "sources": names("Exact names of the devices or tags"),
                "types": names("Exact alarm types, e.g. HighHighAlarm"),
                "severity_min": severity,
                "only_unacknowledged": {"type": "boolean", "description": "Default false"},
                "include_set_aside": {"type": "boolean", "description": "Also alarms that are shelved, suppressed or out of service. Default false: the answer then only says how many there are"},
                "limit": limit("Most alarms in the answer. Default 50; open counts them all"),
                "time_zone": time_zone
            }),
            json!([]),
        ),
        tool(
            "alarm_history",
            "History of an alarm",
            "One alarm over time: how often and how long it was active, how fast and by whom it was acknowledged, and each step with its comment. The newest first. Take stream and alarm from list_open_alarms or search_events. Needs the KairoX Events add-on.",
            json!({
                "stream": {"type": "string", "description": "Exact name"},
                "alarm": {"type": "string", "description": "Exact name of the alarm"},
                "start": start("now-30d"),
                "end": start("now"),
                "limit": limit("Most steps in the answer. Default 50; the totals cover all"),
                "time_zone": time_zone
            }),
            json!(["stream", "alarm"]),
        ),
        tool(
            "list_aggregators",
            "List aggregators",
            "Every aggregator and grouping of run_query with its parameters.",
            json!({}),
            json!([]),
        ),
        tool(
            "run_query",
            "Run a query in full",
            "Run a KairosDB query document (the body of POST /api/v1/datapoints/query), for what query_metric cannot do: several metrics at once, chains such as rate, diff, scale, filter, sma or duration_in_state, and grouping by time or value. Call list_aggregators first. Example: {\"start_relative\": {\"value\": 1, \"unit\": \"days\"}, \"metrics\": [{\"name\": \"tank.level\", \"tags\": {\"tank\": [\"A\"]}, \"aggregators\": [{\"name\": \"avg\", \"sampling\": {\"value\": 1, \"unit\": \"hours\"}, \"align_sampling\": true}, {\"name\": \"diff\"}]}]}. save_as is refused: these tools only read.",
            json!({
                "query": {"type": "object", "description": "The query document"},
                "max_points": {"type": "integer", "minimum": 1, "maximum": MAX_POINTS, "description": "Most values in the answer. Default 500"}
            }),
            json!(["query"]),
        ),
    ])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListMetrics {
    search: Option<String>,
    limit: Option<usize>,
}

async fn list_metrics(rest: &Rest, a: ListMetrics) -> Result<J, String> {
    let r = rest.get("/api/v1/metricnames").await?;
    let needle = a.search.unwrap_or_default().to_lowercase();
    let mut names: Vec<&str> = r.body["results"].as_array().into_iter().flatten().filter_map(J::as_str).collect();
    let all = names.len();
    names.retain(|n| n.to_lowercase().contains(&needle));
    names.sort_unstable();
    let found = names.len();
    names.truncate(a.limit.unwrap_or(200).clamp(1, MAX_NAMES));
    let mut o = json!({"found": found, "metrics": names});
    let mut locks = type_locks(rest).await;
    locks.retain(|m, _| names.contains(&m.as_str()));
    if !locks.is_empty() {
        o["locked_to_type"] = J::Object(locks);
    }
    if found == 0 && all > 0 {
        o["note"] =
            json!(format!("no name contains that text; there are {all} metrics, so try another word or no search"));
    } else if found == 0 {
        o["note"] = json!("there are no metrics that this account may read");
    } else if names.len() < found {
        o["truncated"] = json!(format!("{} of {found} shown; search for a word", names.len()));
    }
    Ok(o)
}

/// The type each locked metric is locked to. Empty when it can't be read:
/// an extra that must not spoil the answer.
async fn type_locks(rest: &Rest) -> Map<String, J> {
    let Ok(r) = rest.get("/api/v1/type-locks").await else { return Map::new() };
    let locks = r.body["locks"].as_array().into_iter().flatten();
    locks.filter_map(|l| Some((l["metric"].as_str()?.to_string(), l["type"].clone()))).collect()
}

/// Data types among the recent values of a metric, and how recent. Reading
/// all of a long time would cost too much for this.
async fn recent_types(rest: &Rest, metric: &str) -> Option<(Vec<&'static str>, &'static str)> {
    for lookback in ["1h", "24h"] {
        let span = Span::parse(lookback).ok()?;
        // `first` has one result per type, but leaves arrays out.
        let first =
            json!({"name": "first", "sampling": {"value": span.millis() + WHOLE_RANGE_MS, "unit": "milliseconds"}});
        let q = json!({"start_absolute": now_ms() - span.millis(), "metrics": [
            {"name": metric, "aggregators": [first]},
            {"name": metric, "order": "desc", "limit": TYPE_SAMPLE},
        ]});
        let r = rest.post(QUERY, &q).await.ok()?;
        let mut types: Vec<&str> = Vec::new();
        for q in r.body["queries"].as_array()? {
            types.extend(q["results"].as_array()?.iter().filter_map(render::data_type));
        }
        types.sort_unstable();
        types.dedup();
        if !types.is_empty() {
            return Some((types, lookback));
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescribeMetric {
    metric: String,
    lookback: Option<String>,
}

async fn describe_metric(rest: &Rest, a: DescribeMetric) -> Result<J, String> {
    let lookback = a.lookback.as_deref().unwrap_or("30d");
    let start = now_ms() - Span::parse(lookback)?.millis();
    let q = json!({"start_absolute": start, "metrics": [{"name": a.metric}]});
    let r = rest.post(QUERY_TAGS, &q).await?;
    let tags = render::tags(&r.body["queries"][0]["results"][0]["tags"], 50);
    let mut o = json!({"metric": a.metric, "lookback": lookback, "tags": tags});
    if let Some(t) = type_locks(rest).await.remove(&a.metric) {
        o["locked_to_type"] = t;
    }
    if tags == json!({}) {
        o["note"] = json!(no_data(rest, &a.metric).await?);
        return Ok(o);
    }
    if let Some((types, within)) = recent_types(rest, &a.metric).await {
        o["data_types"] = json!({"found": types, "in_the_last": within});
    }
    let assets = rest.get(&format!("/api/v1/assets?metric={}", encoded(&a.metric))).await?;
    let bound: Vec<J> = assets.body["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|asset| {
            let bindings = asset["bindings"].as_array().into_iter().flatten();
            bindings.filter(|b| b["metric"] == a.metric.as_str()).map(|b| binding(b, Some(asset))).collect::<Vec<_>>()
        })
        .take(MAX_ASSETS)
        .collect();
    if !bound.is_empty() {
        o["measures"] = json!(bound);
    }
    Ok(with_partial(o, &r))
}

/// What a series is to an asset, without the empty fields.
fn binding(b: &J, asset: Option<&J>) -> J {
    let mut o = Map::new();
    if let Some(a) = asset {
        o.insert("equipment".into(), a["path"].clone());
        o.insert("equipment_description".into(), a["description"].clone());
    } else {
        o.insert("metric".into(), b["metric"].clone());
    }
    for k in ["name", "tags", "unit", "description"] {
        o.insert(k.into(), b[k].clone());
    }
    o.retain(|_, v| *v != json!("") && *v != json!({}) && !v.is_null());
    J::Object(o)
}

/// Why an answer is empty: a wrong name, or no data in the time asked for.
async fn no_data(rest: &Rest, metric: &str) -> Result<String, String> {
    let names = rest.get("/api/v1/metricnames").await?;
    let known = names.body["results"].as_array().is_some_and(|l| l.iter().any(|n| n == metric));
    Ok(if known {
        "no data for this time range and these tags; try an earlier start or a longer lookback, and check the tag values with describe_metric".into()
    } else {
        format!("there is no metric '{metric}'; find the name with list_metrics")
    })
}

fn encoded(s: &str) -> String {
    use std::fmt::Write;
    s.bytes().fold(String::new(), |mut o, b| {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            let _ = write!(o, "%{b:02X}");
        }
        o
    })
}

fn with_partial(mut o: J, a: &Answer) -> J {
    if a.partial {
        o["partial"] = json!(
            "the database could not be reached: only the newest readings, still held by the server, are included"
        );
    }
    o
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LatestValues {
    metric: String,
    #[serde(default)]
    tags: Tags,
    lookback: Option<String>,
    time_zone: Option<String>,
}

async fn latest_values(rest: &Rest, a: LatestValues) -> Result<J, String> {
    let tz = args::zone(a.time_zone.as_deref())?;
    let lookback = a.lookback.as_deref().unwrap_or("1h");
    let start = now_ms() - Span::parse(lookback)?.millis();
    let mut q = json!({"start_absolute": start, "metrics": [{"name": a.metric, "tags": a.tags}]});
    let r = rest.post(QUERY_TAGS, &q).await?;
    let names: Vec<&String> =
        r.body["queries"][0]["results"][0]["tags"].as_object().into_iter().flatten().map(|(k, _)| k).collect();
    if names.is_empty() {
        let note = no_data(rest, &a.metric).await?;
        return Ok(json!({"metric": a.metric, "lookback": lookback, "series": [], "note": note}));
    }
    // One group per series; the limit applies to each group.
    let m = &mut q["metrics"][0];
    m["group_by"] = json!([{"name": "tag", "tags": names}]);
    m["limit"] = json!(1);
    m["order"] = json!("desc");
    m["include_quality"] = json!(true);
    let r = rest.post(QUERY, &q).await?;
    let mut rows: Vec<J> = Vec::new();
    for s in r.body["queries"][0]["results"].as_array().into_iter().flatten() {
        let v = &s["values"][0];
        let Some(t) = v[0].as_i64() else { continue };
        let group = s["group_by"].as_array().into_iter().flatten().find(|g| g["name"] == "tag");
        let tags = group.map_or(J::Null, |g| g["group"].clone());
        rows.push(json!({"tags": tags, "time": args::text(t, &tz), "value": render::value(&v[1], MAX_ARRAY), "quality": v[2]}));
    }
    let found = rows.len();
    rows.truncate(MAX_LATEST);
    let mut o = json!({"metric": a.metric, "now": args::text(now_ms(), &tz), "lookback": lookback, "series": rows});
    if found > MAX_LATEST {
        o["truncated"] = json!(format!("{MAX_LATEST} of {found} series shown; filter by tags"));
    }
    Ok(with_partial(o, &r))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueryMetric {
    metric: String,
    start: Option<String>,
    end: Option<String>,
    #[serde(default)]
    tags: Tags,
    aggregator: Option<String>,
    percentile: Option<f64>,
    every: Option<String>,
    #[serde(default)]
    group_by: Vec<String>,
    combine_series: Option<String>,
    time_zone: Option<String>,
    #[serde(default)]
    newest_first: bool,
    max_points: Option<usize>,
}

/// How several series become one, as the Query page picks it.
fn default_combine(aggregator: &str) -> &str {
    match aggregator {
        "min" | "max" | "sum" => aggregator,
        "count" => "sum",
        // These can be text, which cannot be combined.
        "first" | "last" | "raw" => "pool",
        _ => "avg",
    }
}

/// `count` over several data types has one result for each, and all look the
/// same. Say in each what it counted: `first` has the same results, with
/// values that show their type.
async fn name_counted_types(rest: &Rest, count: &J, answer: &mut J) {
    let groups = |body: &J| -> Vec<J> {
        let results = body["queries"][0]["results"].as_array().into_iter().flatten();
        results.map(|r| r["group_by"].clone()).collect()
    };
    let counted = groups(answer);
    if !counted.windows(2).any(|w| w[0] == w[1]) {
        return;
    }
    let mut q = count.clone();
    let m = &mut q["metrics"][0];
    m["aggregators"][0]["name"] = json!("first");
    if let Some(m) = m.as_object_mut() {
        m.remove("across_series");
    }
    let Ok(first) = rest.post(QUERY, &q).await else { return };
    if groups(&first.body) != counted {
        return;
    }
    let results = answer["queries"][0]["results"].as_array_mut().into_iter().flatten();
    for (r, f) in results.zip(first.body["queries"][0]["results"].as_array().into_iter().flatten()) {
        r["counted"] = json!(render::data_type(f));
    }
}

async fn query_metric(rest: &Rest, a: QueryMetric) -> Result<J, String> {
    let tz = args::zone(a.time_zone.as_deref())?;
    let now = now_ms();
    let start = args::time(a.start.as_deref().unwrap_or("now-24h"), now, &tz)?;
    let end = args::time(a.end.as_deref().unwrap_or("now"), now, &tz)?;
    if end < start {
        return Err("end is before start".into());
    }
    let max = a.max_points.unwrap_or(DEFAULT_POINTS).clamp(1, MAX_POINTS);
    let aggregator = a.aggregator.as_deref().unwrap_or("avg");
    let mut m = json!({"name": a.metric, "tags": a.tags});
    if !a.group_by.is_empty() {
        m["group_by"] = json!([{"name": "tag", "tags": a.group_by}]);
    }
    if a.newest_first {
        m["order"] = json!("desc");
    }
    let mut o = json!({
        "metric": a.metric, "start": args::text(start, &tz), "end": args::text(end, &tz), "aggregator": aggregator,
    });
    let own_time = matches!(aggregator, "raw" | "first" | "last");
    if aggregator == "raw" {
        if a.combine_series.as_deref().is_some_and(|c| c != "pool") || a.every.is_some() {
            return Err(
                "raw readings have no slots: leave out every and combine_series, or choose an aggregator".into()
            );
        }
    } else {
        let mut spec = json!({"name": aggregator});
        let every = match a.every.as_deref().unwrap_or("auto") {
            "all" => {
                // Slots start at midnight before the range: this one covers all of it.
                spec["sampling"] =
                    json!({"value": (end - start).saturating_add(WHOLE_RANGE_MS), "unit": "milliseconds"});
                "all"
            }
            every => {
                let (name, span) = match every {
                    "auto" => Span::auto(end - start, AUTO_SLOTS.min(max as i64)),
                    s => (s, Span::parse(s)?),
                };
                let slots = (end - start) / span.millis();
                if slots > max as i64 {
                    let fit = Span::auto(end - start, max as i64).0;
                    return Err(format!(
                        "every={name} makes about {slots} slots, more than max_points ({max}): use every={fit} or longer, or a shorter range"
                    ));
                }
                spec["sampling"] = span.sampling();
                spec["align_sampling"] = json!(true);
                name
            }
        };
        // The first and last reading keep their own time.
        if !own_time {
            spec["align_start_time"] = json!(true);
        }
        if let Some(p) = a.percentile {
            spec["percentile"] = json!(p);
        }
        m["aggregators"] = json!([spec]);
        o["every"] = json!(every);
        let combine = a.combine_series.as_deref().unwrap_or_else(|| default_combine(aggregator));
        o["combine_series"] = json!(combine);
        if combine != "pool" {
            m["across_series"] = json!({"aggregators": [combine]});
        }
    }
    let mut q = json!({"start_absolute": start, "end_absolute": end, "metrics": [m]});
    if let Some(z) = a.time_zone.filter(|z| !z.is_empty()) {
        q["time_zone"] = json!(z);
    }
    let mut r = rest.post(QUERY, &q).await?;
    if o["every"] == "all" && !own_time {
        for line in r.body["queries"][0]["results"].as_array_mut().into_iter().flatten() {
            if let Some(v) = line["values"].get_mut(0) {
                v[0] = json!(start);
            }
        }
    }
    if aggregator == "count" {
        name_counted_types(rest, &q, &mut r.body).await;
    }
    let (mut lines, note) = render::results(&r.body, max, &tz);
    for l in lines.iter_mut().filter_map(J::as_object_mut) {
        l.remove("metric");
    }
    if lines.is_empty() {
        let mut why = no_data(rest, &a.metric).await?;
        if !matches!(aggregator, "raw" | "first" | "last" | "count") {
            why += "; text and arrays cannot be calculated with: for those use last, count or raw";
        }
        o["note"] = json!(why);
    }
    o["lines"] = J::Array(lines);
    if let Some(n) = note {
        o["truncated"] = json!(n);
    }
    Ok(with_partial(o, &r))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAssets {
    search: Option<String>,
}

async fn list_assets(rest: &Rest, a: ListAssets) -> Result<J, String> {
    let r = rest.get(&format!("/api/v1/assets?q={}", encoded(a.search.as_deref().unwrap_or("")))).await?;
    let all = r.body["assets"].as_array().map(Vec::as_slice).unwrap_or_default();
    let list: Vec<J> = all
        .iter()
        .take(MAX_ASSETS)
        .map(|x| {
            let bindings: Vec<J> = x["bindings"].as_array().into_iter().flatten().map(|b| binding(b, None)).collect();
            let mut o = json!({
                "path": x["path"], "level": x["level"], "description": x["description"],
                "attributes": x["attributes"], "measurements": bindings,
            });
            if let Some(m) = o.as_object_mut() {
                m.retain(|_, v| *v != json!("") && *v != json!({}) && *v != json!([]));
            }
            o
        })
        .collect();
    let mut o = json!({"found": all.len(), "assets": list});
    if all.is_empty() {
        o["note"] = json!("no equipment matches, or none was entered; try list_metrics");
    } else if all.len() > MAX_ASSETS {
        o["truncated"] = json!(format!("{MAX_ASSETS} of {} shown; search for a word", all.len()));
    }
    Ok(o)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListAnnotations {
    metric: Option<String>,
    start: Option<String>,
    end: Option<String>,
    time_zone: Option<String>,
}

async fn list_annotations(rest: &Rest, a: ListAnnotations) -> Result<J, String> {
    let tz = args::zone(a.time_zone.as_deref())?;
    let now = now_ms();
    let start = args::time(a.start.as_deref().unwrap_or("now-7d"), now, &tz)?;
    let end = args::time(a.end.as_deref().unwrap_or("now"), now, &tz)?;
    let metrics = match a.metric {
        Some(m) => vec![json!(m)],
        // Named one by one, so that only metrics the caller may read count.
        None => rest.get("/api/v1/metricnames").await?.body["results"].as_array().cloned().unwrap_or_default(),
    };
    let q = json!({"metrics": metrics, "start_absolute": start, "end_absolute": end});
    let r = rest.post("/api/v1/annotations/query", &q).await?;
    let time = |v: &J| v.as_i64().map(|t| args::text(t, &tz));
    let list: Vec<J> = r.body["annotations"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            json!({
                "metric": n["metric"], "start": time(&n["start"]), "end": time(&n["end"]), "text": n["text"],
                "labels": n["labels"], "tags": n["tags"], "by": n["by"],
            })
        })
        .collect();
    Ok(json!({"start": args::text(start, &tz), "end": args::text(end, &tz), "annotations": list}))
}

async fn list_aggregators(rest: &Rest) -> Result<J, String> {
    let r = rest.get("/api/v1/features").await?;
    // Only what is needed to write a query; the rest draws forms.
    fn short(f: &J) -> J {
        let mut o = Map::new();
        for k in ["name", "description", "type", "options", "defaultValue"] {
            if let Some(v) = f.get(k).filter(|v| **v != json!("") && **v != json!([])) {
                o.insert(k.into(), v.clone());
            }
        }
        if let Some(p) = f["properties"].as_array().filter(|p| !p.is_empty()) {
            o.insert("parameters".into(), p.iter().map(short).collect());
        }
        J::Object(o)
    }
    let features = r.body.as_array().into_iter().flatten();
    Ok(features
        .map(|f| {
            let items: Vec<J> = f["properties"].as_array().into_iter().flatten().map(short).collect();
            (f["name"].as_str().unwrap_or_default().to_string(), J::Array(items))
        })
        .collect::<Map<_, _>>()
        .into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunQuery {
    query: Map<String, J>,
    max_points: Option<usize>,
}

async fn run_query(rest: &Rest, a: RunQuery) -> Result<J, String> {
    let q = J::Object(a.query);
    // The caller's key may allow writing; these tools never do.
    let parsed: kairox_query::QueryRequest =
        serde_json::from_value(q.clone()).map_err(|e| format!("Invalid query: {e}"))?;
    if parsed.writes() {
        return Err("save_as writes data and these tools only read; leave it out".into());
    }
    let tz = args::zone(parsed.time_zone.as_deref())?;
    let r = rest.post(QUERY, &q).await?;
    let max = a.max_points.unwrap_or(DEFAULT_POINTS).clamp(1, MAX_POINTS);
    let (lines, note) = render::results(&r.body, max, &tz);
    let mut o = json!({"lines": lines});
    if lines.is_empty() {
        o["note"] = json!("no data: check the metric names, tags and time range");
    }
    if let Some(n) = note {
        o["truncated"] = json!(n);
    }
    Ok(with_partial(o, &r))
}
