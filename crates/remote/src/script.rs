//! Self-contained POSIX shell probe generation, quoting, and framed output parsing.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::commands::{self, CommandSpec, SEPARATOR};

const ENCODED_PREFIX: &str = "hex.";

/// Quote an arbitrary string as a single POSIX shell word.
pub fn shell_quote_unix(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn encode_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len() * 2);
    for byte in name.as_bytes() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode_key(encoded: &str) -> Option<String> {
    let hex = encoded.strip_prefix(ENCODED_PREFIX)?;
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().as_chunks::<2>().0 {
        let text = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(text, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

/// Segment marker for a probe section (`__RBX_SEP__.hex.<hex-key>`).
///
/// Encoding the key ensures an arbitrary command output line that prints raw
/// text cannot spoof a section header unless it ends with a valid hex marker.
pub fn cmd_marker(key: &str) -> String {
    format!("{SEPARATOR}.{ENCODED_PREFIX}{}", encode_key(key))
}

/// Detect whether `sudo` rejected non-interactive or invalid authentication on `stderr`.
pub fn sudo_password_rejected(stderr: &str) -> bool {
    const REJECTED: [&str; 7] = [
        "Sorry, try again.",
        "incorrect password attempt",
        "a password is required",
        "Authentication failed, try again.",
        "Authentication required but not attempted",
        "interactive authentication is required",
        "incorrect authentication attempts",
    ];
    REJECTED.iter().any(|phrase| stderr.contains(phrase))
}

/// Build a self-contained one-shot POSIX status script executed via `sh -c`.
pub fn status_program() -> String {
    let render = |specs: &[CommandSpec]| -> String {
        let mut out = String::new();
        for spec in specs {
            let _ = write!(out, "\necho {}\n\t{}", cmd_marker(spec.key), spec.cmd);
        }
        let trimmed = out.trim_end();
        if trimmed.is_empty() {
            ":".to_owned()
        } else {
            trimmed.to_owned()
        }
    };
    let linux = render(commands::LINUX);
    let bsd = render(commands::BSD);
    format!(
        "#!/bin/sh\n\
         export LC_ALL=en_US.UTF-8\n\
         macSign=$(uname -a 2>&1 | grep \"Darwin\")\n\
         bsdSign=$(uname -a 2>&1 | grep \"BSD\")\n\
         exec 2>&1\n\
         if [ \"$macSign\" = \"\" ] && [ \"$bsdSign\" = \"\" ]; then\n\
         \t{linux}\n\
         else\n\
         \t{bsd}\n\
         fi\n\
         :\n"
    )
}

/// Split framed probe output into a `key -> output` map (first occurrence wins).
pub fn parse_script_output(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (k, v) in parse_script_segments(raw) {
        map.entry(k).or_insert(v);
    }
    map
}

/// Split framed probe output into ordered `(key, output)` sections.
pub fn parse_script_segments(raw: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    if raw.is_empty() {
        return result;
    }
    let sep_prefix = format!("{SEPARATOR}.");
    let mut current: Option<String> = None;
    let mut buf = String::new();

    let flush =
        |current: &mut Option<String>, buf: &mut String, result: &mut Vec<(String, String)>| {
            if let Some(key) = current.take() {
                let mut out = std::mem::take(buf);
                if out.ends_with('\n') {
                    out.pop();
                }
                if out.ends_with('\r') {
                    out.pop();
                }
                result.push((key, out));
            }
        };

    for line in raw.split_terminator('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        match find_marker(line, &sep_prefix) {
            Some((at, key)) => {
                let leading = &line[..at];
                if !leading.is_empty() && current.is_some() {
                    buf.push_str(leading);
                    buf.push('\n');
                }
                flush(&mut current, &mut buf, &mut result);
                current = Some(key);
            }
            None if current.is_some() => {
                buf.push_str(line);
                buf.push('\n');
            }
            None => {}
        }
    }
    flush(&mut current, &mut buf, &mut result);
    result
}

fn find_marker(line: &str, prefix: &str) -> Option<(usize, String)> {
    line.match_indices(prefix)
        .find_map(|(at, _)| decode_key(&line[at + prefix.len()..]).map(|name| (at, name)))
}
