//! Data import.
//!
//! Reads what [`crate::export`] writes (JSON lines, CSV, Parquet), KairosDB
//! export files (JSON lines) and KairosDB write bodies (a JSON array or
//! object), plain or compressed with gzip or zstd; the format and the
//! compression are detected when not given. Every record goes through the
//! same parser and checks as `POST /api/v1/datapoints`, and through the
//! normal write path, so a point with the same series and timestamp
//! overwrites the stored one.
//!
//! Invalid records are skipped and reported (the first 20 with their line
//! or row number). A dry run reads and checks everything and writes nothing.
//!
//! Events and alarm steps ([`crate::events`]) are recognised by their
//! `stream` and `time`, and go to the events add-on.
//!
//! The file is uploaded with the request, or (`source`) read from the job
//! storage location ([`crate::storage`]). Files encrypted by an export
//! ([`crate::crypt`]) are recognised and decrypted with `passphrase`; a
//! missing or wrong passphrase is refused when the job is submitted.

use crate::crypt::{self, Key};
use crate::storage::ObjectStorage;
use crate::{Ctx, Outcome, Progress, SubmitError};
use kairox_core::{Error, Result, WriteBatch};
use serde::{Deserialize, Serialize};
use serde_json::{Value as J, json};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Name of the uploaded file inside the job directory.
pub const UPLOAD: &str = "upload";

/// Points written per store call.
const CHUNK_POINTS: usize = 20_000;
const MAX_ERRORS: usize = 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportFormat {
    #[default]
    Auto,
    Jsonl,
    Json,
    Csv,
    Parquet,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportSpec {
    #[serde(default)]
    pub format: ImportFormat,
    /// Check the file and count what would be written, without writing.
    #[serde(default)]
    pub dry_run: bool,
    /// The uploaded file's name, for display.
    #[serde(default)]
    pub file_name: Option<String>,
    /// Import this file from the job storage location instead of an
    /// upload: a name relative to the location, e.g.
    /// `5f2c.../data.jsonl.zst` (another job's export).
    #[serde(default)]
    pub source: Option<String>,
    /// Decrypts an encrypted file. Kept in memory only, never stored or returned.
    #[serde(default, skip_serializing)]
    pub passphrase: String,
    /// The file is encrypted (or a passphrase was given for a `source` file).
    #[serde(default)]
    pub encrypted: bool,
}

/// Check an import before it is queued: the file is there and, when it is
/// encrypted, the passphrase opens it. Returns the passphrase to keep for the run.
pub(crate) async fn check(
    spec: &mut ImportSpec,
    dir: &std::path::Path,
    remote: Option<&ObjectStorage>,
) -> std::result::Result<Option<String>, SubmitError> {
    let pass = std::mem::take(&mut spec.passphrase);
    if let Some(src) = spec.source.as_deref().map(str::trim) {
        if remote.is_none() {
            return Err(SubmitError::Invalid(
                "no job storage is configured, so there is nothing to import from; upload the file instead".into(),
            ));
        }
        if src.is_empty() {
            return Err(SubmitError::Invalid("source: name the file to import".into()));
        }
        if spec.file_name.is_none() {
            spec.file_name = Some(src.rsplit('/').next().unwrap_or(src).to_string());
        }
        // Checked when the file has been fetched.
        spec.encrypted = !pass.is_empty();
        return Ok(spec.encrypted.then_some(pass));
    }
    let path = dir.join(UPLOAD);
    let Ok(mut f) = File::open(&path) else {
        return Err(SubmitError::Invalid("no uploaded file for this import".into()));
    };
    let Some(header) = crypt::read_header(&mut f).map_err(kairox_core::Error::from)? else {
        spec.encrypted = false;
        return Ok(None);
    };
    if pass.is_empty() {
        return Err(SubmitError::Invalid("this file is encrypted; give the passphrase it was exported with".into()));
    }
    Key::open(&header, &pass).await.map_err(SubmitError::Invalid)?;
    spec.encrypted = true;
    Ok(Some(pass))
}

/// Fetch the file from storage when needed, and decrypt it in place.
async fn prepare(ctx: &Ctx, spec: &ImportSpec, passphrase: Option<&str>) -> Result<()> {
    let path = ctx.dir().join(UPLOAD);
    if let Some(src) = &spec.source {
        let remote = ctx.jobs.remote.as_ref().ok_or_else(|| Error::Storage("no job storage is configured".into()))?;
        remote.download(src, &path).await?;
    }
    let encrypted = crypt::read_header(&mut File::open(&path)?)?.is_some();
    if !encrypted {
        return Ok(());
    }
    let Some(pass) = passphrase.filter(|p| !p.is_empty()) else {
        let _ = std::fs::remove_file(&path);
        return Err(Error::Storage(if spec.encrypted {
            "the passphrase is gone; start the import again".into()
        } else {
            "this file is encrypted; give the passphrase it was exported with".into()
        }));
    };
    let plain = ctx.dir().join("upload.plain");
    let r = crypt::decrypt_file(&path, &plain, pass).await;
    let _ = std::fs::remove_file(&path);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&plain);
        return Err(e);
    }
    std::fs::rename(&plain, &path)?;
    Ok(())
}

/// Collects parsed batches and writes them in chunks.
struct Acc<'a> {
    ctx: &'a Ctx,
    dry_run: bool,
    pending: Vec<WriteBatch>,
    pending_points: usize,
    points: u64,
    metrics: BTreeSet<String>,
    rejected: u64,
    errors: Vec<String>,
    /// Events to save, where each came from, and their size.
    rows: Vec<J>,
    places: Vec<String>,
    rows_bytes: usize,
    events: u64,
}

impl Acc<'_> {
    /// Parse one KairosDB metric object (or array) and queue its points.
    async fn add(&mut self, where_: &str, obj: &J) -> Result<()> {
        if let J::Array(l) = obj
            && l.iter().any(crate::events::is_event)
        {
            for (i, v) in l.iter().enumerate() {
                Box::pin(self.add(&format!("{where_}[{i}]"), v)).await?;
            }
            return Ok(());
        }
        if crate::events::is_event(obj) {
            return self.add_event(where_, obj).await;
        }
        let locks = self.ctx.jobs.type_locks.get();
        if let Some(l) = locks {
            l.learn(kairox_ingest::json::names(obj)).await;
        }
        match kairox_ingest::json::parse_with(obj, &|m| locks.and_then(|l| l.of(m))) {
            Ok(mut batches) => {
                let refused = self.ctx.sift(&mut batches).await;
                self.rejected += refused.points as u64;
                for e in refused.errors {
                    if self.errors.len() < MAX_ERRORS {
                        self.errors.push(format!("{where_}: {e}"));
                    }
                }
                for b in batches {
                    self.pending_points += b.points.len();
                    if self.metrics.len() < 100_000 {
                        self.metrics.insert(b.name.clone());
                    }
                    self.pending.push(b);
                }
                if self.pending_points >= CHUNK_POINTS {
                    self.flush().await?;
                }
            }
            Err(errs) => {
                self.rejected += 1;
                for e in errs {
                    if self.errors.len() < MAX_ERRORS {
                        self.errors.push(format!("{where_}: {e}"));
                    }
                }
            }
        }
        Ok(())
    }

    async fn add_event(&mut self, where_: &str, v: &J) -> Result<()> {
        let bytes = v.to_string().len();
        if self.rows.len() >= crate::events::CHUNK_ROWS || self.rows_bytes + bytes > crate::events::CHUNK_BYTES {
            self.flush_events().await?;
        }
        self.rows.push(v.clone());
        self.places.push(where_.to_string());
        self.rows_bytes += bytes;
        Ok(())
    }

    async fn flush_events(&mut self) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let to = self.ctx.jobs.events.get().ok_or_else(crate::events::not_available)?;
        let (rows, places) = (std::mem::take(&mut self.rows), std::mem::take(&mut self.places));
        self.rows_bytes = 0;
        let mut tries = 0;
        // Safe to repeat: an event is stored once.
        let refused = loop {
            self.ctx.check()?;
            match to.import(&rows, self.dry_run).await {
                Err(e) if e.is_transient() && tries < 10 => {
                    tries += 1;
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
                r => break r?,
            }
        };
        self.events += (rows.len() - refused.len()) as u64;
        for (i, why) in refused {
            let place = places.get(i).map(String::as_str).unwrap_or("?");
            self.reject(format!("{place}: {why}"));
        }
        self.ctx.pace(self.points + self.events).await;
        Ok(())
    }

    fn reject(&mut self, msg: String) {
        self.rejected += 1;
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(msg);
        }
    }

    async fn flush(&mut self) -> Result<()> {
        self.ctx.check()?;
        let batches = std::mem::take(&mut self.pending);
        let n = std::mem::take(&mut self.pending_points) as u64;
        if !self.dry_run && !batches.is_empty() {
            self.ctx.store().write(batches).await?;
        }
        self.points += n;
        self.ctx.pace(self.points).await;
        Ok(())
    }
}

/// Counts bytes read from the raw (possibly compressed) file.
struct Counting<R> {
    inner: R,
    n: Arc<AtomicU64>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n.fetch_add(k as u64, Ordering::Relaxed);
        Ok(k)
    }
}

pub(crate) async fn run(ctx: &Ctx, spec: &ImportSpec, passphrase: Option<&str>) -> Result<Outcome> {
    prepare(ctx, spec, passphrase).await?;
    let path = ctx.dir().join(UPLOAD);
    let size = std::fs::metadata(&path)?.len();
    let mut magic = [0u8; 4];
    let got = File::open(&path)?.read(&mut magic)?;
    let magic = &magic[..got];
    let mut acc = Acc {
        ctx,
        dry_run: spec.dry_run,
        pending: Vec::new(),
        pending_points: 0,
        points: 0,
        metrics: BTreeSet::new(),
        rejected: 0,
        errors: Vec::new(),
        rows: Vec::new(),
        places: Vec::new(),
        rows_bytes: 0,
        events: 0,
    };
    let format =
        if spec.format == ImportFormat::Auto && magic == b"PAR1" { ImportFormat::Parquet } else { spec.format };
    if format == ImportFormat::Parquet {
        read_parquet(&mut acc, &path).await?;
    } else {
        let read = Arc::new(AtomicU64::new(0));
        let raw = Counting { inner: File::open(&path)?, n: read.clone() };
        let r: Box<dyn Read + Send> = match magic {
            [0x1f, 0x8b, ..] => Box::new(flate2::read::MultiGzDecoder::new(BufReader::new(raw))),
            [0x28, 0xb5, 0x2f, 0xfd] => Box::new(zstd::Decoder::new(raw)?),
            _ => Box::new(raw),
        };
        let mut r = BufReader::with_capacity(1 << 20, r);
        let format = match format {
            ImportFormat::Auto => sniff(&mut r)?,
            f => f,
        };
        let progress = |points| Progress { done: read.load(Ordering::Relaxed).min(size), total: size, points };
        match format {
            ImportFormat::Json => {
                let mut text = String::new();
                r.read_to_string(&mut text)?;
                match serde_json::from_str::<J>(&text) {
                    Ok(v) => acc.add("body", &v).await?,
                    Err(e) => acc.reject(format!("invalid JSON: {e}")),
                }
            }
            ImportFormat::Csv => read_csv(&mut acc, r, &progress).await?,
            _ => {
                let mut line = String::new();
                let mut n = 0u64;
                loop {
                    line.clear();
                    if r.read_line(&mut line)? == 0 {
                        break;
                    }
                    n += 1;
                    let t = line.trim();
                    if t.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<J>(t) {
                        Ok(v) => acc.add(&format!("line {n}"), &v).await?,
                        Err(e) => acc.reject(format!("line {n}: invalid JSON: {e}")),
                    }
                    if n.is_multiple_of(1000) {
                        ctx.check()?;
                        ctx.progress(progress(acc.points + acc.pending_points as u64)).await;
                    }
                }
            }
        }
        ctx.progress(progress(acc.points + acc.pending_points as u64)).await;
    }
    acc.flush().await?;
    acc.flush_events().await?;
    let _ = std::fs::remove_file(&path);
    if !spec.dry_run && acc.points == 0 && acc.events == 0 && acc.rejected > 0 {
        return Err(Error::Storage(format!(
            "nothing imported; {} invalid records, first: {}",
            acc.rejected,
            acc.errors.first().cloned().unwrap_or_default()
        )));
    }
    Ok(Outcome {
        files: Vec::new(),
        summary: json!({
            "dry_run": spec.dry_run,
            "points": acc.points,
            "metrics": acc.metrics.len(),
            "events": acc.events,
            "rejected": acc.rejected,
            "errors": acc.errors,
        }),
    })
}

/// Guess the text format from the first non-blank byte.
fn sniff(r: &mut impl BufRead) -> Result<ImportFormat> {
    let buf = r.fill_buf()?;
    Ok(match buf.iter().find(|b| !b.is_ascii_whitespace()) {
        Some(b'[') => ImportFormat::Json,
        Some(b'{') => ImportFormat::Jsonl,
        _ => ImportFormat::Csv,
    })
}

/// Rows of one series, sent to the parser as one metric object.
#[derive(Default)]
struct Group {
    metric: String,
    tags: J,
    points: Vec<J>,
    first_row: u64,
}

impl Group {
    async fn push(&mut self, acc: &mut Acc<'_>, row: u64, metric: &str, tags: J, point: J) -> Result<()> {
        if self.points.len() >= 10_000 || self.metric != metric || self.tags != tags {
            self.flush(acc).await?;
            self.metric = metric.to_string();
            self.tags = tags;
            self.first_row = row;
        }
        self.points.push(point);
        Ok(())
    }

    async fn flush(&mut self, acc: &mut Acc<'_>) -> Result<()> {
        if self.points.is_empty() {
            return Ok(());
        }
        let obj = json!({"name": self.metric, "tags": self.tags, "datapoints": std::mem::take(&mut self.points)});
        acc.add(&format!("rows from {}", self.first_row), &obj).await
    }
}

/// One CSV record (RFC 4180, no line breaks inside fields).
fn csv_split(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut quoted = false;
    let mut at_start = true;
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && at_start {
            quoted = true;
            at_start = false;
        } else if c == ',' {
            out.push(std::mem::take(&mut cur));
            at_start = true;
        } else {
            cur.push(c);
            at_start = false;
        }
    }
    if quoted {
        return None;
    }
    out.push(cur);
    Some(out)
}

/// A CSV value: integers stay longs, anything with a point or exponent is
/// a double, `true` and `false` are booleans, other text is text. NaN and
/// infinities are refused, as on write.
fn csv_value(s: &str) -> Option<J> {
    if let Ok(i) = s.trim().parse::<i64>() {
        return Some(json!(i));
    }
    if let Ok(d) = s.trim().parse::<f64>() {
        return serde_json::Number::from_f64(d).filter(|_| d.is_finite()).map(J::Number);
    }
    match s {
        "true" => Some(json!(true)),
        "false" => Some(json!(false)),
        // An array of numbers as the export writes it; any other text stays text.
        _ if s.starts_with('[') => {
            let array = serde_json::from_str::<Vec<serde_json::Number>>(s).ok().filter(|a| !a.is_empty());
            Some(array.map_or_else(|| json!(s), |a| json!(a)))
        }
        _ => Some(json!(s)),
    }
}

async fn read_csv(acc: &mut Acc<'_>, mut r: impl BufRead, progress: &impl Fn(u64) -> Progress) -> Result<()> {
    let mut line = String::new();
    if r.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let header: Vec<String> = csv_split(line.trim_end_matches(['\r', '\n']))
        .unwrap_or_default()
        .iter()
        .map(|h| h.trim().to_lowercase())
        .collect();
    let col = |n: &str| header.iter().position(|h| h == n);
    let (Some(cm), Some(ct), Some(cv)) = (col("metric"), col("timestamp"), col("value")) else {
        acc.reject(
            "CSV header must name the columns metric, timestamp and value (quality and tags are optional)".into(),
        );
        return Ok(());
    };
    let (cq, ctags, cst) = (col("quality"), col("tags"), col("server_timestamp"));
    let mut group = Group::default();
    let mut row = 1u64;
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            break;
        }
        row += 1;
        let t = line.trim_end_matches(['\r', '\n']);
        if t.trim().is_empty() {
            continue;
        }
        let Some(f) = csv_split(t) else {
            acc.reject(format!("row {row}: unbalanced quotes"));
            continue;
        };
        let get = |i: Option<usize>| i.and_then(|i| f.get(i)).map(|s| s.trim()).unwrap_or("");
        let Ok(ts) = get(Some(ct)).parse::<i64>() else {
            acc.reject(format!("row {row}: timestamp must be milliseconds since the epoch"));
            continue;
        };
        let Some(v) = csv_value(get(Some(cv))) else {
            acc.reject(format!("row {row}: value must be a finite number, true, false or text"));
            continue;
        };
        let tags = match get(ctags) {
            "" => json!({}),
            s => match serde_json::from_str::<J>(s) {
                Ok(t @ J::Object(_)) => t,
                _ => {
                    acc.reject(format!("row {row}: tags must be a JSON object"));
                    continue;
                }
            },
        };
        let st = match get(cst) {
            "" => None,
            s => match s.parse::<i64>() {
                Ok(s) => Some(s),
                Err(_) => {
                    acc.reject(format!("row {row}: server_timestamp must be milliseconds since the epoch"));
                    continue;
                }
            },
        };
        let point = match (get(cq), st) {
            ("", None) => json!([ts, v]),
            (q, None) => json!([ts, v, q]),
            ("", Some(st)) => json!([ts, v, null, st]),
            (q, Some(st)) => json!([ts, v, q, st]),
        };
        group.push(acc, row, get(Some(cm)), tags, point).await?;
        if row.is_multiple_of(10_000) {
            acc.ctx.check()?;
            acc.ctx.progress(progress(acc.points + acc.pending_points as u64)).await;
        }
    }
    group.flush(acc).await
}

async fn read_parquet(acc: &mut Acc<'_>, path: &std::path::Path) -> Result<()> {
    use parquet::file::reader::{FileReader, SerializedFileReader};
    use parquet::record::RowAccessor;
    let pq = |e: parquet::errors::ParquetError| Error::Storage(format!("parquet: {e}"));
    let reader = SerializedFileReader::new(File::open(path)?).map_err(pq)?;
    let total = reader.metadata().file_metadata().num_rows().max(0) as u64;
    let names: Vec<String> =
        reader.metadata().file_metadata().schema_descr().columns().iter().map(|c| c.name().to_string()).collect();
    let col = |n: &str| names.iter().position(|c| c == n);
    let (Some(cm), Some(ct), Some(cv)) = (col("metric"), col("timestamp"), col("value")) else {
        acc.reject("Parquet file must have the columns metric, timestamp and value".into());
        return Ok(());
    };
    let (cl, cq, ctags) = (col("value_long"), col("quality"), col("tags"));
    let (cb, ctext, cst) = (col("value_bool"), col("value_text"), col("server_timestamp"));
    let carray = col("value_array");
    let mut group = Group::default();
    let mut n = 0u64;
    for row in reader.get_row_iter(None).map_err(pq)? {
        n += 1;
        let row = row.map_err(pq)?;
        let metric = row.get_string(cm).map(|s| s.to_string()).unwrap_or_default();
        let ts = row.get_timestamp_millis(ct).or_else(|_| row.get_long(ct)).ok();
        let v = if let Some(l) = cl.and_then(|i| row.get_long(i).ok()) {
            Some(json!(l))
        } else if let Some(b) = cb.and_then(|i| row.get_bool(i).ok()) {
            Some(json!(b))
        } else if let Some(t) = ctext.and_then(|i| row.get_string(i).ok()) {
            Some(json!(t))
        } else if let Some(a) = carray.and_then(|i| row.get_string(i).ok()) {
            serde_json::from_str::<J>(a).ok()
        } else {
            row.get_double(cv).ok().and_then(serde_json::Number::from_f64).map(J::Number)
        };
        let (Some(ts), Some(v)) = (ts, v) else {
            acc.reject(format!("row {n}: timestamp and value are required"));
            continue;
        };
        let tags = ctags
            .and_then(|i| row.get_string(i).ok())
            .and_then(|s| serde_json::from_str::<J>(s).ok())
            .unwrap_or_else(|| json!({}));
        let st = cst.and_then(|i| row.get_timestamp_millis(i).or_else(|_| row.get_long(i)).ok());
        let point = match (cq.and_then(|i| row.get_string(i).ok()), st) {
            (Some(q), None) => json!([ts, v, q]),
            (None, None) => json!([ts, v]),
            (q, Some(st)) => json!([ts, v, q, st]),
        };
        group.push(acc, n, &metric, tags, point).await?;
        if n.is_multiple_of(10_000) {
            acc.ctx.check()?;
            let points = acc.points + acc.pending_points as u64;
            acc.ctx.progress(Progress { done: n, total, points }).await;
        }
    }
    group.flush(acc).await?;
    acc.ctx.progress(Progress { done: n, total, points: acc.points + acc.pending_points as u64 }).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_records() {
        assert_eq!(csv_split("a,b,c").unwrap(), vec!["a", "b", "c"]);
        assert_eq!(csv_split(r#"m,"{""a"":""1,2""}",3"#).unwrap(), vec!["m", r#"{"a":"1,2"}"#, "3"]);
        assert_eq!(csv_split("a,,").unwrap(), vec!["a", "", ""]);
        assert!(csv_split(r#""open"#).is_none());
        assert_eq!(csv_value("42"), Some(json!(42)));
        assert_eq!(csv_value("1.0"), Some(json!(1.0)));
        assert_eq!(csv_value("NaN"), None);
        assert_eq!(csv_value("true"), Some(json!(true)));
        assert_eq!(csv_value("RUN NING"), Some(json!("RUN NING")));
        assert_eq!(csv_value("[1,2.5]"), Some(json!([1, 2.5])));
        assert_eq!(csv_value("[]"), Some(json!("[]")));
        assert_eq!(csv_value("[1] pump"), Some(json!("[1] pump")));
    }
}
