//! Structured remote telemetry types and `dust`-inspired filesystem/mount aggregation.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Upper bound on reported logical CPU cores to bound allocation on untrusted output.
pub const MAX_CPU_CORES: u64 = 4096;

/// Cumulative CPU ticks of one logical core (or summary `"cpu"`), or instantaneous
/// percentage pseudo-ticks on BSD/macOS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuCore {
    pub id: String,
    pub user: u64,
    pub sys: u64,
    pub nice: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
}

impl CpuCore {
    pub fn total(&self) -> u64 {
        self.user
            .saturating_add(self.sys)
            .saturating_add(self.nice)
            .saturating_add(self.idle)
            .saturating_add(self.iowait)
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
    }
}

/// CPU usage percentage (`0.0..=100.0`) between two cumulative readings.
pub fn cpu_used_percent(pre: &CpuCore, now: &CpuCore) -> f64 {
    let total_delta = now.total() as i64 - pre.total() as i64;
    if total_delta <= 0 {
        return 0.0;
    }
    let idle_delta = now.idle as i64 - pre.idle as i64;
    let idle_ratio = idle_delta as f64 / total_delta as f64;
    if !idle_ratio.is_finite() {
        0.0
    } else {
        (100.0 - idle_ratio * 100.0).clamp(0.0, 100.0)
    }
}

/// Physical memory summary in KiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub total: u64,
    pub free: u64,
    pub avail: u64,
}

impl Memory {
    pub fn avail_percent(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        let avail = if self.avail == 0 {
            self.free
        } else {
            self.avail
        };
        avail as f64 / self.total as f64
    }

    pub fn used_percent(&self) -> f64 {
        1.0 - self.avail_percent()
    }
}

/// Aggregate swap usage in KiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Swap {
    pub total: u64,
    pub free: u64,
    pub cached: u64,
}

impl Swap {
    pub fn used_percent(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            1.0 - self.free as f64 / self.total as f64
        }
    }
}

/// Active swap area from `/proc/swaps`, sizes in bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapArea {
    pub path: String,
    pub kind: String,
    pub size: u64,
    pub used: u64,
    pub priority: i32,
}

/// Hardware block device tree node from `lsblk`, sizes in bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDevice {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub model: Option<String>,
    pub size: u64,
    pub tran: Option<String>,
    pub fs_type: Option<String>,
    pub mount: Option<String>,
    pub in_use: bool,
    pub children: Vec<BlockDevice>,
}

/// Mounted filesystem or block-backed storage entry, sizes in KiB.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    pub path: String,
    pub fs_type: Option<String>,
    pub mount: String,
    pub used_percent: u32,
    pub used: u64,
    pub size: u64,
    pub avail: u64,
    pub name: Option<String>,
    pub kname: Option<String>,
    pub uuid: Option<String>,
    pub children: Vec<Disk>,
}

/// Classify whether a `df` `(source, mount)` pair represents user-visible storage,
/// filtering kernel virtual mounts, container overlays, read-only package mounts,
/// and ephemeral pseudo-filesystems (modeled on `dust` real-disk filtering).
pub fn disk_should_calc(source: &str, mount: &str) -> bool {
    if is_kernel_mount(mount)
        || is_read_only_image_mount(mount)
        || is_swap_mount(mount)
        || is_macos_system_volume(mount)
    {
        return false;
    }
    if source.starts_with("/dev") || source.starts_with("//") || mount.starts_with("/mnt") {
        return true;
    }
    !is_virtual_fs(source)
}

/// Classify whether an explicit filesystem type represents real backing storage.
pub(crate) fn disk_type_should_calc(fs_type: &str, mount: &str) -> bool {
    if is_read_only_image_type(fs_type) || fs_type == "swap" || is_virtual_fs(fs_type) {
        return false;
    }
    disk_should_calc(fs_type, mount)
}

/// Virtual, kernel, memory-backed, and container-overlay filesystem identifiers
/// (aligned with `dust`'s pseudo-filesystem exclusion table).
fn is_virtual_fs(fs: &str) -> bool {
    matches!(
        fs,
        "shm"
            | "tmpfs"
            | "ramfs"
            | "devtmpfs"
            | "devfs"
            | "devpts"
            | "proc"
            | "procfs"
            | "sysfs"
            | "cgroup"
            | "cgroup2"
            | "securityfs"
            | "debugfs"
            | "tracefs"
            | "configfs"
            | "fusectl"
            | "pstore"
            | "efivarfs"
            | "mqueue"
            | "hugetlbfs"
            | "autofs"
            | "binfmt_misc"
            | "nsfs"
            | "bpf"
            | "rpc_pipefs"
            | "nfsd"
            | "portal"
            | "fdescfs"
            | "linprocfs"
            | "linsysfs"
            | "overlay"
            | "overlayfs"
            | "fuse-overlayfs"
            | "fuse.portal"
    )
}

fn is_read_only_image_type(fs_type: &str) -> bool {
    matches!(
        fs_type,
        "squashfs" | "erofs" | "iso9660" | "udf" | "snapfuse" | "fuse.snapfuse"
    )
}

fn is_read_only_image_mount(mount: &str) -> bool {
    [
        "/snap/",
        "/var/lib/snapd/snap/",
        "/private/var/run/com.apple.security.cryptexd/",
        "/private/var/folders/",
    ]
    .iter()
    .any(|p| mount.starts_with(p))
}

fn is_macos_system_volume(mount: &str) -> bool {
    if mount == "/Volumes/Recovery" {
        return true;
    }
    let Some(rest) = mount.strip_prefix("/System/Volumes/") else {
        return false;
    };
    rest != "Data" && !rest.starts_with("Data/")
}

fn is_swap_mount(mount: &str) -> bool {
    mount == "[SWAP]"
}

fn is_kernel_mount(mount: &str) -> bool {
    ["/dev", "/proc", "/sys"]
        .iter()
        .any(|p| mount == *p || mount.strip_prefix(p).is_some_and(|r| r.starts_with('/')))
}

impl Disk {
    pub fn is_storage(&self) -> bool {
        disk_should_calc(&self.path, &self.mount)
            && self
                .fs_type
                .as_deref()
                .is_none_or(|fs_type| disk_type_should_calc(fs_type, &self.mount))
    }

    pub fn is_network(&self) -> bool {
        self.fs_type.as_deref().is_some_and(is_network_type)
            || self.path.starts_with("//")
            || (!self.path.starts_with('/') && self.path.contains(":/"))
    }
}

fn is_network_type(fs_type: &str) -> bool {
    matches!(
        fs_type,
        "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "smbfs"
            | "sshfs"
            | "fuse.sshfs"
            | "9p"
            | "virtiofs"
            | "afs"
            | "ceph"
            | "fuse.ceph"
            | "glusterfs"
            | "fuse.glusterfs"
            | "davfs"
            | "fuse.davfs2"
            | "fuse.rclone"
            | "lustre"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetIface {
    pub device: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

pub fn net_speed(pre: &NetIface, now: &NetIface, seconds: f64) -> Option<(f64, f64)> {
    if seconds <= 0.0 || pre.device != now.device {
        return None;
    }
    let rx = now.rx_bytes.saturating_sub(pre.rx_bytes) as f64 / seconds;
    let tx = now.tx_bytes.saturating_sub(pre.tx_bytes) as f64 / seconds;
    Some((rx, tx))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conn {
    pub max_conn: i64,
    pub fail: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskIoPiece {
    pub dev: String,
    pub sectors_read: i64,
    pub sectors_write: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BatteryStatus {
    Charging,
    Discharging,
    Full,
    Unknown,
}

impl BatteryStatus {
    pub fn parse(status: Option<&str>) -> Self {
        match status {
            Some("Charging") => Self::Charging,
            Some("Discharging") => Self::Discharging,
            Some("Full") => Self::Full,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Battery {
    pub percent: Option<i64>,
    pub status: BatteryStatus,
    pub name: Option<String>,
    pub cycle: Option<i64>,
    pub tech: Option<String>,
}

impl Battery {
    pub fn is_li_poly(&self) -> bool {
        self.tech.as_deref() == Some("Li-poly")
    }
}

/// Vendor-neutral GPU reading populated by Linux DRM discovery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuItem {
    pub id: String,
    pub vendor: String,
    pub name: String,
    pub utilization: Option<f64>,
    pub temperature: Option<i64>,
    pub power: Option<String>,
    pub memory: Option<GpuMem>,
    pub fan_speed: Option<i64>,
    pub clock_speed: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuMem {
    pub total: i64,
    pub used: i64,
    pub unit: String,
    pub processes: Vec<GpuMemProcess>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuMemProcess {
    pub pid: i64,
    pub name: String,
    pub memory: i64,
}

fn apfs_container(disk: &Disk) -> Option<(String, u64, u64)> {
    if !disk
        .fs_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("apfs"))
    {
        return None;
    }
    let container = |device: &str| -> Option<String> {
        let rest = device.strip_prefix("/dev/").unwrap_or(device);
        let rest = rest.strip_prefix("disk")?;
        let digits = rest.find(|c: char| !c.is_ascii_digit())?;
        (digits != 0 && rest[digits..].starts_with('s')).then(|| rest[..digits].to_string())
    };
    let base = container(&disk.path).or_else(|| container(disk.name.as_deref()?))?;
    Some((base, disk.size, disk.avail))
}

fn zfs_pool(disk: &Disk) -> Option<&str> {
    if disk.fs_type.as_deref() != Some("zfs") {
        return None;
    }
    disk.path.split('/').next().filter(|p| !p.is_empty())
}

/// Collects mounted storage volumes across `disks` and nested `children`,
/// excluding pseudo/ephemeral filesystems and deduplicating shared backing
/// devices/UUIDs (`dust`-style).
pub fn unique_storage_disks(disks: &[Disk], count_network: bool) -> Vec<&Disk> {
    fn visit<'a>(
        disk: &'a Disk,
        count_network: bool,
        seen_uuids: &mut HashSet<&'a str>,
        seen_devices: &mut HashSet<(&'a str, &'a str)>,
        seen_mounts: &mut HashSet<&'a str>,
        out: &mut Vec<&'a Disk>,
    ) {
        if disk.is_storage()
            && (count_network || !disk.is_network())
            && !disk.mount.is_empty()
            && disk.size > 0
            && seen_mounts.insert(disk.mount.as_str())
        {
            let is_shared_pool = apfs_container(disk).is_some() || zfs_pool(disk).is_some();
            let uuid_dup = !is_shared_pool
                && disk
                    .uuid
                    .as_deref()
                    .filter(|u| !u.is_empty())
                    .is_some_and(|u| !seen_uuids.insert(u));
            let dev_dup = !is_shared_pool
                && !seen_devices.insert((
                    disk.path.as_str(),
                    disk.kname.as_deref().unwrap_or("unknown"),
                ));
            if !uuid_dup && !dev_dup {
                out.push(disk);
            }
        }
        for child in &disk.children {
            visit(
                child,
                count_network,
                seen_uuids,
                seen_devices,
                seen_mounts,
                out,
            );
        }
    }

    let mut seen_uuids = HashSet::new();
    let mut seen_devices = HashSet::new();
    let mut seen_mounts = HashSet::new();
    let mut out = Vec::new();
    for disk in disks {
        visit(
            disk,
            count_network,
            &mut seen_uuids,
            &mut seen_devices,
            &mut seen_mounts,
            &mut out,
        );
    }
    out
}

/// Aggregate `(used, size)` in KiB across distinct backing filesystems/pools.
pub fn disk_usage(disks: &[Disk], count_network: bool) -> (u64, u64) {
    let total = disk_total(disks, count_network);
    (total.used, total.size)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskTotal {
    pub used: u64,
    pub size: u64,
    pub avail: u64,
}

/// `dust`-style backing-device / shared-pool capacity deduplication:
/// - APFS volumes sharing a container count once by container ID.
/// - ZFS datasets sharing a pool sum dataset used space against shared pool free space.
/// - Btrfs subvolumes & bind mounts sharing the same UUID or `(path, kname)` backing device
///   count once instead of multiplying physical capacity.
pub fn disk_total(disks: &[Disk], count_network: bool) -> DiskTotal {
    #[derive(Default)]
    struct Tally {
        seen_devices: HashSet<String>,
        seen_uuids: HashSet<String>,
        containers: HashSet<String>,
        pools: Vec<(String, u64, u64)>,
        used: u64,
        size: u64,
        avail: u64,
    }

    fn visit(disk: &Disk, count_network: bool, t: &mut Tally) {
        if !disk.is_storage() || (!count_network && disk.is_network()) {
            return;
        }
        if let Some((container, size, avail)) = apfs_container(disk) {
            if t.containers.insert(container) {
                t.used = t.used.saturating_add(size.saturating_sub(avail));
                t.size = t.size.saturating_add(size);
                t.avail = t.avail.saturating_add(avail);
            }
            return;
        }
        if let Some(pool) = zfs_pool(disk) {
            match t.pools.iter_mut().find(|(p, _, _)| p == pool) {
                Some((_, used, avail)) => {
                    *used = used.saturating_add(disk.used);
                    *avail = (*avail).max(disk.avail);
                }
                None => t.pools.push((pool.to_string(), disk.used, disk.avail)),
            }
            return;
        }
        let uuid_dup = disk
            .uuid
            .as_ref()
            .filter(|u| !u.is_empty())
            .is_some_and(|u| !t.seen_uuids.insert(u.clone()));
        let dev_key = format!(
            "{}:{}",
            disk.path,
            disk.kname.as_deref().unwrap_or("unknown")
        );
        if !uuid_dup && t.seen_devices.insert(dev_key) {
            t.used = t.used.saturating_add(disk.used);
            t.size = t.size.saturating_add(disk.size);
            t.avail = t.avail.saturating_add(disk.avail);
        }
        if disk.used != 0 || disk.size != 0 {
            return;
        }
        for child in &disk.children {
            visit(child, count_network, t);
        }
    }

    let mut t = Tally::default();
    for disk in disks {
        visit(disk, count_network, &mut t);
    }
    for (_, used, avail) in &t.pools {
        t.used = t.used.saturating_add(*used);
        t.size = t.size.saturating_add(used.saturating_add(*avail));
        t.avail = t.avail.saturating_add(*avail);
    }
    DiskTotal {
        used: t.used,
        size: t.size,
        avail: t.avail,
    }
}

/// Temperature readings in degrees Celsius keyed by sensor name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Temperatures(pub BTreeMap<String, f64>);

const CPU_TEMP_KEYS: [&str; 6] = [
    "x86_pkg_temp",
    "coretemp",
    "k10temp",
    "zenpower",
    "cpu_thermal",
    "soc",
];

impl Temperatures {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Prefer a CPU package/die temperature sensor when available, otherwise the first reading.
    pub fn first(&self) -> Option<f64> {
        for key in CPU_TEMP_KEYS {
            if let Some(v) = self.0.get(key) {
                return Some(*v);
            }
        }
        self.0.values().next().copied()
    }
}
