//! Packing closed hours of point rows into compressed blocks (ADR 0019).
//!
//! For one series and one hour, the job reads the hour's rows and its block
//! (if an earlier run made one), merges them (rows win), writes the merged
//! block and then deletes the rows. New writes keep landing in rows the
//! whole time; reads merge blocks with rows, so they see the same points
//! before, during and after.
//!
//! Safety against concurrent writes and deletes rests on Cassandra write
//! times:
//!
//! - `t_read` is taken before any row of the partition is read. The block is
//!   written with write time `t_read`, so a delete made after the read
//!   always shadows it (a delete-metric partition tombstone, or a block
//!   rewritten by `delete_range`).
//! - The block is read back at `LOCAL_QUORUM`; when it is not the one just
//!   written, a delete changed it meanwhile and the rows are left alone
//!   (the hour is packed on a later run).
//! - The rows are deleted with write time `t_read - 60 s`: a row written
//!   after the read started (an overwrite into a packed hour) survives,
//!   and wins on read. The margin covers clock skew between KairoX nodes
//!   and Cassandra; rows it spares are harmless duplicates that the next
//!   run packs.
//!
//! Run one pack job at a time: two packers on the same hour could each
//! overwrite the other's block.

use crate::blocks::{self, NotPacked};
use crate::{
    BLOCK_WIDTH, CassandraStore, Connected, ROW_WIDTH, block_start, decode_value, err, merge_points, now_micros,
    row_err, row_time, series_id, unavailable,
};
use async_trait::async_trait;
use futures::StreamExt;
use kairox_core::{Error, Point, Result, Tags, Timestamp};
use kairox_storage::{BlockPacking, PackStats};

/// Rows written less than this before the pack started are not deleted.
pub const CLOCK_MARGIN_MICROS: i64 = 60_000_000;

/// The rows of one hour as read: points and their stored size.
struct Hour {
    start: i64,
    points: Vec<Point>,
    bytes: u64,
    /// Rows whose value did not decode (left alone, hour not packed).
    bad: bool,
}

/// One partition being packed.
#[derive(Clone, Copy)]
struct Run {
    id: i64,
    row: i64,
    /// Before the first row was read (microseconds, Cassandra write time).
    t_read: i64,
    dry_run: bool,
}

impl CassandraStore {
    async fn pack_hour(&self, c: &Connected, run: &Run, hour: Hour, stats: &mut PackStats) -> Result<()> {
        let Run { id, row, t_read, dry_run } = *run;
        let n = hour.points.len() as u64;
        if hour.bad {
            stats.kept_rows += n;
            return Ok(());
        }
        // Text and booleans stay rows, next to the block of the numbers.
        let is_odd = |p: &Point| p.value.kind() != kairox_core::kinds::NUMBER;
        let odd: Vec<Point> = hour.points.iter().filter(|p| is_odd(p)).cloned().collect();
        if odd.len() as u64 == n {
            stats.kept_rows += n;
            return Ok(());
        }
        let end = hour.start + BLOCK_WIDTH - 1;
        let old = crate::read_blocks(c, &c.st.sel_blocks_q, id, row, hour.start, end).await?;
        let (old_bytes, old_points) = match old.into_iter().find(|b| b.0 == hour.start) {
            Some((_, data, pts)) => (data.len() as u64, pts),
            None => (0, vec![]),
        };
        let mut merged = merge_points(hour.points, old_points);
        merged.retain(|p| !is_odd(p));
        let enc = match blocks::encode(&merged) {
            Ok(e) => e,
            Err(NotPacked::Kind | NotPacked::TooMany | NotPacked::Order | NotPacked::Empty) => {
                stats.kept_rows += n;
                return Ok(());
            }
        };
        if !dry_run {
            c.session
                .execute_unpaged(&c.st.ins_block, (t_read, enc.as_slice(), id, row, hour.start))
                .await
                .map_err(unavailable)?;
            let back = read_raw_block(c, id, row, hour.start).await?;
            if back.as_deref() != Some(enc.as_slice()) {
                tracing::info!(series_id = id, hour = hour.start, "pack: block changed by a delete; rows kept");
                stats.skipped += 1;
                return Ok(());
            }
            let t_del = t_read - self.pack_margin_micros.load(std::sync::atomic::Ordering::Relaxed);
            // Written again just past the delete below, so they survive it;
            // a later overwrite or delete still wins.
            for p in &odd {
                c.session
                    .execute_unpaged(&c.st.ins_point_at, (id, row, p.ts, crate::encode_value(p), t_del + 1))
                    .await
                    .map_err(unavailable)?;
            }
            c.session
                .execute_unpaged(
                    &c.st.del_points_before,
                    (
                        t_del,
                        id,
                        row,
                        hour.start,
                        end,
                    ),
                )
                .await
                .map_err(unavailable)?;
        }
        stats.windows += 1;
        stats.points += n - odd.len() as u64;
        stats.kept_rows += odd.len() as u64;
        stats.row_bytes += hour.bytes + old_bytes;
        stats.block_bytes += enc.len() as u64;
        Ok(())
    }
}

/// The block stored at `start`, read at `LOCAL_QUORUM`.
async fn read_raw_block(c: &Connected, id: i64, row: i64, start: i64) -> Result<Option<Vec<u8>>> {
    let mut rows = c
        .session
        .execute_iter(c.st.sel_blocks_q.clone(), (id, row, start, start))
        .await
        .map_err(unavailable)?
        .rows_stream::<(i64, Vec<u8>)>()
        .map_err(err)?;
    match rows.next().await {
        Some(r) => Ok(Some(r.map_err(row_err)?.1)),
        None => Ok(None),
    }
}

#[async_trait]
impl BlockPacking for CassandraStore {
    async fn pack_parts(&self, metric: &str, tags: &Tags, before: Timestamp) -> Result<Vec<Timestamp>> {
        let c = self.conn().await?;
        let id = series_id(metric, tags);
        let mut out = Vec::new();
        let mut rows = c
            .session
            .execute_iter(c.st.sel_series_rows_all.clone(), (id,))
            .await
            .map_err(unavailable)?
            .rows_stream::<(i64,)>()
            .map_err(err)?;
        while let Some(r) = rows.next().await {
            let row = r.map_err(row_err)?.0;
            if row < before {
                out.push(row);
            }
        }
        Ok(out)
    }

    async fn pack_part(
        &self,
        metric: &str,
        tags: &Tags,
        part: Timestamp,
        before: Timestamp,
        dry_run: bool,
    ) -> Result<PackStats> {
        let mut stats = PackStats::default();
        if part != row_time(part) {
            return Err(Error::Storage(format!("{part} is not the start of a storage partition")));
        }
        // Only whole hours that end before `before`.
        let hi = part.saturating_add(ROW_WIDTH - 1).min(block_start(before).saturating_sub(1));
        if hi < part {
            return Ok(stats);
        }
        let c = self.conn().await?;
        let id = series_id(metric, tags);
        let run = Run { id, row: part, t_read: now_micros(), dry_run };
        let mut rows = c
            .session
            .execute_iter(c.st.sel_points_q.clone(), (id, part, part, hi))
            .await
            .map_err(unavailable)?
            .rows_stream::<(i64, Vec<u8>)>()
            .map_err(err)?;
        let mut cur: Option<Hour> = None;
        while let Some(r) = rows.next().await {
            let (ts, v) = r.map_err(row_err)?;
            let start = block_start(ts);
            if cur.as_ref().is_some_and(|h| h.start != start) {
                let h = cur.take().expect("hour");
                self.pack_hour(c, &run, h, &mut stats).await?;
            }
            let h = cur.get_or_insert_with(|| Hour { start, points: vec![], bytes: 0, bad: false });
            h.bytes += 8 + v.len() as u64;
            match decode_value(ts, &v) {
                Some(p) => h.points.push(p),
                None => h.bad = true,
            }
        }
        if let Some(h) = cur {
            self.pack_hour(c, &run, h, &mut stats).await?;
        }
        Ok(stats)
    }
}
