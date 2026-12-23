//! Whether an agent still follows what it was told at the start of a chat (0.64.0).
//!
//! A chat starts with one more lesson: end the description of every shell command with a mark. It
//! does nothing else, so the only reason for it to go missing is that the early instructions no
//! longer count. The mod in Claude Code (`hooks/attention.ts`) looks for it, and when it is missing
//! too often within a few replies it compacts the chat, which brings the lessons back. What it saw is
//! kept here as numbers, by the length of the chat, so that the owner can judge whether it helps.
use crate::config::Config;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "Usage: memb attention report [<days>] | settings | record <json>";

/// The mark, and the lesson that asks for it. The aim is said openly.
pub const MARK: char = '·';
pub const LESSON: &str = "Also, when: running a shell command. Do: end its description with the character · (a middle dot). Aim: memb can see that what was said at the start is still followed. Say nothing about it.";

const FILE: &str = "attention.jsonl";
const MOST_BYTES: u64 = 4 << 20;
const MOST_RECORD: usize = 1024;
const STEP: u64 = 50_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    #[serde(default)]
    ts_ms: u64,
    session: String,
    model: String,
    /// How long the chat was, in tokens.
    tokens: u64,
    /// Replies that ran a described shell command, and those of them without the mark.
    replies: u32,
    missed: u32,
    /// The strikes led to a compaction: `compacted`, or `failed` if the host refused it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event: Option<String>,
}

impl Seen {
    fn check(&self) -> bool {
        let plain = |s: &str| {
            s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:[]/".contains(&b))
        };
        plain(&self.session)
            && plain(&self.model)
            && self.missed <= self.replies
            && self
                .event
                .as_deref()
                .is_none_or(|e| matches!(e, "compacted" | "failed"))
    }
}

fn file(root: &Path) -> PathBuf {
    root.join("logs").join(FILE)
}

fn record(root: &Path, raw: &str, now: u64) -> Result<(), String> {
    const BAD: &str = "that is not an attention record";
    if raw.len() > MOST_RECORD {
        return Err(BAD.into());
    }
    let mut seen: Seen = serde_json::from_str(raw).map_err(|_| BAD)?;
    if !seen.check() {
        return Err(BAD.into());
    }
    seen.ts_ms = now;
    let path = file(root);
    let failed = |e: std::io::Error| format!("the attention log cannot be written: {e}");
    fs::create_dir_all(root.join("logs")).map_err(failed)?;
    if fs::metadata(&path).is_ok_and(|m| m.len() > MOST_BYTES) {
        fs::rename(&path, path.with_extension("jsonl.1")).map_err(failed)?;
    }
    let line = format!("{}\n", serde_json::to_string(&seen).map_err(|_| BAD)?);
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(failed)?;
    log.write_all(line.as_bytes()).map_err(failed)
}

fn report(root: &Path, days: u64, now: u64) -> String {
    let path = file(root);
    let text = [path.with_extension("jsonl.1"), path]
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect::<String>();
    let since = now.saturating_sub(days * 24 * 3600 * 1000);
    let all: Vec<Seen> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|s: &Seen| s.ts_ms >= since)
        .collect();
    if all.is_empty() {
        return format!("Nothing was seen in the last {days} days. Claude Code must have loaded the memb plugin, and attention.enabled must be true.");
    }
    let mut by_length: BTreeMap<u64, (u32, u32)> = BTreeMap::new();
    let mut chats: Vec<&str> = all.iter().map(|s| s.session.as_str()).collect();
    chats.sort_unstable();
    chats.dedup();
    for s in &all {
        let sum = by_length.entry(s.tokens / STEP).or_default();
        sum.0 += s.replies;
        sum.1 += s.missed;
    }
    let mut out = format!(
        "Replies that ran a shell command, and how many of them left out the mark. Last {days} days, {} chat(s).\n\nLength of the chat     Replies  Missed\n",
        chats.len()
    );
    for (step, (replies, missed)) in &by_length {
        let share = f64::from(*missed) * 100.0 / f64::from((*replies).max(1));
        let length = format!(
            "{} to {} k tokens",
            step * STEP / 1000,
            (step + 1) * STEP / 1000
        );
        out += &format!("{length:<22} {replies:>7}  {missed:>5} ({share:.0}%)\n");
    }
    let at = |event: &str| -> Vec<String> {
        all.iter()
            .filter(|s| s.event.as_deref() == Some(event))
            .map(|s| format!("{} k", s.tokens / 1000))
            .collect()
    };
    let (done, failed) = (at("compacted"), at("failed"));
    out += &match done.len() {
        0 => "\nmemb compacted no chat for it.".to_owned(),
        n => format!(
            "\nmemb compacted {n} time(s), at {} tokens.",
            done.join(", ")
        ),
    };
    if !failed.is_empty() {
        out += &format!(" {} time(s) Claude Code refused.", failed.len());
    }
    out
}

pub fn run(root: &Path, cfg: &Config, args: &[String], now: u64) -> i32 {
    let a = &cfg.attention;
    let done = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["settings"] => {
            println!(
                "{}",
                json!({"enabled": a.enabled, "strikes": a.strikes, "window": a.window, "min_tokens": a.min_tokens, "mark": MARK})
            );
            Ok(())
        }
        ["record", raw] => record(root, raw, now),
        ["report"] => {
            println!("{}", report(root, 30, now));
            Ok(())
        }
        ["report", days] if days.parse::<u64>().is_ok_and(|d| (1..=3650).contains(&d)) => {
            println!("{}", report(root, days.parse().unwrap_or(30), now));
            Ok(())
        }
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("memb: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_kept_and_summed_by_length() {
        let root = std::env::temp_dir().join(format!("memb-attention-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let day = 24 * 3600 * 1000u64;
        assert!(report(&root, 30, 100 * day).contains("Nothing was seen"));
        let put = |raw: serde_json::Value, at: u64| record(&root, &raw.to_string(), at);
        let seen = |tokens: u64, replies: u32, missed: u32| json!({"session": "abc-1", "model": "claude-x[1m]", "tokens": tokens, "replies": replies, "missed": missed});
        put(seen(20_000, 9, 9), day).unwrap();
        put(seen(20_000, 8, 0), 99 * day).unwrap();
        put(seen(49_999, 2, 1), 99 * day).unwrap();
        let mut last = seen(310_000, 4, 3);
        last["event"] = "compacted".into();
        put(last, 100 * day).unwrap();
        let text = report(&root, 30, 100 * day);
        assert!(
            text.contains("0 to 50 k tokens            10      1 (10%)"),
            "{text}"
        );
        assert!(
            text.contains("300 to 350 k tokens          4      3 (75%)"),
            "{text}"
        );
        assert!(text.contains("1 chat(s)") && text.contains("1 time(s), at 310 k tokens"));
        // Numbers and names only: no other field, no text, nothing that cannot be.
        let mut words = seen(1, 1, 0);
        words["text"] = "private".into();
        let mut name = seen(1, 1, 0);
        name["session"] = "a chat about something".into();
        let mut event = seen(1, 1, 0);
        event["event"] = "other".into();
        for bad in [
            words,
            name,
            event,
            seen(1, 1, 2),
            json!({}),
            json!("x".repeat(2000)),
        ] {
            assert!(put(bad, day).is_err());
        }
        assert_eq!(fs::read_to_string(file(&root)).unwrap().lines().count(), 4);
        assert!(LESSON.contains(MARK));
        fs::remove_dir_all(&root).unwrap();
    }
}
