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
