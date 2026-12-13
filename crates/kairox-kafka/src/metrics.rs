//! `kairox_kafka_*` metrics for `GET /metrics`.

use kairox_storage::Metric;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Debug, Default)]
pub struct KafkaMetrics {
    /// 1 while a broker connection is up.
    pub connected: AtomicU64,
    pub produced_records: AtomicU64,
    pub produced_points: AtomicU64,
    pub produce_errors: AtomicU64,
    pub produce_micros: AtomicU64,
    pub consumed_records: AtomicU64,
    pub consumed_points: AtomicU64,
    pub fetch_errors: AtomicU64,
    pub store_errors: AtomicU64,
    pub decode_errors: AtomicU64,
    pub commits: AtomicU64,
    pub commit_errors: AtomicU64,
    pub offset_resets: AtomicU64,
    /// Records in the assigned partitions not yet stored.
    pub consumer_lag: AtomicU64,
    pub assigned_partitions: AtomicU64,
}

impl KafkaMetrics {
    pub fn samples(&self) -> Vec<Metric> {
        let c = |a: &AtomicU64| a.load(Relaxed) as f64;
        let m = |name, help, counter, value| Metric { name, help, counter, value };
        vec![
            m("kairox_kafka_connected", "1 while connected to a Kafka broker", false, c(&self.connected)),
            m("kairox_kafka_produced_records_total", "Records appended to the topic", true, c(&self.produced_records)),
            m("kairox_kafka_produced_points_total", "Points appended to the topic", true, c(&self.produced_points)),
            m(
                "kairox_kafka_produce_errors_total",
                "Writes refused because the broker did not acknowledge them (503)",
                true,
                c(&self.produce_errors),
            ),
            m("kairox_kafka_produce_seconds_total", "Time spent producing", true, c(&self.produce_micros) / 1e6),
            m("kairox_kafka_consumed_records_total", "Records read and stored", true, c(&self.consumed_records)),
            m("kairox_kafka_consumed_points_total", "Points read and stored", true, c(&self.consumed_points)),
            m("kairox_kafka_fetch_errors_total", "Failed fetches from the topic", true, c(&self.fetch_errors)),
            m(
                "kairox_kafka_store_errors_total",
                "Failed writes of consumed points (retried)",
                true,
                c(&self.store_errors),
            ),
            m(
                "kairox_kafka_decode_errors_total",
                "Records that were not KairoX write batches (skipped, saved to the dead-letter folder)",
                true,
                c(&self.decode_errors),
            ),
            m("kairox_kafka_commits_total", "Offset commits", true, c(&self.commits)),
            m("kairox_kafka_commit_errors_total", "Failed offset commits (retried)", true, c(&self.commit_errors)),
            m(
                "kairox_kafka_offset_resets_total",
                "Committed offsets no longer in the topic (records removed by retention before they were stored)",
                true,
                c(&self.offset_resets),
            ),
            m(
                "kairox_kafka_consumer_lag_records",
                "Records in assigned partitions not yet stored",
                false,
                c(&self.consumer_lag),
            ),
            m("kairox_kafka_assigned_partitions", "Partitions this node consumes", false, c(&self.assigned_partitions)),
        ]
    }
}
