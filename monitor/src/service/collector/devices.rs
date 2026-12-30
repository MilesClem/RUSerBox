use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use ruserbox_monitor::metrics::{INTERFACE_FLOOR_BPS, Reading};
use ruserbox_protocol::metrics::MountReading;
use ruserbox_remote::{ServerStatus, types::Disk};

use super::{counters, percent};

/// Preserve each mount of the same device. Zero-size unmounted filesystems
/// may be listed in a live snapshot but have no usage history.
pub(super) fn disk_details(disks: &[Disk]) -> Vec<MountReading> {
    fn visit<'a>(
        disks: &'a [Disk],
        seen: &mut BTreeSet<(&'a str, &'a str)>,
        result: &mut Vec<MountReading>,
    ) {
        for disk in disks {
            let listed = disk.size != 0
                || (disk.mount.is_empty()
                    && disk.children.is_empty()
                    && disk
                        .fs_type
                        .as_deref()
                        .is_some_and(|name| !name.ends_with("_member") && name != "crypto_LUKS"));
            if listed && disk.is_storage() && seen.insert((&disk.path, &disk.mount)) {
                result.push(MountReading {
                    path: disk.path.clone(),
                    mount: disk.mount.clone(),
                    fs_type: disk.fs_type.clone(),
                    used: disk.used.saturating_mul(1024),
                    total: disk.size.saturating_mul(1024),
                    usage_percent: percent(disk.used, disk.size),
                });
            }
            visit(&disk.children, seen, result);
        }
    }
    let mut result = Vec::new();
    visit(disks, &mut BTreeSet::new(), &mut result);
    result
}

pub(super) fn readings(
    previous: &ServerStatus,
    now: &ServerStatus,
    elapsed: Duration,
    mounts: &[MountReading],
) -> Vec<(String, Reading)> {
    let mut result = Vec::new();
    if let Some(seconds) = counters::elapsed_seconds(elapsed) {
        let before: BTreeMap<_, _> = previous
            .net
            .iter()
            .map(|iface| (&iface.device, (iface.rx_bytes, iface.tx_bytes)))
            .collect();
        result.extend(now.net.iter().filter_map(|iface| {
            let &(rx, tx) = before.get(&iface.device)?;
            let rx = iface.rx_bytes.checked_sub(rx)? as f64 / seconds;
            let tx = iface.tx_bytes.checked_sub(tx)? as f64 / seconds;
            (rx.max(tx) >= INTERFACE_FLOOR_BPS).then(|| {
                (
                    iface.device.clone(),
                    Reading::Interface {
                        rx_bytes_per_sec: rx,
                        tx_bytes_per_sec: tx,
                    },
                )
            })
        }));
    }
    result.extend(
        mounts
            .iter()
            .filter(|mount| !mount.mount.is_empty() && mount.total > 0)
            .map(|mount| {
                (
                    mount.mount.clone(),
                    Reading::Mount {
                        used_bytes: mount.used,
                        total_bytes: mount.total,
                    },
                )
            }),
    );
    result
}
