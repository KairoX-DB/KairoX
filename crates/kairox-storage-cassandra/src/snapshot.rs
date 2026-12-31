//! Database snapshots at the CQL level: every table of the data keyspace
//! read with `SELECT JSON` and written back with `INSERT ... JSON`
//! (the `db_snapshot` and `db_restore` jobs, ADR 0019).
//!
//! No sidecar, no `nodetool`, no access to Cassandra's disk: it works with
//! one KairoX and one Cassandra container per server, over the same
//! connection (credentials, TLS) KairoX already uses. Tables are saved in
//! an order that keeps a copy usable while writes continue: point rows,
//! then blocks (the pack job deletes rows only after writing a block), then
//! the indexes (a writer adds index entries before points).
//!
//! The job table (`jobs`) is not saved: restoring old job records would
//! hide the snapshots themselves. Security records live in their own
//! keyspace and are saved by the encrypted configuration backup.

use crate::{CassandraStore, err, row_err, unavailable};
use async_trait::async_trait;
use futures::StreamExt;
use kairox_core::{Error, Result};
use kairox_storage::{RowReader, Snapshots};
use scylla::statement::Statement;
use scylla::statement::prepared::PreparedStatement;
use std::time::Duration;

/// Rows per batch handed to the job.
const BATCH: usize = 1000;
/// Saved first, in this order; other tables follow by name.
const ORDER: &[&str] = &["points", "point_blocks", "series_rows", "series", "tag_index", "string_index"];
/// Never saved or restored.
const SKIP: &[&str] = &["jobs", crate::deleted::TABLE];

fn table_ok(t: &str) -> Result<()> {
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        return Err(Error::Storage(format!("invalid table name: {t}")));
    }
    Ok(())
}

struct Reader {
    rows: scylla::client::pager::TypedRowStream<(String,)>,
}

#[async_trait]
impl RowReader for Reader {
    async fn next_rows(&mut self) -> Result<Option<Vec<String>>> {
        let mut out = Vec::new();
        while out.len() < BATCH {
            match self.rows.next().await {
                Some(r) => out.push(r.map_err(row_err)?.0),
                None => break,
            }
        }
        Ok((!out.is_empty()).then_some(out))
    }
}

impl CassandraStore {
    async fn insert_json(&self, table: &str) -> Result<PreparedStatement> {
        if let Some(p) = self.json_inserts.lock().unwrap_or_else(|e| e.into_inner()).get(table) {
            return Ok(p.clone());
        }
        let c = self.conn().await?;
        let mut p = c
            .session
            .prepare(format!("INSERT INTO {}.{table} JSON ?", self.cfg.keyspace))
            .await
            .map_err(|e| Error::Storage(format!("table {table}: {e}")))?;
        p.set_execution_profile_handle(Some(c.write.clone()));
        self.json_inserts.lock().unwrap_or_else(|e| e.into_inner()).insert(table.to_string(), p.clone());
        Ok(p)
    }
}

#[async_trait]
impl Snapshots for CassandraStore {
    fn snapshot_source(&self) -> String {
        format!("cassandra keyspace {}", self.cfg.keyspace)
    }

    async fn snapshot_tables(&self) -> Result<Vec<String>> {
        let c = self.conn().await?;
        let mut q = Statement::new("SELECT table_name FROM system_schema.tables WHERE keyspace_name = ?");
        q.set_execution_profile_handle(Some(c.write.clone()));
        let mut rows = c
            .session
            .query_iter(q, (self.cfg.keyspace.as_str(),))
            .await
            .map_err(unavailable)?
            .rows_stream::<(String,)>()
            .map_err(err)?;
        let mut all = Vec::new();
        while let Some(r) = rows.next().await {
            let t = r.map_err(row_err)?.0;
            if !SKIP.contains(&t.as_str()) {
                all.push(t);
            }
        }
        all.sort_by_key(|t| (ORDER.iter().position(|o| o == t).unwrap_or(ORDER.len()), t.clone()));
        Ok(all)
    }

    async fn table_rows(&self, table: &str) -> Result<Box<dyn RowReader>> {
        table_ok(table)?;
        let c = self.conn().await?;
        let mut q = Statement::new(format!("SELECT JSON * FROM {}.{table}", self.cfg.keyspace));
        q.set_execution_profile_handle(Some(c.write.clone()));
        q.set_page_size(5000);
        let rows = c.session.query_iter(q, ()).await.map_err(unavailable)?.rows_stream::<(String,)>().map_err(err)?;
        Ok(Box::new(Reader { rows }))
    }

    async fn truncate_table(&self, table: &str) -> Result<()> {
        table_ok(table)?;
        let c = self.conn().await?;
        let mut q = Statement::new(format!("TRUNCATE {}.{table}", self.cfg.keyspace));
        q.set_execution_profile_handle(Some(c.write.clone()));
        // Every replica must answer a truncate; it can take a while.
        q.set_request_timeout(Some(Duration::from_secs(120)));
        c.session.query_unpaged(q, ()).await.map_err(unavailable)?;
        // The other servers must write their index entries again.
        if ["series", "tag_index", "series_rows", "string_index"].contains(&table) {
            self.record_deleted(c, crate::deleted::EVERYTHING).await?;
        }
        Ok(())
    }

    async fn insert_rows(&self, table: &str, rows: &[String]) -> Result<()> {
        table_ok(table)?;
        let st = self.insert_json(table).await?;
        let c = self.conn().await?;
        let futs: Vec<_> = rows
            .iter()
            .map(|r| {
                let st = &st;
                async move {
                    c.session.execute_unpaged(st, (r.as_str(),)).await.map_err(unavailable)?;
                    Ok::<_, Error>(())
                }
            })
            .collect();
        self.run(futs).await?;
        Ok(())
    }

    fn restored(&self) {
        self.reset_caches();
    }
}
