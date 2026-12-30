//! Kinds of values, and the kind a person declared for a metric.
//!
//! Nothing here refuses or rewrites a value. A series that holds several
//! kinds is answered as one result per kind, so a number line stays a number
//! line and `count` counts what `avg` averages. A declared type converts, on
//! reading, the values that lose nothing by it.

use kairox_core::{Result, Value};
use kairox_storage::{Storage, TagFilter};
use serde::{Deserialize, Serialize};
use serde_json::{Value as J, json};
use std::collections::BTreeMap;

pub const SERVICE: &str = "_types";
pub const KEY: &str = "type";
/// Most values that do not fit listed for a metric.
const MAX_MISFITS: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[serde(alias = "long", alias = "double")]
    Number,
    #[serde(alias = "bool")]
    Boolean,
    #[serde(alias = "string")]
    Text,
    #[serde(alias = "list")]
    Array,
}

impl Kind {
    pub fn of(v: &Value) -> Kind {
        match v {
            Value::Long(_) | Value::Double(_) => Kind::Number,
            Value::Bool(_) => Kind::Boolean,
            Value::Text(_) => Kind::Text,
            Value::List(_) => Kind::Array,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Number => "number",
            Kind::Boolean => "boolean",
            Kind::Text => "text",
            Kind::Array => "array",
        }
    }
}

/// The type of one metric, or of every metric under a prefix (`plant1.*`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub metric: String,
    #[serde(rename = "type")]
    pub kind: Kind,
}

pub async fn rules<S: Storage + ?Sized>(store: &S) -> Result<Vec<Rule>> {
    let mut out = Vec::new();
    for k in store.meta_keys(SERVICE, KEY).await? {
        if let Some(r) = store.meta_get(SERVICE, KEY, &k).await?.and_then(|t| serde_json::from_str(&t).ok()) {
            out.push(r);
        }
    }
    Ok(out)
}

pub async fn declare<S: Storage + ?Sized>(store: &S, rule: &Rule) -> Result<()> {
    store.meta_put(SERVICE, KEY, &rule.metric, &serde_json::to_string(rule).expect("plain data")).await
}

/// The type declared for `metric`: its own, else that of the longest prefix.
pub async fn declared<S: Storage + ?Sized>(store: &S, metric: &str) -> Result<Option<Kind>> {
    let best = |r: &Rule| match r.metric.strip_suffix('*') {
        None => (r.metric == metric).then_some(usize::MAX),
        Some(p) => metric.starts_with(p).then_some(p.len()),
    };
    Ok(rules(store).await?.iter().filter_map(|r| best(r).map(|n| (n, r.kind))).max_by_key(|x| x.0).map(|x| x.1))
}

/// `v` as the declared kind if it loses nothing by it, else `v` as it is.
pub fn fit(want: Option<Kind>, v: Value) -> Value {
    let word = |t: &str, words: [&str; 3]| words.iter().any(|w| t.trim().eq_ignore_ascii_case(w));
    match (want, &v) {
        (Some(Kind::Number), Value::Bool(b)) => Value::Long(i64::from(*b)),
        (Some(Kind::Number), Value::Text(t)) => kairox_ingest::parse_number(t.trim()).unwrap_or(v),
        (Some(Kind::Boolean), Value::Long(0)) => Value::Bool(false),
        (Some(Kind::Boolean), Value::Long(1)) => Value::Bool(true),
        (Some(Kind::Boolean), Value::Double(x)) if *x == 0.0 || *x == 1.0 => Value::Bool(*x == 1.0),
        (Some(Kind::Boolean), Value::Text(t)) if word(t, ["true", "on", "1"]) => Value::Bool(true),
        (Some(Kind::Boolean), Value::Text(t)) if word(t, ["false", "off", "0"]) => Value::Bool(false),
        (Some(Kind::Text), Value::Long(_) | Value::Double(_) | Value::Bool(_)) => {
            Value::text(&serde_json::to_string(&v).expect("plain data"))
        }
        _ => v,
    }
}

/// How many values of each kind an answer holds, and an example of each.
#[derive(Default)]
pub struct Tally(BTreeMap<Kind, (u64, String)>);

impl Tally {
    pub fn add(&mut self, v: &Value) -> Kind {
        let k = Kind::of(v);
        let e = self.0.entry(k).or_insert_with(|| (0, json!(v).to_string().chars().take(40).collect()));
        e.0 += 1;
        k
    }

    pub fn mixed(&self) -> bool {
        self.0.len() > 1
    }

    /// What to tell the reader, if anything.
    pub fn warning(&self, metric: &str, want: Option<Kind>) -> Option<String> {
        let say = |f: &dyn Fn(&Kind) -> bool| -> String {
            let l: Vec<String> = self
                .0
                .iter()
                .filter(|(k, _)| f(k))
                .map(|(k, (n, e))| format!("{n} {} (such as {e})", k.name()))
                .collect();
            l.join(", ")
        };
        match want {
            Some(w) if self.0.keys().any(|k| *k != w) => Some(format!(
                "{metric} is declared {}; these values do not fit and are answered apart: {}",
                w.name(),
                say(&|k| *k != w)
            )),
            None if self.mixed() => {
                Some(format!("{metric} mixes types, answered as one result per type: {}", say(&|_| true)))
            }
            _ => None,
        }
    }
}

/// The kinds stored for a metric over all time, and the values that do not
/// fit: not the declared kind or, when none is declared, not the most common.
pub async fn seen<S: Storage + ?Sized>(store: &S, metric: &str) -> Result<J> {
    let want = declared(store, metric).await?;
    let data = store.scan(metric, i64::MIN / 4, i64::MAX / 4, &TagFilter::default()).await?;
    let mut kinds: BTreeMap<Kind, u64> = BTreeMap::new();
    for p in data.iter().flat_map(|s| &s.points) {
        *kinds.entry(Kind::of(&fit(want, p.value.clone()))).or_default() += 1;
    }
    let main = want.or_else(|| kinds.iter().max_by_key(|x| x.1).map(|x| *x.0));
    let mut misfits = Vec::new();
    for s in &data {
        for p in &s.points {
            if misfits.len() < MAX_MISFITS && Some(Kind::of(&fit(want, p.value.clone()))) != main {
                misfits.push(json!({"tags": s.tags, "timestamp": p.ts, "value": p.value}));
            }
        }
    }
    let kinds: BTreeMap<&str, u64> = kinds.into_iter().map(|(k, n)| (k.name(), n)).collect();
    Ok(json!({"metric": metric, "declared": want.map(Kind::name), "kinds": kinds, "misfits": misfits}))
}
