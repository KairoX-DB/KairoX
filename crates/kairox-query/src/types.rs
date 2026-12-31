//! Metrics that hold values of several data types.
//!
//! Every value carries its type. A group that holds one type is answered as
//! one result. With several, the answer has one result per type, so that a
//! number line stays a number line and `avg` times `count` is `sum`:
//!
//! - **No aggregator:** every value, one result per type.
//! - **Calculations** (`avg`, `sum`, `max`, `diff`, ...): only the numbers.
//!   Booleans count as 0 and 1 where there are no numbers.
//! - **`count`, `first`, `last`, `gaps`, `trim`:** one result per type.
//! - **`at_time` and `duration_in_state`:** one result over all values, because
//!   a value ends the state before it whatever its type.
//!
//! Arrays take part in no aggregator.

use crate::agg::{Aggregator, Historian, RangeKind};
use kairox_core::{DataType, Value};

/// A set of data types.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Types(u8);

impl Types {
    fn of(t: DataType) -> Types {
        Types(1 << t as u8)
    }

    pub fn add(&mut self, v: &Value) {
        self.0 |= Types::of(v.data_type()).0;
    }

    pub fn union(self, o: Types) -> Types {
        Types(self.0 | o.0)
    }

    pub fn has(self, v: &Value) -> bool {
        self.0 & Types::of(v.data_type()).0 != 0
    }

    pub fn several(self) -> bool {
        self.0.count_ones() > 1
    }

    fn each(self) -> impl Iterator<Item = Types> {
        DataType::ALL.into_iter().map(Types::of).filter(move |t| self.0 & t.0 != 0)
    }
}

/// Whether the chain calculates with the values read: a number aggregator
/// comes before any `count`, which makes numbers of everything.
fn calculates(aggs: &[Aggregator]) -> bool {
    aggs.iter().take_while(|a| !matches!(a, Aggregator::Range { kind: RangeKind::Count, .. })).any(|a| !a.takes_text())
}

/// Which types each result is made of, for a group that holds `present`.
/// Never empty: a group without a usable value still has its (empty) result.
pub fn results(aggs: &[Aggregator], present: Types) -> Vec<Types> {
    let Some(first) = aggs.first() else {
        let each: Vec<Types> = present.each().collect();
        return if each.is_empty() { vec![present] } else { each };
    };
    let usable = Types(present.0 & !Types::of(DataType::Array).0);
    let whole = matches!(first, Aggregator::Historian { kind: Historian::AtTime | Historian::DurationInState(..), .. });
    if whole || !usable.several() {
        return vec![usable];
    }
    if calculates(aggs) {
        // Several types, so numbers or booleans are among them.
        return usable.each().take(1).collect();
    }
    usable.each().collect()
}

#[cfg(test)]
mod tests {
    use crate::execute;
    use kairox_core::{Array, Point, Quality, Value, WriteBatch};
    use kairox_storage::PointStore;
    use kairox_storage::memory::MemoryStore;
    use serde_json::{Value as J, json};

    async fn store(series: &[(&str, Vec<Point>)]) -> MemoryStore {
        let s = MemoryStore::default();
        for (host, points) in series {
            let tags = [("host".to_string(), host.to_string())].into();
            s.write(vec![WriteBatch { name: "m".into(), tags, points: points.clone() }]).await.unwrap();
        }
        s
    }

    /// `values` of each result.
    async fn ask(s: &MemoryStore, aggs: J, more: J) -> Vec<J> {
        let mut m = json!({"name": "m", "aggregators": aggs});
        m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let req = json!({"start_absolute": 0, "end_absolute": 999, "metrics": [m]});
        let a = execute(s, serde_json::from_value(req).unwrap(), 1000).await.unwrap();
        a["queries"][0]["results"].as_array().unwrap().iter().map(|r| r["values"].clone()).collect()
    }

    fn agg(name: &str) -> J {
        json!([{"name": name, "align_start_time": true, "sampling": {"value": 1, "unit": "seconds"}}])
    }

    fn mixed() -> Vec<Point> {
        vec![
            Point::new(1, Value::Long(10)),
            Point::new(2, Value::text("ERROR")),
            Point::new(3, Value::Long(11)),
            Point::new(4, Value::Array(Array::Long(vec![1, 2]).into())),
        ]
    }

    #[tokio::test]
    async fn one_result_per_type() {
        let s = store(&[("a", mixed())]).await;
        for (name, want) in [
            ("avg", vec![json!([[0, 10.5]])]),
            ("sum", vec![json!([[0, 21.0]])]),
            ("max", vec![json!([[0, 11.0]])]),
            ("count", vec![json!([[0, 2]]), json!([[0, 1]])]),
            ("first", vec![json!([[0, 10]]), json!([[0, "ERROR"]])]),
            ("last", vec![json!([[0, 11]]), json!([[0, "ERROR"]])]),
        ] {
            assert_eq!(ask(&s, agg(name), json!({})).await, want, "{name}");
            // The path that reads points first.
            assert_eq!(ask(&s, agg(name), json!({"limit": 9})).await, want, "{name} with a limit");
        }
        let raw = ask(&s, json!([]), json!({})).await;
        assert_eq!(raw, vec![json!([[1, 10], [3, 11]]), json!([[2, "ERROR"]]), json!([[4, [1, 2]]])]);
        let newest = ask(&s, json!([]), json!({"limit": 1, "order": "desc"})).await;
        assert_eq!(newest, vec![json!([[4, [1, 2]]])]);
    }

    #[tokio::test]
    async fn one_type_is_answered_as_before() {
        let text = store(&[("a", vec![Point::new(1, Value::text("ON")), Point::new(2, Value::text("OFF"))])]).await;
        assert_eq!(ask(&text, agg("count"), json!({})).await, vec![json!([[0, 2]])]);
        assert_eq!(ask(&text, agg("last"), json!({})).await, vec![json!([[0, "OFF"]])]);
        assert_eq!(ask(&text, agg("avg"), json!({})).await, vec![json!([])]);
        let bools = store(&[("a", vec![Point::new(1, Value::Bool(true)), Point::new(2, Value::Bool(false))])]).await;
        assert_eq!(ask(&bools, agg("avg"), json!({})).await, vec![json!([[0, 0.5]])]);
        // Whole numbers and decimals are one type.
        let numbers = store(&[("a", vec![Point::new(1, Value::Long(1)), Point::new(2, Value::Double(2.5))])]).await;
        assert_eq!(ask(&numbers, json!([]), json!({})).await, vec![json!([[1, 1], [2, 2.5]])]);
    }

    #[tokio::test]
    async fn arrays_take_part_in_no_aggregator() {
        let s = store(&[("a", vec![Point::new(1, Value::Array(Array::Double(vec![0.5]).into()))])]).await;
        assert_eq!(ask(&s, json!([]), json!({})).await, vec![json!([[1, [0.5]]])]);
        for name in ["avg", "count", "last"] {
            assert_eq!(ask(&s, agg(name), json!({})).await, vec![json!([])], "{name}");
            assert_eq!(ask(&s, agg(name), json!({"limit": 9})).await, vec![json!([])], "{name} with a limit");
        }
    }

    #[tokio::test]
    async fn booleans_do_not_join_an_average_of_numbers() {
        let points = vec![Point::new(1, Value::Long(10)), Point::new(2, Value::Bool(true))];
        let s = store(&[("a", points)]).await;
        assert_eq!(ask(&s, agg("avg"), json!({})).await, vec![json!([[0, 10.0]])]);
        assert_eq!(ask(&s, agg("count"), json!({})).await, vec![json!([[0, 1]]), json!([[0, 1]])]);
        // The same when the types are in two series of one group.
        let s =
            store(&[("a", vec![Point::new(1, Value::Long(10))]), ("b", vec![Point::new(2, Value::Bool(true))])]).await;
        let across = json!({"across_series": {"aggregators": ["sum"]}});
        assert_eq!(ask(&s, agg("avg"), across).await, vec![json!([[0, 10.0]])]);
        let tag = json!({"group_by": [{"name": "tag", "tags": ["host"]}]});
        assert_eq!(ask(&s, agg("avg"), tag).await, vec![json!([[0, 10.0]]), json!([[0, 1.0]])]);
    }

    #[tokio::test]
    async fn a_state_ends_at_the_next_value_of_any_type() {
        let points =
            vec![Point::new(0, Value::text("ERROR")), Point::new(400, Value::Long(5)), Point::new(900, Value::Long(6))];
        let s = store(&[("a", points)]).await;
        let aggs =
            json!([{"name": "duration_in_state", "state": "ERROR", "sampling": {"value": 1, "unit": "seconds"}}]);
        assert_eq!(ask(&s, aggs, json!({})).await, vec![json!([[0, 400.0]])]);
    }

    #[tokio::test]
    async fn save_as_keeps_the_numbers() {
        let mut points = mixed();
        points.push(Point::with_quality(5, Value::text("COMM FAIL"), Quality::Bad));
        let s = store(&[("a", points)]).await;
        let mut aggs = agg("count");
        aggs.as_array_mut().unwrap().push(json!({"name": "save_as", "metric_name": "n", "tags": {"k": "v"}}));
        assert_eq!(ask(&s, aggs, json!({})).await.len(), 2);
        let saved = s.scan("n", 0, 999, &kairox_storage::TagFilter::all()).await.unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].points, vec![Point::new(0, Value::Long(2))]);
    }
}
