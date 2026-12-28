//! Which queries run now and which wait.
//!
//! Every query takes one of `http.max_concurrent_queries` places. With
//! beast mode on (`performance.beast_mode`), a query that turns out to be
//! long ([`LONG_QUERY_POINTS`]) gives its place back and waits in a second
//! line, where one query runs at a time with every core. So long queries
//! queue behind each other and never take the places short ones need.

use crate::{Api, errors};
use axum::{http::StatusCode, response::Response};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, SemaphorePermit};

/// A query that reads more points than this is long: about 50 ms of work.
pub const LONG_QUERY_POINTS: u64 = 2_000_000;

/// How long a long query waits for its turn unless set.
pub const DEFAULT_LONG_QUERY_WAIT: Duration = Duration::from_secs(60);

/// Beast mode and the line of long queries.
pub(crate) struct Beast {
    on: AtomicBool,
    wait_ms: AtomicU64,
    turn: Semaphore,
    waiting: AtomicI64,
}

impl Beast {
    pub fn new(on: bool, wait: Duration) -> Self {
        Beast {
            on: on.into(),
            wait_ms: AtomicU64::new(wait.as_millis() as u64),
            turn: Semaphore::new(1),
            waiting: Default::default(),
        }
    }
}

impl Api {
    /// Whether long queries use every core, one after the other.
    pub fn beast_mode(&self) -> bool {
        self.beast.on.load(Relaxed)
    }

    /// Turn beast mode on or off, for queries that start after this.
    pub fn set_beast_mode(&self, on: bool) {
        if self.beast.on.swap(on, Relaxed) != on {
            tracing::info!(on, "beast mode");
        }
    }

    /// How long a long query waits for its turn; applies to queries that start waiting after this.
    pub fn set_long_query_wait(&self, d: Duration) {
        self.beast.wait_ms.store(d.as_millis() as u64, Relaxed);
    }

    /// Long queries waiting for their turn.
    pub fn long_queries_waiting(&self) -> i64 {
        self.beast.waiting.load(Relaxed)
    }
}

/// The place a query holds while it runs.
#[derive(Default)]
pub(crate) struct Place<'a> {
    permit: Mutex<Option<SemaphorePermit<'a>>>,
    /// Time spent waiting for a turn as a long query, and since when it waits.
    waited: Mutex<(Duration, Option<Instant>)>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<'a> Place<'a> {
    /// Wait for a normal place; 503 when none frees up in time.
    pub async fn take(&self, api: &'a Api) -> Result<(), Response> {
        let wait = Duration::from_millis(api.query_queue_timeout_ms.load(Relaxed));
        match tokio::time::timeout(wait, api.query_slots.acquire()).await {
            Ok(Ok(p)) => {
                *lock(&self.permit) = Some(p);
                Ok(())
            }
            _ => Err(refused(api, "too many queries are running; retry shortly")),
        }
    }

    /// Give the normal place back and wait for the turn of a long query.
    pub async fn take_long(&self, api: &'a Api) -> Result<(), Response> {
        lock(&self.permit).take();
        let _waiting = Waiting::start(api, self);
        let wait = Duration::from_millis(api.beast.wait_ms.load(Relaxed));
        match tokio::time::timeout(wait, api.beast.turn.acquire()).await {
            Ok(Ok(p)) => {
                *lock(&self.permit) = Some(p);
                Ok(())
            }
            _ => Err(refused(api, "too many long queries are waiting; retry shortly")),
        }
    }

    /// Time spent waiting as a long query so far.
    pub fn waited(&self) -> Duration {
        let (done, since) = *lock(&self.waited);
        done + since.map_or(Duration::ZERO, |t| t.elapsed())
    }
}

/// Take a normal place, held until the result is dropped.
pub(crate) async fn query_slot(api: &Api) -> Result<Place<'_>, Response> {
    let place = Place::default();
    place.take(api).await?;
    Ok(place)
}

fn refused(api: &Api, why: &str) -> Response {
    api.metrics.queries_rejected.fetch_add(1, Relaxed);
    errors(StatusCode::SERVICE_UNAVAILABLE, vec![why.into()])
}

/// Counts a query as waiting until dropped (also when it is cancelled).
struct Waiting<'p, 'a> {
    api: &'a Api,
    place: &'p Place<'a>,
}

impl<'p, 'a> Waiting<'p, 'a> {
    fn start(api: &'a Api, place: &'p Place<'a>) -> Self {
        api.beast.waiting.fetch_add(1, Relaxed);
        lock(&place.waited).1 = Some(Instant::now());
        Waiting { api, place }
    }
}

impl Drop for Waiting<'_, '_> {
    fn drop(&mut self) {
        self.api.beast.waiting.fetch_sub(1, Relaxed);
        let mut w = lock(&self.place.waited);
        if let Some(t) = w.1.take() {
            w.0 += t.elapsed();
        }
    }
}

/// Run `f` for at most `limit`, not counting the time its place `waited`.
/// `None`: it ran out of time.
pub(crate) async fn within<T>(limit: Option<Duration>, place: &Place<'_>, f: impl Future<Output = T>) -> Option<T> {
    let mut f = std::pin::pin!(f);
    let Some(mut left) = limit else { return Some(f.await) };
    let mut credited = Duration::ZERO;
    loop {
        if let Ok(r) = tokio::time::timeout(left, &mut f).await {
            return Some(r);
        }
        let waited = place.waited();
        left = waited - credited;
        credited = waited;
        if left < Duration::from_millis(1) {
            return None;
        }
    }
}
