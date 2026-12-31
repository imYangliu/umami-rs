pub mod data_flatten;
pub mod detect;
pub mod error_norm;
pub mod replay;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex, mpsc, oneshot};
use tracing::{error, warn};
use umami_core::{AppConfig, AppError, AppResult};
use umami_db::ingest_repo::EventWriteBundle;
use umami_db::{DbError, DbPools};

#[derive(Default)]
pub struct IngestStats {
    pub retries: AtomicU64,
    pub dropped: AtomicU64,
}

struct Worker {
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
pub struct IngestHandle {
    tx: Option<mpsc::Sender<EventWriteBundle>>,
    db: DbPools,
    geo_reader: Option<Arc<maxminddb::Reader<Vec<u8>>>>,
    worker: Arc<Mutex<Option<Worker>>>,
    pub stats: Arc<IngestStats>,
}

async fn persist(
    db: &DbPools,
    stats: &IngestStats,
    items: &[EventWriteBundle],
) -> Result<(), DbError> {
    for delay in [25, 50, 100] {
        match db.flush_event_bundles(items).await {
            Err(e) if e.is_transient() => {
                stats.retries.fetch_add(1, Ordering::Relaxed);
                warn!(error = %e, delay, "retrying event flush");
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            result => return result,
        }
    }
    db.flush_event_bundles(items).await
}

async fn flush(db: &DbPools, stats: &IngestStats, batch: &mut Vec<EventWriteBundle>) {
    // Split only permanent failures. A database outage must not cause one retry storm per row.
    let mut pending = vec![batch.as_slice()];
    while let Some(items) = pending.pop() {
        if let Err(e) = persist(db, stats, items).await {
            if items.len() > 1 && !e.is_transient() {
                let (left, right) = items.split_at(items.len() / 2);
                pending.extend([right, left]);
            } else {
                stats
                    .dropped
                    .fetch_add(items.len() as u64, Ordering::Relaxed);
                error!(error = %e, count = items.len(), "failed to persist events");
            }
        }
    }
    batch.clear();
}

impl IngestHandle {
    pub fn start(db: DbPools, config: &AppConfig) -> Self {
        let geo_reader = detect::load_geo_reader(config.geolite_db_path.as_deref()).map(Arc::new);
        let stats = Arc::new(IngestStats::default());
        let (tx, worker) = if config.ingest_sync {
            (None, None)
        } else {
            let (tx, mut rx) = mpsc::channel(1024);
            let (stop, mut shutdown) = oneshot::channel();
            let size = config.ingest_batch_size.clamp(1, 1024);
            let period = Duration::from_millis(config.ingest_flush_ms.clamp(10, 60_000));
            let db = db.clone();
            let stats = stats.clone();
            let task = tokio::spawn(async move {
                let mut batch = Vec::with_capacity(size);
                let mut interval =
                    tokio::time::interval_at(tokio::time::Instant::now() + period, period);
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        _ = &mut shutdown, if !rx.is_closed() => rx.close(),
                        item = rx.recv() => match item {
                            Some(item) => batch.push(item),
                            None => break,
                        },
                        _ = interval.tick() => flush(&db, &stats, &mut batch).await,
                    }
                    if batch.len() >= size {
                        flush(&db, &stats, &mut batch).await;
                    }
                }
                flush(&db, &stats, &mut batch).await;
            });
            (Some(tx), Some(Worker { stop, task }))
        };
        Self {
            tx,
            db,
            geo_reader,
            worker: Arc::new(Mutex::new(worker)),
            stats,
        }
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        let mut worker = self.worker.lock().await;
        if let Some(worker) = worker.take() {
            let _ = worker.stop.send(());
            worker.task.await.map_err(|e| e.to_string())?;
        }
        let dropped = self.stats.dropped.load(Ordering::Relaxed);
        if dropped > 0 {
            return Err(format!("{dropped} events dropped during ingestion"));
        }
        Ok(())
    }

    pub fn geo_reader(&self) -> Option<&maxminddb::Reader<Vec<u8>>> {
        self.geo_reader.as_deref()
    }

    pub async fn enqueue_event(&self, bundle: EventWriteBundle) -> AppResult<()> {
        if let Some(tx) = &self.tx {
            tx.send_timeout(bundle, Duration::from_millis(250))
                .await
                .map_err(|_| {
                    AppError::service_unavailable("service-unavailable", "Ingestion unavailable")
                })
        } else {
            persist(&self.db, &self.stats, &[bundle])
                .await
                .map_err(AppError::internal)
        }
    }
}
