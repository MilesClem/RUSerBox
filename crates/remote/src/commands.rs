//! Remote status probe manifest for Linux and BSD/macOS targets.

/// Output segment separator prefix used by generated POSIX probe programs.
pub const SEPARATOR: &str = "__RBX_SEP__";

pub const ECHO: &str = "echo";
pub const TIME: &str = "time";
pub const NET: &str = "net";
pub const SYS: &str = "sys";
pub const HOST: &str = "host";
pub const CPU: &str = "cpu";
pub const CPU_BRAND: &str = "cpuBrand";
pub const UPTIME: &str = "uptime";
pub const CONN: &str = "conn";
pub const DISK: &str = "disk";
pub const MEM: &str = "mem";
pub const TEMP_TYPE: &str = "tempType";
pub const TEMP_VAL: &str = "tempVal";
pub const DISKIO: &str = "diskio";
pub const BATTERY: &str = "battery";
pub const IP: &str = "ip";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    pub key: &'static str,
    pub cmd: &'static str,
}

pub const LINUX: &[CommandSpec] = &[
    CommandSpec {
        key: ECHO,
        cmd: "echo __linux",
    },
    CommandSpec {
        key: TIME,
        cmd: "date +%s",
    },
    CommandSpec {
        key: NET,
        cmd: "cat /proc/net/dev",
    },
    CommandSpec {
        key: SYS,
        cmd: "cat /etc/os-release /usr/lib/os-release 2>/dev/null | grep -E '^(ID|ID_LIKE|PRETTY_NAME)=' || cat /etc/*-release 2>/dev/null | grep ^PRETTY_NAME",
    },
    CommandSpec {
        key: CPU,
        cmd: "cat /proc/stat | grep cpu",
    },
    CommandSpec {
        key: UPTIME,
        cmd: "uptime",
    },
    CommandSpec {
        key: CONN,
        cmd: "cat /proc/net/snmp",
    },
    CommandSpec {
        key: DISK,
        cmd: r#"lsblk --bytes --json --output FSTYPE,PATH,NAME,KNAME,MOUNTPOINT,FSSIZE,FSUSED,FSAVAIL,FSUSE%,UUID,TYPE,MODEL,SIZE,TRAN 2>/dev/null; echo __RBX_DF__; d=$(df -kT 2>/dev/null); case "$d" in *Type*) printf '%s\n' "$d" ;; *) df -k ;; esac"#,
    },
    CommandSpec {
        key: MEM,
        cmd: "cat /proc/meminfo | grep -E 'Mem|Swap'; echo __RBX_SWAPS__; cat /proc/swaps 2>/dev/null",
    },
    CommandSpec {
        key: TEMP_TYPE,
        cmd: "for z in /sys/class/thermal/thermal_zone*; do n=$(cat \"$z/type\" 2>/dev/null) && t=$(cat \"$z/temp\" 2>/dev/null) && case \"$n\" in *[![:space:]]*) case \"$t\" in *[![:space:]]*) printf '%s\\n' \"$n\";; esac;; esac; done; for d in /sys/class/hwmon/hwmon*; do n=$(cat \"$d/name\" 2>/dev/null) && t=$(cat \"$d/temp1_input\" 2>/dev/null) && case \"$n\" in *[![:space:]]*) case \"$t\" in *[![:space:]]*) printf '%s\\n' \"$n\";; esac;; esac; done",
    },
    CommandSpec {
        key: TEMP_VAL,
        cmd: "for z in /sys/class/thermal/thermal_zone*; do n=$(cat \"$z/type\" 2>/dev/null) && t=$(cat \"$z/temp\" 2>/dev/null) && case \"$n\" in *[![:space:]]*) case \"$t\" in *[![:space:]]*) printf '%s\\n' \"$t\";; esac;; esac; done; for d in /sys/class/hwmon/hwmon*; do n=$(cat \"$d/name\" 2>/dev/null) && t=$(cat \"$d/temp1_input\" 2>/dev/null) && case \"$n\" in *[![:space:]]*) case \"$t\" in *[![:space:]]*) printf '%s\\n' \"$t\";; esac;; esac; done",
    },
    CommandSpec {
        key: HOST,
        cmd: "grep '[^[:space:]]' /etc/hostname 2>/dev/null || uname -n",
    },
    CommandSpec {
        key: DISKIO,
        cmd: "cat /proc/diskstats",
    },
    CommandSpec {
        key: BATTERY,
        cmd: r#"for f in /sys/class/power_supply/*/uevent; do cat "$f" 2>/dev/null; echo; done"#,
    },
    CommandSpec {
        key: CPU_BRAND,
        cmd: r#"grep -E '^(processor|model name|CPU implementer|CPU part)' /proc/cpuinfo"#,
    },
    CommandSpec {
        key: IP,
        cmd: "ip -o addr show scope global 2>/dev/null || ifconfig 2>/dev/null || hostname -I 2>/dev/null",
    },
];

pub const BSD: &[CommandSpec] = &[
    CommandSpec {
        key: ECHO,
        cmd: "echo __bsd",
    },
    CommandSpec {
        key: TIME,
        cmd: "date +%s",
    },
    CommandSpec {
        key: NET,
        cmd: "netstat -ibn",
    },
    CommandSpec {
        key: SYS,
        cmd: "uname -or",
    },
    CommandSpec {
        key: CPU,
        cmd: r#"if [ "$(uname)" = "Darwin" ]; then top -l 1 | grep "CPU usage"; sysctl -n hw.ncpu; else top -b -d 1 -P | grep "^CPU"; fi"#,
    },
    CommandSpec {
        key: UPTIME,
        cmd: "uptime",
    },
    CommandSpec {
        key: DISK,
        cmd: r#"df -k; echo __RBX_MOUNTS__; mount 2>/dev/null"#,
    },
    CommandSpec {
        key: MEM,
        cmd: r#"if [ "$(uname)" = "Darwin" ]; then top -l 1 | grep PhysMem; vm_stat; else top -b -d 1 | grep "^Mem:"; fi"#,
    },
    CommandSpec {
        key: HOST,
        cmd: "hostname",
    },
    CommandSpec {
        key: CPU_BRAND,
        cmd: "sysctl -n machdep.cpu.brand_string; sysctl -n hw.ncpu",
    },
    CommandSpec {
        key: IP,
        cmd: "ifconfig 2>/dev/null",
    },
];

pub fn commands(system: crate::SystemType) -> &'static [CommandSpec] {
    match system {
        crate::SystemType::Linux => LINUX,
        crate::SystemType::Bsd => BSD,
    }
}
