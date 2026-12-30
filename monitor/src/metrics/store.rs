use std::{
    num::NonZeroU64,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use redb::{
    Builder, CompactionMode, Database, ReadTransaction, ReadableDatabase, ReadableTable,
    ReadableTableMetadata, TableDefinition, WriteTransaction,
};

use super::samples::SAMPLES;
use super::{HistoryBucket, HistoryQuery, Reading, Stretch, archive, history::HistoryBuilder};

const METADATA: TableDefinition<&str, u64> = TableDefinition::new("metrics_schema");
const STRETCHES: TableDefinition<(i64, u8, &str), &[u8]> = TableDefinition::new("device_stretches");
const BY_END: TableDefinition<(i64, i64, u8, &str), ()> = TableDefinition::new("stretches_by_end");
const SCHEMA: u64 = 3;
const MAX_DEVICE_BYTES: usize = 4096;
pub const MAX_WRITE_BATCH: usize = 1024;
/// Upper bound on any single stored stretch duration (24 hours). Prevents
/// `longest_stretch_ms` from inflating into unbounded range scans.
pub const MAX_STRETCH_DURATION_MS: i64 = 24 * 3_600_000;
const MAX_STRETCH_SCAN: usize = 200_000;
/// Cap redb's page cache instead of using its 1 GiB default.
const CACHE_SIZE_BYTES: usize = 8 * 1024 * 1024;
const REPAIR_TIMEOUT: Duration = Duration::from_secs(15);
const COMPACT_PRUNE_THRESHOLD: u64 = 4_096;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("monitor metrics database operation failed")]
    Database(#[source] redb::Error),
    #[error("monitor metrics database is damaged")]
    Damaged,
    #[error("monitor metrics filesystem operation failed")]
    Io(#[from] std::io::Error),
    #[error("monitor metrics schema or record version is unsupported")]
    Version,
    #[error("monitor metrics record archive is malformed")]
    Archive,
    #[error("monitor metrics indexes or metadata are inconsistent")]
    InconsistentIndex,
    #[error("monitor metrics operation exceeds its configured or per-call limits")]
    Capacity,
    #[error("monitor metric stretch has an invalid identity, range, or reading")]
    InvalidStretch,
    #[error("monitor metric stretch update conflicts with its durable history")]
    ConflictingStretch,
    #[error("monitor aggregate sample has an invalid reading")]
    InvalidSample,
    #[error("monitor aggregate sample conflicts with its durable history")]
    ConflictingSample,
    #[error("monitor metrics history query has an invalid window or bucket layout")]
    InvalidRange,
}

pub(super) fn db(error: impl Into<redb::Error>) -> Error {
    Error::Database(error.into())
}

fn contain<T>(op: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(op)).unwrap_or(Err(Error::Damaged))
}

fn metrics_builder() -> Builder {
    let deadline = Instant::now() + REPAIR_TIMEOUT;
    let mut builder = Builder::new();
    builder.set_cache_size(CACHE_SIZE_BYTES);
    builder.set_repair_callback(move |session| {
        if Instant::now() >= deadline {
            session.abort();
        }
    });
    builder
}

fn begin_durable_write(db_file: &Database) -> Result<WriteTransaction, Error> {
    let mut tx = db_file.begin_write().map_err(db)?;
    tx.set_two_phase_commit(true);
    tx.set_quick_repair(true);
    Ok(tx)
}

fn validate_regular_file(path: &Path) -> Result<(), Error> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "monitor metrics database path must be a regular file",
        )
        .into());
    }
    Ok(())
}

/// The Monitor's per-device history repository. This database has its own
/// schema, separate from the Android repository. The caller provides a
/// durable row budget and runs retention in bounded synchronous transactions.
pub struct MetricsStore {
    pub(super) db: RwLock<Database>,
    max_stretches: NonZeroU64,
    pruned_since_compact: AtomicU64,
}

impl MetricsStore {
    /// Initialize a new owner-readable database and publish it without replacing
    /// an existing path. Failed initialization leaves the destination untouched.
    pub fn create(path: &Path, max_stretches: NonZeroU64) -> Result<Self, Error> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let staging = tempfile::NamedTempFile::new_in(parent)?;
        contain(|| {
            let db_file = metrics_builder().create(staging.path()).map_err(db)?;
            let tx = begin_durable_write(&db_file)?;
            {
                let mut meta = tx.open_table(METADATA).map_err(db)?;
                meta.insert("schema", SCHEMA).map_err(db)?;
                meta.insert("longest_stretch_ms", 0).map_err(db)?;
                tx.open_table(STRETCHES).map_err(db)?;
                tx.open_table(BY_END).map_err(db)?;
                tx.open_table(SAMPLES).map_err(db)?;
            }
            tx.commit().map_err(db)?;
            drop(db_file);
            Ok(())
        })?;
        staging.as_file().sync_all()?;
        staging
            .persist_noclobber(path)
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Self::open(path, max_stretches)
    }

    pub fn open(path: &Path, max_stretches: NonZeroU64) -> Result<Self, Error> {
        validate_regular_file(path)?;
        let mut db_file = contain(|| metrics_builder().open(path).map_err(db))?;
        let schema_version = contain(|| {
            let tx = db_file.begin_read().map_err(db)?;
            let meta = tx.open_table(METADATA).map_err(db)?;
            let schema = meta.get("schema").map_err(db)?.map(|value| value.value());
            let version = match schema {
                Some(v @ (1 | 2 | SCHEMA)) => v,
                _ => return Err(Error::Version),
            };
            longest_stretch(&meta)?;
            let primary = tx.open_table(STRETCHES).map_err(db)?;
            let by_end = tx.open_table(BY_END).map_err(db)?;
            if primary.len().map_err(db)? != by_end.len().map_err(db)? {
                return Err(Error::InconsistentIndex);
            }
            if version >= 2 {
                tx.open_table(SAMPLES).map_err(db)?;
            }
            Ok(version)
        })?;
        if schema_version < SCHEMA {
            let stripped = contain(|| {
                let tx = begin_durable_write(&db_file)?;
                let removed_legacy;
                {
                    tx.open_table(SAMPLES).map_err(db)?;
                    let mut primary = tx.open_table(STRETCHES).map_err(db)?;
                    let mut by_end = tx.open_table(BY_END).map_err(db)?;
                    let mut legacy_keys = Vec::new();
                    let mut longest = 0i64;
                    for entry in primary.iter().map_err(db)? {
                        let (key, record) = entry.map_err(db)?;
                        let (start_ms, kind, device) = key.value();
                        let end_ms = archive::decode_end_ms(record.value())?;
                        if end_ms < start_ms {
                            return Err(Error::InconsistentIndex);
                        }
                        if matches!(kind, 1 | 2) {
                            longest = longest.max(end_ms.saturating_sub(start_ms));
                        } else {
                            legacy_keys.push((end_ms, start_ms, kind, device.to_owned()));
                        }
                    }
                    removed_legacy = legacy_keys.len();
                    for (end_ms, start_ms, kind, device) in &legacy_keys {
                        primary
                            .remove((*start_ms, *kind, device.as_str()))
                            .map_err(db)?;
                        if by_end
                            .remove((*end_ms, *start_ms, *kind, device.as_str()))
                            .map_err(db)?
                            .is_none()
                        {
                            return Err(Error::InconsistentIndex);
                        }
                    }
                    let mut meta = tx.open_table(METADATA).map_err(db)?;
                    meta.insert(
                        "longest_stretch_ms",
                        longest.min(MAX_STRETCH_DURATION_MS) as u64,
                    )
                    .map_err(db)?;
                    meta.insert("schema", SCHEMA).map_err(db)?;
                }
                tx.commit().map_err(db)?;
                Ok(removed_legacy)
            })?;
            if stripped > 0 {
                let _ = contain(|| db_file.compact(CompactionMode::Balanced).map_err(db));
            }
        }
        Ok(Self {
            db: RwLock::new(db_file),
            max_stretches,
            pruned_since_compact: AtomicU64::new(0),
        })
    }

    pub(super) fn with_read<T>(
        &self,
        op: impl FnOnce(&ReadTransaction) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let guard = self.db.read().map_err(|_| Error::Damaged)?;
        contain(|| {
            let tx = guard.begin_read().map_err(db)?;
            op(&tx)
        })
    }

    pub(super) fn with_write_tx<T>(
        &self,
        op: impl FnOnce(WriteTransaction) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let guard = self.db.read().map_err(|_| Error::Damaged)?;
        contain(|| {
            let tx = begin_durable_write(&guard)?;
            op(tx)
        })
    }

    /// Reclaim trailing free space when no read or write transactions are
    /// active. Returns `Ok(false)` without blocking if the database is busy.
    pub fn compact(&self) -> Result<bool, Error> {
        let Ok(mut guard) = self.db.try_write() else {
            return Ok(false);
        };
        contain(|| guard.compact(CompactionMode::Balanced).map_err(db))
    }

    pub(super) fn record_pruned(&self, count: usize) {
        if count == 0 {
            return;
        }
        let total = self
            .pruned_since_compact
            .fetch_add(count as u64, Ordering::Relaxed)
            .saturating_add(count as u64);
        if total >= COMPACT_PRUNE_THRESHOLD && self.compact().is_ok_and(|did| did) {
            self.pruned_since_compact.store(0, Ordering::Relaxed);
        }
    }

    /// Persist new stretches and extensions in one transaction. Identical
    /// records are idempotent. An older update cannot shorten a durable stretch.
    pub fn store_batch(&self, stretches: &[Stretch]) -> Result<(), Error> {
        if stretches.is_empty() {
            return Ok(());
        }
        self.with_write_tx(|tx| {
            self.write_stretches(&tx, stretches)?;
            tx.commit().map_err(db)
        })
    }

    pub(super) fn write_stretches(
        &self,
        tx: &WriteTransaction,
        stretches: &[Stretch],
    ) -> Result<(), Error> {
        if stretches.len() > MAX_WRITE_BATCH {
            return Err(Error::Capacity);
        }
        if stretches.is_empty() {
            return Ok(());
        }
        stretches
            .iter()
            .try_for_each(|stretch| validate(stretch).map(|_| ()))?;
        {
            let mut meta = tx.open_table(METADATA).map_err(db)?;
            let mut primary = tx.open_table(STRETCHES).map_err(db)?;
            let mut by_end = tx.open_table(BY_END).map_err(db)?;
            let previous_longest = longest_stretch(&meta)?;
            let mut longest = previous_longest;
            for stretch in stretches {
                let key = (
                    stretch.start_ms,
                    stretch.reading.kind(),
                    stretch.device.as_str(),
                );
                let previous = primary
                    .get(key)
                    .map_err(db)?
                    .map(|record| archive::decode(record.value()))
                    .transpose()?;
                if let Some((old_end, old_reading)) = previous {
                    if old_reading.kind() != key.1 || old_end < stretch.start_ms {
                        return Err(Error::InconsistentIndex);
                    }
                    if old_end == stretch.end_ms && old_reading == stretch.reading {
                        continue;
                    }
                    if old_end >= stretch.end_ms {
                        return Err(Error::ConflictingStretch);
                    }
                    if by_end
                        .remove((old_end, key.0, key.1, key.2))
                        .map_err(db)?
                        .is_none()
                    {
                        return Err(Error::InconsistentIndex);
                    }
                } else if primary.len().map_err(db)? >= self.max_stretches.get() {
                    return Err(Error::Capacity);
                }
                let record = archive::encode(stretch.end_ms, &stretch.reading)?;
                primary.insert(key, record.as_slice()).map_err(db)?;
                if by_end
                    .insert((stretch.end_ms, key.0, key.1, key.2), ())
                    .map_err(db)?
                    .is_some()
                {
                    return Err(Error::InconsistentIndex);
                }
                longest = longest.max(stretch.end_ms - stretch.start_ms);
            }
            if longest > previous_longest {
                meta.insert("longest_stretch_ms", longest as u64)
                    .map_err(db)?;
            }
        }
        Ok(())
    }

    /// Attach duration-weighted device readings only to requested buckets.
    /// The ordered start index skips unrelated history. The longest stored
    /// duration broadens the lower bound so crossing stretches are included.
    pub fn history(&self, query: HistoryQuery<'_>) -> Result<Vec<HistoryBucket>, Error> {
        self.with_read(|tx| Self::detail(tx, query))
    }

    pub(super) fn detail(
        tx: &ReadTransaction,
        query: HistoryQuery<'_>,
    ) -> Result<Vec<HistoryBucket>, Error> {
        if query.starts_ms.is_empty() {
            return Ok(Vec::new());
        }
        let from_ms = query.from_ms;
        let to_ms = query.to_ms;
        let mut history = HistoryBuilder::new(query);
        let meta = tx.open_table(METADATA).map_err(db)?;
        let lookback = longest_stretch(&meta)?.min(MAX_STRETCH_DURATION_MS);
        let earliest = from_ms.saturating_sub(lookback);
        let primary = tx.open_table(STRETCHES).map_err(db)?;
        let mut scanned = 0usize;
        for row in primary
            .range((earliest, 0, "")..=(to_ms, u8::MAX, ""))
            .map_err(db)?
        {
            scanned += 1;
            if scanned > MAX_STRETCH_SCAN {
                return Err(Error::Capacity);
            }
            let (key, record) = row.map_err(db)?;
            let (start_ms, kind, device) = key.value();
            let (end_ms, reading) = archive::decode(record.value())?;
            if kind != reading.kind() || end_ms < start_ms {
                return Err(Error::InconsistentIndex);
            }
            if end_ms >= from_ms {
                let stretch = Stretch {
                    start_ms,
                    end_ms,
                    device: device.to_owned(),
                    reading,
                };
                validate(&stretch)?;
                history.add(stretch)?;
            }
        }
        Ok(history.finish())
    }

    /// Delete a bounded batch of stretches that ended strictly before cutoff.
    /// Repeat while the returned count equals the requested limit.
    pub fn prune_before(&self, cutoff_ms: i64, limit: usize) -> Result<usize, Error> {
        if !(1..=MAX_WRITE_BATCH).contains(&limit) {
            return Err(Error::Capacity);
        }
        let count = self.with_write_tx(|tx| {
            let count;
            {
                let mut primary = tx.open_table(STRETCHES).map_err(db)?;
                let mut by_end = tx.open_table(BY_END).map_err(db)?;
                let mut keys = Vec::new();
                for entry in by_end
                    .range(..(cutoff_ms, i64::MIN, 0, ""))
                    .map_err(db)?
                    .take(limit)
                {
                    let (key, _) = entry.map_err(db)?;
                    let (end, start, kind, device) = key.value();
                    keys.push((end, start, kind, device.to_owned()));
                }
                count = keys.len();
                for (end, start, kind, device) in &keys {
                    let key = (*start, *kind, device.as_str());
                    let record = primary
                        .remove(key)
                        .map_err(db)?
                        .ok_or(Error::InconsistentIndex)?;
                    let (stored_end, stored_reading) = archive::decode(record.value())?;
                    if stored_end != *end || stored_reading.kind() != *kind {
                        return Err(Error::InconsistentIndex);
                    }
                    by_end
                        .remove((*end, *start, *kind, device.as_str()))
                        .map_err(db)?;
                }
                if count > 0 && primary.is_empty().map_err(db)? {
                    tx.open_table(METADATA)
                        .map_err(db)?
                        .insert("longest_stretch_ms", 0)
                        .map_err(db)?;
                }
            }
            if count > 0 {
                tx.commit().map_err(db)?;
            }
            Ok(count)
        })?;
        self.record_pruned(count);
        Ok(count)
    }
}

fn longest_stretch(table: &impl ReadableTable<&'static str, u64>) -> Result<i64, Error> {
    table
        .get("longest_stretch_ms")
        .map_err(db)?
        .and_then(|value| i64::try_from(value.value()).ok())
        .ok_or(Error::InconsistentIndex)
}

pub(super) fn validate(stretch: &Stretch) -> Result<i64, Error> {
    let duration = stretch
        .end_ms
        .checked_sub(stretch.start_ms)
        .ok_or(Error::InvalidStretch)?;
    if !(0..=MAX_STRETCH_DURATION_MS).contains(&duration)
        || stretch.device.is_empty()
        || stretch.device.len() > MAX_DEVICE_BYTES
        || stretch.device.contains('\0')
    {
        return Err(Error::InvalidStretch);
    }
    let rate = |value: f64| value.is_finite() && value >= 0.0;
    let valid = match &stretch.reading {
        Reading::Mount { .. } => true,
        Reading::Interface {
            rx_bytes_per_sec,
            tx_bytes_per_sec,
        } => rate(*rx_bytes_per_sec) && rate(*tx_bytes_per_sec),
    };
    if !valid {
        return Err(Error::InvalidStretch);
    }
    Ok(duration)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_schema_one_adds_aggregate_table_and_preserves_detail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.redb");
        let limit = NonZeroU64::new(10).unwrap();
        let store = MetricsStore::create(&path, limit).unwrap();
        let reading = Reading::Mount {
            used_bytes: 1_024,
            total_bytes: 4_096,
        };
        store
            .store_batch(&[Stretch {
                start_ms: 15,
                end_ms: 30,
                device: "/".into(),
                reading: reading.clone(),
            }])
            .unwrap();
        store
            .with_write_tx(|tx| {
                tx.delete_table(SAMPLES).map_err(db)?;
                tx.open_table(METADATA)
                    .map_err(db)?
                    .insert("schema", 1)
                    .map_err(db)?;
                tx.commit().map_err(db)
            })
            .unwrap();
        drop(store);
        let store = MetricsStore::open(&path, limit).unwrap();
        assert_eq!(store.oldest_sample().unwrap(), None);
        let query = HistoryQuery::new(0, 100, 100, &[0]).unwrap();
        assert_eq!(
            store.history(query).unwrap()[0].readings,
            [("/".into(), reading)],
        );
    }

    #[test]
    fn oversized_stretch_duration_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.redb");
        let store = MetricsStore::create(&path, NonZeroU64::new(10).unwrap()).unwrap();
        let bad = Stretch {
            start_ms: 0,
            end_ms: MAX_STRETCH_DURATION_MS + 1,
            device: "/".into(),
            reading: Reading::Mount {
                used_bytes: 1,
                total_bytes: 2,
            },
        };
        assert!(matches!(
            store.store_batch(&[bad]),
            Err(Error::InvalidStretch)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn opening_a_symlink_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.redb");
        let link = dir.path().join("link.redb");
        drop(MetricsStore::create(&real, NonZeroU64::new(10).unwrap()).unwrap());
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(matches!(
            MetricsStore::open(&link, NonZeroU64::new(10).unwrap()),
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::InvalidInput
        ));
    }
}
