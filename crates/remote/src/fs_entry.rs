//! Portable Unix filesystem entry classification, filtering, sorting, binary
//! content probing, and capacity formatting.
//!
//! Design references:
//! - `eza`: POSIX `st_mode` classification, 10-character symbolic permissions
//!   (including SUID/SGID/sticky bits), `--group-directories-first` natural
//!   alphanumeric sorting, safe raw-byte filename display, and binary size
//!   formatting.
//! - `fd`: smart-case detection (case-insensitive unless pattern contains
//!   uppercase ASCII), linear-time `*`/`?` glob and substring matching directly
//!   on raw `&[u8]` filenames, and implicit dotfile reveal when patterns start
//!   with `.`.
//! - `ripgrep`: fast SIMD `memchr(b'\0')` binary probe over the initial buffer
//!   window combined with `bstr` UTF-8 validation before allocating editor
//!   strings.
//! - `dust`: proportional capacity bar rendering and largest-used-first mount
//!   ordering over deduplicated storage volumes.

use std::{cmp::Ordering, fmt::Write as _};

use bstr::ByteSlice as _;

use crate::types::Disk;

/// Initial window scanned for NUL bytes during binary vs. text detection,
/// matching `ripgrep`'s 8 KiB binary heuristic window.
pub const BINARY_PROBE_BYTES: usize = 8192;

const S_IFMT: u32 = 0o170_000;
const S_IFIFO: u32 = 0o010_000;
const S_IFCHR: u32 = 0o020_000;
const S_IFDIR: u32 = 0o040_000;
const S_IFBLK: u32 = 0o060_000;
const S_IFREG: u32 = 0o100_000;
const S_IFLNK: u32 = 0o120_000;
const S_IFSOCK: u32 = 0o140_000;

const S_ISUID: u32 = 0o004_000;
const S_ISGID: u32 = 0o002_000;
const S_ISVTX: u32 = 0o001_000;

/// Classified POSIX file kind derived from `st_mode` (`eza`-style).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Directory,
    Symlink,
    Executable,
    Regular,
    BlockDevice,
    CharDevice,
    Fifo,
    Socket,
    Unknown,
}

impl FileKind {
    pub const fn from_mode(mode: Option<u32>) -> Self {
        let Some(mode) = mode else {
            return Self::Unknown;
        };
        match mode & S_IFMT {
            S_IFDIR => Self::Directory,
            S_IFLNK => Self::Symlink,
            S_IFREG if (mode & 0o111) != 0 => Self::Executable,
            S_IFREG => Self::Regular,
            S_IFBLK => Self::BlockDevice,
            S_IFCHR => Self::CharDevice,
            S_IFIFO => Self::Fifo,
            S_IFSOCK => Self::Socket,
            _ => Self::Unknown,
        }
    }

    /// Trailing type indicator (`eza --classify` / `ls -F`).
    pub const fn indicator(self) -> &'static str {
        match self {
            Self::Directory => "/",
            Self::Symlink => "@",
            Self::Executable => "*",
            Self::Fifo => "|",
            Self::Socket => "=",
            Self::Regular | Self::BlockDevice | Self::CharDevice | Self::Unknown => "",
        }
    }

    pub const fn type_byte(self) -> u8 {
        match self {
            Self::Directory => b'd',
            Self::Symlink => b'l',
            Self::BlockDevice => b'b',
            Self::CharDevice => b'c',
            Self::Fifo => b'p',
            Self::Socket => b's',
            Self::Regular | Self::Executable => b'-',
            Self::Unknown => b'?',
        }
    }
}

/// Formats a POSIX `st_mode` into its 10-byte symbolic representation
/// (`drwxr-xr-x`, `-rwsr-xr-x`, `drwxrwxrwt`, etc.), modeled on `eza`.
pub const fn format_permissions(mode: Option<u32>) -> [u8; 10] {
    let Some(mode) = mode else {
        return *b"----------";
    };
    let kind = FileKind::from_mode(Some(mode)).type_byte();
    let ur = if mode & 0o400 != 0 { b'r' } else { b'-' };
    let uw = if mode & 0o200 != 0 { b'w' } else { b'-' };
    let ux = match (mode & S_ISUID != 0, mode & 0o100 != 0) {
        (true, true) => b's',
        (true, false) => b'S',
        (false, true) => b'x',
        (false, false) => b'-',
    };

    let gr = if mode & 0o040 != 0 { b'r' } else { b'-' };
    let gw = if mode & 0o020 != 0 { b'w' } else { b'-' };
    let gx = match (mode & S_ISGID != 0, mode & 0o010 != 0) {
        (true, true) => b's',
        (true, false) => b'S',
        (false, true) => b'x',
        (false, false) => b'-',
    };

    let or = if mode & 0o004 != 0 { b'r' } else { b'-' };
    let ow = if mode & 0o002 != 0 { b'w' } else { b'-' };
    let ox = match (mode & S_ISVTX != 0, mode & 0o001 != 0) {
        (true, true) => b't',
        (true, false) => b'T',
        (false, true) => b'x',
        (false, false) => b'-',
    };

    [kind, ur, uw, ux, gr, gw, gx, or, ow, ox]
}

/// String wrapper around [`format_permissions`].
pub fn format_permissions_str(mode: Option<u32>) -> String {
    let bytes = format_permissions(mode);
    // All 10 bytes are guaranteed ASCII.
    std::str::from_utf8(&bytes)
        .expect("symbolic permissions are ASCII")
        .to_owned()
}

/// Formats a byte count using binary IEC units (`B`, `KiB`, `MiB`, `GiB`,
/// `TiB`, `PiB`) with compact sub-KiB integer precision (`eza`-style).
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut amount = bytes as f64 / 1024.0;
    let mut unit = 0;
    while amount >= 1024.0 && unit + 1 < UNITS.len() {
        amount /= 1024.0;
        unit += 1;
    }
    format!("{amount:.1} {}", UNITS[unit])
}

/// Formats a KiB count using binary IEC units (`KiB`, `MiB`, `GiB`, `TiB`, `PiB`).
pub fn format_kib(kib: u64) -> String {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut amount = kib as f64;
    let mut unit = 0;
    while amount >= 1024.0 && unit + 1 < UNITS.len() {
        amount /= 1024.0;
        unit += 1;
    }
    format!("{amount:.1} {}", UNITS[unit])
}

/// Safe human-readable rendering of raw Unix path/filename bytes.
///
/// Escapes control characters, backslashes, Unicode bidirectional overrides,
/// and invalid UTF-8 bytes (`\xHH`) so untrusted remote names cannot spoof UI.
pub fn display_unix_path(raw: &[u8]) -> String {
    let mut output = String::with_capacity(raw.len());
    for chunk in raw.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if ch.is_control()
                || matches!(
                    ch,
                    '\\'
                        | '\u{200e}'
                        | '\u{200f}'
                        | '\u{202a}'..='\u{202e}'
                        | '\u{2066}'..='\u{2069}'
                )
            {
                output.extend(ch.escape_default());
            } else {
                output.push(ch);
            }
        }
        for byte in chunk.invalid() {
            let _ = write!(output, "\\x{byte:02x}");
        }
    }
    output
}

/// `eza --group-directories-first` + case-insensitive natural alphanumeric
/// ordering over raw Unix filenames (`file2.log` < `file10.log`), falling back
/// to exact byte ordering so distinct names always have a total order.
pub fn compare_entries(
    left_is_dir: bool,
    left_name: &[u8],
    right_is_dir: bool,
    right_name: &[u8],
) -> Ordering {
    right_is_dir
        .cmp(&left_is_dir)
        .then_with(|| compare_natural_bytes(left_name, right_name))
        .then_with(|| left_name.cmp(right_name))
}

fn compare_natural_bytes(left: &[u8], right: &[u8]) -> Ordering {
    // Dotfiles sort before ordinary names within their group (`eza` convention),
    // while still comparing their stems naturally.
    let left_dot = left.starts_with(b".");
    let right_dot = right.starts_with(b".");
    if left_dot != right_dot {
        return right_dot.cmp(&left_dot);
    }

    let mut i = 0;
    let mut j = 0;
    while i < left.len() && j < right.len() {
        let lb = left[i];
        let rb = right[j];
        if lb.is_ascii_digit() && rb.is_ascii_digit() {
            let l_start = i;
            while i < left.len() && left[i].is_ascii_digit() {
                i += 1;
            }
            let r_start = j;
            while j < right.len() && right[j].is_ascii_digit() {
                j += 1;
            }
            let l_digits = &left[l_start..i];
            let r_digits = &right[r_start..j];
            let l_trimmed = trim_leading_zeros(l_digits);
            let r_trimmed = trim_leading_zeros(r_digits);
            match l_trimmed
                .len()
                .cmp(&r_trimmed.len())
                .then_with(|| l_trimmed.cmp(r_trimmed))
                .then_with(|| l_digits.len().cmp(&r_digits.len()))
            {
                Ordering::Equal => continue,
                non_eq => return non_eq,
            }
        }
        let ord = lb.to_ascii_lowercase().cmp(&rb.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
        i += 1;
        j += 1;
    }
    left.len().cmp(&right.len())
}

fn trim_leading_zeros(mut digits: &[u8]) -> &[u8] {
    while let [b'0', rest @ ..] = digits {
        digits = rest;
    }
    digits
}

/// Returns `true` if a Unix filename component is a dotfile (starts with `.`).
pub const fn is_hidden_name(name: &[u8]) -> bool {
    matches!(name, [b'.', ..])
}

/// `fd`-inspired filename filter supporting smart-case, `*`/`?` wildcards,
/// SIMD substring matching, and dotfile visibility.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryFilter {
    pattern: Vec<u8>,
    case_sensitive: bool,
    is_glob: bool,
    show_hidden: bool,
}

impl EntryFilter {
    pub fn new(query: &str, show_hidden: bool) -> Self {
        let trimmed = query.trim();
        let raw = trimmed.as_bytes();
        let case_sensitive = raw.iter().any(u8::is_ascii_uppercase);
        let is_glob = raw.iter().any(|&b| b == b'*' || b == b'?');
        let pattern = if case_sensitive {
            raw.to_vec()
        } else {
            raw.iter().map(u8::to_ascii_lowercase).collect()
        };
        Self {
            pattern,
            case_sensitive,
            is_glob,
            show_hidden,
        }
    }

    pub fn is_unfiltered(&self) -> bool {
        self.pattern.is_empty() && self.show_hidden
    }

    /// Evaluates whether `name` passes hidden-file and smart-case pattern rules.
    pub fn matches_name(&self, name: &[u8]) -> bool {
        // Explicit leading `.` in the search query reveals matching dotfiles
        // automatically, just like `fd`'s pattern-driven hidden-file behavior.
        let pattern_targets_hidden = self.pattern.starts_with(b".");
        if !self.show_hidden && !pattern_targets_hidden && is_hidden_name(name) {
            return false;
        }
        if self.pattern.is_empty() {
            return true;
        }
        if self.is_glob {
            glob_match_bytes(&self.pattern, name, self.case_sensitive)
        } else if self.case_sensitive {
            memchr::memmem::find(name, &self.pattern).is_some()
        } else {
            contains_ascii_case_insensitive(name, &self.pattern)
        }
    }
}

/// Smart-case glob or substring match against a UTF-8 string (`fd`-style),
/// convenient for filtering service units or host metadata in the UI.
pub fn matches_smart_glob(query: &str, candidate: &str) -> bool {
    let filter = EntryFilter::new(query, true);
    filter.matches_name(candidate.as_bytes())
}

fn contains_ascii_case_insensitive(haystack: &[u8], lowercase_needle: &[u8]) -> bool {
    if lowercase_needle.is_empty() {
        return true;
    }
    if lowercase_needle.len() > haystack.len() {
        return false;
    }
    let first_lo = lowercase_needle[0];
    let first_hi = first_lo.to_ascii_uppercase();
    let max_start = haystack.len() - lowercase_needle.len();
    let mut offset = 0;
    while offset <= max_start {
        let rel = if first_lo == first_hi {
            memchr::memchr(first_lo, &haystack[offset..=max_start])
        } else {
            memchr::memchr2(first_lo, first_hi, &haystack[offset..=max_start])
        };
        let Some(pos) = rel else {
            return false;
        };
        let idx = offset + pos;
        if haystack[idx + 1..idx + lowercase_needle.len()]
            .iter()
            .zip(&lowercase_needle[1..])
            .all(|(h, n)| h.to_ascii_lowercase() == *n)
        {
            return true;
        }
        offset = idx + 1;
    }
    false
}

/// Linear-time non-backtracking wildcard matcher supporting `*` and `?`.
/// `pattern` is already ASCII-lowercased when `!case_sensitive`.
fn glob_match_bytes(pattern: &[u8], name: &[u8], case_sensitive: bool) -> bool {
    let mut p = 0usize;
    let mut n = 0usize;
    let mut star_p: Option<usize> = None;
    let mut star_n = 0usize;

    while n < name.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star_p = Some(p);
            p += 1;
            star_n = n;
        } else if p < pattern.len()
            && (pattern[p] == b'?' || byte_eq(pattern[p], name[n], case_sensitive))
        {
            p += 1;
            n += 1;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            star_n += 1;
            n = star_n;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

const fn byte_eq(pattern_byte: u8, candidate_byte: u8, case_sensitive: bool) -> bool {
    if case_sensitive {
        pattern_byte == candidate_byte
    } else {
        pattern_byte == candidate_byte.to_ascii_lowercase()
    }
}

/// Reason a remote file buffer was rejected for in-app text editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextInspectionError {
    /// Contains a NUL byte within the initial probe window or forbidden binary
    /// control characters (`ripgrep` NUL-byte binary heuristic).
    BinaryOrControlData,
    /// Contains invalid UTF-8 byte sequences.
    InvalidUtf8,
    /// Exceeds the bounded Android editor UTF-16 code-unit budget.
    Utf16LimitExceeded,
}

/// Inspects raw file bytes before allocating an editor `String`, combining
/// `ripgrep`'s fast `memchr(b'\0')` binary detection with `bstr` UTF-8
/// validation and single-pass control/UTF-16 bounds checking.
pub fn inspect_text_bytes(
    bytes: &[u8],
    max_utf16_units: usize,
) -> Result<&str, TextInspectionError> {
    let probe_end = bytes.len().min(BINARY_PROBE_BYTES);
    if memchr::memchr(b'\0', &bytes[..probe_end]).is_some() {
        return Err(TextInspectionError::BinaryOrControlData);
    }
    let text = bytes
        .to_str()
        .map_err(|_| TextInspectionError::InvalidUtf8)?;
    let mut utf16_units = 0usize;
    for ch in text.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            return Err(TextInspectionError::BinaryOrControlData);
        }
        utf16_units += ch.len_utf16();
        if utf16_units > max_utf16_units {
            return Err(TextInspectionError::Utf16LimitExceeded);
        }
    }
    Ok(text)
}

/// Renders a fixed-width proportional capacity bar (`dust`-inspired), e.g.
/// `"██████░░░░"` for 60% utilization across 10 cells.
pub fn usage_bar(used: u64, total: u64, cells: usize) -> String {
    if cells == 0 {
        return String::new();
    }
    let filled = if total == 0 {
        0
    } else {
        let clamped = used.min(total) as u128;
        (((clamped * cells as u128) + (total as u128 / 2)) / total as u128) as usize
    }
    .min(cells);
    let mut bar = String::with_capacity(cells * 3);
    for _ in 0..filled {
        bar.push('█');
    }
    for _ in filled..cells {
        bar.push('░');
    }
    bar
}

/// Orders deduplicated storage mounts largest-used first (`dust`-style), with
/// mount path as deterministic tie-breaker.
pub fn compare_disks_by_usage(left: &Disk, right: &Disk) -> Ordering {
    right
        .used
        .cmp(&left.used)
        .then_with(|| right.size.cmp(&left.size))
        .then_with(|| left.mount.cmp(&right.mount))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_eza_symbolic_permissions_and_special_bits() {
        assert_eq!(format_permissions_str(None), "----------");
        assert_eq!(format_permissions_str(Some(0o040_755)), "drwxr-xr-x");
        assert_eq!(format_permissions_str(Some(0o100_644)), "-rw-r--r--");
        assert_eq!(format_permissions_str(Some(0o120_777)), "lrwxrwxrwx");
        assert_eq!(format_permissions_str(Some(0o104_755)), "-rwsr-xr-x");
        assert_eq!(format_permissions_str(Some(0o104_644)), "-rwSr--r--");
        assert_eq!(format_permissions_str(Some(0o042_750)), "drwxr-s---");
        assert_eq!(format_permissions_str(Some(0o041_777)), "drwxrwxrwt");
        assert_eq!(format_permissions_str(Some(0o041_776)), "drwxrwxrwT");
        assert_eq!(FileKind::from_mode(Some(0o100_755)).indicator(), "*");
        assert_eq!(FileKind::from_mode(Some(0o040_755)).indicator(), "/");
    }

    #[test]
    fn sorts_directories_first_and_numbers_naturally() {
        let mut items: Vec<(bool, &[u8])> = vec![
            (false, b"app10.log"),
            (false, b"App2.log"),
            (true, b"var"),
            (false, b".bashrc"),
            (true, b".config"),
            (false, b"app1.log"),
        ];
        items.sort_by(|a, b| compare_entries(a.0, a.1, b.0, b.1));
        let ordered: Vec<&[u8]> = items.into_iter().map(|(_, n)| n).collect();
        assert_eq!(
            ordered,
            vec![
                &b".config"[..],
                b"var",
                b".bashrc",
                b"app1.log",
                b"App2.log",
                b"app10.log",
            ]
        );
    }

    #[test]
    fn fd_entry_filter_applies_smart_case_wildcards_and_dotfile_rules() {
        let default_filter = EntryFilter::new("", false);
        assert!(!default_filter.matches_name(b".env"));
        assert!(default_filter.matches_name(b"Cargo.toml"));

        // Explicit leading dot reveals matching dotfiles even when show_hidden is false.
        let dot_query = EntryFilter::new(".en*", false);
        assert!(dot_query.matches_name(b".env"));
        assert!(dot_query.matches_name(b".env.local"));
        assert!(!dot_query.matches_name(b"env"));

        // Lowercase query is case-insensitive; uppercase switches to case-sensitive.
        let smart_ci = EntryFilter::new("readme", false);
        assert!(smart_ci.matches_name(b"README.md"));
        assert!(smart_ci.matches_name(b"readme.txt"));

        let smart_cs = EntryFilter::new("README", false);
        assert!(smart_cs.matches_name(b"README.md"));
        assert!(!smart_cs.matches_name(b"readme.txt"));

        // Glob wildcards work directly on raw non-UTF-8 Unix filenames.
        let glob = EntryFilter::new("*.tar.?z", true);
        assert!(glob.matches_name(b"backup-\xff.tar.gz"));
        assert!(glob.matches_name(b"backup.tar.xz"));
        assert!(!glob.matches_name(b"backup.tar.zst"));
    }

    #[test]
    fn ripgrep_binary_probe_detects_nul_and_invalid_bytes_fast() {
        assert_eq!(
            inspect_text_bytes(b"hello\tworld\n", 64),
            Ok("hello\tworld\n")
        );
        assert_eq!(
            inspect_text_bytes(b"\x7fELF\x02\x01\x01\x00binary", 64),
            Err(TextInspectionError::BinaryOrControlData)
        );
        assert_eq!(
            inspect_text_bytes(b"bad \x1b[31m ansi", 64),
            Err(TextInspectionError::BinaryOrControlData)
        );
        assert_eq!(
            inspect_text_bytes(b"invalid \xff utf8", 64),
            Err(TextInspectionError::InvalidUtf8)
        );
        assert_eq!(
            inspect_text_bytes("😀😀".as_bytes(), 3),
            Err(TextInspectionError::Utf16LimitExceeded)
        );
    }

    #[test]
    fn formats_sizes_paths_and_dust_usage_bars() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_kib(1024 * 1024), "1.0 GiB");
        assert_eq!(
            display_unix_path(b"/srv/a\nb\xff\xe2\x80\xae"),
            "/srv/a\\nb\\xff\\u{202e}"
        );
        assert_eq!(usage_bar(0, 100, 5), "░░░░░");
        assert_eq!(usage_bar(60, 100, 10), "██████░░░░");
        assert_eq!(usage_bar(150, 100, 4), "████");
    }
}
