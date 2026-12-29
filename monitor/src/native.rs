//! Linux host metrics for the Monitor's local collection path. This collector
//! reads the same procfs/sysfs paths that the SSH status script passes to
//! `ruserbox_remote` and returns the shared `ServerStatus` type. The caller
//! owns sampling state and derives rates from successive raw counters and
//! actual elapsed time.

#![cfg(target_os = "linux")]

use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use ruserbox_remote::{
    ServerStatus, SystemType, common,
    linux::{self, parse_batteries},
    types::{Battery, BlockDevice, Disk, GpuItem, GpuMem},
};

/// Block-device inventory to reuse across samples. A sampling worker owns its
/// state and refreshes the inventory at a slower cadence than the counters.
#[derive(Default)]
pub struct NativeState {
    block_devices: String,
    device_tree: Vec<BlockDevice>,
}

/// Sample the Linux host. Extended metrics requiring vendor tools or
/// privileged access retain their shared type's defaults.
pub fn sample(state: &mut NativeState, system: SystemType) -> ServerStatus {
    match system {
        SystemType::Linux => sample_linux(&state.block_devices, &state.device_tree),
        SystemType::Bsd => ServerStatus::default(),
    }
}

/// Refresh the device hierarchy and filesystem metadata used by subsequent
/// samples. Filesystem usage is collected independently on each sample.
pub fn refresh_block_devices(state: &mut NativeState) {
    state.block_devices = block_devices();
    state.device_tree = linux::parse_block_devices(&state.block_devices);
}

/// `df` can block on an unavailable network filesystem. Native sampling runs
/// on the monitor loop, so an optional command may never hold it indefinitely.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_COMMAND_OUTPUT_BYTES: u64 = 1024 * 1024;
const MAX_REAPING_CHILDREN: usize = 4;
const NATIVE_LOCALE: &str = "C.UTF-8";

/// Children that survived a kill attempt. A process in uninterruptible I/O can
/// outlive SIGKILL, so waiting for it would stall the monitor loop.
#[derive(Default)]
struct ChildReaper {
    children: Vec<Child>,
    reserved_slots: usize,
}

impl ChildReaper {
    fn reap(&mut self) {
        self.children.retain_mut(|child| match child.try_wait() {
            Ok(Some(_)) => false,
            Ok(None) | Err(_) => true,
        });
    }

    fn reserve(&mut self) -> bool {
        self.reap();
        if self.children.len() + self.reserved_slots >= MAX_REAPING_CHILDREN {
            return false;
        }
        self.reserved_slots += 1;
        true
    }

    fn release(&mut self) {
        self.reserved_slots = self.reserved_slots.saturating_sub(1);
    }

    fn retain(&mut self, child: Child) {
        debug_assert!(self.reserved_slots > 0);
        self.reserved_slots = self.reserved_slots.saturating_sub(1);
        self.children.push(child);
    }
}

fn child_reaper() -> &'static Mutex<ChildReaper> {
    static REAPER: OnceLock<Mutex<ChildReaper>> = OnceLock::new();
    REAPER.get_or_init(|| Mutex::new(ChildReaper::default()))
}

fn with_child_reaper<T>(reaper: &Mutex<ChildReaper>, f: impl FnOnce(&mut ChildReaper) -> T) -> T {
    let mut reaper = reaper
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut reaper)
}

fn read_text(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn run(cmd: &str, args: &[&str]) -> String {
    run_command_with_timeout(command(cmd, args), COMMAND_TIMEOUT, false, child_reaper())
}

fn run_lenient(cmd: &str, args: &[&str]) -> String {
    run_command_with_timeout(command(cmd, args), COMMAND_TIMEOUT, true, child_reaper())
}

fn command(cmd: &str, args: &[&str]) -> Command {
    let mut command = Command::new(cmd);
    command
        .args(args)
        .env("LC_ALL", NATIVE_LOCALE)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn run_command_with_timeout(
    mut command: Command,
    command_timeout: Duration,
    keep_failed_output: bool,
    reaper: &Mutex<ChildReaper>,
) -> String {
    if !with_child_reaper(reaper, ChildReaper::reserve) {
        return String::new();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
        unsafe { command.pre_exec(limit_output_size) };
    }
    let Some((output, file)) = output_file() else {
        with_child_reaper(reaper, ChildReaper::release);
        return String::new();
    };
    command.stdout(Stdio::from(output));
    let Ok(mut child) = command.spawn() else {
        with_child_reaper(reaper, ChildReaper::release);
        let _ = fs::remove_file(file);
        return String::new();
    };
    let deadline = Instant::now() + command_timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                with_child_reaper(reaper, ChildReaper::release);
                let stdout = fs::read(&file).unwrap_or_default();
                let _ = fs::remove_file(file);
                return if stdout.len() < MAX_COMMAND_OUTPUT_BYTES as usize
                    && (status.success() || keep_failed_output)
                {
                    String::from_utf8_lossy(&stdout).into_owned()
                } else {
                    String::new()
                };
            }
            Ok(None)
                if fs::metadata(&file)
                    .is_ok_and(|metadata| metadata.len() >= MAX_COMMAND_OUTPUT_BYTES) =>
            {
                terminate(&mut child);
                with_child_reaper(reaper, |reaper| reaper.retain(child));
                let _ = fs::remove_file(file);
                return String::new();
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => {
                terminate(&mut child);
                with_child_reaper(reaper, |reaper| reaper.retain(child));
                let _ = fs::remove_file(file);
                return String::new();
            }
        }
    }
}

fn limit_output_size() -> std::io::Result<()> {
    let limit = libc::rlimit {
        rlim_cur: MAX_COMMAND_OUTPUT_BYTES as libc::rlim_t,
        rlim_max: MAX_COMMAND_OUTPUT_BYTES as libc::rlim_t,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &limit) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn output_file() -> Option<(File, PathBuf)> {
    let base = std::env::temp_dir().join(format!("ruserbox-monitor-{}", std::process::id()));
    for attempt in 0..16 {
        let path = base.with_extension(format!(
            "{}-{attempt}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos(),
        ));
        if let Ok(file) = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            return Some((file, path));
        }
    }
    None
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if unsafe { kill_process_group(-(child.id() as i32), 9) } == 0 {
        return;
    }
    let _ = child.kill();
}

#[cfg(unix)]
unsafe extern "C" {
    #[link_name = "kill"]
    fn kill_process_group(pid: i32, signal: i32) -> i32;
}

fn os_release_block() -> String {
    let mut all = String::new();
    for path in ["/etc/os-release", "/usr/lib/os-release"] {
        for line in read_text(path).lines() {
            if line.starts_with("ID=")
                || line.starts_with("ID_LIKE=")
                || line.starts_with("PRETTY_NAME=")
            {
                all.push_str(line);
                all.push('\n');
            }
        }
    }
    if !all.is_empty() {
        return all;
    }

    let Ok(entries) = fs::read_dir("/etc") else {
        return all;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().ends_with("-release") {
            continue;
        }
        for line in read_text(&entry.path().to_string_lossy()).lines() {
            if line.starts_with("PRETTY_NAME") {
                all.push_str(line);
                all.push('\n');
            }
        }
    }
    all
}

fn thermal_zones() -> (String, String) {
    thermal_zones_under("/sys/class/thermal", "/sys/class/hwmon")
}

fn thermal_zones_under(thermal: &str, hwmon: &str) -> (String, String) {
    let mut pairs = Vec::new();
    for zone in sorted_dirs(thermal, "thermal_zone") {
        let ty = read_text(&zone.join("type").to_string_lossy())
            .trim()
            .to_string();
        let temp = read_text(&zone.join("temp").to_string_lossy())
            .trim()
            .to_string();
        if !ty.is_empty() && !temp.is_empty() {
            pairs.push((ty, temp));
        }
    }
    for hwmon in sorted_dirs(hwmon, "hwmon") {
        let name = read_text(&hwmon.join("name").to_string_lossy())
            .trim()
            .to_string();
        let temp = read_text(&hwmon.join("temp1_input").to_string_lossy())
            .trim()
            .to_string();
        if !name.is_empty() && !temp.is_empty() {
            pairs.push((name, temp));
        }
    }

    let mut types = String::new();
    let mut values = String::new();
    for (ty, temp) in pairs {
        types.push_str(&ty);
        types.push('\n');
        values.push_str(&temp);
        values.push('\n');
    }
    (types, values)
}

fn sorted_dirs(root: &str, prefix: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
        })
        .collect();
    dirs.sort();
    dirs
}

fn block_devices() -> String {
    run("lsblk", &linux::LSBLK_ARGS)
}

fn df() -> String {
    let typed = run_lenient("df", &["-kT"]);
    if !typed.trim().is_empty() {
        typed
    } else {
        run_lenient("df", &["-k"])
    }
}

fn sample_linux(block_devices: &str, device_tree: &[BlockDevice]) -> ServerStatus {
    let mem_raw = read_text("/proc/meminfo");
    let (temp_types, temp_values) = thermal_zones();
    let disks = collect_disks(block_devices, &df());
    let os_release = os_release_block();

    ServerStatus {
        cpu: linux::parse_cpu(&read_text("/proc/stat")),
        cpu_brand: linux::parse_cpu_brand(&read_text("/proc/cpuinfo")),
        mem: linux::parse_mem(&mem_raw),
        swap: linux::parse_swap(&mem_raw),
        swap_areas: linux::parse_proc_swaps(&read_text("/proc/swaps")),
        disks,
        block_devices: device_tree.to_vec(),
        net: linux::parse_net(&read_text("/proc/net/dev")),
        temps: linux::parse_temps(&temp_types, &temp_values, 1000.0),
        conn: linux::parse_conn(&read_text("/proc/net/snmp")),
        uptime: common::parse_uptime(&run("uptime", &[])),
        sys: common::parse_sys_version(&os_release),
        os_id: common::parse_os_id(&os_release),
        os_id_like: common::parse_os_id_like(&os_release),
        host: common::parse_hostname(&read_text("/etc/hostname"))
            .or_else(|| common::parse_hostname(&read_text("/proc/sys/kernel/hostname"))),
        diskio: linux::parse_diskio(&read_text("/proc/diskstats")),
        batteries: batteries(Path::new("/sys/class/power_supply")),
        gpus: amd_gpus(Path::new("/sys/class/drm")),
        ..ServerStatus::default()
    }
}

fn collect_disks(block_devices: &str, usage: &str) -> Vec<Disk> {
    linux::parse_disk(&format!(
        "{block_devices}\n{}\n{usage}",
        linux::DISK_DF_MARKER,
    ))
}

const MAX_SYSFS_ENTRIES: usize = 256;
const MAX_SYSFS_BYTES: u64 = 4096;
const MIB: i64 = 1_048_576;

fn amd_gpus(root: &Path) -> Vec<GpuItem> {
    sysfs_entries(root)
        .into_iter()
        .filter_map(|path| {
            let card = path.file_name()?.to_str()?;
            let index = card.strip_prefix("card")?;
            if index.is_empty() || !index.bytes().all(|digit| digit.is_ascii_digit()) {
                return None;
            }
            let device = path.join("device");
            if read_sysfs(&device.join("vendor"))?.trim() != "0x1002" {
                return None;
            }
            let resolved = fs::canonicalize(&device).ok();
            let id = resolved
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .filter(|name| name.contains(':'))
                .unwrap_or(card);
            let value = |name| read_sysfs(&device.join(name))?.trim().parse::<i64>().ok();
            let memory = match (value("mem_info_vram_used"), value("mem_info_vram_total")) {
                (Some(used), Some(total)) if used >= 0 && total > 0 => Some(GpuMem {
                    used: used / MIB,
                    total: total / MIB,
                    unit: "MiB".into(),
                    processes: Vec::new(),
                }),
                _ => None,
            };
            Some(GpuItem {
                id: id.to_owned(),
                vendor: "amd".into(),
                name: "AMD GPU".into(),
                utilization: value("gpu_busy_percent")
                    .filter(|usage| (0..=100).contains(usage))
                    .map(|value| value as f64),
                temperature: None,
                power: None,
                memory,
                fan_speed: None,
                clock_speed: None,
            })
        })
        .collect()
}

fn batteries(root: &Path) -> Vec<Battery> {
    sysfs_entries(root)
        .into_iter()
        .filter_map(|path| read_sysfs(&path.join("uevent")))
        .flat_map(|uevent| parse_batteries(&uevent, true))
        .collect()
}

fn sysfs_entries(root: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .take(MAX_SYSFS_ENTRIES)
        .filter_map(|entry| entry.ok().map(|value| value.path()))
        .collect();
    entries.sort_unstable();
    entries
}

fn read_sysfs(path: &Path) -> Option<String> {
    let mut text = String::new();
    let mut file = File::open(path).ok()?.take(MAX_SYSFS_BYTES + 1);
    file.read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX_SYSFS_BYTES).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_REAPER: Mutex<ChildReaper> = Mutex::new(ChildReaper {
        children: Vec::new(),
        reserved_slots: 0,
    });

    struct FakeSys(PathBuf);

    impl FakeSys {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "ruserbox_monitor_native_{}_{}_{tag}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            Self(root)
        }

        fn device(&self, family: &str, dir: &str, files: &[(&str, &str)]) -> &Self {
            let d = self.0.join(family).join(dir);
            fs::create_dir_all(&d).unwrap();
            for (file, content) in files {
                fs::write(d.join(file), content).unwrap();
            }
            self
        }
    }

    impl Drop for FakeSys {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sample_exposes_the_shared_status_with_cached_devices() {
        let mut state = NativeState::default();
        refresh_block_devices(&mut state);
        let status = sample(&mut state, SystemType::Linux);
        assert!(!status.cpu.is_empty());
        assert!(status.mem.is_some());
        assert_eq!(status.block_devices, state.device_tree);
    }

    #[test]
    fn sysfs_reads_supported_gpus_and_batteries_without_vendor_processes() {
        let root = FakeSys::new("drm-battery");
        root.device(
            "drm",
            "card0/device",
            &[
                ("vendor", "0x1002\n"),
                ("gpu_busy_percent", "35\n"),
                ("mem_info_vram_used", "10485760\n"),
                ("mem_info_vram_total", "33554432\n"),
            ],
        );
        root.device("drm", "card1/device", &[("vendor", "0x1002\n")]);
        root.device("drm", "card0-DP-1/device", &[("vendor", "0x1002\n")]);
        root.device("drm", "card2/device", &[("vendor", "0x8086\n")]);
        root.device(
            "power",
            "BAT0",
            &[(
                "uevent",
                "POWER_SUPPLY_CAPACITY=42\nPOWER_SUPPLY_TECHNOLOGY=Li-poly\n",
            )],
        );

        let gpus = amd_gpus(&root.0.join("drm"));
        assert_eq!(gpus.len(), 2);
        assert_eq!((&*gpus[0].id, gpus[0].utilization), ("card0", Some(35.0)));
        let memory = gpus[0].memory.as_ref().unwrap();
        assert_eq!(
            (memory.used, memory.total, memory.unit.as_str()),
            (10, 32, "MiB")
        );
        assert_eq!(gpus[1].utilization, None);
        assert!(gpus[1].memory.is_none());
        let batteries = batteries(&root.0.join("power"));
        assert_eq!(batteries.len(), 1);
        assert_eq!(batteries[0].percent, Some(42));
    }

    #[test]
    fn zones_and_hwmons_come_out_line_aligned() {
        let sys = FakeSys::new("temps");
        sys.device(
            "thermal",
            "thermal_zone1",
            &[("type", "acpitz\n"), ("temp", "20000\n")],
        )
        .device(
            "thermal",
            "thermal_zone0",
            &[("type", "x86_pkg_temp\n"), ("temp", "44000\n")],
        )
        .device("thermal", "thermal_zone2", &[("type", "nvme\n")])
        .device(
            "hwmon",
            "hwmon9",
            &[("name", "k10temp\n"), ("temp1_input", "66125\n")],
        )
        .device("hwmon", "hwmon2", &[("name", "nvme\n")]);
        let (types, values) = thermal_zones_under(
            &sys.0.join("thermal").to_string_lossy(),
            &sys.0.join("hwmon").to_string_lossy(),
        );
        assert_eq!(types, "x86_pkg_temp\nacpitz\nk10temp\n");
        assert_eq!(values, "44000\n20000\n66125\n");
    }

    #[test]
    fn disks_merge_the_device_tree_with_df() {
        let devices = r#"{"blockdevices":[{"name":"sda1","path":"/dev/sda1",
            "size":8388608,"mountpoint":"/data","fstype":"ext4","type":"part"}]}"#;
        let usage = "Filesystem Type 1024-blocks Used Available Capacity Mounted on\n\
                     overlay overlay 65536 16384 49152 25% /\n\
                     /dev/sda1 ext4 8192 1024 7168 12% /data\n";
        let disks = collect_disks(devices, usage);
        assert_eq!(disks.len(), 1, "{disks:?}");
        assert_eq!(disks[0].mount, "/data");
        assert_eq!(disks[0].fs_type.as_deref(), Some("ext4"));
        assert_eq!((disks[0].size, disks[0].used), (8192, 1024));
    }

    #[test]
    fn a_native_command_runs_in_a_fixed_locale() {
        let command = command("df", &["-kT"]);
        let locale = command
            .get_envs()
            .find(|(key, _)| *key == "LC_ALL")
            .and_then(|(_, value)| value);
        assert_eq!(locale, Some(std::ffi::OsStr::new(NATIVE_LOCALE)));
    }

    #[test]
    fn a_stuck_native_command_is_terminated() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 2"]);
        let started = Instant::now();
        assert!(
            run_command_with_timeout(command, Duration::from_millis(100), true, &TEST_REAPER)
                .is_empty()
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn over_limit_native_output_terminates_the_command_group() {
        let mut command = Command::new("sh");
        let script = format!(
            "head -c {} /dev/zero; sleep 2",
            MAX_COMMAND_OUTPUT_BYTES + 1
        );
        command.args(["-c", &script]);
        let started = Instant::now();

        assert!(
            run_command_with_timeout(command, Duration::from_secs(2), true, &TEST_REAPER)
                .is_empty()
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn an_exited_command_at_the_output_limit_is_rejected() {
        let mut command = Command::new("head");
        command.args(["-c", &MAX_COMMAND_OUTPUT_BYTES.to_string(), "/dev/zero"]);
        assert!(run_command_with_timeout(command, COMMAND_TIMEOUT, true, &TEST_REAPER).is_empty());
    }

    #[test]
    fn a_partial_failure_keeps_its_output_only_when_asked() {
        let failing = || {
            let mut command = Command::new("sh");
            command.args(["-c", "echo kept; exit 1"]);
            command
        };
        assert_eq!(
            run_command_with_timeout(failing(), COMMAND_TIMEOUT, true, &TEST_REAPER),
            "kept\n"
        );
        assert!(
            run_command_with_timeout(failing(), COMMAND_TIMEOUT, false, &TEST_REAPER).is_empty()
        );
    }

    #[test]
    fn child_reaper_limits_pending_children() {
        let mut reaper = ChildReaper {
            reserved_slots: MAX_REAPING_CHILDREN,
            ..Default::default()
        };
        assert!(!reaper.reserve());

        reaper.release();
        assert!(reaper.reserve());
    }

    #[test]
    fn output_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let (file, path) = output_file().expect("temporary output file");
        drop(file);
        let mode = fs::metadata(&path)
            .expect("output file metadata")
            .permissions()
            .mode();
        let _ = fs::remove_file(path);
        assert_eq!(mode & 0o077, 0);
    }
}
