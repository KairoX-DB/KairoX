//! Parsing of the KairosDB `POST /api/v1/datapoints` body.
//!
//! Accepted shapes (per metric object, body may be one object or an array):
//!   {"name": "m", "datapoints": [[ts, value], ...], "tags": {"k": "v"}}
//!   {"name": "m", "timestamp": ts, "value": v, "tags": {...}}
//! Both may appear in one object.
//!
//! Values are numbers, booleans or text. A JSON number is a long or a
//! double; a string that reads as a number is that number, as KairosDB
//! clients often send numbers as strings; `true` and `false` are booleans;
//! any other string is text (a string value or a named state, such as
//! `"RUNNING"`). `"type"` on the metric fixes the type of all its values:
//! `"string"` keeps numeric strings as text, `"boolean"` reads 0, 1,
//! `"true"` and `"false"`, `"long"` and `"double"` refuse text. Other types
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

use kairox_core::{Point, Quality, Tags, Value, WriteBatch};
use serde_json::Value as J;

/// [`parse_lenient`] for callers that take all or nothing.
pub fn parse(body: &J) -> Result<Vec<WriteBatch>, Vec<String>> {
    let p = parse_lenient(body);
    if p.errors.is_empty() { Ok(p.batches) } else { Err(p.errors) }
}

/// What a body holds: everything that can be saved, whatever its type.
#[derive(Default)]
pub struct Parsed {
    pub batches: Vec<WriteBatch>,
    /// Not saved: no name, no tags, no valid timestamp, too long.
    pub errors: Vec<String>,
    /// Saved in another form than sent, or nothing there to save (`null`).
    pub warnings: Vec<String>,
}

pub fn parse_lenient(body: &J) -> Parsed {
    let mut warnings = Vec::new();
    match parse_items(body, &mut warnings) {
        Ok((batches, errors)) => Parsed { batches, errors, warnings },
        Err(errors) => Parsed { errors, warnings, ..Default::default() },
    }
}

fn parse_items(body: &J, warnings: &mut Vec<String>) -> Result<(Vec<WriteBatch>, Vec<String>), Vec<String>> {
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
                                if v.is_null() {
                                    warnings.push(format!("{ctx}.datapoints[{j}] has no value (null): nothing to save."));
                                    continue;
                                }
                                match (ts.as_i64(), value(v, ty, &mut |w| warnings.push(format!("{ctx}.datapoints[{j}].value {w}"))), q) {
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
            let v = obj.get("value").unwrap_or(&J::Null);
            if v.is_null() {
                warnings.push(format!("{ctx} has no value (null): nothing to save."));
                if !points.is_empty() {
                    out.push(WriteBatch { name: name.to_string(), tags, points });
                }
                continue;
            }
            match (ts.as_i64(), value(v, ty, &mut |w| warnings.push(format!("{ctx}.value {w}"))), q) {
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
    Ok((out, errors))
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
    Number,
    Text,
    Bool,
}

/// The value to save. It is never refused for its type: one that does not
/// fit the request's `"type"` is saved as it came, with a warning.
fn value(v: &J, ty: Ty, warn: &mut dyn FnMut(String)) -> Result<Value, &'static str> {
    let text = |s: &str| {
        if s.len() > crate::MAX_TEXT_BYTES { Err("is longer than 65536 bytes.") } else { Ok(Value::text(s)) }
    };
    let plain = match v {
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Value::Long(i),
            (_, Some(f)) => {
                if n.as_u64().is_some_and(|u| f as u128 != u as u128) {
                    warn(format!("{n} has more digits than a number holds: saved as {f}."));
                }
                Value::Double(f)
            }
            _ => return Err("must be a number."),
        },
        J::String(s) if ty == Ty::Text => return text(s),
        J::String(s) => match crate::lossless_number(s) {
            Some(n) => n,
            None => text(s)?,
        },
        J::Array(_) => {
            let t = v.to_string();
            if t.len() > crate::MAX_TEXT_BYTES {
                return Err("is longer than 65536 bytes.");
            }
            Value::List(t.into())
        }
        J::Null | J::Object(_) => return Err("must be a number, a boolean, a string or a list."),
    };
    Ok(match (ty, plain) {
        (Ty::Text, Value::Long(i)) => Value::text(&i.to_string()),
        (Ty::Text, Value::Double(_)) => Value::text(&v.to_string()),
        (Ty::Text, Value::Bool(b)) => Value::text(if b { "true" } else { "false" }),
        (Ty::Bool, p) => match (&p, v) {
            (Value::Long(0), _) => Value::Bool(false),
            (Value::Long(1), _) => Value::Bool(true),
            (Value::Double(x), _) if *x == 0.0 || *x == 1.0 => Value::Bool(*x == 1.0),
            (_, J::String(s)) if s.eq_ignore_ascii_case("true") => Value::Bool(true),
            (_, J::String(s)) if s.eq_ignore_ascii_case("false") => Value::Bool(false),
            (Value::Bool(_), _) => p,
            _ => {
                warn("does not fit the type boolean: saved as sent.".into());
                p
            }
        },
        (Ty::Number, p @ (Value::Text(_) | Value::Bool(_) | Value::List(_))) => {
            warn("does not fit the type number: saved as sent.".into());
            p
        }
        (_, p) => p,
    })
}

/// Python writes a missing reading as a bare `NaN`, which is not JSON. Quote
/// the bare words so the other readings of the request are not lost.
pub fn quote_bare_words(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 16);
    let (mut i, mut inside) = (0, false);
    while i < body.len() {
        let c = body[i];
        if inside {
            out.push(c);
            if c == b'\\' && i + 1 < body.len() {
                i += 1;
                out.push(body[i]);
            } else if c == b'"' {
                inside = false;
            }
            i += 1;
            continue;
        }
        if let Some(w) = [&b"-Infinity"[..], b"Infinity", b"NaN"].into_iter().find(|w| body[i..].starts_with(w)) {
            out.push(b'"');
            out.extend_from_slice(w);
            out.push(b'"');
            i += w.len();
            continue;
        }
        inside = c == b'"';
        out.push(c);
        i += 1;
    }
    out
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
        assert!(e[0].ends_with("value must be a number, a boolean or a string."), "{e:?}");
        let long = "x".repeat(crate::MAX_TEXT_BYTES + 1);
        assert!(values(json!({"name": "m", "tags": {"h": "a"}, "datapoints": [[1, long]]})).is_err());
        // The single-value form too.
        let one = values(json!({"name": "m", "tags": {"h": "a"}, "timestamp": 1, "value": "OPEN"}));
        assert_eq!(one.unwrap(), vec![Value::text("OPEN")]);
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
