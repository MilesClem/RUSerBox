//! BSD and macOS status output parsers using zero-regex byte/slice scanning.

use crate::types::*;

/// Parse `top` CPU summary and per-core lines on FreeBSD and macOS.
pub fn parse_cpu(raw: &str) -> Vec<CpuCore> {
    let count = parse_trailing_core_count(raw)
        .filter(|&n| n > 0 && n <= MAX_CPU_CORES)
        .unwrap_or(1) as usize;

    let cores = |user: u64, sys: u64, nice: u64, idle: u64, irq: u64| {
        (0..count)
            .map(|i| CpuCore {
                id: format!("cpu{i}"),
                user,
                sys,
                nice,
                idle,
                iowait: 0,
                irq,
                softirq: 0,
            })
            .collect()
    };

    let mut per_core = Vec::new();
    for line in raw.lines() {
        if let Some(core) = parse_freebsd_core_line(line) {
            per_core.push(core);
        }
    }
    if !per_core.is_empty() {
        return per_core;
    }

    for line in raw.lines() {
        if let Some((user, sys, idle)) = parse_macos_cpu_line(line) {
            return cores(user, sys, 0, idle, 0);
        }
        if let Some((user, nice, sys, irq, idle)) = parse_freebsd_summary_cpu_line(line) {
            return cores(user, sys, nice, idle, irq);
        }
    }

    let values = collect_percentages(raw);
    if values.len() >= 3 {
        return cores(values[0] as u64, values[1] as u64, 0, values[2] as u64, 0);
    }
    Vec::new()
}

fn parse_trailing_core_count(raw: &str) -> Option<u64> {
    raw.lines().find_map(|line| {
        let trimmed = line.trim();
        (!trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()))
            .then(|| trimmed.parse::<u64>().ok())
            .flatten()
    })
}

fn parse_freebsd_core_line(line: &str) -> Option<CpuCore> {
    let rest = line.strip_prefix("CPU")?.trim_start();
    let (id_part, tail) = rest.split_once(':')?;
    if id_part.is_empty() || !id_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx: usize = id_part.parse().ok()?;
    let (user, nice, sys, irq, idle) = parse_five_labeled_percents(tail)?;
    Some(CpuCore {
        id: format!("cpu{idx}"),
        user,
        sys,
        nice,
        idle,
        iowait: 0,
        irq,
        softirq: 0,
    })
}

fn parse_freebsd_summary_cpu_line(line: &str) -> Option<(u64, u64, u64, u64, u64)> {
    let pos = line.find("CPU:")?;
    parse_five_labeled_percents(&line[pos + 4..])
}

fn parse_five_labeled_percents(tail: &str) -> Option<(u64, u64, u64, u64, u64)> {
    let mut parts = tail.split(',');
    let user = parse_labeled_percent(parts.next()?, "user")?;
    let nice = parse_labeled_percent(parts.next()?, "nice")?;
    let sys = parse_labeled_percent(parts.next()?, "system")?;
    let irq = parse_labeled_percent(parts.next()?, "interrupt")?;
    let idle = parse_labeled_percent(parts.next()?, "idle")?;
    Some((user, nice, sys, irq, idle))
}

fn parse_macos_cpu_line(line: &str) -> Option<(u64, u64, u64)> {
    let pos = line.find("CPU usage:")?;
    let mut parts = line[pos + 10..].split(',');
    let user = parse_labeled_percent(parts.next()?, "user")?;
    let sys = parse_labeled_percent(parts.next()?, "sys")?;
    let idle = parse_labeled_percent(parts.next()?, "idle")?;
    Some((user, sys, idle))
}

fn parse_labeled_percent(segment: &str, label: &str) -> Option<u64> {
    let seg = segment.trim();
    let before_label = seg.strip_suffix(label)?.trim_end();
    let num = before_label.strip_suffix('%')?.trim();
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    Some(num.parse::<f64>().ok()? as u64)
}

fn collect_percentages(raw: &str) -> Vec<f64> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'%' || idx == 0 {
            continue;
        }
        let mut start = idx;
        while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
            start -= 1;
        }
        if start == idx {
            continue;
        }
        if start > 0 && bytes[start - 1] == b'-' {
            start -= 1;
        }
        if let Ok(text) = std::str::from_utf8(&bytes[start..idx])
            && let Ok(val) = text.parse::<f64>()
        {
            out.push(val.clamp(0.0, 100.0));
        }
    }
    out
}

/// Parse `top` memory line (and optional macOS `vm_stat` block) in KiB.
pub fn parse_mem(raw: &str) -> Option<Memory> {
    for line in raw.lines() {
        if let Some((used, free)) = parse_macos_physmem(line) {
            let total = used + free;
            let avail = vm_stat_avail(raw, total).unwrap_or(free);
            return Some(Memory { total, free, avail });
        }
    }

    let mut used = 0u64;
    let mut free = 0u64;
    let mut matched = false;
    for token_pair in raw.split([',', '\n']) {
        let mut words = token_pair.split_whitespace();
        let Some(first) = words.next() else {
            continue;
        };
        let amount_word = if first.eq_ignore_ascii_case("Mem:") {
            let Some(next) = words.next() else {
                continue;
            };
            next
        } else {
            first
        };
        let Some(label) = words.next() else {
            continue;
        };
        let label_clean = label.trim_end_matches('.');
        if !matches!(
            label_clean.to_ascii_lowercase().as_str(),
            "active" | "inact" | "wired" | "cache" | "buf" | "free"
        ) {
            continue;
        }
        let Some(kib) = parse_sized_unit(amount_word, true) else {
            continue;
        };
        matched = true;
        if label_clean.eq_ignore_ascii_case("free") {
            free += kib;
        } else {
            used += kib;
        }
    }
    matched.then_some(Memory {
        total: used + free,
        free,
        avail: free,
    })
}

fn parse_macos_physmem(line: &str) -> Option<(u64, u64)> {
    let pos = line.find("PhysMem:")?;
    let body = &line[pos + 8..];
    let (used_seg, rest) = body.split_once(',')?;
    let used_token = used_seg.split_whitespace().next()?;
    let used = parse_sized_unit(used_token, false)?;

    let mut unused = None;
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    for pair in tokens.windows(2) {
        if pair[1].starts_with("unused") {
            unused = parse_sized_unit(pair[0], false);
            break;
        }
    }
    Some((used, unused?))
}

fn parse_sized_unit(token: &str, integer_only: bool) -> Option<u64> {
    if token.len() < 2 {
        return None;
    }
    let (&unit_byte, num_bytes) = token.as_bytes().split_last()?;
    let unit = (unit_byte as char).to_ascii_uppercase();
    if !matches!(unit, 'K' | 'M' | 'G' | 'T') {
        return None;
    }
    if num_bytes.is_empty()
        || !num_bytes
            .iter()
            .all(|b| b.is_ascii_digit() || (!integer_only && *b == b'.'))
    {
        return None;
    }
    let amount: f64 = std::str::from_utf8(num_bytes).ok()?.parse().ok()?;
    Some(to_kib(amount, unit))
}

fn vm_stat_avail(raw: &str, total_kib: u64) -> Option<u64> {
    let mut page_size = 4096u64;
    let mut used_pages = 0u64;
    let mut found = 0usize;

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(idx) = trimmed.find("page size of ") {
            let after = &trimmed[idx + 13..];
            if let Some(num) = after.split_whitespace().next()
                && let Ok(parsed) = num.parse::<u64>()
            {
                page_size = parsed;
            }
        }
        for key in [
            "Pages active:",
            "Pages wired down:",
            "Pages occupied by compressor:",
        ] {
            if let Some(val) = trimmed.strip_prefix(key) {
                let digits = val.trim().trim_end_matches('.');
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    used_pages += digits.parse::<u64>().ok()?;
                    found += 1;
                }
            }
        }
    }
    if found == 0 {
        return None;
    }
    let used_kib = used_pages * page_size / 1024;
    Some(total_kib.saturating_sub(used_kib))
}

pub fn parse_cpu_brand(raw: &str) -> Vec<(String, u32)> {
    let brand = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && l.parse::<u64>().is_err())
        .unwrap_or("")
        .to_string();
    if brand.is_empty() {
        return Vec::new();
    }
    let count = parse_trailing_core_count(raw)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .unwrap_or(1);
    vec![(brand, count)]
}

fn to_kib(amount: f64, unit: char) -> u64 {
    let mul = match unit {
        'T' => 1024.0 * 1024.0 * 1024.0,
        'G' => 1024.0 * 1024.0,
        'M' => 1024.0,
        _ => 1.0,
    };
    (amount * mul).round() as u64
}

/// Parse `netstat -ibn` output on macOS (11 columns) and FreeBSD (12 columns).
pub fn parse_net(raw: &str) -> Vec<NetIface> {
    const MACOS_COLUMNS: usize = 11;
    const FREEBSD_COLUMNS: usize = 12;

    let mut lines = raw.split('\n');
    let Some(_) = lines.next() else {
        return Vec::new();
    };
    let mut result: Vec<NetIface> = Vec::new();
    for line in lines {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(&device) = fields.first() else {
            continue;
        };
        if device.ends_with('*') || result.iter().any(|n| n.device == device) {
            continue;
        }
        if fields.len() != MACOS_COLUMNS && fields.len() != FREEBSD_COLUMNS {
            continue;
        }
        let (Ok(rx), Ok(tx)) = (
            fields[fields.len() - 5].parse(),
            fields[fields.len() - 2].parse(),
        ) else {
            continue;
        };
        result.push(NetIface {
            device: device.to_string(),
            rx_bytes: rx,
            tx_bytes: tx,
        });
    }
    result
}

pub const MOUNTS_MARKER: &str = "__RBX_MOUNTS__";

/// Parse BSD/macOS `df -k` followed by `mount` filesystem type annotations.
pub fn parse_disk(raw: &str) -> Vec<Disk> {
    let (df, mounts) = raw.split_once(MOUNTS_MARKER).unwrap_or((raw, ""));
    let mut disks = crate::linux::parse_disk(df);
    let types: Vec<(&str, &str, &str)> = mounts.lines().filter_map(parse_mount_line).collect();
    for disk in &mut disks {
        disk.fs_type = types
            .iter()
            .find(|(src, mnt, _)| *src == disk.path && *mnt == disk.mount)
            .map(|(_, _, ty)| ty.to_string());
    }
    disks.retain(Disk::is_storage);
    disks
}

fn parse_mount_line(line: &str) -> Option<(&str, &str, &str)> {
    let line = line.trim_end();
    let (src, rest) = line.split_once(" on ")?;
    let paren = rest.rfind(" (")?;
    let mnt = &rest[..paren];
    let opts = &rest[paren + 2..];
    let end = opts.find([',', ')'])?;
    let fs_type = opts[..end].trim();
    (!src.is_empty() && !mnt.is_empty() && !fs_type.is_empty()).then_some((src, mnt, fs_type))
}
