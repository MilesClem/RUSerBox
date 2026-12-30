use rkyv::{Archive, Deserialize, Serialize, rancor, util::AlignedVec};

use super::{Error, Reading};

const HEADER: usize = 12;
const MAGIC: &[u8; 4] = b"SBMH";
pub(super) const VERSION_V1: u16 = 1;
pub(super) const VERSION_V2: u16 = 2;
const MAX_ARCHIVE: usize = 8 * 1024;

#[derive(Archive, Deserialize, Serialize)]
struct StretchV1 {
    end_ms: i64,
    reading: ReadingV1,
}

#[derive(Archive, Deserialize, Serialize)]
enum ReadingV1 {
    Mount {
        used_bytes: u64,
        total_bytes: u64,
    },
    Interface {
        rx_bytes_per_sec: f64,
        tx_bytes_per_sec: f64,
    },
    Gpu {
        name: String,
        usage_percent: Option<f64>,
        memory_used_mib: Option<u64>,
        memory_total_mib: Option<u64>,
    },
    Temperature {
        celsius: f64,
    },
}

#[derive(Archive, Deserialize, Serialize)]
struct StretchV2 {
    end_ms: i64,
    reading: ReadingV2,
}

#[derive(Archive, Deserialize, Serialize)]
enum ReadingV2 {
    Mount {
        used_bytes: u64,
        total_bytes: u64,
    },
    Interface {
        rx_bytes_per_sec: f64,
        tx_bytes_per_sec: f64,
    },
}

impl From<&Reading> for ReadingV2 {
    fn from(value: &Reading) -> Self {
        match value {
            Reading::Mount {
                used_bytes,
                total_bytes,
            } => Self::Mount {
                used_bytes: *used_bytes,
                total_bytes: *total_bytes,
            },
            Reading::Interface {
                rx_bytes_per_sec,
                tx_bytes_per_sec,
            } => Self::Interface {
                rx_bytes_per_sec: *rx_bytes_per_sec,
                tx_bytes_per_sec: *tx_bytes_per_sec,
            },
        }
    }
}

impl From<ReadingV2> for Reading {
    fn from(value: ReadingV2) -> Self {
        match value {
            ReadingV2::Mount {
                used_bytes,
                total_bytes,
            } => Self::Mount {
                used_bytes,
                total_bytes,
            },
            ReadingV2::Interface {
                rx_bytes_per_sec,
                tx_bytes_per_sec,
            } => Self::Interface {
                rx_bytes_per_sec,
                tx_bytes_per_sec,
            },
        }
    }
}

pub(super) fn encode(end_ms: i64, reading: &Reading) -> Result<Vec<u8>, Error> {
    let record = StretchV2 {
        end_ms,
        reading: reading.into(),
    };
    let archive = rkyv::to_bytes::<rancor::Error>(&record).map_err(|_| Error::Archive)?;
    wrap_version(MAGIC, VERSION_V2, &archive)
}

pub(super) fn wrap_version(
    magic: &[u8; 4],
    version: u16,
    archive: &[u8],
) -> Result<Vec<u8>, Error> {
    if archive.len() > MAX_ARCHIVE {
        return Err(Error::Archive);
    }
    let mut envelope = Vec::with_capacity(HEADER + archive.len());
    envelope.extend_from_slice(magic);
    envelope.extend_from_slice(&version.to_le_bytes());
    envelope.extend_from_slice(&[0, 0]);
    envelope.extend_from_slice(&(archive.len() as u32).to_le_bytes());
    envelope.extend_from_slice(archive);
    Ok(envelope)
}

pub(super) fn decode(envelope: &[u8]) -> Result<(i64, Reading), Error> {
    let (version, aligned) = unwrap_version(MAGIC, envelope)?;
    match version {
        VERSION_V2 => {
            let record = rkyv::from_bytes::<StretchV2, rancor::Error>(&aligned)
                .map_err(|_| Error::Archive)?;
            Ok((record.end_ms, record.reading.into()))
        }
        VERSION_V1 => {
            let record = rkyv::from_bytes::<StretchV1, rancor::Error>(&aligned)
                .map_err(|_| Error::Archive)?;
            let reading = match record.reading {
                ReadingV1::Mount {
                    used_bytes,
                    total_bytes,
                } => Reading::Mount {
                    used_bytes,
                    total_bytes,
                },
                ReadingV1::Interface {
                    rx_bytes_per_sec,
                    tx_bytes_per_sec,
                } => Reading::Interface {
                    rx_bytes_per_sec,
                    tx_bytes_per_sec,
                },
                ReadingV1::Gpu { .. } | ReadingV1::Temperature { .. } => {
                    return Err(Error::InconsistentIndex);
                }
            };
            Ok((record.end_ms, reading))
        }
        _ => Err(Error::Version),
    }
}

/// Decodes end_ms for any v1 or v2 stretch envelope (used during v2 -> v3 migration).
pub(super) fn decode_end_ms(envelope: &[u8]) -> Result<i64, Error> {
    let (version, aligned) = unwrap_version(MAGIC, envelope)?;
    match version {
        VERSION_V2 => rkyv::from_bytes::<StretchV2, rancor::Error>(&aligned)
            .map(|record| record.end_ms)
            .map_err(|_| Error::Archive),
        VERSION_V1 => rkyv::from_bytes::<StretchV1, rancor::Error>(&aligned)
            .map(|record| record.end_ms)
            .map_err(|_| Error::Archive),
        _ => Err(Error::Version),
    }
}

pub(super) fn unwrap_version(
    magic: &[u8; 4],
    envelope: &[u8],
) -> Result<(u16, AlignedVec<16>), Error> {
    if envelope.len() < HEADER || &envelope[..4] != magic {
        return Err(Error::Archive);
    }
    if envelope[6..8] != [0, 0] {
        return Err(Error::Version);
    }
    let version = u16::from_le_bytes(envelope[4..6].try_into().unwrap());
    if !matches!(version, VERSION_V1 | VERSION_V2) {
        return Err(Error::Version);
    }
    let size = u32::from_le_bytes(envelope[8..HEADER].try_into().unwrap()) as usize;
    if size > MAX_ARCHIVE || size != envelope.len() - HEADER {
        return Err(Error::Archive);
    }
    let mut aligned = AlignedVec::<16>::with_capacity(size);
    aligned.extend_from_slice(&envelope[HEADER..]);
    Ok((version, aligned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_validates_length_version_and_archive() {
        let reading = Reading::Interface {
            rx_bytes_per_sec: 1200.0,
            tx_bytes_per_sec: 450.0,
        };
        let data = encode(42, &reading).unwrap();
        assert_eq!(decode(&data).unwrap(), (42, reading));
        assert!(matches!(
            decode(&data[..data.len() - 1]),
            Err(Error::Archive)
        ));
        let mut invalid = data.clone();
        invalid[4] = 9;
        assert!(matches!(decode(&invalid), Err(Error::Version)));
        let mut invalid = data;
        invalid[HEADER..].fill(0xff);
        assert!(matches!(decode(&invalid), Err(Error::Archive)));
    }
}
