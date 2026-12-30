//! Read a KairosDB 1.x keyspace, for import into KairoX.
//!
//! KairosDB 1.3 stores (see its `CassandraDatastore`, `RowSpec` and
//! `DataPointsRowKeySerializer`):
//!
//! - `string_index`: key `metric_names`, one clustering column per metric.
//! - `row_key_time_index (metric, table_name, row_time)`: the 3-week rows a
//!   metric has; `row_keys ((metric, table_name, row_time), data_type, tags)`:
//!   the series in each. KairosDB before 1.2 kept only `row_key_index`
//!   (key: metric name, columns: row keys), which is read when the newer
//!   index has nothing for a metric.
//! - `data_points (key, column1, value)`: one partition per series and row.
//!   The key is the metric name, 0x00, the row time (8 bytes), then for
//!   typed rows 0x00, a length byte and the data type, then the tags as
//!   `k=v:` pairs in key order (`:` and `=` escaped). `column1` is the
//!   4-byte offset from the row time in ms; in `kairos_legacy` rows it is
//!   shifted left one bit and the low bit is 1 for a floating-point value.
//! - Values: `kairos_long` is a zig-zag varint, `kairos_double` an 8-byte
//!   IEEE double; legacy longs are big-endian in as few bytes as needed and
//!   legacy floats are 4 (or 8) bytes.
//!
//! Other data types (strings, complex) are counted and skipped.

use async_trait::async_trait;
use futures::StreamExt;
use kairox_core::{Error, Point, Result, Tags, Timestamp, Value, WriteBatch};
use kairox_jobs::kairosdb::{KairosDbConnect, KairosDbSource, SourceSeries};
use kairox_storage_cassandra::{CassandraConfig, err, row_err, unavailable};
use scylla::client::session::Session;
use scylla::client::session_builder::SessionBuilder;
use std::time::Duration;

/// KairosDB's row width (`RowSpec.DEFAULT_ROW_WIDTH`), 3 weeks.
pub const KAIROSDB_ROW_WIDTH: i64 = 1_814_400_000;

/// The `data_points` partition key of a series row.
pub fn row_key(s: &SourceSeries) -> Vec<u8> {
    let mut k = Vec::with_capacity(s.metric.len() + 40);
    k.extend_from_slice(s.metric.as_bytes());
    k.push(0);
    k.extend_from_slice(&s.row_time.to_be_bytes());
    if s.data_type != LEGACY {
        k.push(0);
        k.push(s.data_type.len() as u8);
        k.extend_from_slice(s.data_type.as_bytes());
    }
    k.extend_from_slice(tag_string(&s.tags).as_bytes());
    k
}

const LEGACY: &str = "kairos_legacy";
const LONG: &str = "kairos_long";
const DOUBLE: &str = "kairos_double";

/// Whether KairoX can read values of this KairosDB data type.
fn supported(data_type: &str) -> bool {
    matches!(data_type, LONG | DOUBLE | LEGACY)
}

fn escape(s: &str, esc: char) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if c == ':' || c == '=' {
            o.push(esc);
        }
        o.push(c);
    }
    o
}

/// KairosDB's tag string: `k=v:` per tag in key order; `:` and `=` in a key
/// are escaped with `:`, in a value with `=`.
pub fn tag_string(tags: &Tags) -> String {
    tags.iter().map(|(k, v)| format!("{}={}:", escape(k, ':'), escape(v, '='))).collect()
}

/// Parse a tag string back (inverse of [`tag_string`]).
pub fn parse_tag_string(s: &str) -> Tags {
    let mut tags = Tags::new();
    let (mut key, mut cur, mut in_value) = (String::new(), String::new(), false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        let esc = if in_value { '=' } else { ':' };
        if c == esc && matches!(it.peek(), Some(':') | Some('=')) {
            cur.push(it.next().unwrap());
        } else if !in_value && c == '=' {
            key = std::mem::take(&mut cur);
            in_value = true;
        } else if in_value && c == ':' {
            tags.insert(std::mem::take(&mut key), std::mem::take(&mut cur));
            in_value = false;
        } else {
            cur.push(c);
        }
    }
    tags
}

/// Parse a `data_points` row key.
pub fn parse_key(k: &[u8]) -> Option<SourceSeries> {
    let nul = k.iter().position(|&b| b == 0)?;
    let metric = std::str::from_utf8(&k[..nul]).ok()?.to_string();
    let rest = &k[nul + 1..];
    let row_time = i64::from_be_bytes(rest.get(..8)?.try_into().ok()?);
    let mut rest = &rest[8..];
    let mut data_type = LEGACY.to_string();
    if rest.first() == Some(&0) {
        let n = *rest.get(1)? as usize;
        data_type = std::str::from_utf8(rest.get(2..2 + n)?).ok()?.to_string();
        rest = &rest[2 + n..];
    }
    let tags = parse_tag_string(std::str::from_utf8(rest).ok()?);
    Some(SourceSeries { metric, row_time, data_type, tags })
}

/// One stored cell to a point; `None` for values it cannot read.
pub fn decode(data_type: &str, row_time: i64, column: &[u8], value: &[u8]) -> Option<Point> {
    let col = u32::from_be_bytes(column.try_into().ok()?);
    match data_type {
        LONG => Some(Point::new(row_time + col as i64, Value::Long(unzigzag(unpack_varint(value)?)))),
        DOUBLE => Some(Point::new(row_time + col as i64, Value::Double(f64::from_be_bytes(value.try_into().ok()?)))),
        LEGACY => {
            let ts = row_time + (col >> 1) as i64;
            let v = if col & 1 == 0 {
                if value.len() > 8 {
                    return None;
                }
                let mut b = [0u8; 8];
                b[8 - value.len()..].copy_from_slice(value);
                Value::Long(i64::from_be_bytes(b))
            } else {
                match value.len() {
                    4 => Value::Double(f32::from_be_bytes(value.try_into().ok()?) as f64),
                    8 => Value::Double(f64::from_be_bytes(value.try_into().ok()?)),
                    _ => return None,
                }
            };
            Some(Point::new(ts, v))
        }
        _ => None,
    }
}

fn unpack_varint(b: &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for (i, &byte) in b.iter().enumerate() {
        if i >= 10 {
            return None;
        }
        v |= ((byte & 0x7f) as u64) << (7 * i);
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

/// Opens KairosDB keyspaces with KairoX's own Cassandra credentials and TLS.
pub struct KairosDb(pub CassandraConfig);

/// A connection to a KairosDB keyspace.
pub struct KairosDbKeyspace {
    session: Session,
    keyspace: String,
}

impl KairosDbKeyspace {
    /// Connect with `cfg`'s credentials and TLS to `contact_points` (or
    /// `cfg`'s own when empty) and read keyspace `keyspace`.
    pub async fn connect(cfg: &CassandraConfig, contact_points: &[String], keyspace: &str) -> Result<Self> {
        if keyspace.is_empty() || !keyspace.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(Error::Storage(format!("invalid keyspace name: {keyspace}")));
        }
        let nodes = if contact_points.is_empty() { &cfg.contact_points[..] } else { contact_points };
        let mut b = SessionBuilder::new().known_nodes(nodes).connection_timeout(Duration::from_secs(5));
        if let (Some(u), Some(p)) = (&cfg.username, &cfg.password) {
            b = b.user(u, p);
        }
        if let Some(t) = &cfg.tls {
            b = b.tls_context(Some(t.client_config()?));
        }
        let session = b.build().await.map_err(unavailable)?;
        Ok(KairosDbKeyspace { session, keyspace: keyspace.to_string() })
    }

    async fn rows<T>(&self, cql: String, values: impl scylla::serialize::row::SerializeRow) -> Result<Vec<T>>
    where
        T: for<'f, 'm> scylla::deserialize::row::DeserializeRow<'f, 'm>,
    {
        let mut out = Vec::new();
        let mut s = self.session.query_iter(cql, values).await.map_err(unavailable)?.rows_stream::<T>().map_err(err)?;
        while let Some(r) = s.next().await {
            out.push(r.map_err(row_err)?);
        }
        Ok(out)
    }
}

#[async_trait]
impl KairosDbConnect for KairosDb {
    async fn connect(&self, contact_points: &[String], keyspace: &str) -> Result<Box<dyn KairosDbSource>> {
        Ok(Box::new(KairosDbKeyspace::connect(&self.0, contact_points, keyspace).await?))
    }
}

#[async_trait]
impl KairosDbSource for KairosDbKeyspace {
    async fn metric_names(&self) -> Result<Vec<String>> {
        let cql = format!("SELECT column1 FROM {}.string_index WHERE key = ?", self.keyspace);
        let mut v: Vec<String> =
            self.rows::<(String,)>(cql, (b"metric_names".to_vec(),)).await?.into_iter().map(|r| r.0).collect();
        v.sort();
        Ok(v)
    }

    async fn series(&self, metric: &str, start: Timestamp, end: Timestamp) -> Result<Vec<SourceSeries>> {
        let ks = &self.keyspace;
        let in_range = |rt: i64| rt <= end && rt.saturating_add(KAIROSDB_ROW_WIDTH) > start;
        let times: Vec<(String, i64)> = self
            .rows::<(String, scylla::value::CqlTimestamp)>(
                format!("SELECT table_name, row_time FROM {ks}.row_key_time_index WHERE metric = ?"),
                (metric,),
            )
            .await?
            .into_iter()
            .map(|(t, rt)| (t, rt.0))
            .collect();
        let mut out = Vec::new();
        if times.is_empty() {
            // KairosDB before 1.2: row keys straight under the metric name.
            let cql = format!("SELECT column1 FROM {ks}.row_key_index WHERE key = ?");
            for (k,) in self.rows::<(Vec<u8>,)>(cql, (metric.as_bytes().to_vec(),)).await? {
                if let Some(r) = parse_key(&k).filter(|r| in_range(r.row_time)) {
                    out.push(r);
                }
            }
        }
        let cql = format!(
            "SELECT data_type, tags FROM {ks}.row_keys WHERE metric = ? AND table_name = 'data_points' AND row_time = ?"
        );
        for (_, rt) in times.into_iter().filter(|(t, rt)| t == "data_points" && in_range(*rt)) {
            let ts = scylla::value::CqlTimestamp(rt);
            for (data_type, tags) in
                self.rows::<(String, std::collections::BTreeMap<String, String>)>(cql.clone(), (metric, ts)).await?
            {
                out.push(SourceSeries {
                    metric: metric.to_string(),
                    row_time: rt,
                    data_type,
                    tags: tags.into_iter().collect(),
                });
            }
        }
        out.sort_by(|a, b| (a.row_time, &a.tags, &a.data_type).cmp(&(b.row_time, &b.tags, &b.data_type)));
        Ok(out)
    }

    fn supported(&self, data_type: &str) -> bool {
        supported(data_type)
    }

    async fn read(&self, row: &SourceSeries, start: Timestamp, end: Timestamp) -> Result<(WriteBatch, u64)> {
        let cql = format!("SELECT column1, value FROM {}.data_points WHERE key = ?", self.keyspace);
        let mut points = Vec::new();
        let mut bad = 0;
        let mut s = self
            .session
            .query_iter(cql, (row_key(row),))
            .await
            .map_err(unavailable)?
            .rows_stream::<(Vec<u8>, Vec<u8>)>()
            .map_err(err)?;
        while let Some(r) = s.next().await {
            let (c, v) = r.map_err(row_err)?;
            match decode(&row.data_type, row.row_time, &c, &v) {
                Some(p) if p.ts >= start && p.ts <= end => points.push(p),
                Some(_) => {}
                None => bad += 1,
            }
        }
        Ok((WriteBatch { name: row.metric.clone(), tags: row.tags.clone(), points }, bad))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(p: &[(&str, &str)]) -> Tags {
        p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn row_keys_round_trip_and_match_kairosdb() {
        // A key written by KairosDB 1.3 on the test server.
        let k = hex(
            "62656e636831302e656e657267792e6d657465722e72656163746976655f706f77657200000001a1cd0ddc00000d6b6169726f735f646f75626c656665656465723d6d61696e2d696e636f6d65723a6d657465723d454d2d30343a736974653d706c616e74313a",
        );
        let r = parse_key(&k).unwrap();
        assert_eq!(r.metric, "bench10.energy.meter.reactive_power");
        assert_eq!(r.row_time, 1_794_441_600_000);
        assert_eq!(r.data_type, "kairos_double");
        assert_eq!(r.tags, tags(&[("feeder", "main-incomer"), ("meter", "EM-04"), ("site", "plant1")]));
        assert_eq!(row_key(&r), k);
        // Escaped tags and a legacy key (no data type).
        let odd = SourceSeries {
            metric: "m".into(),
            row_time: -5,
            data_type: LEGACY.into(),
            tags: tags(&[("a:b", "c=d"), ("x=y", "1:2"), ("e", "")]),
        };
        assert_eq!(parse_key(&row_key(&odd)).unwrap(), odd);
    }

    #[test]
    fn values_decode_like_kairosdb() {
        // Cells read from the test server's KairosDB.
        let p = decode(DOUBLE, 1_794_441_600_000, &[0, 0, 0xea, 0x60], &hex("4046b0a3d70a3d71")).unwrap();
        assert_eq!((p.ts, p.value), (1_794_441_660_000, Value::Double(45.38)));
        assert_eq!(decode(LONG, 0, &[0, 0, 0, 7], &[0]).unwrap().value, Value::Long(0));
        // Zig-zag varint: 1 -> 2, -1 -> 1, 300 -> 600 = 0xd8 0x04, -3 -> 5.
        assert_eq!(decode(LONG, 0, &[0, 0, 0, 0], &[2]).unwrap().value, Value::Long(1));
        assert_eq!(decode(LONG, 0, &[0, 0, 0, 0], &[1]).unwrap().value, Value::Long(-1));
        assert_eq!(decode(LONG, 0, &[0, 0, 0, 0], &[0xd8, 0x04]).unwrap().value, Value::Long(300));
        assert_eq!(decode(LONG, 0, &[0, 0, 0, 0], &[5]).unwrap().value, Value::Long(-3));
        let max = [0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01];
        assert_eq!(decode(LONG, 0, &[0, 0, 0, 0], &max).unwrap().value, Value::Long(i64::MAX));
        assert!(decode(LONG, 0, &[0, 0, 0, 0], &[0x80]).is_none(), "truncated varint");
        // Offsets past 2^31 ms (a 3-week row) read as unsigned.
        let far = decode(DOUBLE, 0, &[0x80, 0, 0, 1], &1.5f64.to_be_bytes()).unwrap();
        assert_eq!(far.ts, 0x8000_0001);
        // Legacy: offset << 1, low bit set for floats.
        let l = decode(LEGACY, 1000, &[0, 0, 0, 20], &[0x01, 0x00]).unwrap();
        assert_eq!((l.ts, l.value), (1010, Value::Long(256)));
        let f = decode(LEGACY, 1000, &[0, 0, 0, 21], &2.5f32.to_be_bytes()).unwrap();
        assert_eq!((f.ts, f.value), (1010, Value::Double(2.5)));
        assert!(decode("kairos_string", 0, &[0, 0, 0, 0], b"x").is_none());
        assert!(supported(LONG) && supported(DOUBLE) && supported(LEGACY) && !supported("kairos_string"));
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}
