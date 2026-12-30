//! Linux host metrics for the Monitor's local collection path. This collector
//! reads the same procfs/sysfs paths that the SSH status script passes to
//! `ruserbox_remote` and returns the shared `ServerStatus` type. The caller
//! owns sampling state and derives rates from successive raw counters and
//! actual elapsed time.

#![cfg(target_os = "linux")]

use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use ruserbox_remote::{
    ServerStatus, SystemType, common, linux,
    types::{BlockDevice, Disk},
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
        conn: linux::parse_conn(&read_text("/proc/net/snmp")),
        uptime: common::parse_uptime(&run("uptime", &[])),
        sys: common::parse_sys_version(&os_release),
        os_id: common::parse_os_id(&os_release),
        os_id_like: common::parse_os_id_like(&os_release),
        host: common::parse_hostname(&read_text("/etc/hostname"))
            .or_else(|| common::parse_hostname(&read_text("/proc/sys/kernel/hostname"))),
        diskio: linux::parse_diskio(&read_text("/proc/diskstats")),
        ..ServerStatus::default()
    }
}

fn collect_disks(block_devices: &str, usage: &str) -> Vec<Disk> {
    linux::parse_disk(&format!(
        "{block_devices}\n{}\n{usage}",
        linux::DISK_DF_MARKER,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_REAPER: Mutex<ChildReaper> = Mutex::new(ChildReaper {
        children: Vec::new(),
        reserved_slots: 0,
    });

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
