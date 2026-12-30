//! Series-level access: which series of a metric a caller may read or
//! write (ACL rules with tag conditions, ADR 0020).
//!
//! [`ScopedStore`] wraps any [`Storage`] and applies a [`SeriesAcl`] to
//! every read, write and delete, so a caller whose rules allow only some
//! series of a metric (`site=plant1`) never sees, changes or deletes the
//! others, whichever endpoint the request came through (queries, tag
//! queries, metric and tag listings, exports, asset values, deletes).

use crate::stream::SeriesStream;
use crate::{
    MetaStore, Metric, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, Storage, StorageTopology,
    TagFilter,
};
use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt};
use kairox_core::{Error, Result, Tags, Timestamp, WriteBatch};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Which series of one metric a caller may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeriesScope {
    /// Every series.
    All,
    /// None at all.
    Nothing,
    /// The series that pass at least one of these filters (never empty).
    Only(Vec<TagFilter>),
}

impl SeriesScope {
    /// The scope of the union of grants: `All` if any grant has no tag
    /// condition, `Nothing` without grants.
    pub fn from_grants(filters: impl IntoIterator<Item = TagFilter>) -> SeriesScope {
        let mut out: Vec<TagFilter> = Vec::new();
        let mut any = false;
        for f in filters {
            any = true;
            if f.tags.is_empty() {
                return SeriesScope::All;
            }
            if !out.contains(&f) {
                out.push(f);
            }
        }
        if any { SeriesScope::Only(out) } else { SeriesScope::Nothing }
    }

    /// May the series with these tags be used?
    pub fn allows(&self, tags: &Tags) -> bool {
        match self {
            SeriesScope::All => true,
            SeriesScope::Nothing => false,
            SeriesScope::Only(fs) => fs.iter().any(|f| f.matches(tags)),
        }
    }

    /// The filters to read with instead of `filter`: one per grant, each
    /// narrowed to what the grant allows (grants that exclude the whole
    /// request are dropped). `[filter]` for `All`, `[]` for `Nothing`.
    pub fn narrow(&self, filter: &TagFilter) -> Vec<TagFilter> {
        match self {
            SeriesScope::All => vec![filter.clone()],
            SeriesScope::Nothing => vec![],
            SeriesScope::Only(fs) => {
                let mut out: Vec<TagFilter> = Vec::new();
                for f in fs.iter().filter_map(|f| filter.intersect(f)) {
                    if !out.contains(&f) {
                        out.push(f);
                    }
                }
                out
            }
        }
    }

    pub fn is_all(&self) -> bool {
        matches!(self, SeriesScope::All)
    }
}

impl TagFilter {
    /// The series both filters pass, as one filter; `None` when no series
    /// can pass both (a tag key with no value in common).
    pub fn intersect(&self, other: &TagFilter) -> Option<TagFilter> {
        let mut tags = self.tags.clone();
        for (k, want) in &other.tags {
            match tags.get_mut(k) {
                Some(have) => {
                    have.retain(|v| want.contains(v));
                    if have.is_empty() {
                        return None;
                    }
                }
                None => {
                    tags.insert(k.clone(), want.clone());
                }
            }
        }
        Some(TagFilter { tags })
    }

    /// Every series this filter passes also passes `other`.
    pub fn within(&self, other: &TagFilter) -> bool {
        other.tags.iter().all(|(k, want)| self.tags.get(k).is_some_and(|have| have.iter().all(|v| want.contains(v))))
    }
}

/// The rules of one caller.
pub trait SeriesAcl: Send + Sync {
    /// Which series of `metric` the caller may read (`write == false`) or
    /// write and delete (`write == true`).
    fn scope(&self, metric: &str, write: bool) -> SeriesScope;
}

/// A [`Storage`] that shows a caller only the series its rules allow.
pub struct ScopedStore {
    inner: Arc<dyn Storage>,
    acl: Arc<dyn SeriesAcl>,
}

/// Metrics checked at once when a listing needs to know whether the caller
/// may see any series of each.
const LIST_AT_ONCE: usize = 16;

fn refused(metric: &str, what: &str) -> Error {
    Error::Storage(format!("no permission to {what} some series of metric '{metric}'"))
}

impl ScopedStore {
    pub fn new(inner: Arc<dyn Storage>, acl: Arc<dyn SeriesAcl>) -> Self {
        ScopedStore { inner, acl }
    }

    /// Does the caller see at least one series of `metric`?
    async fn visible(&self, metric: &str) -> Result<bool> {
        match self.acl.scope(metric, false) {
            SeriesScope::All => Ok(true),
            SeriesScope::Nothing => Ok(false),
            scope => {
                for f in scope.narrow(&TagFilter::all()) {
                    if !self.inner.series(metric, &f, 0, i64::MAX).await?.is_empty() {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    /// Tag sets of every series the caller may read.
    async fn visible_tags(&self) -> Result<Vec<Tags>> {
        let names = self.metric_names().await?;
        let lists: Vec<Vec<Tags>> = futures::stream::iter(names)
            .map(|m| async move { self.series(&m, &TagFilter::all(), 0, i64::MAX).await })
            .buffer_unordered(LIST_AT_ONCE)
            .try_collect()
            .await?;
        Ok(lists.into_iter().flatten().collect())
    }
}

#[async_trait]
impl SeriesIndex for ScopedStore {
    async fn metric_names(&self) -> Result<Vec<String>> {
        let names = self.inner.metric_names().await?;
        let keep: Vec<Option<String>> = futures::stream::iter(names)
            .map(|m| async move { Ok::<_, Error>(self.visible(&m).await?.then_some(m)) })
            .buffered(LIST_AT_ONCE)
            .try_collect()
            .await?;
        Ok(keep.into_iter().flatten().collect())
    }

    async fn tag_names(&self) -> Result<Vec<String>> {
        let set: BTreeSet<String> = self.visible_tags().await?.into_iter().flat_map(|t| t.into_keys()).collect();
        Ok(set.into_iter().collect())
    }

    async fn tag_values(&self) -> Result<Vec<String>> {
        let set: BTreeSet<String> = self.visible_tags().await?.into_iter().flat_map(|t| t.into_values()).collect();
        Ok(set.into_iter().collect())
    }

    async fn series_kinds(&self, metric: &str, tags: &Tags) -> Result<u8> {
        self.inner.series_kinds(metric, tags).await
    }
    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>> {
        let scope = self.acl.scope(metric, false);
        if scope.is_all() {
            return self.inner.series(metric, filter, start, end).await;
        }
        let mut out: Vec<Tags> = Vec::new();
        for f in scope.narrow(filter) {
            for t in self.inner.series(metric, &f, start, end).await? {
                if !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out.sort();
        Ok(out)
    }
}

#[async_trait]
impl PointStore for ScopedStore {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        for b in &batches {
            if !self.acl.scope(&b.name, true).allows(&b.tags) {
                return Err(refused(&b.name, "write"));
            }
        }
        self.inner.write(batches).await
    }

    async fn scan(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
    ) -> Result<Vec<SeriesData>> {
        self.scan_with(metric, start, end, filter, ScanOptions::default()).await
    }

    async fn scan_with(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Vec<SeriesData>> {
        let scope = self.acl.scope(metric, false);
        let filters = scope.narrow(filter);
        match filters.len() {
            0 => Ok(vec![]),
            // One read narrowed to the grant: storage reads only those series.
            1 => self.inner.scan_with(metric, start, end, &filters[0], opts).await,
            // Several grants: read what the request asks for and keep the
            // series some grant allows (one read, no duplicates).
            _ => {
                let mut data = self.inner.scan_with(metric, start, end, filter, opts).await?;
                data.retain(|s| scope.allows(&s.tags));
                Ok(data)
            }
        }
    }

    async fn scan_stream<'a>(
        &'a self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        let scope = self.acl.scope(metric, false);
        let filters = scope.narrow(filter);
        match filters.len() {
            0 => Ok(Some(vec![])),
            1 => self.inner.scan_stream(metric, start, end, &filters[0], opts).await,
            _ => {
                let mut streams = self.inner.scan_stream(metric, start, end, filter, opts).await?;
                if let Some(s) = &mut streams {
                    s.retain(|s| scope.allows(&s.tags));
                }
                Ok(streams)
            }
        }
    }

    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        // Each narrowed filter only passes series the scope allows (a
        // condition on a tag value holds for every series that has it).
        for f in self.acl.scope(metric, true).narrow(filter) {
            self.inner.delete_range(metric, start, end, &f).await?;
        }
        Ok(())
    }

    async fn delete_metric(&self, metric: &str) -> Result<()> {
        if !self.acl.scope(metric, true).is_all() {
            return Err(refused(metric, "delete"));
        }
        self.inner.delete_metric(metric).await
    }

    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        if !self.acl.scope(metric, true).allows(tags) {
            return Err(refused(metric, "delete"));
        }
        self.inner.delete_series_ranges(metric, tags, ranges).await
    }
}

#[async_trait]
impl MetaStore for ScopedStore {
    async fn health(&self) -> Result<()> {
        self.inner.health().await
    }
    async fn status(&self) -> Vec<String> {
        self.inner.status().await
    }
    fn metrics(&self) -> Vec<Metric> {
        self.inner.metrics()
    }
    async fn try_lease(&self, name: &str, holder: &str, ttl: std::time::Duration) -> Result<bool> {
        self.inner.try_lease(name, holder, ttl).await
    }
    async fn topology(&self) -> Result<Option<StorageTopology>> {
        self.inner.topology().await
    }
}

#[async_trait]
impl ServiceKeyStore for ScopedStore {
    async fn meta_service_keys(&self, service: &str) -> Result<Vec<String>> {
        self.inner.meta_service_keys(service).await
    }
    async fn meta_keys(&self, service: &str, service_key: &str) -> Result<Vec<String>> {
        self.inner.meta_keys(service, service_key).await
    }
    async fn meta_get(&self, service: &str, service_key: &str, key: &str) -> Result<Option<String>> {
        self.inner.meta_get(service, service_key, key).await
    }
    async fn meta_put(&self, service: &str, service_key: &str, key: &str, value: &str) -> Result<()> {
        self.inner.meta_put(service, service_key, key, value).await
    }
    async fn meta_delete(&self, service: &str, service_key: &str, key: &str) -> Result<()> {
        self.inner.meta_delete(service, service_key, key).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;
    use kairox_core::{Point, Value};

    struct Plant1;
    impl SeriesAcl for Plant1 {
        fn scope(&self, metric: &str, _write: bool) -> SeriesScope {
            if metric.starts_with("secret") {
                return SeriesScope::Nothing;
            }
            SeriesScope::Only(vec![
                TagFilter::all().with("site", &["plant1"]),
                TagFilter::all().with("site", &["plant3"]).with("line", &["a"]),
            ])
        }
    }

    fn batch(name: &str, tags: &[(&str, &str)], v: i64) -> WriteBatch {
        WriteBatch {
            name: name.into(),
            tags: tags.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            points: vec![Point::new(1000, Value::Long(v))],
        }
    }

    async fn setup() -> (Arc<dyn Storage>, ScopedStore) {
        let inner: Arc<dyn Storage> = Arc::new(MemoryStore::new());
        inner
            .write(vec![
                batch("temp", &[("site", "plant1"), ("line", "a")], 1),
                batch("temp", &[("site", "plant2"), ("line", "a")], 2),
                batch("temp", &[("site", "plant3"), ("line", "a")], 3),
                batch("temp", &[("site", "plant3"), ("line", "b")], 4),
                batch("other", &[("site", "plant2")], 5),
                batch("secret.x", &[("site", "plant1")], 6),
            ])
            .await
            .unwrap();
        let s = ScopedStore::new(inner.clone(), Arc::new(Plant1));
        (inner, s)
    }

    #[test]
    fn filters() {
        let a = TagFilter::all().with("site", &["p1", "p2"]);
        let b = TagFilter::all().with("site", &["p2", "p3"]).with("line", &["x"]);
        assert_eq!(a.intersect(&b), Some(TagFilter::all().with("site", &["p2"]).with("line", &["x"])));
        assert_eq!(a.intersect(&TagFilter::all().with("site", &["p9"])), None);
        assert!(TagFilter::all().with("site", &["p2"]).within(&a));
        assert!(!TagFilter::all().within(&a));
        assert!(!b.within(&a), "p3 is not in a");
        assert_eq!(SeriesScope::from_grants([]), SeriesScope::Nothing);
        assert_eq!(SeriesScope::from_grants([a.clone(), TagFilter::all()]), SeriesScope::All);
    }

    #[tokio::test]
    async fn reads_only_allowed_series() {
        let (_, s) = setup().await;
        let found = s.scan("temp", 0, 2000, &TagFilter::all()).await.unwrap();
        let sites: Vec<(&str, &str)> =
            found.iter().map(|d| (d.tags["site"].as_str(), d.tags["line"].as_str())).collect();
        assert_eq!(sites, vec![("plant1", "a"), ("plant3", "a")]);
        // Asking for a series outside the grants returns nothing.
        assert!(s.scan("temp", 0, 2000, &TagFilter::all().with("site", &["plant2"])).await.unwrap().is_empty());
        let one = s.scan("temp", 0, 2000, &TagFilter::all().with("site", &["plant1", "plant2"])).await.unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(s.series("temp", &TagFilter::all(), 0, 2000).await.unwrap().len(), 2);
        assert!(s.scan("secret.x", 0, 2000, &TagFilter::all()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn listings_hide_other_series() {
        let (_, s) = setup().await;
        assert_eq!(s.metric_names().await.unwrap(), vec!["temp".to_string()], "'other' has only plant2");
        assert_eq!(s.tag_values().await.unwrap(), vec!["a", "plant1", "plant3"]);
        assert_eq!(s.tag_names().await.unwrap(), vec!["line", "site"]);
    }

    #[tokio::test]
    async fn writes_and_deletes_stay_inside() {
        let (inner, s) = setup().await;
        assert!(s.write(vec![batch("temp", &[("site", "plant2")], 9)]).await.is_err());
        assert!(s.write(vec![batch("temp", &[("site", "plant3"), ("line", "b")], 9)]).await.is_err());
        s.write(vec![batch("temp", &[("site", "plant1"), ("line", "c")], 9)]).await.unwrap();
        s.delete_range("temp", 0, 2000, &TagFilter::all()).await.unwrap();
        let left = inner.scan("temp", 0, 2000, &TagFilter::all()).await.unwrap();
        let sites: Vec<String> = left.iter().map(|d| format!("{}/{}", d.tags["site"], d.tags["line"])).collect();
        assert_eq!(sites, vec!["plant2/a", "plant3/b"], "only allowed series deleted");
        assert!(s.delete_metric("temp").await.is_err());
    }
}
