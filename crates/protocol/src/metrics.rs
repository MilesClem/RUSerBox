//! Live measurements and exact cumulative counters from Monitor protocol 3.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct StatusSummary {
    pub name: String,
    pub cpu: String,
    pub memory: String,
    pub disk: String,
    pub network: String,
    pub timestamp: String,
}

#[derive(Serialize, Deserialize)]
pub struct LiveMetrics {
    pub timestamp: String,
    pub server_name: String,
    pub cpu_usage: f64,
    pub cpu_cores: Vec<CpuReading>,
    pub memory: Usage,
    pub swap: Usage,
    pub disk: Usage,
    pub disk_details: Vec<MountReading>,
    pub network: NetworkCounters,
    pub ifaces: Vec<InterfaceReading>,
    pub diskio: Vec<DiskIoCounters>,
    pub sys: Option<String>,
    pub uptime: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct CpuReading {
    pub used: u64,
    pub total: u64,
    pub usage_percent: Option<f64>,
}

#[derive(Serialize, Deserialize)]
pub struct Usage {
    pub total: u64,
    pub used: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free: Option<u64>,
    pub usage_percent: f64,
}

#[derive(Serialize, Deserialize)]
pub struct MountReading {
    pub path: String,
    pub mount: String,
    pub fs_type: Option<String>,
    pub used: u64,
    pub total: u64,
    pub usage_percent: f64,
}

#[derive(Serialize, Deserialize)]
pub struct NetworkCounters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_bytes_exact: String,
    pub tx_bytes_exact: String,
}

impl NetworkCounters {
    pub fn new(rx_bytes: u64, tx_bytes: u64) -> Self {
        Self {
            rx_bytes,
            tx_bytes,
            rx_bytes_exact: rx_bytes.to_string(),
            tx_bytes_exact: tx_bytes.to_string(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct InterfaceReading {
    pub name: String,
    #[serde(flatten)]
    pub counters: NetworkCounters,
}

#[derive(Serialize, Deserialize)]
pub struct DiskIoCounters {
    pub dev: String,
    pub sectors_read: i64,
    pub sectors_write: i64,
    pub sectors_read_exact: String,
    pub sectors_write_exact: String,
}

#[derive(Serialize, Deserialize)]
pub struct Velocity {
    pub timestamp: String,
    pub network: NetworkVelocity,
    pub cpu_usage_percent: Option<f32>,
    pub is_ready: bool,
}

#[derive(Serialize, Deserialize)]
pub struct NetworkVelocity {
    pub rx_speed: Option<f64>,
    pub tx_speed: Option<f64>,
    pub rx_speed_formatted: Option<String>,
    pub tx_speed_formatted: Option<String>,
    pub rx_total: Option<u64>,
    pub tx_total: Option<u64>,
}

#[derive(Serialize, Deserialize)]
pub struct VelocityPoint {
    pub timestamp: String,
    pub network_rx_speed: Option<f64>,
    pub network_tx_speed: Option<f64>,
    pub cpu_usage_percent: Option<f32>,
}
