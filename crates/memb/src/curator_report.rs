//! `memb curate report [--since 7d]`: what the curation agents did in a period, read from the
//! call log (`logs/agent-calls.jsonl` and its rotated files) and the proposal ledger. It runs
//! no model, writes nothing, and prints counts, fixed sentences, ids and action names only:
//! never a chunk, a node title or a prompt.
use memb_curator::ledger::{Status, StoredProposal};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

pub const REPORT_USAGE: &str = "Usage: memb curate report [--since <N>d|<N>h]";
const DAY_MS: u64 = 86_400_000;
const HOUR_MS: u64 = 3_600_000;

/// `7d` or `36h` as milliseconds (1 hour to 365 days). No argument is seven days.
pub fn parse_since(arg: Option<&str>) -> Option<u64> {
    let Some(arg) = arg else {
        return Some(7 * DAY_MS);
    };
    let (digits, unit) = arg.split_at(arg.len().checked_sub(1)?);
    let n: u64 = digits.parse().ok()?;
    let ms = match unit {
        "d" => n.checked_mul(DAY_MS)?,
        "h" => n.checked_mul(HOUR_MS)?,
        _ => return None,
    };
    (HOUR_MS..=365 * DAY_MS).contains(&ms).then_some(ms)
}

/// The call-log records at or after `since_ms`, from the live log and the rotated ones.
pub fn read_records(logs: &Path, since_ms: u64) -> Vec<Value> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(logs) else {
        return out;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name == "agent-calls.jsonl" || name.starts_with("agent-calls.jsonl.")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if v["ts_ms"].as_u64().is_some_and(|t| t >= since_ms) {
                    out.push(v);
                }
            }
        }
    }
    out.sort_by_key(|v| v["ts_ms"].as_u64().unwrap_or(0));
    out
}

fn bump(map: &mut BTreeMap<String, u64>, key: &str, by: u64) {
    *map.entry(key.to_string()).or_default() += by;
}

fn list(map: &BTreeMap<String, u64>) -> String {
    if map.is_empty() {
        return "none".into();
    }
    let mut rows: Vec<_> = map.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    rows.iter()
        .map(|(k, n)| format!("{k} {n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn status_name(s: &Status) -> &'static str {
    match s {
        Status::Pending => "pending",
        Status::Applying => "applying",
        Status::Applied => "applied",
        Status::RolledBack => "rolled_back",
        Status::Rejected => "rejected",
        Status::Expired => "expired",
    }
}

/// The report text for `records` (already limited to the period) and the proposals created
/// in it.
pub fn render(records: &[Value], proposals: &[StoredProposal], since_ms: u64, now: u64) -> String {
    let mut out = String::new();
    let days = (now.saturating_sub(since_ms)) as f64 / DAY_MS as f64;
    let _ = writeln!(out, "Curation report: the last {days:.1} days.");
    if records.is_empty() {
        let _ = writeln!(
            out,
            "No agent calls in this period. The call log is kept 30 days by default (MEMB_LOG_KEEP_DAYS changes it)."
        );
    }

    let mut purposes = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    let mut models: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    for r in records {
        bump(&mut purposes, r["purpose"].as_str().unwrap_or("?"), 1);
        let outcome = r["outcome"].as_str().unwrap_or("?");
        let short = if outcome.starts_with("skipped") {
            "skipped"
        } else if outcome == "ok" {
            "ok"
        } else {
            "failed"
        };
        bump(&mut outcomes, short, 1);
        let label = format!(
            "{} {}",
            r["program"].as_str().unwrap_or("?"),
            r["model"].as_str().unwrap_or("")
        )
        .trim()
        .to_string();
        let e = models.entry(label).or_default();
        e.0 += 1;
        e.1 += r["tokens_total"].as_u64().unwrap_or(0);
        e.2 += r["duration_ms"].as_u64().unwrap_or(0);
    }
    let _ = writeln!(
        out,
        "Calls: {} ({}). Outcomes: {}.",
        records.len(),
        list(&purposes),
        list(&outcomes)
    );
    for (label, (calls, tokens, ms)) in &models {
        let _ = writeln!(
            out,
            "  {label}: {calls} call(s), {tokens} tokens, {} s",
            ms / 1000
        );
    }

    // Agent runs (protocol agentic).
    let runs: Vec<&Value> = records
        .iter()
        .filter(|r| r["agentic"].is_object())
        .collect();
    if runs.is_empty() {
        let _ = writeln!(out, "Agent runs: none.");
    } else {
        let (mut terminal, mut errors, mut defers) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let (mut tools, mut refusals, mut packets, mut settled, mut proposed) =
            (0u64, 0u64, 0u64, 0u64, 0u64);
        let (mut slowest, mut at_limit) = (0u64, 0u64);
        for r in &runs {
            let a = &r["agentic"];
            bump(&mut terminal, a["terminal"].as_str().unwrap_or("?"), 1);
            tools += a["tool_calls"].as_u64().unwrap_or(0);
            refusals += a["tool_errors"].as_u64().unwrap_or(0);
            packets += a["packets"].as_u64().unwrap_or(0);
            settled += a["settled"].as_u64().unwrap_or(0);
            proposed += a["proposals"].as_array().map_or(0, |p| p.len() as u64);
            for e in a["first_errors"].as_array().into_iter().flatten() {
                if let Some(s) = e.as_str() {
                    bump(&mut errors, s, 1);
                }
            }
            if let Some(reasons) = a["defer_reasons"].as_object() {
                for (k, n) in reasons {
                    bump(&mut defers, k, n.as_u64().unwrap_or(0));
                }
            }
            let secs = r["duration_ms"].as_u64().unwrap_or(0) / 1000;
            slowest = slowest.max(secs);
            if secs + 15 >= memb_curator::agentic::RUN_DEADLINE_SECS {
                at_limit += 1;
            }
        }
        let _ = writeln!(
            out,
            "Agent runs: {}. Ended: {}. Slowest {} s (limit {} s; {} at the limit).",
            runs.len(),
            list(&terminal),
            slowest,
            memb_curator::agentic::RUN_DEADLINE_SECS,
            at_limit
        );
        let _ = writeln!(
            out,
            "  Tool calls {tools} ({} per run), refusals {refusals}. Packets {packets}, settled {settled}. Proposals queued {proposed}.",
            tools / runs.len() as u64
        );
        let _ = writeln!(out, "  Defers by reason: {}.", list(&defers));
        if !errors.is_empty() {
            let mut rows: Vec<_> = errors.iter().collect();
            rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
            let _ = writeln!(out, "  Most common refusals (first of each run):");
            for (sentence, n) in rows.into_iter().take(5) {
                let _ = writeln!(out, "    {n} x {sentence}");
            }
        }
    }

    // Proposals created in the period.
    let mine: Vec<&StoredProposal> = proposals
        .iter()
        .filter(|p| p.created_ms >= since_ms)
        .collect();
    if mine.is_empty() {
        let _ = writeln!(out, "Proposals created in this period: none.");
        return out;
    }
    let mut by_action: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    let mut by_run: BTreeMap<String, u64> = BTreeMap::new();
    for p in &mine {
        let action = p.action["action"].as_str().unwrap_or("?").to_string();
        bump(
            by_action.entry(action).or_default(),
            status_name(&p.status),
            1,
        );
        bump(&mut by_run, p.run.as_deref().unwrap_or("none"), 1);
    }
    let _ = writeln!(out, "Proposals created in this period: {}.", mine.len());
    if proposals.len() >= 200 {
        let _ = writeln!(
            out,
            "  (The ledger listing holds the newest 200 proposals; older ones in this period are not counted.)"
        );
    }
    for (action, statuses) in &by_action {
        let _ = writeln!(out, "  {action}: {}", list(statuses));
    }
    let mut runs_by_size: Vec<_> = by_run.iter().collect();
    runs_by_size.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let _ = writeln!(
        out,
        "  Runs (proposals each): {}.",
        runs_by_size
            .iter()
            .take(8)
            .map(|(r, n)| format!("{r} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let edits: Vec<String> = mine
        .iter()
        .filter(|p| {
            matches!(
                p.action["action"].as_str(),
                Some("UPDATE" | "RETRACT" | "CLAIM_SUPERSEDE" | "LESSON_MERGE")
            )
        })
        .map(|p| {
            format!(
                "#{} {} {}{}",
                p.id,
                p.action["action"].as_str().unwrap_or("?"),
                status_name(&p.status),
                if p.auto { " (auto)" } else { "" }
            )
        })
        .collect();
    if edits.is_empty() {
        let _ = writeln!(out, "Edits and retractions to review: none.");
    } else {
        let _ = writeln!(
            out,
            "Edits and retractions to review ({}): {}. `memb proposals show <id>` has the exact action; `memb proposals rollback <id>` or `rollback --run <run>` undoes applied ones.",
            edits.len(),
            edits.join(", ")
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn proposal(
        id: u64,
        action: &str,
        status: Status,
        run: Option<&str>,
        auto: bool,
    ) -> StoredProposal {
        StoredProposal {
            id,
            status,
            created_ms: 5_000,
            decided_ms: None,
            action: json!({"action": action, "title": "SECRET TITLE"}),
            sources: Vec::new(),
            node_id: None,
            revisions: Vec::new(),
            auto,
            after: Vec::new(),
            run: run.map(str::to_string),
        }
    }

    #[test]
    fn since_is_read_strictly() {
        assert_eq!(parse_since(None), Some(7 * DAY_MS));
        assert_eq!(parse_since(Some("3d")), Some(3 * DAY_MS));
        assert_eq!(parse_since(Some("36h")), Some(36 * HOUR_MS));
        for bad in ["", "d", "0d", "366d", "7", "7w", "-1d", "1.5d"] {
            assert_eq!(parse_since(Some(bad)), None, "{bad}");
        }
    }

    #[test]
    fn the_report_counts_runs_refusals_and_edits_and_prints_no_text() {
        let records = vec![
            json!({"ts_ms": 10_000, "purpose": "curate", "outcome": "ok", "program": "opencode",
                   "model": "gpt-6-luna", "tokens_total": 1000, "duration_ms": 90_000,
                   "agentic": {"terminal": "done", "tool_calls": 40, "tool_errors": 2,
                               "packets": 3, "settled": 3, "proposals": [1, 2],
                               "first_errors": ["parents[0] must be an integer from 1 up, got a string"],
                               "defer_reasons": {"not_durable": 2}}}),
            json!({"ts_ms": 20_000, "purpose": "curate", "outcome": "failed: x", "program": "opencode",
                   "model": "gpt-6-luna", "tokens_total": 500, "duration_ms": 600_000,
                   "agentic": {"terminal": "process_failed", "tool_calls": 10, "tool_errors": 0,
                               "packets": 2, "settled": 0, "proposals": []}}),
            json!({"ts_ms": 30_000, "purpose": "summary", "outcome": "skipped: quota wait",
                   "program": "codex"}),
        ];
        let proposals = vec![
            proposal(1, "KNOWLEDGE_UPSERT", Status::Applied, Some("r1"), false),
            proposal(2, "RETRACT", Status::Applied, Some("r1"), true),
            proposal(3, "UPDATE", Status::Pending, Some("r2"), false),
        ];
        let text = render(&records, &proposals, 0, DAY_MS);
        for want in [
            "Calls: 3 (curate 2, summary 1)",
            "failed 1, ok 1, skipped 1",
            "Agent runs: 2. Ended: done 1, process_failed 1",
            "Slowest 600 s (limit 600 s; 1 at the limit)",
            "Tool calls 50 (25 per run), refusals 2",
            "Defers by reason: not_durable 2",
            "1 x parents[0] must be an integer from 1 up, got a string",
            "Proposals created in this period: 3",
            "RETRACT: applied 1",
            "Edits and retractions to review (2): #2 RETRACT applied (auto), #3 UPDATE pending",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert!(!text.contains("SECRET TITLE"), "{text}");
    }

    #[test]
    fn an_empty_period_says_so() {
        let text = render(&[], &[], 0, DAY_MS);
        assert!(text.contains("No agent calls in this period"), "{text}");
        assert!(text.contains("Agent runs: none."), "{text}");
        assert!(
            text.contains("Proposals created in this period: none."),
            "{text}"
        );
    }

    #[test]
    fn records_before_the_period_and_unreadable_lines_are_skipped() {
        let dir = std::env::temp_dir().join(format!("memb-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("agent-calls.jsonl"),
            "{\"ts_ms\": 100, \"purpose\": \"old\"}\nnot json\n{\"ts_ms\": 900, \"purpose\": \"new\"}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("agent-calls.jsonl.5"),
            "{\"ts_ms\": 950, \"purpose\": \"rotated\"}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("other.jsonl"),
            "{\"ts_ms\": 999, \"purpose\": \"x\"}\n",
        )
        .unwrap();
        let got = read_records(&dir, 500);
        let names: Vec<_> = got.iter().map(|v| v["purpose"].as_str().unwrap()).collect();
        assert_eq!(names, ["new", "rotated"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
