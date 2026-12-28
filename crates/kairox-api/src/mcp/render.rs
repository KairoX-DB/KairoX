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
    let total: usize = all.iter().map(|r| count(r)).sum();
    let filled = all.iter().filter(|r| count(r) > 0).count();
    let mut left = max;
    let mut out = Vec::new();
    for r in all.into_iter().filter(|r| count(r) > 0) {
        if left == 0 {
            break;
        }
        let values = r["values"].as_array().expect("counted above");
        out.push(line(r, values, left, tz));
        left -= values.len().min(left);
    }
    let note = (total > max).then(|| {
        format!(
            "{max} of {total} values shown, in {} of {filled} lines. min, max and points cover each shown line in full. For the rest: longer slots, fewer tags, a shorter range or a higher max_points",
            out.len()
        )
    });
    (out, note)
}

fn line(r: &J, values: &[J], max: usize, tz: &TimeZone) -> J {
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
    o.insert("values".into(), values.iter().take(max).map(|v| row(v, tz)).collect());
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
    let short = |v: &J| match v.as_array() {
        Some(a) if a.len() > max => {
            let mut list = a[..max].to_vec();
            list.push(json!(format!("... and {} more", a.len() - max)));
            J::Array(list)
        }
        _ => v.clone(),
    };
    tags.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), short(v))).collect::<Map<_, _>>().into()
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
    fn long_tag_lists_are_counted() {
        assert_eq!(tags(&json!({"h": ["a", "b", "c"]}), 2), json!({"h": ["a", "b", "... and 1 more"]}));
    }
}
