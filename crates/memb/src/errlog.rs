//! A small local log of internal failures (`memb.log` in the data folder), so that a tool reply
//! can stay a short fixed sentence while the technical detail is still somewhere to look.
//!
//! What goes in: the time, the tool, the failure kind and the technical error text (which may
//! contain a path). What never goes in: node text, a query, or anything that looks like a
//! credential. Only failures of the machine or the store are logged (busy, data folder, damaged,
//! internal), never a caller's mistake. The file is capped (256 KiB, one rotated copy), written
//! only when it is an ordinary file (a link or a folder in its place is left alone), and every
//! failure to log is silently ignored: logging must never make a tool call fail.

use std::{
    fs,
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub const LOG_NAME: &str = "memb.log";
const ROTATED: &str = "memb.log.1";
/// The log is rotated once it reaches this size.
pub const CAP: u64 = 256 * 1024;
const DETAIL_MAX: usize = 400;

/// One line for the log: control characters become spaces, the text is cut to `DETAIL_MAX`
/// characters, and anything that looks like a credential is withheld.
fn clean(detail: &str) -> String {
    if memb_core::reject_secrets(detail).is_err() {
        return "(detail withheld: it looked like a credential)".into();
    }
    detail
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(DETAIL_MAX)
        .collect()
}

/// Append one line. Best effort: nothing is reported if it cannot be written.
pub fn record(root: &Path, tool: &str, kind: &str, detail: &str) {
    let _ = try_record(root, tool, kind, detail);
}

fn try_record(root: &Path, tool: &str, kind: &str, detail: &str) -> std::io::Result<()> {
    let path = root.join(LOG_NAME);
    // A link or a folder where the log should be: leave it alone.
    if fs::symlink_metadata(&path).is_ok() && !crate::setup::is_plain_file(&path) {
        return Ok(());
    }
    if fs::metadata(&path).map(|m| m.len() >= CAP).unwrap_or(false) {
        let rotated = root.join(ROTATED);
        if fs::symlink_metadata(&rotated).is_ok() {
            if !crate::setup::is_plain_file(&rotated) {
                return Ok(());
            }
            fs::remove_file(&rotated)?;
        }
        fs::rename(&path, &rotated)?;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let tool: String = tool
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(40)
        .collect();
    let line = format!("{secs} {tool} {kind} {}\n", clean(detail));
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    file.write_all(line.as_bytes())
}

const DAEMON_LOG: &str = "daemon.log";
const DAEMON_ROTATED: &str = "daemon.log.1";

/// Append an already formatted, private routine outcome. Only the daemon holding its lock writes.
/// Unlike the tool-error log, rotate before the incoming line would cross the cap.
pub(crate) fn record_maintenance(root: &Path, line: &str) {
    let _ = append_bounded(root, DAEMON_LOG, DAEMON_ROTATED, line.as_bytes());
}

/// Hook invocations run in separate processes. Hold a separate lock across the size check,
/// rotation and append. Logging must not wait on a concurrent hook or change its result.
/// The caller supplies only fixed labels and numeric counters.
pub(crate) fn record_hook(root: &Path, event: &str, cli: &str, outcome: &str) {
    let lock_path = root.join("hooks.lock");
    let Ok(exists) = plain_len(&lock_path) else {
        return;
    };
    let Ok(lock) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(exists.is_none())
        .open(lock_path)
    else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let line = format!("{secs} host={cli} event={event} {outcome}\n");
    let _ = append_bounded(root, "hooks.log", "hooks.log.1", line.as_bytes());
}

fn append_bounded(root: &Path, name: &str, backup: &str, line: &[u8]) -> std::io::Result<()> {
    if line.len() as u64 > CAP {
        return Ok(());
    }
    let path = root.join(name);
    let rotated = root.join(backup);
    let active_len = plain_len(&path)?;
    let rotated_len = plain_len(&rotated)?;
    // Leave unexpected oversized files untouched rather than retaining or extending them.
    if active_len.unwrap_or(0) > CAP || rotated_len.unwrap_or(0) > CAP {
        return Ok(());
    }
    let rotate = active_len.is_some_and(|len| len + line.len() as u64 > CAP);
    if rotate {
        if rotated_len.is_some() {
            fs::remove_file(&rotated)?;
        }
        fs::rename(&path, &rotated)?;
    }
    let mut file = fs::OpenOptions::new()
        .create_new(active_len.is_none() || rotate)
        .append(true)
        .open(&path)?;
    file.write_all(line)
}

fn plain_len(path: &Path) -> std::io::Result<Option<u64>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if crate::setup::is_plain_file(path) => Ok(Some(meta.len())),
        Ok(_) => Err(std::io::Error::other("log path is not a plain file")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// The lines of one of memb's own logs, oldest first, its rotated copy before it. Like the writers,
/// it looks only at ordinary files of about the size they keep.
pub fn lines(root: &Path, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for name in [format!("{name}.1"), name.to_string()] {
        let path = root.join(name);
        // `memb.log` is rotated after the line that crosses the cap, so it may be a little over.
        if matches!(plain_len(&path), Ok(Some(len)) if len <= CAP * 2) {
            let bytes = fs::read(&path).unwrap_or_default();
            out.extend(String::from_utf8_lossy(&bytes).lines().map(str::to_owned));
        }
    }
    out
}

/// How many lines the log holds and the kinds of the last few, for `memb doctor`.
pub fn summary(root: &Path) -> Option<(usize, Vec<String>)> {
    let path = root.join(LOG_NAME);
    if !crate::setup::is_plain_file(&path) {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    let kinds = lines
        .iter()
        .rev()
        .take(3)
        .rev()
        .filter_map(|l| l.split(' ').nth(2).map(str::to_owned))
        .collect();
    Some((lines.len(), kinds))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "memb-errlog-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn maintenance_rotates_before_exceeding_the_cap_and_replaces_history() {
        let d = temp("maintenance-rotation");
        let active = d.join(DAEMON_LOG);
        let rotated = d.join(DAEMON_ROTATED);
        let full = format!("{}\n", "a".repeat(CAP as usize - 1));
        record_maintenance(&d, &full);
        assert_eq!(fs::metadata(&active).unwrap().len(), CAP);
        assert!(!rotated.exists());
        let almost = format!("{}\n", "b".repeat(CAP as usize - 2));
        record_maintenance(&d, &almost);
        assert_eq!(fs::read_to_string(&rotated).unwrap(), full);
        record_maintenance(&d, "new\n");
        assert_eq!(fs::read_to_string(&rotated).unwrap(), almost);
        assert_eq!(fs::read_to_string(&active).unwrap(), "new\n");
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn maintenance_leaves_blocked_and_oversized_paths_alone() {
        let d = temp("maintenance-blocked");
        let active = d.join(DAEMON_LOG);
        let rotated = d.join(DAEMON_ROTATED);
        fs::create_dir(&active).unwrap();
        record_maintenance(&d, "new\n");
        assert!(active.is_dir());
        assert!(!rotated.exists());
        fs::remove_dir(&active).unwrap();
        let nearly_full = vec![b'a'; CAP as usize - 1];
        fs::write(&active, &nearly_full).unwrap();
        fs::create_dir(&rotated).unwrap();
        record_maintenance(&d, "new\n");
        assert_eq!(fs::read(&active).unwrap(), nearly_full);
        assert!(rotated.is_dir());
        fs::remove_dir(&rotated).unwrap();
        let oversized = vec![b'b'; CAP as usize + 1];
        fs::write(&rotated, &oversized).unwrap();
        record_maintenance(&d, "new\n");
        assert_eq!(fs::read(&active).unwrap(), nearly_full);
        assert_eq!(fs::read(&rotated).unwrap(), oversized);
        fs::remove_file(&rotated).unwrap();
        fs::write(&active, &oversized).unwrap();
        record_maintenance(&d, "new\n");
        assert_eq!(fs::read(&active).unwrap(), oversized);
        assert!(!rotated.exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_line_has_time_tool_kind_and_detail_on_one_line() {
        let d = temp("line");
        record(
            &d,
            "search",
            "busy",
            "timed out\nwaiting for OS lock on C:\\x\\store.lock",
        );
        let text = fs::read_to_string(d.join(LOG_NAME)).unwrap();
        assert_eq!(text.lines().count(), 1);
        let parts: Vec<&str> = text.trim_end().splitn(4, ' ').collect();
        assert!(parts[0].parse::<u64>().is_ok());
        assert_eq!((parts[1], parts[2]), ("search", "busy"));
        assert!(parts[3].starts_with("timed out waiting for OS lock"));
        let (count, kinds) = summary(&d).unwrap();
        assert_eq!((count, kinds), (1, vec!["busy".to_string()]));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn the_log_is_capped_and_rotated_once() {
        let d = temp("cap");
        let detail = "x".repeat(300);
        for _ in 0..2_000 {
            record(&d, "search", "internal", &detail);
        }
        let live = fs::metadata(d.join(LOG_NAME)).unwrap().len();
        assert!(live < CAP + 1_000, "live log {live} bytes");
        let rotated = fs::metadata(d.join(ROTATED)).unwrap().len();
        assert!(
            (CAP..CAP + 1_000).contains(&rotated),
            "rotated log {rotated} bytes"
        );
        assert!(
            fs::read_dir(&d).unwrap().count() == 2,
            "only memb.log and memb.log.1"
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn detail_that_looks_like_a_credential_is_withheld_and_long_detail_is_cut() {
        let d = temp("secret");
        record(
            &d,
            "remember",
            "internal",
            "failed for AKIAIOSFODNN7EXAMPLE somehow",
        );
        record(&d, "remember", "internal", &"y".repeat(5_000));
        let text = fs::read_to_string(d.join(LOG_NAME)).unwrap();
        assert!(!text.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(text.contains("withheld"));
        assert!(text.lines().all(|l| l.len() < 500));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_in_the_place_of_the_log_is_left_alone() {
        let d = temp("folder");
        fs::create_dir(d.join(LOG_NAME)).unwrap();
        record(&d, "search", "busy", "x");
        assert_eq!(
            fs::read_dir(d.join(LOG_NAME)).unwrap().count(),
            0,
            "nothing was written into the folder"
        );
        assert!(summary(&d).is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn tool_names_are_reduced_to_plain_characters() {
        let d = temp("tool");
        record(&d, "se arch\n\u{1b}[31m", "busy", "x");
        let text = fs::read_to_string(d.join(LOG_NAME)).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains(" search31m busy "), "{text}");
        let _ = fs::remove_dir_all(&d);
    }
}
