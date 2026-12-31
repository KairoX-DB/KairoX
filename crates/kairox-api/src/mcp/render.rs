//! Query answers in the form a model reads best: readable times, the
//! extremes worked out, and never more values than asked for.

use super::args;
use jiff::tz::TimeZone;
use serde_json::{Map, Value as J, json};

/// Tag values listed for one line of an answer; more are counted.
const TAG_VALUES: usize = 20;

/// The results of a query answer, `max` values in all. Lines past that are
/// cut or left out, and the note in the answer says so.
pub fn results(answer: &J, max: usize, tz: &TimeZone) -> (Vec<J>, Option<String>) {
    let all: Vec<&J> = answer["queries"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|q| q["results"].as_array().into_iter().flatten())
        .collect();
    let count = |r: &J| r["values"].as_array().map_or(0, Vec::len);
    let total: usize = all.iter().flat_map(|r| r["values"].as_array().into_iter().flatten()).map(size).sum();
    let filled = all.iter().filter(|r| count(r) > 0).count();
    let mut left = max;
    let mut out = Vec::new();
    for r in all.into_iter().filter(|r| count(r) > 0) {
        if left == 0 {
            break;
        }
        let values = r["values"].as_array().expect("counted above");
        out.push(line(r, values, &mut left, tz));
    }
    let note = (total > max).then(|| {
        format!(
            "{max} of {total} values shown, in {} of {filled} lines. min, max and points cover each shown line in full. For the rest: longer slots, fewer tags, a shorter range or a higher max_points",
            out.len()
        )
    });
    (out, note)
}

/// How much of an answer a `[time, value]` takes: an array counts as many
/// values as it has numbers.
fn size(v: &J) -> usize {
    v[1].as_array().map_or(1, |a| a.len().max(1))
}

/// A value with at most `max` numbers of an array; the rest are counted.
pub fn value(v: &J, max: usize) -> J {
    match v.as_array() {
        Some(a) if a.len() > max => {
            let mut list = a[..max].to_vec();
            list.push(json!(format!("... and {} more", a.len() - max)));
            J::Array(list)
        }
        _ => v.clone(),
    }
}

/// The data type of a result's values. The API gives one result per type,
/// but does not name it. `mixed`: aggregators over values of any type.
pub fn data_type(r: &J) -> Option<&'static str> {
    let name = |v: &J| match v[1] {
        J::Number(_) => Some("number"),
        J::Bool(_) => Some("bool"),
        J::String(_) => Some("string"),
        J::Array(_) => Some("array"),
        _ => None,
    };
    let mut types = r["values"].as_array()?.iter().filter_map(name);
    let first = types.next()?;
    Some(if types.all(|t| t == first) { first } else { "mixed" })
}

/// One result; takes what it shows from `left`.
fn line(r: &J, values: &[J], left: &mut usize, tz: &TimeZone) -> J {
    let mut o = Map::new();
    o.insert("metric".into(), r["name"].clone());
    let groups = r["group_by"].as_array().into_iter().flatten().filter(|g| g["name"] != "type");
    let groups: Vec<J> = groups.map(|g| g["group"].clone()).collect();
    match groups.len() {
        0 => {}
        1 => drop(o.insert("group".into(), groups[0].clone())),
        _ => drop(o.insert("group".into(), J::Array(groups))),
    }
    if let Some(a) = r.get("across_series") {
        o.insert("across_series".into(), json!({"aggregator": a["aggregator"], "series": a["series"]}));
    }
    o.insert("tags".into(), tags(&r["tags"], TAG_VALUES));
    if let Some(t) = r.get("counted").filter(|t| t.is_string()) {
        o.insert("counted_type".into(), t.clone());
    } else if let Some(t) = data_type(r) {
        o.insert("type".into(), json!(t));
    }
    o.insert("points".into(), json!(values.len()));
    let mut extremes: Option<(&J, &J, f64, f64)> = None;
    for v in values {
        let Some(x) = v[1].as_f64() else { continue };
        extremes = Some(match extremes {
            None => (v, v, x, x),
            Some((lo, hi, a, b)) => {
                let (lo, a) = if x < a { (v, x) } else { (lo, a) };
                let (hi, b) = if x > b { (v, x) } else { (hi, b) };
                (lo, hi, a, b)
            }
        });
    }
    if let Some((lo, hi, ..)) = extremes.filter(|_| values.len() > 1) {
        o.insert("min".into(), row(lo, tz));
        o.insert("max".into(), row(hi, tz));
    }
    let mut shown = Vec::new();
    for v in values {
        if *left == 0 {
            break;
        }
        let mut v = v.clone();
        v[1] = value(&v[1], *left);
        *left -= size(&v).min(*left);
        shown.push(row(&v, tz));
    }
    o.insert("values".into(), J::Array(shown));
    J::Object(o)
}

/// One `[time, value, ...]` with the time as text.
fn row(v: &J, tz: &TimeZone) -> J {
    let mut v = v.clone();
    if let Some(t) = v[0].as_i64() {
        v[0] = json!(args::text(t, tz));
    }
    v
}

/// Tag names with at most `max` values each; the rest are counted.
pub fn tags(tags: &J, max: usize) -> J {
    tags.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), value(v, max))).collect::<Map<_, _>>().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_cut_and_the_answer_says_so() {
        let v = |n: i64| (0..n).map(|i| json!([i * 1000, i])).collect::<Vec<_>>();
        let answer = json!({"queries": [{"results": [
            {"name": "a", "tags": {"h": ["x"]}, "values": v(3), "group_by": [{"name": "type", "type": "number"}]},
            {"name": "b", "tags": {}, "values": []},
            {"name": "c", "tags": {}, "values": v(5)},
            {"name": "d", "tags": {}, "values": v(1)}
        ]}]});
        let (all, note) = results(&answer, 9, &TimeZone::UTC);
        assert_eq!((all.len(), note), (3, None), "a line without values is left out");
        let (cut, note) = results(&answer, 5, &TimeZone::UTC);
        assert_eq!(cut.len(), 2);
        assert_eq!(cut[1]["values"].as_array().unwrap().len(), 2);
        assert_eq!(cut[1]["points"], 5);
        assert_eq!(cut[1]["max"], json!(["1970-01-01T00:00:04+00:00", 4]), "also from the values not shown");
        assert!(note.unwrap().starts_with("5 of 9 values shown, in 2 of 3 lines"));
    }

    #[test]
    fn arrays_count_by_their_numbers() {
        let a = |n: i64| (0..n).collect::<Vec<_>>();
        let answer = json!({"queries": [{"results": [
            {"name": "a", "tags": {}, "values": [[0, "ERROR"], [1, "OK"]]},
            {"name": "a", "tags": {}, "values": [[0, a(3)], [1, a(4)], [2, a(4)]]}
        ]}]});
        let (all, note) = results(&answer, 13, &TimeZone::UTC);
        assert_eq!((&all[0]["type"], &all[1]["type"], note), (&json!("string"), &json!("array"), None));
        let (cut, note) = results(&answer, 7, &TimeZone::UTC);
        let shown: Vec<&J> = cut[1]["values"].as_array().unwrap().iter().map(|v| &v[1]).collect();
        assert_eq!(shown, [&json!([0, 1, 2]), &json!([0, 1, "... and 2 more"])]);
        assert!(note.unwrap().starts_with("7 of 13 values shown, in 2 of 2 lines"));
        assert_eq!(data_type(&json!({"values": [[0, "ON"], [1, 5]]})), Some("mixed"));
    }

    #[test]
    fn long_tag_lists_are_counted() {
        assert_eq!(tags(&json!({"h": ["a", "b", "c"]}), 2), json!({"h": ["a", "b", "... and 1 more"]}));
    }
}
