//! Data export.
//!
//! Formats:
//! - `jsonl`: one KairosDB write object per line (`{"name", "tags",
//!   "datapoints"}`), the format KairosDB's own export tool writes, so the
//!   file imports into KairoX or KairosDB. Values with a quality other than
//!   good carry it as a third element.
//! - `csv`: `metric,timestamp,value,quality,tags,server_timestamp`, tags as
//!   a JSON object, server timestamp empty when the value has none.
//! - `parquet`: columns `metric`, `tags` (JSON), `timestamp` (ms, UTC),
//!   `value` (double), `value_long` (exact value of long points, else null),
//!   `quality`; compressed inside with zstd.
//!
//! JSON lines and CSV are compressed with zstd (default), gzip or not at
//! all. Every export also writes `manifest.json` with the points per
//! metric and the SHA-256 of the data file.
//!
//! With `events`, the events and alarm steps of those streams go to a file
//! of their own ([`crate::events`]), always JSON lines.
//!
//! With a `passphrase`, all files are encrypted after compression
//! ([`crate::crypt`]) and get a `.kxenc` suffix (`data.jsonl.zst.kxenc`,
//! `manifest.json.kxenc`). An import with the same passphrase reads them.

use crate::crypt::{self, EncryptWriter, Key};
use crate::{Ctx, JobFile, Outcome, Progress, describe, now_ms};
use kairox_auth::MetricPattern;
use kairox_core::{Error, Point, Quality, Result, Tags, Value};
use kairox_storage::TagFilter;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

/// Time window read at once, per metric.
const WINDOW_MS: i64 = 24 * 3600 * 1000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Jsonl,
    Csv,
    Parquet,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Compression {
    #[default]
    Zstd,
    Gzip,
    None,
}

impl Compression {
    pub(crate) fn suffix(self) -> &'static str {
        match self {
            Compression::Zstd => ".zst",
            Compression::Gzip => ".gz",
            Compression::None => "",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExportSpec {
    /// Metric names, or patterns with `*` (`boiler.*`).
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Streams of events, or patterns with `*`. Needs the events add-on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    /// Only series whose tags match: each tag maps to accepted values.
    #[serde(default)]
    pub tags: BTreeMap<String, Vec<String>>,
    /// Milliseconds since the epoch, inclusive.
    pub start: i64,
    /// Inclusive; defaults to the time the job was submitted.
    pub end: Option<i64>,
    #[serde(default)]
    pub format: Format,
    /// For `jsonl` and `csv`; Parquet compresses inside the file.
    #[serde(default)]
    pub compression: Compression,
    /// Encrypt the files with this passphrase (at least 12 characters).
    /// Kept in memory only, never stored or returned.
    #[serde(default, skip_serializing)]
    pub passphrase: String,
    /// The files are encrypted; set when a passphrase is given.
    #[serde(default)]
    pub encrypted: bool,
}

impl ExportSpec {
    pub fn validate(&mut self) -> std::result::Result<(), String> {
        self.metrics.retain(|m| !m.trim().is_empty());
        self.events = self.events.iter().map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect();
        if self.metrics.is_empty() && self.events.is_empty() {
            return Err("name at least one metric or pattern, or a stream of events".into());
        }
        let end = *self.end.get_or_insert_with(now_ms);
        if self.start < 0 || self.start > end {
            return Err("start must be at or before end".into());
        }
        if self.format == Format::Parquet {
            self.compression = Compression::None;
        }
        if !self.passphrase.is_empty() {
            crate::backup::check_passphrase(&self.passphrase)?;
            self.encrypted = true;
        } else if self.encrypted {
            return Err("give the passphrase to encrypt the export with".into());
        }
        Ok(())
    }

    fn file_name(&self) -> String {
        let ext = match self.format {
            Format::Jsonl => "jsonl",
            Format::Csv => "csv",
            Format::Parquet => "parquet",
        };
        let z = self.compression.suffix();
        let enc = if self.encrypted { crypt::SUFFIX } else { "" };
        format!("data.{ext}{z}{enc}")
    }
}

/// Metric names matching the spec, sorted, and the plain names that do not exist.
async fn resolve(ctx: &Ctx, spec: &ExportSpec) -> Result<(Vec<String>, Vec<String>)> {
    let all = ctx.store().metric_names().await?;
    let mut names = std::collections::BTreeSet::new();
    let mut missing = Vec::new();
    for m in &spec.metrics {
        let m = m.trim();
        if m.contains('*') {
            let p = MetricPattern::new(m);
            names.extend(all.iter().filter(|n| p.matches(n)).cloned());
        } else if all.binary_search_by(|n| n.as_str().cmp(m)).is_ok() {
            names.insert(m.to_string());
        } else {
            missing.push(m.to_string());
        }
    }
    Ok((names.into_iter().collect(), missing))
}

pub(crate) async fn run(ctx: &Ctx, spec: &ExportSpec, passphrase: Option<&str>) -> Result<Outcome> {
    let key = match (spec.encrypted, passphrase) {
        (false, _) => None,
        (true, Some(p)) => Some(Key::new(p).await?),
        (true, None) => return Err(Error::Storage("the passphrase is gone; start the export again".into())),
    };
    let end = spec.end.unwrap_or_else(now_ms);
    let (names, mut missing) = resolve(ctx, spec).await?;
    let mut streams = vec![];
    if !spec.events.is_empty() {
        let from = ctx.jobs.events.get().ok_or_else(crate::events::not_available)?;
        let (found, not) = crate::events::resolve(from.as_ref(), &spec.events).await?;
        streams = found;
        missing.extend(not);
    }
    let filter = TagFilter { tags: spec.tags.clone() };
    let windows = ((end - spec.start) / WINDOW_MS + 1) as u64;
    let total = names.len() as u64 * windows + streams.len() as u64 * crate::events::windows(spec, end);
    let mut files: Vec<JobFile> = vec![];
    let path = ctx.dir().join(spec.file_name());
    // Only events: no empty file of points beside them.
    let mut sink = match spec.metrics.is_empty() {
        true => None,
        false => Some(Sink::create(&path, spec.format, spec.compression, key.as_ref())?),
    };
    let mut progress = Progress { done: 0, total, points: 0 };
    let mut per_metric = Vec::new();
    for name in &names {
        let (mut series, mut points) = (0u64, 0u64);
        let mut w = spec.start;
        while w <= end {
            ctx.check()?;
            let w_end = (w.saturating_add(WINDOW_MS - 1)).min(end);
            for s in ctx.store().scan(name, w, w_end, &filter).await? {
                if let Some(sink) = &mut sink {
                    sink.series(name, &s.tags, &s.points)?;
                }
                series += 1;
                points += s.points.len() as u64;
                progress.points += s.points.len() as u64;
            }
            progress.done += 1;
            ctx.progress(progress.clone()).await;
            ctx.pace(progress.points).await;
            w = w_end + 1;
        }
        per_metric.push(json!({"name": name, "series_windows": series, "points": points}));
    }
    if let Some(sink) = sink {
        sink.finish()?;
        files.push(describe(&path)?);
    }
    let (mut events, mut per_stream) = (0, vec![]);
    if !spec.events.is_empty() {
        let (file, n, list) = crate::events::write_file(ctx, spec, end, &streams, key.as_ref(), &mut progress).await?;
        files.push(file);
        (events, per_stream) = (n, list);
    }
    let manifest = json!({
        "kairox": env!("CARGO_PKG_VERSION"),
        "created": now_ms(),
        "format": spec.format,
        "compression": spec.compression,
        "start": spec.start,
        "end": end,
        "tags": spec.tags,
        "metrics": per_metric,
        "missing": missing,
        "points": progress.points,
        "streams": per_stream,
        "events": events,
        "encrypted": spec.encrypted,
        "files": &files,
    });
    let mname = if spec.encrypted { format!("manifest.json{}", crypt::SUFFIX) } else { "manifest.json".into() };
    let mpath = ctx.dir().join(mname);
    let mut m = Raw::create(&mpath, key.as_ref())?;
    m.write_all(&serde_json::to_vec_pretty(&manifest).expect("json"))?;
    m.finish()?;
    files.push(describe(&mpath)?);
    Ok(Outcome {
        files,
        summary: json!({
            "metrics": names.len(),
            "points": progress.points,
            "streams": streams.len(),
            "events": events,
            "missing": missing,
            "encrypted": spec.encrypted,
        }),
    })
}

/// The file on disk, encrypted or not.
pub(crate) enum Raw {
    Plain(BufWriter<File>),
    Encrypted(Box<EncryptWriter<BufWriter<File>>>),
}

impl Raw {
    /// Each file gets its own nonce prefix under the same key.
    pub(crate) fn create(path: &Path, key: Option<&Key>) -> Result<Raw> {
        let f = BufWriter::with_capacity(1 << 20, File::create(path)?);
        Ok(match key {
            None => Raw::Plain(f),
            Some(k) => Raw::Encrypted(Box::new(EncryptWriter::new(f, k.sibling())?)),
        })
    }

    pub(crate) fn finish(self) -> Result<()> {
        let mut f = match self {
            Raw::Plain(f) => f,
            Raw::Encrypted(e) => (*e).finish()?,
        };
        f.flush()?;
        f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        Ok(())
    }
}

impl Write for Raw {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Raw::Plain(f) => f.write(b),
            Raw::Encrypted(e) => e.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Raw::Plain(f) => f.flush(),
            Raw::Encrypted(e) => e.flush(),
        }
    }
}

/// A compressed (or plain) output file.
pub(crate) enum Out {
    Plain(Raw),
    Gzip(flate2::write::GzEncoder<Raw>),
    Zstd(zstd::Encoder<'static, Raw>),
}

impl Out {
    pub(crate) fn create(path: &Path, c: Compression, key: Option<&Key>) -> Result<Out> {
        let f = Raw::create(path, key)?;
        Ok(match c {
            Compression::None => Out::Plain(f),
            Compression::Gzip => Out::Gzip(flate2::write::GzEncoder::new(f, flate2::Compression::default())),
            Compression::Zstd => Out::Zstd(zstd::Encoder::new(f, 3)?),
        })
    }

    pub(crate) fn finish(self) -> Result<()> {
        match self {
            Out::Plain(f) => f,
            Out::Gzip(g) => g.finish()?,
            Out::Zstd(z) => z.finish()?,
        }
        .finish()
    }
}

impl Write for Out {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Out::Plain(f) => f.write(b),
            Out::Gzip(g) => g.write(b),
            Out::Zstd(z) => z.write(b),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Out::Plain(f) => f.flush(),
            Out::Gzip(g) => g.flush(),
            Out::Zstd(z) => z.flush(),
        }
    }
}

fn value_json(v: Value) -> serde_json::Value {
    match v {
        Value::Long(i) => json!(i),
        Value::Double(d) => json!(d),
        Value::Bool(b) => json!(b),
        Value::Text(t) => json!(&*t),
        Value::Array(a) => json!(&*a),
    }
}

/// CSV field, quoted when needed.
fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

pub(crate) fn value_text(v: Value) -> String {
    match v {
        Value::Long(i) => i.to_string(),
        // Debug keeps a `.0` on whole doubles, so the type survives a round trip.
        Value::Double(d) => format!("{d:?}"),
        Value::Bool(b) => b.to_string(),
        Value::Text(t) => t.to_string(),
        // As in JSON, "[1,2.5]": the import reads it back.
        Value::Array(a) => serde_json::to_string(&*a).expect("json"),
    }
}

enum Sink {
    Jsonl(Out),
    Csv(Out),
    Parquet(Box<parquet_out::ParquetOut>),
}

impl Sink {
    fn create(path: &Path, f: Format, c: Compression, key: Option<&Key>) -> Result<Sink> {
        Ok(match f {
            Format::Jsonl => Sink::Jsonl(Out::create(path, c, key)?),
            Format::Csv => {
                let mut o = Out::create(path, c, key)?;
                o.write_all(b"metric,timestamp,value,quality,tags,server_timestamp\n")?;
                Sink::Csv(o)
            }
            Format::Parquet => Sink::Parquet(Box::new(parquet_out::ParquetOut::create(path, key)?)),
        })
    }

    fn series(&mut self, metric: &str, tags: &Tags, points: &[Point]) -> Result<()> {
        match self {
            Sink::Jsonl(o) => {
                let dps: Vec<serde_json::Value> = points
                    .iter()
                    .map(|p| match (p.quality, p.server_ts) {
                        (Quality::Good, None) => json!([p.ts, value_json(p.value.clone())]),
                        (q, None) => json!([p.ts, value_json(p.value.clone()), q.as_str()]),
                        (q, Some(st)) => json!([p.ts, value_json(p.value.clone()), q.as_str(), st]),
                    })
                    .collect();
                serde_json::to_writer(&mut *o, &json!({"name": metric, "tags": tags, "datapoints": dps}))
                    .map_err(std::io::Error::other)?;
                o.write_all(b"\n")?;
            }
            Sink::Csv(o) => {
                let m = csv_field(metric);
                let t = csv_field(&serde_json::to_string(tags).expect("json"));
                for p in points {
                    let v = csv_field(&value_text(p.value.clone()));
                    let st = p.server_ts.map(|s| s.to_string()).unwrap_or_default();
                    writeln!(o, "{m},{},{v},{},{t},{st}", p.ts, p.quality.as_str())?;
                }
            }
            Sink::Parquet(w) => w.series(metric, tags, points)?,
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        match self {
            Sink::Jsonl(o) | Sink::Csv(o) => o.finish(),
            Sink::Parquet(w) => w.finish(),
        }
    }
}

pub(crate) mod parquet_out {
    use super::Raw;
    use crate::crypt::Key;
    use kairox_core::{Error, Point, Result, Tags, Value};
    use parquet::basic::{Compression, ZstdLevel};
    use parquet::data_type::{BoolType, ByteArray, ByteArrayType, DoubleType, Int64Type};
    use parquet::file::properties::WriterProperties;
    use parquet::file::writer::SerializedFileWriter;
    use parquet::schema::parser::parse_message_type;
    use std::path::Path;
    use std::sync::Arc;

    pub const SCHEMA: &str = "message kairox {
        REQUIRED BYTE_ARRAY metric (UTF8);
        REQUIRED BYTE_ARRAY tags (UTF8);
        REQUIRED INT64 timestamp (TIMESTAMP(MILLIS,true));
        REQUIRED DOUBLE value;
        OPTIONAL INT64 value_long;
        REQUIRED BYTE_ARRAY quality (UTF8);
        OPTIONAL BOOLEAN value_bool;
        OPTIONAL BYTE_ARRAY value_text (UTF8);
        OPTIONAL INT64 server_timestamp (TIMESTAMP(MILLIS,true));
        OPTIONAL BYTE_ARRAY value_array (JSON);
    }";

    const ROW_GROUP: usize = 128 * 1024;

    fn pq(e: parquet::errors::ParquetError) -> Error {
        Error::Storage(format!("parquet: {e}"))
    }

    #[derive(Default)]
    struct Cols {
        metric: Vec<ByteArray>,
        tags: Vec<ByteArray>,
        ts: Vec<i64>,
        value: Vec<f64>,
        long: Vec<i64>,
        long_def: Vec<i16>,
        quality: Vec<ByteArray>,
        bool: Vec<bool>,
        bool_def: Vec<i16>,
        text: Vec<ByteArray>,
        text_def: Vec<i16>,
        server: Vec<i64>,
        server_def: Vec<i16>,
        /// JSON text, "[1,2.5]".
        array: Vec<ByteArray>,
        array_def: Vec<i16>,
    }

    pub struct ParquetOut {
        w: SerializedFileWriter<Raw>,
        c: Cols,
    }

    impl ParquetOut {
        pub fn create(path: &Path, key: Option<&Key>) -> Result<ParquetOut> {
            let schema = Arc::new(parse_message_type(SCHEMA).map_err(pq)?);
            let props = Arc::new(
                WriterProperties::builder()
                    .set_compression(Compression::ZSTD(ZstdLevel::try_new(3).map_err(pq)?))
                    .build(),
            );
            let f = Raw::create(path, key)?;
            Ok(ParquetOut { w: SerializedFileWriter::new(f, schema, props).map_err(pq)?, c: Cols::default() })
        }

        pub fn series(&mut self, metric: &str, tags: &Tags, points: &[Point]) -> Result<()> {
            let t = ByteArray::from(serde_json::to_string(tags).expect("json").as_str());
            let m = ByteArray::from(metric);
            for p in points {
                self.c.metric.push(m.clone());
                self.c.tags.push(t.clone());
                self.c.ts.push(p.ts);
                self.c.value.push(p.value.as_f64());
                self.c.array_def.push(i16::from(matches!(p.value, Value::Array(_))));
                let (l, b, t) = match &p.value {
                    Value::Long(i) => {
                        self.c.long.push(*i);
                        (1, 0, 0)
                    }
                    Value::Double(_) => (0, 0, 0),
                    Value::Bool(v) => {
                        self.c.bool.push(*v);
                        (0, 1, 0)
                    }
                    Value::Text(s) => {
                        self.c.text.push(ByteArray::from(&**s));
                        (0, 0, 1)
                    }
                    Value::Array(a) => {
                        self.c.array.push(ByteArray::from(serde_json::to_string(&**a).expect("json").as_str()));
                        (0, 0, 0)
                    }
                };
                self.c.long_def.push(l);
                self.c.bool_def.push(b);
                self.c.text_def.push(t);
                if let Some(st) = p.server_ts {
                    self.c.server.push(st);
                }
                self.c.server_def.push(i16::from(p.server_ts.is_some()));
                self.c.quality.push(ByteArray::from(p.quality.as_str()));
                if self.c.ts.len() >= ROW_GROUP {
                    self.flush()?;
                }
            }
            Ok(())
        }

        fn flush(&mut self) -> Result<()> {
            if self.c.ts.is_empty() {
                return Ok(());
            }
            let c = std::mem::take(&mut self.c);
            let mut rg = self.w.next_row_group().map_err(pq)?;
            let mut i = 0;
            while let Some(mut col) = rg.next_column().map_err(pq)? {
                match i {
                    0 => col.typed::<ByteArrayType>().write_batch(&c.metric, None, None),
                    1 => col.typed::<ByteArrayType>().write_batch(&c.tags, None, None),
                    2 => col.typed::<Int64Type>().write_batch(&c.ts, None, None),
                    3 => col.typed::<DoubleType>().write_batch(&c.value, None, None),
                    4 => col.typed::<Int64Type>().write_batch(&c.long, Some(&c.long_def), None),
                    5 => col.typed::<ByteArrayType>().write_batch(&c.quality, None, None),
                    6 => col.typed::<BoolType>().write_batch(&c.bool, Some(&c.bool_def), None),
                    7 => col.typed::<ByteArrayType>().write_batch(&c.text, Some(&c.text_def), None),
                    8 => col.typed::<Int64Type>().write_batch(&c.server, Some(&c.server_def), None),
                    _ => col.typed::<ByteArrayType>().write_batch(&c.array, Some(&c.array_def), None),
                }
                .map_err(pq)?;
                col.close().map_err(pq)?;
                i += 1;
            }
            rg.close().map_err(pq)?;
            Ok(())
        }

        pub fn finish(mut self) -> Result<()> {
            self.flush()?;
            self.w.into_inner().map_err(pq)?.finish()
        }
    }
}
