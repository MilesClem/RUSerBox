//! Portable remote status, service, libvirt, and Zellij parsing library.
//!
//! Pure parsing without I/O: callers execute the generated POSIX probes over
//! verified SSH channels (or sample local Linux procfs/sysfs in the Monitor)
//! and pass raw command outputs into the stateless parsers here.

pub mod arm;
pub mod bsd;
pub mod commands;
pub mod common;
pub mod fs_entry;
pub mod libvirt;
pub mod linux;
pub mod output;
pub mod script;
pub mod service;
pub mod storage;
pub mod types;
pub mod zellij;

use std::collections::HashMap;
use types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SystemType {
    Linux,
    /// BSD family, including macOS.
    Bsd,
}

/// Parsed data from one collection round.
///
/// `None` and empty fields indicate that the corresponding probe was unavailable
/// or its output could not be parsed. A failure in one segment does not discard
/// other segments.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ServerStatus {
    pub cpu: Vec<CpuCore>,
    /// CPU model → logical core count (keeping first-seen order).
    pub cpu_brand: Vec<(String, u32)>,
    pub mem: Option<Memory>,
    pub swap: Option<Swap>,
    /// Active swap areas on Linux (`/proc/swaps`), sizes in bytes.
    pub swap_areas: Vec<SwapArea>,
    pub disks: Vec<Disk>,
    /// Block device hierarchy (`lsblk`), sizes in bytes.
    pub block_devices: Vec<BlockDevice>,
    pub net: Vec<NetIface>,
    pub temps: Temperatures,
    pub conn: Option<Conn>,
    pub uptime: Option<String>,
    pub sys: Option<String>,
    pub os_id: Option<String>,
    pub os_id_like: Vec<String>,
    pub host: Option<String>,
    pub ips: Vec<String>,
    pub diskio: Vec<DiskIoPiece>,
    pub batteries: Vec<Battery>,
    pub gpus: Vec<GpuItem>,
}

/// Options that affect status parsing.
#[derive(Debug, Clone, Copy)]
pub struct ParseOptions {
    /// Divisor applied to temperature readings. Linux thermal zones report
    /// millidegrees Celsius (`1000.0`); direct Celsius readings use `1.0`.
    pub temp_divisor: f64,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            temp_divisor: 1000.0,
        }
    }
}

/// Parses raw command output keyed by the identifiers in [`commands`].
pub fn parse_status(system: SystemType, raw: &HashMap<String, String>) -> ServerStatus {
    parse_status_opts(system, raw, ParseOptions::default())
}

pub fn parse_status_opts(
    system: SystemType,
    raw: &HashMap<String, String>,
    opts: ParseOptions,
) -> ServerStatus {
    let get = |key: &str| raw.get(key).map(String::as_str).unwrap_or("");
    let mut status = ServerStatus {
        uptime: common::parse_uptime(get(commands::UPTIME)),
        host: common::parse_hostname(get(commands::HOST)),
        ips: common::parse_ips(get(commands::IP)),
        ..ServerStatus::default()
    };

    match system {
        SystemType::Linux => {
            status.cpu = linux::parse_cpu(get(commands::CPU));
            status.cpu_brand = linux::parse_cpu_brand(get(commands::CPU_BRAND));
            status.mem = linux::parse_mem(get(commands::MEM));
            status.swap = linux::parse_swap(get(commands::MEM));
            status.swap_areas = linux::parse_swap_areas(get(commands::MEM));
            status.disks = linux::parse_disk(get(commands::DISK));
            status.block_devices = linux::parse_block_devices(get(commands::DISK));
            status.net = linux::parse_net(get(commands::NET));
            status.temps = linux::parse_temps(
                get(commands::TEMP_TYPE),
                get(commands::TEMP_VAL),
                opts.temp_divisor,
            );
            status.conn = linux::parse_conn(get(commands::CONN));
            status.sys = common::parse_sys_version(get(commands::SYS));
            status.os_id = common::parse_os_id(get(commands::SYS));
            status.os_id_like = common::parse_os_id_like(get(commands::SYS));
            status.diskio = linux::parse_diskio(get(commands::DISKIO));
            status.batteries = linux::parse_batteries(get(commands::BATTERY), true);
        }
        SystemType::Bsd => {
            status.cpu = bsd::parse_cpu(get(commands::CPU));
            status.cpu_brand = bsd::parse_cpu_brand(get(commands::CPU_BRAND));
            status.mem = bsd::parse_mem(get(commands::MEM));
            status.disks = bsd::parse_disk(get(commands::DISK));
            status.net = bsd::parse_net(get(commands::NET));
            status.sys = common::parse_hostname(get(commands::SYS));
        }
    }

    status
}
