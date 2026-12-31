//! Parsing of the KairosDB `POST /api/v1/datapoints` body.
//!
//! Accepted shapes (per metric object, body may be one object or an array):
//!   {"name": "m", "datapoints": [[ts, value], ...], "tags": {"k": "v"}}
//!   {"name": "m", "timestamp": ts, "value": v, "tags": {...}}
//! Both may appear in one object.
//!
//! Values are numbers, booleans, text or one-dimensional arrays of numbers. A JSON number is a long or a
//! double; a string that reads as a number is that number, as KairosDB
//! clients often send numbers as strings; `true` and `false` are booleans;
//! any other string is text (a string value or a named state, such as
//! `"RUNNING"`). `"type"` on the metric fixes the type of all its values:
//! `"string"` keeps numeric strings as text, `"boolean"` reads 0, 1,
//! `"true"` and `"false"`, `"long"` and `"double"` refuse text, `"array"`
//! takes only arrays. Other types
//! are ignored, as in KairosDB.
//!
//! KairoX extension: a data quality per value, as a third element
//! `[ts, value, quality]` or a `"quality"` key next to `"value"`. Quality is
//! `"good"`, `"uncertain"` or `"bad"`, or an OPC UA StatusCode number (its
//! top two bits give the severity). Without it a value is good.
//!
//! KairoX extension: a server timestamp per value, for data that has both
//! a source timestamp (when it was measured, the point's timestamp) and a
//! server timestamp (when a server received it), as OPC UA does: a fourth
//! element `[ts, value, quality, server_ts]` (quality may be `null`) or a
//! `"server_timestamp"` key next to `"value"`.

use kairox_core::{Array, DataType, Point, Quality, Tags, Value, WriteBatch};
use serde_json::Value as J;

pub fn parse(body: &J) -> Result<Vec<WriteBatch>, Vec<String>> {
    parse_with(body, &|_| None)
}

/// The metric names of a body, valid or not.
pub fn names(body: &J) -> impl Iterator<Item = &str> {
    let items = match body {
        J::Array(a) => a.as_slice(),
        _ => std::slice::from_ref(body),
    };
    items.iter().filter_map(|m| m.get("name")?.as_str())
}

/// [`parse`], knowing the type some metrics are locked to: `"0042"` sent to
/// a metric of strings is text, not the number 42.
pub fn parse_with(body: &J, locked: &dyn Fn(&str) -> Option<DataType>) -> Result<Vec<WriteBatch>, Vec<String>> {
    let items: Vec<&J> = match body {
        J::Array(a) => a.iter().collect(),
        J::Object(_) => vec![body],
        _ => return Err(vec!["Invalid json. Expected an array or object of metrics.".into()]),
    };
    let mut errors = Vec::new();
    let mut out = Vec::new();
    for (i, m) in items.iter().enumerate() {
        let ctx = format!("metric[{i}]");
        let Some(obj) = m.as_object() else {
            errors.push(format!("{ctx} must be an object"));
            continue;
        };
        let name = obj.get("name").and_then(J::as_str).unwrap_or("");
        if name.is_empty() {
            errors.push(format!("{ctx}.name may not be empty."));
            continue;
        }
        if let Err(e) = crate::check_len("name", name) {
            errors.push(format!("{ctx}.{e}"));
            continue;
        }
        let ctx = format!("{ctx}(name={name})");

        let mut tags = Tags::new();
        if let Some(t) = obj.get("tags") {
            match t.as_object() {
                Some(t) => {
                    for (k, v) in t {
                        let v = match v {
                            J::String(s) => s.clone(),
                            J::Number(n) => n.to_string(),
                            J::Bool(b) => b.to_string(),
                            _ => {
                                errors.push(format!("{ctx}.tag[{k}].value must be a string."));
                                continue;
                            }
                        };
                        if k.is_empty() {
                            errors.push(format!("{ctx}.tag[{k}].name may not be empty."));
                        } else if v.is_empty() {
                            errors.push(format!("{ctx}.tag[{k}].value may not be empty."));
                        } else if let Err(e) = crate::check_len("name", k).and_then(|_| crate::check_len("value", &v)) {
                            errors.push(format!("{ctx}.tag.{e}"));
                        } else {
                            tags.insert(k.clone(), v);
                        }
                    }
                }
                None => errors.push(format!("{ctx}.tags must be an object.")),
            }
        }
        // KairosDB 1.x rejects metrics without any tag.
        if tags.is_empty() {
            errors.push(format!("{ctx}.tags count must be greater than or equal to 1."));
            continue;
        }
        if tags.len() > crate::MAX_TAGS {
            errors.push(format!("{ctx}.tags count must be at most {}.", crate::MAX_TAGS));
            continue;
        }

        let ty = match obj.get("type").and_then(J::as_str).map(str::to_ascii_lowercase).as_deref() {
            Some("string" | "text") => Ty::Text,
            Some("boolean" | "bool") => Ty::Bool,
            Some("long" | "double" | "number") => Ty::Number,
            Some("array") => Ty::Array,
            _ if locked(name) == Some(DataType::String) => Ty::KeepText,
            _ => Ty::Auto,
        };
        let mut points = Vec::new();
        if let Some(dps) = obj.get("datapoints") {
            match dps.as_array() {
                Some(arr) => {
                    for (j, dp) in arr.iter().enumerate() {
                        match dp.as_array().map(|a| a.as_slice()) {
                            Some([ts, v, rest @ ..]) if rest.len() <= 2 => {
                                let q = rest.first().filter(|q| !q.is_null()).map_or(Some(Quality::Good), quality);
                                let st = match rest.get(1) {
                                    None | Some(J::Null) => None,
                                    Some(s) => match s.as_i64() {
                                        Some(s) => Some(s),
                                        None => {
                                            errors.push(format!(
                                                "{ctx}.datapoints[{j}].server timestamp must be a long."
                                            ));
                                            continue;
                                        }
                                    },
                                };
                                match (ts.as_i64(), value(v, ty), q) {
                                    (Some(ts), Ok(v), Some(q)) => {
                                        points.push(Point::with_quality(ts, v, q).at_server(st))
                                    }
                                    (None, _, _) => {
                                        errors.push(format!("{ctx}.datapoints[{j}].timestamp must be a long."))
                                    }
                                    (_, Err(e), _) => errors.push(format!("{ctx}.datapoints[{j}].value {e}")),
                                    (_, _, None) => errors.push(format!("{ctx}.datapoints[{j}].{QUALITY_ERR}")),
                                }
                            }
                            _ => errors.push(format!(
                                "{ctx}.datapoints[{j}] must be [timestamp, value], with quality and server timestamp optional."
                            )),
                        }
                    }
                }
                None => errors.push(format!("{ctx}.datapoints must be an array.")),
            }
        }
        if let Some(ts) = obj.get("timestamp") {
            let q = obj.get("quality").map_or(Some(Quality::Good), quality);
            let st = match obj.get("server_timestamp") {
                None | Some(J::Null) => None,
                Some(s) => match s.as_i64() {
                    Some(s) => Some(s),
                    None => {
                        errors.push(format!("{ctx}.server_timestamp must be a long."));
                        continue;
                    }
                },
            };
            match (ts.as_i64(), value(obj.get("value").unwrap_or(&J::Null), ty), q) {
                (Some(ts), Ok(v), Some(q)) => points.push(Point::with_quality(ts, v, q).at_server(st)),
                (None, _, _) => errors.push(format!("{ctx}.timestamp must be a long.")),
                (_, Err(e), _) => errors.push(format!("{ctx}.value {e}")),
                (_, _, None) => errors.push(format!("{ctx}.{QUALITY_ERR}")),
            }
        } else if obj.contains_key("value") {
            errors.push(format!("{ctx}.timestamp may not be null."));
        }
        if !points.is_empty() {
            out.push(WriteBatch { name: name.to_string(), tags, points });
        }
    }
    if errors.is_empty() { Ok(out) } else { Err(errors) }
}

const QUALITY_ERR: &str = "quality must be good, uncertain, bad or an OPC UA status code.";

/// `"good"` / `"uncertain"` / `"bad"` (any case), or an OPC UA StatusCode:
/// severity bits 31-30 are 00 good, 01 uncertain, 10 or 11 bad.
fn quality(q: &J) -> Option<Quality> {
    match q {
        J::String(s) => match s.to_ascii_lowercase().as_str() {
            "good" => Some(Quality::Good),
            "uncertain" => Some(Quality::Uncertain),
            "bad" => Some(Quality::Bad),
            _ => None,
        },
        J::Number(n) => {
            let code = u32::try_from(n.as_u64()?).ok()?;
            Some(match code >> 30 {
                0 => Quality::Good,
                1 => Quality::Uncertain,
                _ => Quality::Bad,
            })
        }
        _ => None,
    }
}

/// The value type a metric's `"type"` asks for.
#[derive(Clone, Copy, PartialEq)]
enum Ty {
    Auto,
    /// As `Auto`, but strings stay strings.
    KeepText,
    Number,
    Text,
    Bool,
    Array,
}

/// A flat list of JSON numbers: whole numbers, or decimals when any is one.
fn array(items: &[J]) -> Result<Value, &'static str> {
    const NUMBERS: &str = "must be a flat array of numbers.";
    if items.is_empty() {
        return Err("must hold at least one number.");
    }
    if items.len() > kairox_core::MAX_ARRAY_LEN {
        return Err("holds more than 65536 numbers.");
    }
    if let Some(longs) = items.iter().map(J::as_i64).collect::<Option<Vec<i64>>>() {
        return Ok(Value::Array(Array::Long(longs).into()));
    }
    let doubles = items.iter().map(|x| if x.is_number() { x.as_f64() } else { None }).collect::<Option<Vec<f64>>>();
    let doubles = doubles.ok_or(NUMBERS)?;
    // Next to a decimal, a whole number is stored as one too.
    if items.iter().zip(&doubles).any(|(j, d)| j.as_i64().is_some_and(|i| *d as i128 != i128::from(i))) {
        return Err("mixes decimals with a whole number too large to be stored as a decimal.");
    }
    Ok(Value::Array(Array::Double(doubles).into()))
}

fn value(v: &J, ty: Ty) -> Result<Value, &'static str> {
    const NUMBER: &str = "must be a number.";
    let text = |s: &str| {
        if s.len() > crate::MAX_TEXT_BYTES { Err("is longer than 65536 bytes.") } else { Ok(Value::text(s)) }
    };
    let ty = match (ty, v) {
        (Ty::KeepText, J::String(s)) => return text(s),
        (Ty::KeepText, _) => Ty::Auto,
        _ => ty,
    };
    match (ty, v) {
        (Ty::Text, J::String(s)) => text(s),
        (Ty::Text, J::Number(n)) => text(&n.to_string()),
        (Ty::Text, J::Bool(b)) => Ok(Value::text(if *b { "true" } else { "false" })),
        (Ty::Text, J::Array(_)) => Err("must be a string."),
        (Ty::Bool, J::Bool(b)) => Ok(Value::Bool(*b)),
        (Ty::Bool, J::Number(n)) => n
            .as_f64()
            .filter(|x| *x == 0.0 || *x == 1.0)
            .map(|x| Value::Bool(x == 1.0))
            .ok_or("must be true, false, 0 or 1."),
        (Ty::Bool, J::String(s)) => match s.to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(Value::Bool(true)),
            "false" | "0" => Ok(Value::Bool(false)),
            _ => Err("must be true, false, 0 or 1."),
        },
        (Ty::Auto | Ty::Array, J::Array(a)) => array(a),
        (Ty::Array, _) => Err("must be an array of numbers."),
        (_, J::Number(n)) => n.as_i64().map(Value::Long).or_else(|| n.as_f64().map(Value::Double)).ok_or(NUMBER),
        (Ty::Auto, J::Bool(b)) => Ok(Value::Bool(*b)),
        (Ty::Auto | Ty::Number, J::String(s)) => match crate::parse_number(s) {
            Some(n) => Ok(n),
            // "NaN" or "Infinity": a number KairosDB refuses, not text.
            None if s.trim().parse::<f64>().is_ok() => Err("must be a finite number."),
            None if ty == Ty::Auto => text(s),
            None => Err(NUMBER),
        },
        (Ty::Auto, _) => Err("must be a number, a boolean, a string or an array of numbers."),
        _ => Err(NUMBER),
    }
}

#[cfg(test)]
mod limit_tests {
    use serde_json::json;

    fn values(body: serde_json::Value) -> Result<Vec<kairox_core::Value>, Vec<String>> {
        Ok(super::parse(&body)?.remove(0).points.into_iter().map(|p| p.value).collect())
    }

    #[test]
    fn booleans_text_and_type() {
        use kairox_core::Value;
        let auto = values(json!({"name": "m", "tags": {"h": "a"},
            "datapoints": [[1, true], [2, "RUNNING"], [3, "2.5"], [4, 7], [5, "true"]]}));
        assert_eq!(
            auto.unwrap(),
            vec![Value::Bool(true), Value::text("RUNNING"), Value::Double(2.5), Value::Long(7), Value::text("true")]
        );
        let text = values(json!({"name": "m", "type": "string", "tags": {"h": "a"},
            "datapoints": [[1, "2.5"], [2, 7], [3, false]]}));
        assert_eq!(text.unwrap(), vec![Value::text("2.5"), Value::text("7"), Value::text("false")]);
        let b = values(json!({"name": "m", "type": "boolean", "tags": {"h": "a"},
            "datapoints": [[1, 1], [2, "false"], [3, 0.0], [4, true]]}));
        assert_eq!(b.unwrap(), vec![Value::Bool(true), Value::Bool(false), Value::Bool(false), Value::Bool(true)]);
        assert!(values(json!({"name": "m", "type": "boolean", "tags": {"h": "a"}, "datapoints": [[1, 2]]})).is_err());
        let e = values(json!({"name": "m", "type": "long", "tags": {"h": "a"}, "datapoints": [[1, "on"]]}));
        assert_eq!(e.unwrap_err(), vec!["metric[0](name=m).datapoints[0].value must be a number.".to_string()]);
        let e = values(json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, null]]})).unwrap_err();
        assert!(e[0].ends_with("value must be a number, a boolean, a string or an array of numbers."), "{e:?}");
        let long = "x".repeat(crate::MAX_TEXT_BYTES + 1);
        assert!(values(json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, long]]})).is_err());
        // The single-value form too.
        let one = values(json!({"name": "m", "tags": {"h": "a"}, "timestamp": 1, "value": "OPEN"}));
        assert_eq!(one.unwrap(), vec![Value::text("OPEN")]);
    }

    #[test]
    fn strings_stay_strings_in_a_metric_of_strings() {
        use kairox_core::{DataType, Value};
        let body = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[1, "0042"], [2, 7]]},
            {"name": "n", "tags": {"h": "a"}, "datapoints": [[1, "0042"]]}]);
        let b = super::parse_with(&body, &|m| (m == "m").then_some(DataType::String)).unwrap();
        assert_eq!(b[0].points[0].value, Value::text("0042"));
        assert_eq!(b[0].points[1].value, Value::Long(7));
        assert_eq!(b[1].points[0].value, Value::Long(42));
        assert_eq!(super::names(&body).collect::<Vec<_>>(), vec!["m", "n"]);
    }

    #[test]
    fn arrays() {
        use kairox_core::{Array, MAX_ARRAY_LEN, Value};
        let long = |v: &[i64]| Value::Array(Array::Long(v.to_vec()).into());
        let double = |v: &[f64]| Value::Array(Array::Double(v.to_vec()).into());
        let v = values(json!({"name": "m", "tags": {"h": "a"},
            "datapoints": [[1, [1, 2, 3]], [2, [1, 2.5]], [3, [2.0]], [4, 7], [5, [1], "bad"]]}));
        assert_eq!(v.unwrap(), vec![long(&[1, 2, 3]), double(&[1.0, 2.5]), double(&[2.0]), Value::Long(7), long(&[1])]);
        let one = values(json!({"name": "m", "type": "array", "tags": {"h": "a"}, "timestamp": 1, "value": [4, 5]}));
        assert_eq!(one.unwrap(), vec![long(&[4, 5])]);
        let refused = |v: serde_json::Value, ty: &str| {
            values(json!({"name": "m", "type": ty, "tags": {"h": "a"}, "datapoints": [[1, v]]})).unwrap_err().remove(0)
        };
        assert!(refused(json!([]), "").ends_with("must hold at least one number."));
        for bad in [json!([[1, 2], [3, 4]]), json!([1, "2"]), json!([1, null]), json!([true])] {
            assert!(refused(bad, "").ends_with("must be a flat array of numbers."));
        }
        assert!(refused(json!([0.5, i64::MAX]), "").contains("too large"));
        assert!(refused(json!(vec![1; MAX_ARRAY_LEN + 1]), "").contains("65536"));
        assert!(refused(json!([1]), "long").ends_with("must be a number."));
        assert!(refused(json!([1]), "string").ends_with("must be a string."));
        assert!(refused(json!(5), "array").ends_with("must be an array of numbers."));
    }

    #[test]
    fn rejects_nan_strings_and_oversized_names() {
        assert!(super::parse(&json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, "NaN"]]})).is_err());
        let long = "x".repeat(crate::MAX_NAME_BYTES + 1);
        assert!(super::parse(&json!({"name": long, "tags": {"h": "a"}, "datapoints": [[1, 1]]})).is_err());
        assert!(super::parse(&json!({"name": "m", "tags": {"h": long}, "datapoints": [[1, 1]]})).is_err());
        assert!(super::parse(&json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, "2.5"]]})).is_ok());
    }

    #[test]
    fn server_timestamps() {
        use kairox_core::{Point, Quality, Value};
        let b = super::parse(&json!([
            {"name": "m", "tags": {"h": "a"}, "datapoints": [[1, 1, null, 5], [2, 2, "bad", 6], [3, 3]]},
            {"name": "n", "tags": {"h": "a"}, "timestamp": 7, "value": 1.5, "server_timestamp": 9}
        ]))
        .unwrap();
        assert_eq!(
            b[0].points,
            vec![
                Point::new(1, Value::Long(1)).at_server(Some(5)),
                Point::with_quality(2, Value::Long(2), Quality::Bad).at_server(Some(6)),
                Point::new(3, Value::Long(3)),
            ]
        );
        assert_eq!(b[1].points, vec![Point::new(7, Value::Double(1.5)).at_server(Some(9))]);
        assert!(super::parse(&json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, 1, null, "x"]]})).is_err());
        assert!(super::parse(&json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, 1, null, 2, 3]]})).is_err());
        let bad = json!({"name": "m", "tags": {"h": "a"}, "timestamp": 1, "value": 1, "server_timestamp": 1.5});
        assert!(super::parse(&bad).is_err());
    }

    #[test]
    fn quality_per_value() {
        use kairox_core::{Point, Quality, Value};
        let b = super::parse(&json!([
            {"name": "m", "tags": {"h": "a"}, "datapoints": [[1, 1], [2, 2, "bad"], [3, 3, "Uncertain"], [4, 4, 0x8034_0000u32]]},
            {"name": "s", "tags": {"h": "a"}, "timestamp": 5, "value": 5.5, "quality": "uncertain"}
        ]))
        .unwrap();
        assert_eq!(
            b[0].points,
            vec![
                Point::new(1, Value::Long(1)),
                Point::with_quality(2, Value::Long(2), Quality::Bad),
                Point::with_quality(3, Value::Long(3), Quality::Uncertain),
                Point::with_quality(4, Value::Long(4), Quality::Bad),
            ]
        );
        assert_eq!(b[1].points, vec![Point::with_quality(5, Value::Double(5.5), Quality::Uncertain)]);
        let e = super::parse(&json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, 1, "meh"]]})).unwrap_err();
        assert!(e[0].contains("quality"), "{e:?}");
        assert!(super::parse(&json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, 1, "bad", 4, 5]]})).is_err());
    }
}
