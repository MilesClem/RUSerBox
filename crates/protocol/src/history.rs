use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct MetricsHistoryPoint {
    pub timestamp: String,
    pub cpu: f64,
    pub memory: f64,
    pub swap: Option<f64>,
    pub disk: f64,
    /// Each rate is null when the bucket has no comparable measurements.
    pub net_rx_speed: Option<f64>,
    pub net_tx_speed: Option<f64>,
    pub diskio_read_speed: Option<f64>,
    pub diskio_write_speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounts: Vec<MetricsHistoryMount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ifaces: Vec<MetricsHistoryIface>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MetricsHistoryMount {
    pub mount: String,
    pub used: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MetricsHistoryIface {
    pub name: String,
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
}
