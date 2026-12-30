use redb::{ReadableTable, ReadableTableMetadata, TableDefinition};
use rkyv::{Archive, Deserialize, Serialize, rancor};

use super::{
    Error, HistoryQuery, MAX_HISTORY_BUCKETS, MAX_WRITE_BATCH, MetricsStore, Reading, Stretch,
    archive, history::FloatMean, store::db,
};

pub(super) const SAMPLES: TableDefinition<i64, &[u8]> = TableDefinition::new("aggregate_samples");
const MAX_SAMPLES: u64 = 1_600_000;
const MAX_SAMPLE_SCAN: usize = 600_000;
const MAGIC: &[u8; 4] = b"SBMA";
const MEASUREMENTS: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Aggregate {
    pub cpu_percent: f64,
    pub memory_percent: f64,
    pub disk_percent: f64,
    pub swap_percent: Option<f64>,
    /// Receive and transmit byte counters, and corresponding rates.
    pub network_bytes: Option<[u64; 2]>,
    pub network_rate: [Option<f64>; 2],
    /// Read and written byte counters, and corresponding rates.
    pub diskio_bytes: Option<[u64; 2]>,
    pub diskio_rate: [Option<f64>; 2],
}

impl Aggregate {
    fn measurements(self) -> [Option<f64>; MEASUREMENTS] {
        [
            Some(self.cpu_percent),
            Some(self.memory_percent),
            Some(self.disk_percent),
            self.swap_percent,
            self.network_rate[0],
            self.network_rate[1],
            self.diskio_rate[0],
            self.diskio_rate[1],
        ]
    }

    fn from_measurements(values: [Option<f64>; MEASUREMENTS]) -> Result<Self, Error> {
        let [
            Some(cpu),
            Some(memory),
            Some(disk),
            swap,
            rx,
            tx,
            read,
            write,
        ] = values
        else {
            return Err(Error::InvalidSample);
        };
        if [Some(cpu), Some(memory), Some(disk), swap]
            .into_iter()
            .flatten()
            .any(|value| !(0.0..=100.0).contains(&value))
            || [rx, tx, read, write]
                .into_iter()
                .flatten()
                .any(|value| !value.is_finite() || value < 0.0)
        {
            return Err(Error::InvalidSample);
        }
        Ok(Self {
            cpu_percent: cpu,
            memory_percent: memory,
            disk_percent: disk,
            swap_percent: swap,
            network_rate: [rx, tx],
            diskio_rate: [read, write],
            ..Self::default()
        })
    }
}

#[derive(Debug, PartialEq)]
pub struct HistoryPoint {
    pub timestamp_ms: i64,
    pub aggregate: Aggregate,
    pub detail: Vec<(String, Reading)>,
}

/// Legacy v1 layout (10 measurements including temperature & battery) kept for
/// backwards-compatible reads of existing v2 Monitor databases.
#[derive(Archive, Deserialize, Serialize)]
struct AggregateV1 {
    measurements: [Option<f64>; 10],
    network_bytes: Option<[u64; 2]>,
    diskio_bytes: Option<[u64; 2]>,
}

#[derive(Archive, Deserialize, Serialize)]
struct AggregateV2 {
    /// CPU, memory, disk, swap, network RX/TX, disk read/write.
    measurements: [Option<f64>; MEASUREMENTS],
    network_bytes: Option<[u64; 2]>,
    diskio_bytes: Option<[u64; 2]>,
}

fn encode(sample: Aggregate) -> Result<Vec<u8>, Error> {
    let measurements = sample.measurements();
    Aggregate::from_measurements(measurements)?;
    let archived = rkyv::to_bytes::<rancor::Error>(&AggregateV2 {
        measurements,
        network_bytes: sample.network_bytes,
        diskio_bytes: sample.diskio_bytes,
    })
    .map_err(|_| Error::Archive)?;
    archive::wrap_version(MAGIC, archive::VERSION_V2, &archived)
}

fn decode(stored: &[u8]) -> Result<Aggregate, Error> {
    let (version, aligned) = archive::unwrap_version(MAGIC, stored)?;
    let (measurements, network_bytes, diskio_bytes) = match version {
        archive::VERSION_V2 => {
            let stored = rkyv::from_bytes::<AggregateV2, rancor::Error>(&aligned)
                .map_err(|_| Error::Archive)?;
            (
                stored.measurements,
                stored.network_bytes,
                stored.diskio_bytes,
            )
        }
        archive::VERSION_V1 => {
            let stored = rkyv::from_bytes::<AggregateV1, rancor::Error>(&aligned)
                .map_err(|_| Error::Archive)?;
            let m = stored.measurements;
            (
                [m[0], m[1], m[2], m[3], m[6], m[7], m[8], m[9]],
                stored.network_bytes,
                stored.diskio_bytes,
            )
        }
        _ => return Err(Error::Version),
    };
    let mut sample = Aggregate::from_measurements(measurements)?;
    sample.network_bytes = network_bytes;
    sample.diskio_bytes = diskio_bytes;
    Ok(sample)
}

impl MetricsStore {
    pub fn store_sample(&self, timestamp_ms: i64, sample: Aggregate) -> Result<(), Error> {
        self.store_frame(timestamp_ms, sample, &[])
    }

    /// Publish the aggregate sample and all device extensions atomically.
    pub fn store_frame(
        &self,
        timestamp_ms: i64,
        sample: Aggregate,
        stretches: &[Stretch],
    ) -> Result<(), Error> {
        self.with_write_tx(|tx| {
            {
                let mut table = tx.open_table(SAMPLES).map_err(db)?;
                let old = table
                    .get(timestamp_ms)
                    .map_err(db)?
                    .map(|entry| decode(entry.value()))
                    .transpose()?;
                match old {
                    Some(previous) if previous != sample => return Err(Error::ConflictingSample),
                    Some(_) => {}
                    None => {
                        if table.len().map_err(db)? >= MAX_SAMPLES {
                            return Err(Error::Capacity);
                        }
                        let archived = encode(sample)?;
                        table
                            .insert(timestamp_ms, archived.as_slice())
                            .map_err(db)?;
                    }
                }
            }
            self.write_stretches(&tx, stretches)?;
            tx.commit().map_err(db)
        })
    }

    pub fn oldest_sample(&self) -> Result<Option<i64>, Error> {
        self.with_read(|tx| {
            let table = tx.open_table(SAMPLES).map_err(db)?;
            let row = table.first().map_err(db)?;
            Ok(row.map(|(key, _value)| key.value()))
        })
    }

    pub fn sample_history(
        &self,
        from_ms: i64,
        to_ms: i64,
        width_ms: i64,
        limit: usize,
    ) -> Result<Vec<HistoryPoint>, Error> {
        if to_ms <= from_ms || width_ms <= 0 || !(2..=MAX_HISTORY_BUCKETS).contains(&limit) {
            return Err(Error::InvalidRange);
        }
        self.with_read(|tx| {
            let table = tx.open_table(SAMPLES).map_err(db)?;
            let mut buckets = Vec::<Bucket>::with_capacity(limit);
            let mut scanned = 0usize;
            for row in table.range(from_ms..=to_ms).map_err(db)? {
                scanned += 1;
                if scanned > MAX_SAMPLE_SCAN {
                    return Err(Error::Capacity);
                }
                let (time, stored) = row.map_err(db)?;
                let time = time.value();
                let start = time
                    .checked_sub(time.rem_euclid(width_ms))
                    .ok_or(Error::InvalidRange)?;
                if buckets.last().is_none_or(|item| item.start_ms != start) {
                    if buckets.len() == limit {
                        return Err(Error::Capacity);
                    }
                    buckets.push(Bucket::new(start, time));
                }
                buckets
                    .last_mut()
                    .expect("current history bucket")
                    .add(decode(stored.value())?);
            }
            let starts: Vec<_> = buckets.iter().map(|bucket| bucket.start_ms).collect();
            let detail = Self::detail(tx, HistoryQuery::new(from_ms, to_ms, width_ms, &starts)?)?;
            buckets
                .into_iter()
                .zip(detail)
                .map(|(bucket, detail)| {
                    Ok(HistoryPoint {
                        timestamp_ms: bucket.first_ms,
                        aggregate: Aggregate::from_measurements(
                            bucket.mean.map(FloatMean::finish),
                        )?,
                        detail: detail.readings,
                    })
                })
                .collect()
        })
    }

    pub fn prune_samples_before(&self, cutoff_ms: i64, limit: usize) -> Result<usize, Error> {
        if !(1..=MAX_WRITE_BATCH).contains(&limit) {
            return Err(Error::Capacity);
        }
        let removed = self.with_write_tx(|tx| {
            let removed;
            {
                let mut table = tx.open_table(SAMPLES).map_err(db)?;
                let keys = table
                    .range(..cutoff_ms)
                    .map_err(db)?
                    .take(limit)
                    .map(|row| row.map(|(key, _)| key.value()).map_err(db))
                    .collect::<Result<Vec<_>, _>>()?;
                for key in &keys {
                    table.remove(key).map_err(db)?;
                }
                removed = keys.len();
            }
            if removed > 0 {
                tx.commit().map_err(db)?;
            }
            Ok(removed)
        })?;
        self.record_pruned(removed);
        Ok(removed)
    }
}

struct Bucket {
    start_ms: i64,
    first_ms: i64,
    mean: [FloatMean; MEASUREMENTS],
}

impl Bucket {
    fn new(start_ms: i64, first_ms: i64) -> Self {
        Self {
            start_ms,
            first_ms,
            mean: Default::default(),
        }
    }

    fn add(&mut self, sample: Aggregate) {
        for (mean, value) in self.mean.iter_mut().zip(sample.measurements()) {
            if let Some(value) = value {
                mean.add(value, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_preserves_full_counters_and_unavailable_rates() {
        let sample = Aggregate {
            network_bytes: Some([u64::MAX, (1 << 54) + 1]),
            network_rate: [None, Some(0.0)],
            ..Aggregate::default()
        };
        let record = encode(sample).unwrap();
        assert_eq!(decode(&record).unwrap(), sample);
        assert!(matches!(
            decode(&record[..record.len() - 1]),
            Err(Error::Archive)
        ));
        assert!(matches!(
            encode(Aggregate {
                cpu_percent: f64::NAN,
                ..sample
            }),
            Err(Error::InvalidSample)
        ));
    }

    #[test]
    fn decodes_legacy_v1_aggregate_by_dropping_temp_and_battery() {
        let legacy = AggregateV1 {
            measurements: [
                Some(25.0),
                Some(50.0),
                Some(75.0),
                Some(10.0),
                Some(55.5),
                Some(88.0),
                Some(1024.0),
                Some(2048.0),
                Some(4096.0),
                Some(8192.0),
            ],
            network_bytes: Some([10, 20]),
            diskio_bytes: Some([30, 40]),
        };
        let bytes = rkyv::to_bytes::<rancor::Error>(&legacy).unwrap();
        let envelope = archive::wrap_version(MAGIC, archive::VERSION_V1, &bytes).unwrap();
        assert_eq!(
            decode(&envelope).unwrap(),
            Aggregate {
                cpu_percent: 25.0,
                memory_percent: 50.0,
                disk_percent: 75.0,
                swap_percent: Some(10.0),
                network_bytes: Some([10, 20]),
                network_rate: [Some(1024.0), Some(2048.0)],
                diskio_bytes: Some([30, 40]),
                diskio_rate: [Some(4096.0), Some(8192.0)],
            }
        );
    }
}
