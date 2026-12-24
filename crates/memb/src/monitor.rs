//! What the monitor data of `memb web` contains (`/api/monitor`): the daemon, the curator,
//! the proposals waiting, the latest runs, the node counts and the latest versions. Read-only;
//! it opens nothing for writing and never prints a path, a command line or a prompt.
use crate::{config, curator_report, revision_summary};
use memb_curator::{ledger, links};
use memb_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

const REPORT_DAYS: u64 = 7;
const DAY_MS: u64 = 86_400_000;
const LIST_LIMIT: usize = 30;

fn clip(text: &str, max: usize) -> String {
    let mut out: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(max)
        .collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

/// `Some(true)` when a daemon holds the lock of this data folder. A shared lock that is taken at
/// once is released at once; `acquire_daemon_lock` retries for a moment, so the probe cannot make
/// a starting daemon give up.
pub(crate) fn daemon_running(root: &Path) -> Option<bool> {
    use std::fs::{File, TryLockError};
    let file = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("daemon.lock"))
        .ok()?;
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            Some(false)
        }
        Err(TryLockError::WouldBlock) => Some(true),
        Err(TryLockError::Error(_)) => None,
    }
}

fn program(command: &str) -> String {
    let first = command.split_whitespace().next().unwrap_or("");
    Path::new(first)
        .file_stem()
        .map_or(String::new(), |s| s.to_string_lossy().to_string())
}

pub fn snapshot(store: &Store) -> Result<Value, &'static str> {
    let now = crate::now_ms().map_err(|_| "clock unavailable")?;
    let root = store.root();
    let cfg = config::Config::load(root).map_err(|_| "config unreadable")?;
    let logs = root.join("logs");

    // Nodes.
    let nodes = store.load_all_nodes().map_err(|_| "store unreadable")?;
    let mut by_form: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for n in nodes.values() {
        *by_form
            .entry(format!("{:?}", n.form).to_lowercase())
            .or_default()
            .entry(format!("{:?}", n.status).to_lowercase())
            .or_default() += 1;
    }

    // Evidence waiting to be curated.
    let (uncurated, staged, paused, last_curation) = store
        .with_db(|db| {
            Ok((
                memb_scroll::list_uncurated_chunks(db, 1000)?.len(),
                memb_scroll::list_staged_chunks(db, 1000)?.len(),
                links::auto_apply_paused(db)?,
                links::last_curation_ms(db)?,
            ))
        })
        .map_err(|_| "store unreadable")?;

    // Proposals.
    let proposals = store
        .with_db(|db| ledger::list(db, None, 200))
        .map_err(|_| "store unreadable")?;
    let mut by_status: BTreeMap<String, u64> = BTreeMap::new();
    for p in &proposals {
        *by_status
            .entry(format!("{:?}", p.status).to_lowercase())
            .or_default() += 1;
    }
    let row = |p: &ledger::StoredProposal| {
        json!({
            "id": p.id, "status": format!("{:?}", p.status).to_lowercase(),
            "action": p.action["action"], "created_ms": p.created_ms, "run": p.run,
            "auto": p.auto, "sources": p.sources.len(), "after": p.after,
            "title": clip(p.action["title"].as_str().unwrap_or(""), 160),
            "desc": clip(p.action["desc"].as_str().unwrap_or(""), 400),
            "node": p.action.get("id").or_else(|| p.action.get("old_id")),
        })
    };
    let pending: Vec<Value> = proposals
        .iter()
        .filter(|p| p.status == ledger::Status::Pending)
        .take(LIST_LIMIT)
        .map(row)
        .collect();
    let decided: Vec<Value> = proposals
        .iter()
        .filter(|p| p.status != ledger::Status::Pending)
        .take(LIST_LIMIT)
        .map(row)
        .collect();

    // The curator's calls.
    let since = now.saturating_sub(REPORT_DAYS * DAY_MS);
    let records = curator_report::read_records(&logs, since);
    let report = curator_report::render(&records, &proposals, since, now);
    let runs: Vec<Value> = records
        .iter()
        .rev()
        .filter(|r| r["purpose"] == "curate" || r["agentic"].is_object())
        .take(20)
        .map(|r| {
            let a = &r["agentic"];
            json!({
                "time_utc": r["time_utc"], "purpose": r["purpose"], "program": r["program"],
                "model": r["model"], "outcome": clip(r["outcome"].as_str().unwrap_or(""), 80),
                "duration_ms": r["duration_ms"], "tokens": r["tokens_total"],
                "terminal": a["terminal"], "tool_calls": a["tool_calls"],
                "refusals": a["tool_errors"], "packets": a["packets"], "settled": a["settled"],
                "proposals": a["proposals"].as_array().map(Vec::len),
                "run": a["run_id"],
            })
        })
        .collect();

    let revisions: Vec<Value> = store
        .list_revisions(None, 15)
        .map_err(|_| "store unreadable")?
        .iter()
        .map(revision_summary)
        .collect();

    let d = &cfg.scheduler;
    let chain: Vec<String> = std::iter::once(cfg.curator.cli_command.as_str())
        .chain(cfg.curator.fallbacks())
        .map(program)
        .collect();
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "now_ms": now,
        "daemon": {"running": daemon_running(root), "curation": cfg.curator.daemon_enabled,
                   "routine": format!("{:02}:{:02} WIB", d.routine_wib_hour, d.routine_wib_minute),
                   "last_curation_ms": last_curation},
        "curator": {"protocol": cfg.curator.protocol, "auto_apply": cfg.curator.auto_apply,
                    "auto_apply_paused": paused, "max_auto_edits": cfg.curator.max_auto_edits,
                    "chain": chain},
        "nodes": by_form,
        "evidence": {"uncurated_chunks": uncurated, "staged_chunks": staged},
        "proposals": {"by_status": by_status, "pending": pending, "decided": decided},
        "runs": runs,
        "report": report,
        "versions": {"kept_per_node": memb_store::MAX_NODE_VERSIONS, "recent": revisions},
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_named_without_its_path_or_arguments() {
        assert_eq!(
            program("opencode run --pure -m azure/gpt-6-luna"),
            "opencode"
        );
        let full = if cfg!(windows) {
            r"C:\tools\agy.exe --model x"
        } else {
            "/opt/tools/agy --model x"
        };
        assert_eq!(program(full), "agy");
        assert_eq!(program(""), "");
    }

    #[test]
    fn text_is_cut_and_stripped_of_control_characters() {
        assert_eq!(clip("a\u{7}b", 10), "ab");
        assert_eq!(clip("abcdef", 3), "abc…");
        assert_eq!(clip("abc", 3), "abc");
    }
}
