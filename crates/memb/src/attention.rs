//! Whether an agent still follows memb's own lessons (0.64.0; more than one since 0.71.0).
//!
//! In Claude Code a chat starts with the lessons `memb_core::handbook::WATCHED`. For each, the mod
//! (`hooks/attention.ts`) sees from facts whether it was broken: a time, a size, a commit, a
//! command. When half of those a chat was given are broken at once, rounded up, its early instructions
//! no longer count: the chat has context rot, and a compaction brings the lessons back. What was seen is kept here as
//! numbers, by the length of the chat, so that the owner can judge whether it helps.
//!
//! A hook may miss a breach. It never blames an agent that did nothing wrong: what is not certain is not
//! counted.
use crate::config::Config;
use memb_core::handbook::{is_ours, nodes, COMMIT, FAILURES, NO_WAIT, SHORT, WATCHED};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const USAGE: &str = "Usage: memb attention report [<days>] | settings | loaded <session> | shown <session> | commit <json> | record <json>";

/// More characters than this from one command are a slip against `SHORT`. The lesson names the number.
const MOST_OUTPUT: u64 = 16_000;
/// A command that was given more time than this, and took more, is a slip against `NO_WAIT`.
const LONGEST_WAIT_MS: u64 = 120_000;
/// A commit that changes more lines than this has a reason below its first line.
const TRIVIAL_LINES: u64 = 20;
/// So many earlier commits show whether a repository writes reasons at all.
const LAST_COMMITS: usize = 20;
/// Written by tools, so their lines say nothing about the size of a change.
const LOCK_FILES: [&str; 9] = [
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lock",
    "poetry.lock",
    "uv.lock",
    "go.sum",
];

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
    /// Replies that ran a shell command.
    replies: u32,
    /// Only in lines from before 0.71.0: replies without the mark that a lesson asked for then.
    #[serde(default, skip_serializing)]
    missed: u32,
    /// Slips against each lesson, by its id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    slips: BTreeMap<u64, u32>,
    /// The chat had context rot: `due` when memb only counts, `compacted`, or `failed` if the host
    /// refused it.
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
            && self.slips.keys().all(|id| is_ours(*id))
            && self
                .event
                .as_deref()
                .is_none_or(|e| matches!(e, "due" | "compacted" | "failed"))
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

/// Whether an agent here can follow `NO_WAIT` at all: background commands can be switched off, and a
/// script's chat (`claude -p`, the Agent SDK) ends without waiting for them.
pub fn can_run_in_background() -> bool {
    let is = |name: &str| std::env::var(name).unwrap_or_default();
    let off = is("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS").to_lowercase();
    matches!(off.as_str(), "" | "0" | "false" | "no" | "off")
        && !is("CLAUDE_CODE_ENTRYPOINT").starts_with("sdk-")
}

/// The lessons with a hook that this chat was given since it began or was last compacted. One it was
/// never given cannot be broken.
fn loaded(root: &Path, session: &str) -> Result<Vec<u64>, String> {
    let store = memb_store::Store::open(root)?;
    let mut given = Vec::new();
    for id in WATCHED {
        if store.with_db(|db| memb_scroll::was_shown(db, session, id))? {
            given.push(id);
        }
    }
    Ok(given)
}

/// The memories this chat was shown, a line for each. The person's lessons go before memb's, and a fact can say
/// how they want something done, so what one of them may ask for is no slip.
fn shown_text(root: &Path, session: &str) -> Result<String, String> {
    let store = memb_store::Store::open(root)?;
    let shown = store.with_db(|db| memb_scroll::all_shown(db, session))?;
    let nodes = store.load_all_nodes()?;
    let mut text = String::new();
    for node in shown.iter().filter_map(|id| nodes.get(id)) {
        let field = |name: &str| node.properties.get(name).and_then(|v| v.as_str());
        let parts = [Some(node.title.as_str()), Some(node.desc.as_str())];
        let more = ["when", "unless", memb_core::DETAILS].map(field);
        for part in parts.into_iter().chain(more).flatten() {
            text += &part.replace(['\n', '\r'], " ");
            text += " ";
        }
        text += "\n";
    }
    Ok(text)
}

/// A command that may have made a commit.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ran {
    cwd: PathBuf,
    command: String,
    since_ms: u64,
}

fn git(folder: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .current_dir(folder)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether a commit message says anything below its first line, besides who wrote it.
fn has_reason(below: &str) -> bool {
    const SIGNATURES: [&str; 4] = [
        "co-authored-by:",
        "signed-off-by:",
        "change-id:",
        "\u{1f916} generated with",
    ];
    below
        .lines()
        .map(|l| l.trim().to_lowercase())
        .any(|l| !l.is_empty() && !SIGNATURES.iter().any(|s| l.starts_with(s)))
}

/// Whether this command made a commit that gives no reason, seen from git alone. Everything unclear is
/// a no: a commit that may be someone else's, a merge, a repository that is new or has another custom.
fn commits_without_reason(ran: &Ran) -> bool {
    let read = || -> Option<bool> {
        let newest = git(
            &ran.cwd,
            &[
                "log",
                "-1",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--numstat",
                "--format=%ct%x00%P%x00%B%x00",
            ],
        )?;
        let mut parts = newest.splitn(4, '\0');
        let at: u64 = parts.next()?.trim().parse().ok()?;
        let parents = parts.next()?.split_whitespace().count();
        let (message, changes) = (parts.next()?.trim(), parts.next()?);
        let (first, below) = message.split_once('\n').unwrap_or((message, ""));
        // Made while the command ran, and with its words: the person may commit at the same moment.
        let is_its_own =
            at >= ran.since_ms / 1000 && first.len() >= 8 && ran.command.contains(first);
        if !is_its_own || parents != 1 || has_reason(below) {
            return Some(false);
        }
        let lines: u64 = changes
            .lines()
            .filter_map(|l| {
                let mut cells = l.splitn(3, '\t');
                let (added, removed) = (cells.next()?.parse::<u64>(), cells.next()?.parse::<u64>());
                let name = cells.next()?.rsplit('/').next()?;
                (!LOCK_FILES.contains(&name)).then_some(added.ok()? + removed.ok()?)
            })
            .sum();
        if lines <= TRIVIAL_LINES {
            return Some(false);
        }
        let count = format!("-{LAST_COMMITS}");
        let earlier = git(&ran.cwd, &["log", &count, "--skip=1", "--format=%b%x00"])?;
        let bodies: Vec<&str> = earlier.split_terminator('\0').collect();
        let with_reason = bodies.iter().filter(|b| has_reason(b)).count();
        Some(bodies.len() >= LAST_COMMITS && with_reason * 2 >= LAST_COMMITS)
    };
    read().unwrap_or(false)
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
        sum.1 += s.slips.values().sum::<u32>();
    }
    let mut out = format!(
        "Replies that ran a shell command, and slips against memb's lessons. Last {days} days, {} chat(s).\n\nLength of the chat     Replies  Slips\n",
        chats.len()
    );
    for (step, (replies, slips)) in &by_length {
        let share = f64::from(*slips) * 100.0 / f64::from((*replies).max(1));
        let length = format!(
            "{} to {} k tokens",
            step * STEP / 1000,
            (step + 1) * STEP / 1000
        );
        out += &format!("{length:<22} {replies:>7}  {slips:>5} ({share:.0} per 100)\n");
    }
    let at = |event: &str| -> Vec<String> {
        all.iter()
            .filter(|s| s.event.as_deref() == Some(event))
            .map(|s| format!("{} k", s.tokens / 1000))
            .collect()
    };
    let mut slips: BTreeMap<u64, u32> = BTreeMap::new();
    for (id, n) in all.iter().flat_map(|s| &s.slips) {
        *slips.entry(*id).or_default() += n;
    }
    if !slips.is_empty() {
        out += "\nSlips against each of memb's lessons:\n";
        for (id, n) in &slips {
            let title = nodes(true).get(id).map(|l| l.title.clone());
            out += &format!("{n:>7}  #{id} {}\n", title.unwrap_or_default());
        }
    }
    let due = at("due");
    if !due.is_empty() {
        out += &format!(
            "\nIn {} case(s) half of a chat's lessons were broken at once, at {} tokens. memb only counted; `memb config set attention.compact true` lets it compact such a chat.\n",
            due.len(),
            due.join(", ")
        );
    }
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
                json!({
                    "enabled": a.enabled, "compact": a.compact, "strikes": a.strikes, "window": a.window,
                    "min_tokens": a.min_tokens, "most_output": MOST_OUTPUT, "longest_wait_ms": LONGEST_WAIT_MS,
                    "lessons": {"wait": NO_WAIT, "output": SHORT, "commit": COMMIT, "failure": FAILURES},
                })
            );
            Ok(())
        }
        ["record", raw] => record(root, raw, now),
        ["loaded", session] => loaded(root, session).map(|ids| println!("{}", json!(ids))),
        ["shown", session] => shown_text(root, session).map(|text| print!("{text}")),
        ["commit", raw] => serde_json::from_str::<Ran>(raw)
            .map(|ran| println!("{}", commits_without_reason(&ran)))
            .map_err(|_| "that does not describe a command".to_string()),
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
        let seen = |tokens: u64, replies: u32, slips: u32| {
            let mut seen = json!({"session": "abc-1", "model": "claude-x[1m]", "tokens": tokens, "replies": replies});
            if slips > 0 {
                seen["slips"] = json!({NO_WAIT.to_string(): slips});
            }
            seen
        };
        put(seen(20_000, 9, 9), day).unwrap();
        put(seen(20_000, 8, 0), 99 * day).unwrap();
        put(seen(49_999, 2, 1), 99 * day).unwrap();
        let mut last = seen(310_000, 4, 3);
        last["event"] = "compacted".into();
        put(last, 100 * day).unwrap();
        let text = report(&root, 30, 100 * day);
        assert!(
            text.contains("0 to 50 k tokens            10      1 (10 per 100)"),
            "{text}"
        );
        assert!(
            text.contains("300 to 350 k tokens          4      3 (75 per 100)"),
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
        for bad in [words, name, event, json!({}), json!("x".repeat(2000))] {
            assert!(put(bad, day).is_err());
        }
        assert_eq!(fs::read_to_string(file(&root)).unwrap().lines().count(), 4);
        // A line from before 0.71.0 can still be read.
        let mut old = seen(120_000, 5, 0);
        old["missed"] = 2.into();
        put(old, 100 * day).unwrap();
        assert!(report(&root, 30, 100 * day).contains("100 to 150 k tokens          5      0"));
        // The lessons name the numbers their hooks go by.
        assert!(nodes(true)[&NO_WAIT]
            .desc
            .contains(&LONGEST_WAIT_MS.to_string()));
        assert!(nodes(true)[&FAILURES].desc.contains("set -o pipefail"));
        assert!(nodes(true)[&SHORT].desc.contains("16,000") && MOST_OUTPUT == 16_000);
        let details = nodes(true)[&COMMIT].properties[memb_core::DETAILS].to_string();
        assert!(details.contains(&format!("More than {TRIVIAL_LINES} changed lines")));
        let mut slip = seen(210_000, 4, 0);
        slip["slips"] = json!({SHORT.to_string(): 2});
        slip["event"] = "due".into();
        put(slip.clone(), 100 * day).unwrap();
        let text = report(&root, 30, 100 * day);
        assert!(
            text.contains("2  #1000004 Keep long output out of the chat"),
            "{text}"
        );
        assert!(
            text.contains("In 1 case(s)") && text.contains("attention.compact true"),
            "{text}"
        );
        slip["slips"] = json!({"7": 1});
        assert!(put(slip, day).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_a_commit_that_is_surely_without_a_reason_is_a_slip() {
        let root = std::env::temp_dir().join(format!("memb-reason-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let run = |args: &[&str]| {
            let who = [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.org",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=none",
            ];
            assert!(git(&root, &[&who, args].concat()).is_some(), "{args:?}");
        };
        let write =
            |name: &str, lines: usize| fs::write(root.join(name), "x\n".repeat(lines)).unwrap();
        let slip = |command: &str, since_ms: u64| {
            commits_without_reason(&Ran {
                cwd: root.clone(),
                command: command.into(),
                since_ms,
            })
        };
        let commit = |message: &str| {
            run(&["add", "-A"]);
            run(&["commit", "-q", "-m", message]);
            slip(&format!("git commit -m '{message}'"), 0)
        };
        run(&["init", "-q", "-b", "main"]);
        // A practice repository: too young to have a custom.
        write("a", 100);
        assert!(!commit("A big first commit"));
        write("a", 200);
        assert!(!commit("A big second commit"));
        for i in 0..20 {
            write("n", i + 1);
            assert!(!commit(&format!(
                "Step number {i}\n\nWhy: to have a history."
            )));
        }
        write("a", 300);
        assert!(commit("A big change without a word"));
        // The same commit, but made before the command began, or by someone else meanwhile.
        assert!(!slip(
            "git commit -m 'A big change without a word'",
            u64::MAX
        ));
        assert!(!slip("git commit -F message.txt", 0));
        assert!(!slip("git status", 0));
        // Signatures are no reason, a reason is one.
        write("a", 400);
        assert!(commit(
            "A big signed change\n\nCo-Authored-By: Claude <noreply@example.org>"
        ));
        write("a", 500);
        assert!(!commit("A big explained change\n\nWhy: it was needed."));
        // Small, a lock file, and exactly at the edge.
        write("a", 520);
        assert!(!commit("Exactly twenty lines"));
        write("Cargo.lock", 900);
        assert!(!commit("A new lock file only"));
        write("a", 541);
        assert!(commit("One line more than that"));
        // A merge.
        run(&["switch", "-q", "-c", "side", "HEAD~3"]);
        write("b", 100);
        commit("A big change at the side");
        run(&["switch", "-q", "main"]);
        run(&[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge the side work",
            "side",
        ]);
        assert!(!slip("git merge -m 'Merge the side work' side", 0));
        // A repository whose custom is one line.
        for i in 0..20 {
            write("n", i + 50);
            commit(&format!("chore: one line {i}"));
        }
        write("a", 900);
        assert!(!commit("feat: big, and one line as always here"));
        // No repository, or none that can be read.
        let nowhere = Ran {
            cwd: root.join("missing"),
            command: "git commit".into(),
            since_ms: 0,
        };
        assert!(!commits_without_reason(&nowhere));
        fs::remove_dir_all(&root).unwrap();
    }
}
