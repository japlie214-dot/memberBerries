//! `memb curate` and `memb proposals`: the explicit, user-run curation commands.
//!
//! `memb curate` is the only place memb starts a model, and only the command the user
//! configured (`[curator] cli_command`). It sends staged conversation chunks to that
//! command, turns the answer into pending proposals and changes no node. A proposal
//! only changes a node when the user types its confirmation in `proposals apply`.
use crate::config::Config;
use memb_curator::backend::{self, Backend, PromptNode};
use memb_curator::ledger::{self, Status, StoredProposal};
use memb_curator::{links, packets, quota};
use memb_curator::{CuratorAction, Proposal};
use memb_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// More than a chunk holds. Only one from before 0.69.0, when chunks had no size, can be longer.
const MAX_CHUNK_TEXT_BYTES: usize = 88 * 1024;
const MAX_CHUNKS_PER_RUN: usize = 100;
/// Most chunks summarized (one model call each) in one run.
const MAX_SUMMARIES_PER_RUN: usize = 20;

/// The models curation uses, in order: the configured command, then the fallback.
pub struct Models {
    list: Vec<Backend>,
    /// `<data>/logs`: the agent-call log (`agent-calls.jsonl`) and the kept prompt/reply copies.
    log_dir: Option<std::path::PathBuf>,
    /// The data folder, when curation runs agents that can act as subagents
    /// (`curator.protocol = "agentic"`); `None` runs every model with the text protocol.
    agentic_root: Option<std::path::PathBuf>,
    /// `curator.second_look`.
    second_look: bool,
}

/// A random run token: 128 bits from the operating system's random generator.
fn random_token() -> Result<String, String> {
    crate::web::page_nonce().map_err(|_| "the system random generator failed".to_string())
}

/// The proposals the first look queued, as the second one is told of them.
fn earlier_proposals(
    store: &Store,
    ids: &[u64],
) -> Result<Vec<memb_curator::agentic::Earlier>, String> {
    let mut all = Vec::new();
    for id in ids {
        let Some(p) = store.with_db(|db| ledger::get(db, *id))? else {
            continue;
        };
        let text = |k: &str| {
            let v = p.action.get(k).or_else(|| p.action.get("patch")?.get(k));
            v.and_then(Value::as_str).unwrap_or("").to_string()
        };
        all.push(memb_curator::agentic::Earlier {
            id: *id,
            kind: text("action"),
            title: text("title"),
            desc: text("desc"),
            node: p.action.get("id").and_then(Value::as_u64),
            chunks: p.sources.iter().map(|(_, chunk)| chunk.clone()).collect(),
        });
    }
    Ok(all)
}

/// Run files and event logs left behind by a crashed run (older than a day) are removed.
fn sweep_stale_runs(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(86_400));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What an agentic pass settled.
#[derive(Debug, Default)]
pub struct AgenticPass {
    /// Ledger ids of the proposals the agents queued.
    pub proposals: Vec<u64>,
    /// Chunks those proposals cite.
    pub cited: Vec<String>,
    /// Hashes of the packets an agent settled (proposed from or deferred).
    pub settled: Vec<String>,
    /// Indexes (into the packets given) nobody settled.
    pub unsettled: Vec<usize>,
    /// Defers by reason, over every run of the pass.
    pub deferred: std::collections::BTreeMap<String, usize>,
    /// Whether at least one agent was started.
    pub ran: bool,
    pub failure: Option<String>,
    pub resume_at: Option<u64>,
}

/// Call copies, run logs and rotated call logs are kept this many days (0.36.0), and never more
/// than [`KEEP_LOG_FILES`] of one kind. `MEMB_LOG_KEEP_DAYS` (1 to 3650) changes the days.
const KEEP_LOG_DAYS: u64 = 30;
const KEEP_LOG_FILES: usize = 5000;
const CALL_LOG_ROTATE_BYTES: u64 = 2 * 1024 * 1024;

fn keep_log_days() -> u64 {
    std::env::var("MEMB_LOG_KEEP_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|d| (1..=3650).contains(d))
        .unwrap_or(KEEP_LOG_DAYS)
}

/// Removes the files of `dir` (whose names start with `prefix`) that are older than the keep
/// time, then the oldest ones beyond [`KEEP_LOG_FILES`]. Best effort.
fn prune_logs(dir: &std::path::Path, prefix: &str, keep_days: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let limit = std::time::Duration::from_secs(keep_days * 86_400);
    let mut kept: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(prefix) {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if modified.elapsed().is_ok_and(|age| age > limit) {
            let _ = std::fs::remove_file(entry.path());
        } else {
            kept.push((modified, entry.path()));
        }
    }
    kept.sort();
    let extra = kept.len().saturating_sub(KEEP_LOG_FILES);
    for (_, old) in kept.into_iter().take(extra) {
        let _ = std::fs::remove_file(old);
    }
}

/// `2026-12-07T08:59:11Z` from epoch milliseconds (no time zone database needed).
fn utc_stamp(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rem) = (secs / 86400, secs % 86400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// An empty file by which agy knows that somebody signed in; the sign-in itself is in the keyring of the
/// system. Without it agy does not look there (1.6.4, Linux) and every call ends with "authentication
/// failed". Nothing is copied: only whether the file is there is made the same in memb's own home.
fn follow_agy_sign_in(real: &std::path::Path, home: &std::path::Path) {
    let mark = |home: &std::path::Path| home.join(".gemini").join("antigravity-unified-session");
    let (theirs, ours) = (mark(real), mark(home));
    if theirs == ours {
        return;
    }
    // Best effort: when it fails, agy says that nobody is signed in, as before.
    if theirs.is_file() {
        if !ours.is_file() && std::fs::create_dir_all(home.join(".gemini")).is_ok() {
            let _ = std::fs::write(&ours, "");
        }
    } else {
        let _ = std::fs::remove_file(&ours);
    }
}

fn build_backend(command: &str, data_root: &std::path::Path) -> Result<Backend, String> {
    // Started in an empty sandbox directory under the data directory so the model session
    // has no project files to read or change.
    let sandbox = data_root.join("curator-sandbox");
    std::fs::create_dir_all(&sandbox)
        .map_err(|_| "could not create the curator sandbox directory")?;
    let backend = Backend::from_command(command)?.with_cwd(sandbox);
    let is_agy = std::path::Path::new(backend.program())
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("agy"));
    if is_agy {
        // Antigravity speaks the stream protocol and has no switch to ignore the user's
        // plugins, MCP servers and rules, so it runs with an empty home directory.
        let home = data_root.join("curator-home");
        std::fs::create_dir_all(&home)
            .map_err(|_| "could not create the curator home directory")?;
        if let Some(real) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            follow_agy_sign_in(std::path::Path::new(&real), &home);
        }
        return Ok(backend.with_agy_stream(home));
    }
    let is_opencode = std::path::Path::new(backend.program())
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("opencode"));
    if is_opencode {
        // opencode runs with an empty home and config directory, every permission denied and
        // no plugins, MCP servers, rules or skills; its sign-in stays in its own data folder.
        let home = data_root.join("curator-opencode-home");
        std::fs::create_dir_all(&home)
            .map_err(|_| "could not create the curator opencode home directory")?;
        return Ok(backend.with_opencode(home));
    }
    let is_claude = std::path::Path::new(backend.program())
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("claude"));
    if is_claude {
        // Claude Code gets memb's own confinement flags: no built-in tools, no user settings.
        return Ok(backend.with_claude());
    }
    Ok(backend)
}

pub fn models_for(cfg: &Config, data_root: &std::path::Path) -> Result<Models, String> {
    let mut list = vec![build_backend(&cfg.curator.cli_command, data_root)?];
    for fallback in cfg.curator.fallbacks() {
        list.push(build_backend(fallback, data_root)?);
    }
    Ok(Models {
        list,
        log_dir: Some(data_root.join("logs")),
        agentic_root: (cfg.curator.protocol == "agentic").then(|| data_root.to_path_buf()),
        second_look: cfg.curator.second_look,
    })
}

/// "3h28m", "15m", "40s".
fn in_words(ms: u64) -> String {
    let secs = ms.div_ceil(1000);
    match (secs / 3600, secs % 3600 / 60) {
        (0, 0) => format!("{secs}s"),
        (0, m) => format!("{m}m"),
        (h, m) => format!("{h}h{m:02}m"),
    }
}

impl Models {
    /// Program names for notices, e.g. `agy, then codex`.
    pub fn names(&self) -> String {
        self.list
            .iter()
            .map(Backend::program)
            .collect::<Vec<_>>()
            .join(", then ")
    }

    /// One model call. A model whose quota is used up is not called again until the time
    /// it named (or a growing wait when it named none); a model that fails is skipped for
    /// this call. The next model in the list is tried instead. If none can answer the
    /// error says so, and for quota it says when to come back.
    /// Writes one record of an agent call to `logs/agent-calls.jsonl` (no conversation
    /// text) and keeps a copy of the prompt and reply in `logs/agent-calls/` (kept 30 days,
    /// `MEMB_LOG_KEEP_DAYS` changes that; `MEMB_NO_CALL_TRANSCRIPTS=1` keeps none). Best effort: a log that cannot be
    /// written never fails the call.
    fn record_call(
        &self,
        (purpose, slot): (&str, usize),
        now: u64,
        outcome: &str,
        info: &backend::CallInfo,
        prompt: &str,
        reply: Option<&str>,
    ) -> Option<String> {
        let dir = self.log_dir.as_ref()?;
        std::fs::create_dir_all(dir).ok()?;
        let keep_copies = !prompt.is_empty()
            && std::env::var("MEMB_NO_CALL_TRANSCRIPTS").ok().as_deref() != Some("1");
        let mut copy_path: Option<String> = None;
        if keep_copies {
            let calls = dir.join("agent-calls");
            if std::fs::create_dir_all(&calls).is_ok() {
                static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let name = format!("{now}-{seq:03}-{purpose}-{slot}-{}.txt", info.program);
                let path = calls.join(name);
                let body = format!(
                    "# memb agent call: {} at {}\n# {}\n# outcome: {outcome}\n\n=== prompt sent ===\n{prompt}\n\n=== reply ===\n{}\n",
                    purpose,
                    utc_stamp(now),
                    info.summary(),
                    reply.unwrap_or("(none)")
                );
                if std::fs::write(&path, body).is_ok() {
                    copy_path = Some(path.display().to_string());
                }
                prune_logs(&calls, "", keep_log_days());
            }
        }
        let log = dir.join("agent-calls.jsonl");
        if std::fs::metadata(&log).is_ok_and(|m| m.len() > CALL_LOG_ROTATE_BYTES) {
            let _ = std::fs::rename(&log, dir.join(format!("agent-calls.jsonl.{now}")));
        }
        prune_logs(dir, "agent-calls.jsonl.", keep_log_days());
        let record = json!({
            "time_utc": utc_stamp(now), "ts_ms": now, "purpose": purpose, "slot": slot,
            "slot_role": if slot == 0 { "primary" } else { "fallback" },
            "outcome": outcome,
            "program": info.program, "protocol": info.protocol,
            "model": info.model, "effort": info.effort, "provider": info.provider,
            "session_id": info.session_id, "ephemeral": info.ephemeral,
            "agent_transcript": info.transcript, "memb_copy": copy_path,
            "tokens_in": info.input_tokens, "tokens_out": info.output_tokens,
            "tokens_total": info.total_tokens,
            "duration_ms": info.duration_ms, "exit_code": info.exit_code,
            "prompt_bytes": info.prompt_bytes, "reply_bytes": info.reply_bytes,
            "timeout_secs": info.timeout_secs, "cwd": info.cwd,
            "agentic": info.agentic,
        });
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .ok()?;
        let _ = writeln!(f, "{record}");
        copy_path
    }

    pub fn run(
        &self,
        store: &Store,
        now: u64,
        purpose: &str,
        prompt: &str,
        notice: &mut impl Write,
    ) -> Result<String, String> {
        self.run_slots(store, now, purpose, prompt, notice, 0..self.list.len())
    }

    /// True when `slot` runs as a subagent (agentic protocol on a model that supports it).
    pub fn is_agentic_slot(&self, slot: usize) -> bool {
        self.agentic_root.is_some() && self.list.get(slot).is_some_and(Backend::supports_agentic)
    }

    pub fn any_agentic(&self) -> bool {
        (0..self.list.len()).any(|s| self.is_agentic_slot(s))
    }

    /// The chain cut where the way of working changes, in the order the models are tried: each
    /// part's slots, and whether they run as agents.
    pub fn parts(&self) -> Vec<(std::ops::Range<usize>, bool)> {
        let mut parts: Vec<(std::ops::Range<usize>, bool)> = Vec::new();
        for slot in 0..self.list.len() {
            let agentic = self.is_agentic_slot(slot);
            match parts.last_mut() {
                Some((slots, same)) if *same == agentic => slots.end = slot + 1,
                _ => parts.push((slot..slot + 1, agentic)),
            }
        }
        parts
    }

    /// One call with the text protocol, on the models in `slots`.
    pub fn run_text(
        &self,
        store: &Store,
        now: u64,
        prompt: &str,
        slots: std::ops::Range<usize>,
        notice: &mut impl Write,
    ) -> Result<String, String> {
        self.run_slots(store, now, "curate", prompt, notice, slots)
    }

    fn run_slots(
        &self,
        store: &Store,
        now: u64,
        purpose: &str,
        prompt: &str,
        notice: &mut impl Write,
        slots: std::ops::Range<usize>,
    ) -> Result<String, String> {
        let mut resume_at: Option<u64> = None;
        let mut failure: Option<String> = None;
        for slot in slots {
            let model = &self.list[slot];
            let (until, strikes) = store.with_db(|db| links::quota_backoff(db, slot))?;
            if until > now {
                resume_at = Some(resume_at.map_or(until, |r| r.min(until)));
                let skipped = backend::CallInfo {
                    program: model.program().to_string(),
                    ..Default::default()
                };
                let _ = self.record_call(
                    (purpose, slot),
                    now,
                    &format!("skipped: {} until {}", waits_for(model), utc_stamp(until)),
                    &skipped,
                    "",
                    None,
                );
                let _ = writeln!(
                    notice,
                    "memb: agent call [{purpose}] skipped `{}` ({}): {} until {}",
                    model.program(),
                    if slot == 0 { "primary" } else { "fallback" },
                    waits_for(model),
                    utc_stamp(until)
                );
                continue;
            }
            let (result, info) = model.run_with_info(prompt);
            let outcome = match &result {
                Ok(_) => "ok".to_string(),
                Err(backend::RunError::Quota(_)) => "quota used up".to_string(),
                Err(backend::RunError::Refused) => format!("refused: {}", backend::REFUSED),
                Err(backend::RunError::Other(r)) => format!("failed: {r}"),
            };
            let copy = self.record_call(
                (purpose, slot),
                now,
                &outcome,
                &info,
                prompt,
                result.as_deref().ok(),
            );
            let _ = writeln!(
                notice,
                "memb: agent call [{purpose}] {} {}: {outcome}{}{}",
                if slot == 0 { "primary" } else { "fallback" },
                info.summary(),
                info.transcript
                    .as_ref()
                    .map_or(String::new(), |t| format!("; agent transcript {t}")),
                copy.map_or(String::new(), |c| format!("; memb copy {c}"))
            );
            match result {
                Ok(reply) => {
                    if until != 0 || strikes != 0 {
                        store.with_db(|db| links::set_quota_backoff(db, slot, 0, 0))?;
                    }
                    return Ok(reply);
                }
                Err(ref why @ (backend::RunError::Quota(_) | backend::RunError::Refused)) => {
                    let wait = why
                        .wait()
                        .unwrap_or_else(|| quota::default_backoff(strikes))
                        .clamp(quota::MIN_BACKOFF, quota::MAX_BACKOFF);
                    let wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
                    let until = now.saturating_add(wait_ms);
                    store.with_db(|db| {
                        links::set_quota_backoff(db, slot, until, strikes.saturating_add(1))
                    })?;
                    let _ = writeln!(
                        notice,
                        "memb: `{}` {}; not calling it for {}",
                        model.program(),
                        after_limit(why),
                        in_words(wait_ms)
                    );
                    resume_at = Some(resume_at.map_or(until, |r| r.min(until)));
                }
                Err(backend::RunError::Other(reason)) => {
                    let _ = writeln!(notice, "memb: `{}` failed: {reason}", model.program());
                    failure = Some(reason);
                }
            }
        }
        match (failure, resume_at) {
            (Some(reason), _) => Err(reason),
            (None, Some(at)) => Err(format!(
                "the model quota is used up, or the model refused; curation can resume in about {} (`memb curate --retry-now` tries anyway)",
                in_words(at.saturating_sub(now))
            )),
            (None, None) => Err("no model command is configured".into()),
        }
    }

    /// Runs the agentic models in `slots` (the ones that act as subagents) over `packets`, in
    /// chain order. Each gets a run that holds only the packets nobody settled yet; a packet is
    /// settled when the agent proposed from it or deferred it (or said it was finished). A
    /// model that ends without settling everything, fails or is out of quota hands what is
    /// left to the next one. Proposals already queued stay queued.
    pub fn run_agentic(
        &self,
        store: &Store,
        now: u64,
        packets: &[&packets::LinkedPacket],
        slots: std::ops::Range<usize>,
        notice: &mut impl Write,
    ) -> Result<AgenticPass, String> {
        use memb_curator::agentic as ag;
        let root = self.agentic_root.clone().ok_or("agentic curation is off")?;
        let memb_exe = std::env::current_exe().map_err(|_| "could not find the memb program")?;
        let projects = known_projects(store)?;
        let mut pass = AgenticPass {
            unsettled: (0..packets.len()).collect(),
            ..AgenticPass::default()
        };
        for slot in slots {
            if !self.is_agentic_slot(slot) || pass.unsettled.is_empty() {
                continue;
            }
            let model = &self.list[slot];
            let (until, strikes) = store.with_db(|db| links::quota_backoff(db, slot))?;
            if until > now {
                pass.resume_at = Some(pass.resume_at.map_or(until, |r| r.min(until)));
                let skipped = backend::CallInfo {
                    program: model.program().to_string(),
                    ..Default::default()
                };
                let _ = self.record_call(
                    ("curate", slot),
                    now,
                    &format!("skipped: {} until {}", waits_for(model), utc_stamp(until)),
                    &skipped,
                    "",
                    None,
                );
                let _ = writeln!(
                    notice,
                    "memb: agent call [curate] skipped `{}` ({}): {} until {}",
                    model.program(),
                    if slot == 0 { "primary" } else { "fallback" },
                    waits_for(model),
                    utc_stamp(until)
                );
                continue;
            }
            // The first look, then a second one at what it settled.
            let mut second: Option<(Vec<usize>, Vec<ag::Earlier>)> = None;
            loop {
                let token = random_token()?;
                let run_id = format!("r{now}-{slot}-{}", &random_token()?[..8]);
                let first = second.is_none();
                let which: &[usize] = second.as_ref().map_or(&pass.unsettled, |(of, _)| of);
                let todo: Vec<&packets::LinkedPacket> = which.iter().map(|&i| packets[i]).collect();
                let mut spec = ag::RunSpec::from_packets(&run_id, &token, now, &todo, &projects);
                spec.earlier = second.take().map(|(_, earlier)| earlier);
                let dir = crate::curator_mcp::run_dir(&root);
                let has_dir = std::fs::create_dir_all(&dir).is_ok();
                sweep_stale_runs(&dir);
                let spec_file = crate::curator_mcp::spec_path(&root, &run_id);
                let events_file = crate::curator_mcp::events_path(&root, &run_id);
                let ready = has_dir
                    && serde_json::to_vec(&spec)
                        .is_ok_and(|text| std::fs::write(&spec_file, text).is_ok());
                if !ready {
                    let why = "could not write the curator run";
                    if pass.settled.is_empty() {
                        return Err(why.into());
                    }
                    // What was settled so far counts, also when no further look can start.
                    let _ = writeln!(notice, "memb: {why}; going on with what was settled");
                    if first {
                        pass.failure = Some(why.into());
                    }
                    break;
                }
                let agent = model.clone().with_agentic(
                    backend::AgenticLaunch {
                        memb_exe: memb_exe.clone(),
                        data_dir: root.clone(),
                        run_id: run_id.clone(),
                        token,
                    },
                    std::time::Duration::from_secs(if first {
                        ag::RUN_DEADLINE_SECS
                    } else {
                        ag::SECOND_LOOK_DEADLINE_SECS
                    }),
                );
                let mut prompt = ag::build_agent_prompt(todo.len(), ag::MAX_PROPOSALS_PER_RUN);
                if !first {
                    prompt.push_str(ag::SECOND_LOOK);
                }
                pass.ran = true;
                let (result, mut info) = agent.run_with_info(&prompt);
                let log = std::fs::read_to_string(&events_file).unwrap_or_default();
                let seen = ag::Outcome::read(&log);
                let _ = std::fs::remove_file(&spec_file);
                // The event log (tool names, counts and fixed sentences, no chunk text) is kept
                // next to the call log.
                if let Some(logs) = &self.log_dir {
                    let keep = logs.join("curator-runs");
                    if std::fs::create_dir_all(&keep).is_ok() {
                        let _ = std::fs::rename(&events_file, keep.join(format!("{run_id}.jsonl")));
                        prune_logs(&keep, "", keep_log_days());
                    }
                } else {
                    let _ = std::fs::remove_file(&events_file);
                }
                let settled_local = seen.resolved(&spec);
                let before = pass.unsettled.clone();
                if first {
                    for p in &spec.packets {
                        if settled_local.contains(&p.index) {
                            pass.settled.push(p.hash.clone());
                        }
                    }
                    pass.unsettled = before
                        .iter()
                        .enumerate()
                        .filter(|(n, _)| !settled_local.contains(&(n + 1)))
                        .map(|(_, &i)| i)
                        .collect();
                }
                pass.proposals.extend(seen.proposals.iter().copied());
                pass.cited.extend(seen.cited.iter().cloned());
                for reason in seen.deferred.values().filter(|_| first) {
                    *pass.deferred.entry(reason.clone()).or_default() += 1;
                }
                let mut defer_reasons = std::collections::BTreeMap::<String, usize>::new();
                for reason in seen.deferred.values() {
                    *defer_reasons.entry(reason.clone()).or_default() += 1;
                }
                info.agentic = Some(json!({
                    "run_id": run_id, "packets": todo.len(), "settled": settled_local.len(),
                    "defer_reasons": defer_reasons,
                    "tool_calls": seen.tool_calls, "tools": seen.tools,
                    "tool_errors": seen.tool_errors, "first_errors": seen.first_errors,
                    "proposals": seen.proposals, "deferred_chunks": seen.deferred.len(),
                    "finished": seen.finished,
                    "second_look": !first,
                    "terminal": match &result {
                        Ok(_) if !first || pass.unsettled.is_empty() => "done",
                        Ok(_) => "no_terminal_action",
                        Err(backend::RunError::Quota(_)) => "quota",
                        Err(backend::RunError::Refused) => "refused",
                        Err(backend::RunError::Other(_)) => "process_failed",
                    },
                }));
                let outcome = match &result {
                    Ok(_) if !first => "second look, ok".to_string(),
                    Ok(_) if pass.unsettled.is_empty() => "ok".to_string(),
                    Ok(_) => format!("ended with {} packet(s) unsettled", pass.unsettled.len()),
                    Err(backend::RunError::Quota(_)) => "quota used up".to_string(),
                    Err(backend::RunError::Refused) => format!("refused: {}", backend::REFUSED),
                    Err(backend::RunError::Other(r)) => format!("failed: {r}"),
                };
                let copy = self.record_call(
                    ("curate", slot),
                    now,
                    &outcome,
                    &info,
                    &prompt,
                    result.as_deref().ok(),
                );
                let _ = writeln!(
                notice,
                "memb: agent call [curate] {} {}: {outcome}; {} tool call(s), {} refused, {} proposal(s) queued{}{}",
                if slot == 0 { "primary" } else { "fallback" },
                info.summary(),
                seen.tool_calls,
                seen.tool_errors,
                seen.proposals.len(),
                info.transcript
                    .as_ref()
                    .map_or(String::new(), |t| format!("; agent transcript {t}")),
                copy.map_or(String::new(), |c| format!("; memb copy {c}"))
            );
                if first && self.second_look && result.is_ok() {
                    // Another agent, with fresh eyes, on what this one has settled. Two lessons that
                    // look alike are one question, answered already.
                    let of: Vec<usize> = before
                        .iter()
                        .copied()
                        .filter(|&i| !pass.unsettled.contains(&i) && !packets[i].chunks.is_empty())
                        .collect();
                    if !of.is_empty() {
                        // Without the list a second look would repeat the first: then none.
                        second = earlier_proposals(store, &seen.proposals)
                            .ok()
                            .map(|earlier| (of, earlier));
                    }
                }
                match result {
                    Ok(_) => {
                        if until != 0 || strikes != 0 {
                            store.with_db(|db| links::set_quota_backoff(db, slot, 0, 0))?;
                        }
                        if first && !pass.unsettled.is_empty() {
                            pass.failure = Some(format!(
                                "the agent ended without settling {} packet(s)",
                                pass.unsettled.len()
                            ));
                        }
                    }
                    Err(ref why @ (backend::RunError::Quota(_) | backend::RunError::Refused)) => {
                        let wait = why
                            .wait()
                            .unwrap_or_else(|| quota::default_backoff(strikes))
                            .clamp(quota::MIN_BACKOFF, quota::MAX_BACKOFF);
                        let wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
                        let until = now.saturating_add(wait_ms);
                        store.with_db(|db| {
                            links::set_quota_backoff(db, slot, until, strikes.saturating_add(1))
                        })?;
                        let _ = writeln!(
                            notice,
                            "memb: `{}` {}; not calling it for {}",
                            model.program(),
                            after_limit(why),
                            in_words(wait_ms)
                        );
                        if first {
                            pass.resume_at = Some(pass.resume_at.map_or(until, |r| r.min(until)));
                        }
                    }
                    Err(backend::RunError::Other(reason)) => {
                        let _ = writeln!(notice, "memb: `{}` failed: {reason}", model.program());
                        if first {
                            pass.failure = Some(reason);
                        }
                    }
                }
                if second.is_none() {
                    break;
                }
            }
        }
        Ok(pass)
    }

    /// Forget every quota wait (`memb curate --retry-now`).
    pub fn clear_backoff(&self, store: &Store) -> Result<(), String> {
        for slot in 0..self.list.len() {
            store.with_db(|db| links::set_quota_backoff(db, slot, 0, 0))?;
        }
        Ok(())
    }
}

/// What a model that is not called now is waiting for.
fn waits_for(model: &Backend) -> &'static str {
    if model.is_free_opencode() {
        "wait after a refusal"
    } else {
        "quota wait"
    }
}

fn after_limit(why: &backend::RunError) -> String {
    match why {
        backend::RunError::Refused => format!("was refused: {}", backend::REFUSED),
        _ => "has used up its quota".into(),
    }
}

/// False while every model is waiting for its quota to return, so nothing is started
/// that could only fail.
pub fn model_ready(store: &Store, cfg: &Config, now: u64) -> bool {
    let slots = 1 + cfg.curator.fallbacks().len();
    (0..slots).any(|slot| {
        store
            .with_db(|db| links::quota_backoff(db, slot))
            .map_or(true, |(until, _)| until <= now)
    })
}

pub fn ttl_ms(cfg: &Config) -> u64 {
    u64::from(cfg.curator.staging_ttl_days) * DAY_MS
}

/// Enforces the staging limit on chunks and pending proposals. Returns how many of
/// each expired. Raw chunk text is never deleted.
pub fn expire_old(store: &Store, cfg: &Config, now: u64) -> Result<(usize, usize), String> {
    let ttl = ttl_ms(cfg);
    let chunks = store.with_db(|db| memb_scroll::expire_staged_chunks(db, now, ttl))?;
    let proposals = store.with_db(|db| ledger::expire(db, now, ttl))?;
    Ok((chunks, proposals))
}

/// The names of projects in use: what nodes say, and the folders sessions were in.
fn known_projects(store: &Store) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = Vec::new();
    let said = store.load_all_nodes()?.into_values().filter_map(|n| {
        (n.status == memb_core::NodeStatus::Active)
            .then(|| memb_rag::project::named(&n))
            .flatten()
    });
    let folders = store.with_db(memb_scroll::session_folders)?;
    for name in said.flatten().chain(folders.into_values()) {
        if !names.iter().any(|n| memb_rag::project::same_name(n, &name)) {
            names.push(name);
        }
    }
    names.truncate(60);
    Ok(names)
}

/// Packets for nodes that look like duplicates but name different projects: code cannot tell which
/// is right now, so the curator gets both with the conversations they came from. And packets for
/// lessons that look alike.
fn disputed_packets(
    store: &Store,
    now: u64,
    ttl: u64,
) -> Result<Vec<packets::LinkedPacket>, String> {
    let Some((_, vectors)) = memb_rag::node_vectors(store)? else {
        return Ok(Vec::new());
    };
    let mut made = disputes_of(store, &vectors, now, ttl)?;
    made.extend(alike_lessons(store, &vectors, now, ttl)?);
    Ok(made)
}

/// Pairs of lessons that may say the same, each judged once until one of the two changes. The person
/// may have written both, so a pair without a conversation is asked about too.
fn alike_lessons(
    store: &Store,
    vectors: &[(u64, memb_embed::QuantizedVec)],
    now: u64,
    ttl: u64,
) -> Result<Vec<packets::LinkedPacket>, String> {
    use memb_curator::consolidate::{lesson_pairs, LessonPair};
    let nodes = store.load_all_nodes()?;
    let mut fresh =
        |p: &LessonPair| store.with_db(|db| links::hash_seen(db, &p.hash, now, ttl)) == Ok(false);
    let mut made = Vec::new();
    for p in lesson_pairs(&nodes, vectors, MAX_MERGES_PER_RUN, &mut fresh) {
        let [Some(a), Some(b)] = p.ids.map(|id| nodes.get(&id)) else {
            continue;
        };
        let ids: Vec<String> = p.sources.iter().map(|(_, chunk)| chunk.clone()).collect();
        let mut chunks = store.with_db(|db| memb_scroll::chunks_by_id(db, &ids))?;
        chunks.sort_by_key(|c| std::cmp::Reverse(c.created_at_ms));
        let why = packets::LESSONS_ALIKE;
        made.push(packets::pair_packet(
            why,
            [a, b],
            p.cosine,
            &p.hash,
            &chunks,
        ));
    }
    Ok(made)
}

fn disputes_of(
    store: &Store,
    vectors: &[(u64, memb_embed::QuantizedVec)],
    now: u64,
    ttl: u64,
) -> Result<Vec<packets::LinkedPacket>, String> {
    let nodes = store.load_all_nodes()?;
    let said = |plan: &memb_curator::consolidate::MergePlan| {
        let ids: Vec<String> = plan
            .sources
            .iter()
            .map(|(_, chunk)| chunk.clone())
            .collect();
        store.with_db(|db| memb_scroll::chunks_by_id(db, &ids))
    };
    // Only pairs not judged yet, whose conversations the store still holds.
    let mut wanted = |plan: &memb_curator::consolidate::MergePlan| {
        let seen = store.with_db(|db| links::hash_seen(db, &plan.hash, now, ttl));
        seen == Ok(false) && said(plan).is_ok_and(|chunks| !chunks.is_empty())
    };
    let (_, disputes) =
        memb_curator::consolidate::find_pairs(&nodes, vectors, MAX_MERGES_PER_RUN, &mut wanted);
    let mut made = Vec::new();
    for d in disputes {
        let (Some(a), Some(b)) = (nodes.get(&d.survivor), nodes.get(&d.duplicate)) else {
            continue;
        };
        let mut chunks = said(&d)?;
        // The latest first: they say what is true now.
        chunks.sort_by_key(|c| std::cmp::Reverse(c.created_at_ms));
        made.push(packets::pair_packet(
            packets::PROJECTS_DIFFER,
            [a, b],
            d.cosine,
            &d.hash,
            &chunks,
        ));
    }
    Ok(made)
}

fn flatten(messages: &[memb_scroll::ScrollMessage]) -> String {
    let mut text = String::new();
    for m in messages {
        let role = match m.role {
            memb_scroll::Role::User => "user",
            memb_scroll::Role::Assistant => "assistant",
        };
        text.push_str(role);
        text.push_str(": ");
        if m.content.starts_with(memb_scroll::COMPACTED) {
            // It retells the whole conversation and would leave no room for what was said.
            text.extend(m.content.chars().take(memb_scroll::COMPACTED_CHARS));
        } else {
            text.push_str(&m.content);
        }
        text.push('\n');
        if text.len() > MAX_CHUNK_TEXT_BYTES {
            let mut end = MAX_CHUNK_TEXT_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("\n[chunk text cut]\n");
            break;
        }
    }
    text
}

#[derive(Debug)]
pub struct Summary {
    pub staged_now: usize,
    pub expired_chunks: usize,
    pub expired_proposals: usize,
    /// Chunks in the evidence packets sent (or that a dry run would send).
    pub chunks_sent: usize,
    pub prompt_bytes: usize,
    /// Evidence packets sent (or that a dry run would send).
    pub packets: usize,
    /// Packets left out because the model already judged identical content.
    pub packets_already_judged: usize,
    /// Links stored this run: (chunk to chunk, chunk to node).
    pub links: (usize, usize),
    /// Chunks that got a summary this run (a dry run reports how many would).
    pub summarized: usize,
    /// Chunks that got a summary vector this run.
    pub embedded: usize,
    pub proposals: Vec<u64>,
    /// Proposals memb applied by itself this run (`curator.auto_apply`).
    pub auto_applied: Vec<u64>,
    /// Proposals left pending for review: over the per-run limit, a cascade, or paused.
    pub held_for_review: usize,
    pub skipped: usize,
    /// Why items were skipped, one short reason each with how many (no model text).
    pub skipped_reasons: Vec<(String, usize)>,
    pub dry_run: bool,
}

impl Summary {
    pub fn to_json(&self) -> Value {
        json!({"dry_run": self.dry_run, "staged_now": self.staged_now,
               "expired_chunks": self.expired_chunks, "expired_proposals": self.expired_proposals,
               "chunks_sent": self.chunks_sent, "prompt_bytes": self.prompt_bytes,
               "packets": self.packets, "packets_already_judged": self.packets_already_judged,
               "chunk_links": self.links.0, "node_links": self.links.1,
               "summarized": self.summarized, "embedded": self.embedded,
               "proposals": self.proposals, "auto_applied": self.auto_applied,
               "held_for_review": self.held_for_review, "skipped": self.skipped,
               "skipped_reasons": self.skipped_reasons.iter().map(|(r, n)| (r.clone(), json!(n))).collect::<serde_json::Map<String, Value>>()})
    }
}

/// One curation run. With `dry_run` nothing is sent and nothing but staging and
/// expiry is recorded, so the user can see how much text would leave memb.
///
/// Order: expire, stage, Layer 1 (summaries and summary vectors), links between staged
/// chunks and between chunks and nodes, evidence packets, then one model call for the
/// packets it has not already judged. Chunks that meet none of the three Phase 3 rules
/// are in no packet and stay staged until the staging limit.
pub fn run_curate(
    store: &Store,
    cfg: &Config,
    models: &Models,
    now: u64,
    dry_run: bool,
    notice: &mut impl Write,
) -> Result<Summary, String> {
    if std::env::var("MEMB_INTERNAL").ok().as_deref() == Some("1") {
        // Recursion guard: a curation command must not start another curation.
        return Err("refusing to curate from inside a curation session".into());
    }
    let (expired_chunks, expired_proposals) = expire_old(store, cfg, now)?;
    let mut staged_now = 0;
    for chunk in store.with_db(|db| memb_scroll::list_uncurated_chunks(db, MAX_CHUNKS_PER_RUN))? {
        if store.with_db(|db| memb_scroll::stage_chunk_evidence(db, &chunk.chunk_id))? {
            staged_now += 1;
        }
    }
    let mut staged = store.with_db(|db| memb_scroll::list_staged_chunks(db, MAX_CHUNKS_PER_RUN))?;
    let (mut summarized, mut embedded) = (0, 0);
    if dry_run {
        summarized = staged
            .iter()
            .filter(|c| c.summary.is_none())
            .count()
            .min(MAX_SUMMARIES_PER_RUN);
    } else if !staged.is_empty() {
        // A run can add up to MAX_PROPOSALS_PER_RUN proposals: refuse before sending anything
        // if the pending list could not hold them, so no text is spent on proposals that
        // cannot be saved.
        let pending = store
            .with_db(|db| ledger::list(db, Some(&Status::Pending), 200))?
            .len();
        let per_run = if models.any_agentic() {
            memb_curator::agentic::MAX_PROPOSALS_PER_RUN * if models.second_look { 2 } else { 1 }
        } else {
            backend::MAX_PROPOSALS_PER_RUN
        };
        if pending + per_run > ledger::MAX_PENDING {
            return Err("too many pending proposals; apply or reject some first".into());
        }
        (summarized, embedded) = summarize_staged(store, models, now, &staged, notice)?;
        staged = store.with_db(|db| memb_scroll::list_staged_chunks(db, MAX_CHUNKS_PER_RUN))?;
    }
    let all_nodes = store.load_all_nodes()?;
    // Layer 2 links: no model call. A dry run only reads the links stored earlier.
    let mut links_made = (0, 0);
    if !dry_run && !staged.is_empty() {
        // Best effort: with no embedding backend there are no vectors to link.
        let started = std::time::Instant::now();
        match memb_rag::node_vectors(store) {
            Ok(Some((tag, nodes))) => {
                links_made = store.with_db(|db| links::refresh_links(db, &staged, &nodes, &tag))?;
                let _ = writeln!(
                    notice,
                    "memb: embeddings [links] model {tag}: {} node vector(s) loaded, {} chunk-to-chunk and {} chunk-to-node link(s) stored, {} ms",
                    nodes.len(),
                    links_made.0,
                    links_made.1,
                    started.elapsed().as_millis()
                );
            }
            Ok(None) => {
                let _ = writeln!(notice, "memb: embeddings [links] skipped: no embedding backend available, so no links were made");
            }
            Err(reason) => {
                let _ = writeln!(
                    notice,
                    "memb: embeddings [links] failed: {reason}; no links were made"
                );
            }
        }
    }
    let ids: Vec<String> = staged.iter().map(|c| c.chunk_id.clone()).collect();
    let link_set = store.with_db(|db| links::read_links(db, &ids))?;
    let ttl = ttl_ms(cfg);
    let mut all_packets = packets::build_linked_packets(&staged, &link_set, &all_nodes);
    if models.any_agentic() {
        match disputed_packets(store, now, ttl) {
            Ok(more) => all_packets.extend(more),
            Err(reason) => {
                let _ = writeln!(notice, "memb: duplicates were not compared: {reason}");
            }
        }
    }
    let folders = store.with_db(memb_scroll::session_folders)?;
    let in_packets: Vec<String> = all_packets
        .iter()
        .flat_map(|p| p.chunks.iter().map(|c| c.chunk_id.clone()))
        .collect();
    let said: BTreeMap<String, u64> = store
        .with_db(|db| memb_scroll::chunks_by_id(db, &in_packets))?
        .into_iter()
        .map(|c| (c.chunk_id, c.created_at_ms))
        .collect();
    for c in all_packets.iter_mut().flat_map(|p| p.chunks.iter_mut()) {
        c.folder = folders.get(&c.session_id).cloned();
        c.said = said.get(&c.chunk_id).map(|ms| utc_stamp(*ms));
    }
    let mut fresh = Vec::new();
    let mut already_judged = 0;
    for packet in all_packets {
        if store.with_db(|db| links::hash_seen(db, &packet.hash, now, ttl))? {
            already_judged += 1;
        } else {
            fresh.push(packet);
        }
    }
    // The text protocol lists the nodes a model may refer to, and a large graph does not fit:
    // the nodes near this evidence come first, then the topics, then the newest nodes.
    let near: std::collections::BTreeSet<u64> = fresh
        .iter()
        .flat_map(|p| p.related_nodes.iter().map(|r| r.id))
        .collect();
    let mut active: Vec<&memb_core::Node> = all_nodes
        .values()
        .filter(|n| n.status == memb_core::NodeStatus::Active)
        .collect();
    active.sort_by_key(|n| {
        let rank = match (near.contains(&n.id), n.form == memb_core::Form::Topic) {
            (true, _) => 0,
            (_, true) => 1,
            _ => 2,
        };
        (rank, std::cmp::Reverse(n.id))
    });
    let catalog: Vec<PromptNode> = active
        .into_iter()
        .map(|n| PromptNode {
            id: n.id,
            form: format!("{:?}", n.form).to_lowercase(),
            title: n.title.clone(),
        })
        .collect();
    // An agent reads the evidence through its tools, so it is not held to the prompt size, only
    // to a number of packets it can go through with care; the others are fresh in the next run. The text protocol sends what fits in one prompt.
    let agentic = models.any_agentic();
    let (prompt, included) = backend::build_packet_prompt(&fresh, &catalog);
    let sent: Vec<&packets::LinkedPacket> = if agentic {
        fresh
            .iter()
            .take(memb_curator::agentic::MAX_PACKETS_PER_RUN)
            .collect()
    } else {
        included.iter().map(|&i| &fresh[i]).collect()
    };
    let mut summary = Summary {
        staged_now,
        expired_chunks,
        expired_proposals,
        chunks_sent: sent.iter().map(|p| p.chunks.len()).sum(),
        prompt_bytes: if agentic { 0 } else { prompt.len() },
        packets: sent.len(),
        packets_already_judged: already_judged,
        links: links_made,
        summarized,
        embedded,
        proposals: Vec::new(),
        auto_applied: Vec::new(),
        held_for_review: 0,
        skipped: 0,
        skipped_reasons: Vec::new(),
        dry_run,
    };
    if !dry_run {
        // Recorded whether or not anything is sent, so the "enough chunks" trigger does not
        // fire again every minute for chunks the model already judged, and a failing model
        // is not retried at once.
        store.with_db(|db| links::set_last_curation_ms(db, now))?;
    }
    if sent.is_empty() || dry_run {
        return Ok(summary);
    }
    writeln!(
        notice,
        "memb: {} {} evidence packet(s) with {} chunk(s) of private conversation text {} `{}`",
        if agentic { "giving agents" } else { "sending" },
        sent.len(),
        summary.chunks_sent,
        if agentic {
            "to read through memb's curator tools:"
        } else {
            "to"
        },
        models.names()
    )
    .map_err(|_| "output failed")?;
    let mut cited: Vec<String> = Vec::new();
    let mut judged: Vec<String> = Vec::new();
    // Indexes (into `sent`) of the packets nobody has judged yet. Each part of the chain gets
    // what the parts before it left, so the models are tried in the order they are configured
    // whether they work as agents or not.
    let mut left: Vec<usize> = (0..sent.len()).collect();
    let mut progress = false;
    let mut failure: Option<String> = None;
    let mut proposals = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (slots, as_agents) in models.parts() {
        if left.is_empty() {
            break;
        }
        if as_agents {
            let todo: Vec<&packets::LinkedPacket> = left.iter().map(|&i| sent[i]).collect();
            let pass = models.run_agentic(store, now, &todo, slots, notice)?;
            progress |= !pass.proposals.is_empty() || !pass.settled.is_empty();
            summary.proposals.extend(pass.proposals.iter().copied());
            cited.extend(pass.cited.iter().cloned());
            judged.extend(pass.settled.iter().cloned());
            left = pass.unsettled.iter().map(|&i| left[i]).collect();
            if !pass.deferred.is_empty() {
                let _ = writeln!(
                    notice,
                    "memb: agents deferred chunks: {}",
                    pass.deferred
                        .iter()
                        .map(|(r, n)| format!("{r} ({n})"))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
            failure = pass
                .failure
                .or_else(|| {
                    pass.resume_at.map(|at| {
                        format!(
                            "the model quota is used up, or the model refused; curation can resume in about {} (`memb curate --retry-now` tries anyway)",
                            in_words(at.saturating_sub(now))
                        )
                    })
                })
                .or(failure);
            continue;
        }
        // The text protocol knows no merge: two lessons wait for an agent.
        let for_text: Vec<usize> = left
            .iter()
            .copied()
            .filter(|&i| sent[i].pair.is_none())
            .collect();
        if for_text.is_empty() {
            continue;
        }
        let owned: Vec<packets::LinkedPacket> =
            for_text.iter().map(|&i| (*sent[i]).clone()).collect();
        let (text_prompt, text_included) = backend::build_packet_prompt(&owned, &catalog);
        let text_sent: Vec<usize> = text_included.iter().map(|&i| for_text[i]).collect();
        if agentic {
            let _ = writeln!(
                notice,
                "memb: sending {} unsettled packet(s) ({} bytes) to the text models",
                text_sent.len(),
                text_prompt.len()
            );
        }
        let allowed: BTreeMap<String, String> = text_sent
            .iter()
            .flat_map(|&i| {
                sent[i]
                    .chunks
                    .iter()
                    .map(|c| (c.chunk_id.clone(), c.session_id.clone()))
            })
            .collect();
        match models
            .run_text(store, now, &text_prompt, slots, notice)
            .and_then(|reply| backend::parse_response_with_reasons(&reply, &allowed))
        {
            Ok((found, reasons)) => {
                proposals.extend(found);
                skipped.extend(reasons);
                judged.extend(text_sent.iter().map(|&i| sent[i].hash.clone()));
                left.retain(|i| !text_sent.contains(i));
                progress = true;
            }
            Err(e) => failure = Some(e),
        }
    }
    if !left.is_empty() {
        let why = failure.unwrap_or_else(|| "no model command could judge them".into());
        if !progress && left.iter().any(|&i| sent[i].pair.is_none()) {
            return Err(why);
        }
        let _ = writeln!(
            notice,
            "memb: {} packet(s) were not settled and stay for the next run ({why})",
            left.len()
        );
    }
    for p in proposals {
        // The proposal is validated now and again when applied.
        if let Err(why) = Proposal::prepare(p.action.clone(), &p.sources) {
            // memb's own sentence (a limit, a missing parent); control characters are
            // dropped and it is cut, so a long one cannot flood the log.
            let why: String = why.chars().filter(|c| !c.is_control()).take(80).collect();
            skipped.push(format!("a proposal failed memb's checks: {why}"));
            continue;
        }
        let id = store.with_db(|db| {
            ledger::add_run(
                db,
                now,
                p.action_json.clone(),
                p.sources.clone(),
                Vec::new(),
                Some(format!("t{now}")),
            )
        })?;
        summary.proposals.push(id);
        cited.extend(p.sources.iter().map(|(_, chunk)| chunk.clone()));
    }
    summary.skipped = skipped.len();
    for reason in &skipped {
        match summary
            .skipped_reasons
            .iter_mut()
            .find(|(r, _)| r == reason)
        {
            Some((_, n)) => *n += 1,
            None => summary.skipped_reasons.push((reason.clone(), 1)),
        }
    }
    if !skipped.is_empty() {
        // Before this was silent: a model that wrote ids in a form memb did not read lost
        // every proposal without a word.
        let _ = writeln!(
            notice,
            "memb: {} proposal item(s) skipped: {}",
            skipped.len(),
            summary
                .skipped_reasons
                .iter()
                .map(|(r, n)| format!("{r} ({n})"))
                .collect::<Vec<_>>()
                .join("; ")
        );
    }
    // The model judged these packets: an identical packet is not sent again until it
    // changes or the entry expires. Only chunks that a saved proposal cites leave staging;
    // the rest were deferred and stay staged until the staging limit.
    let hashes: Vec<String> = judged;
    store.with_db(|db| links::record_hashes(db, &hashes, now, ttl))?;
    cited.sort();
    cited.dedup();
    store.with_db(|db| memb_scroll::mark_chunks_curated(db, &cited))?;
    if cfg.curator.auto_apply {
        // Proposals that were saved while auto-apply was off, or held by an earlier run, are
        // decided now too, in id order so a proposal that hangs under another follows it.
        let mut ids: Vec<u64> = store
            .with_db(|db| ledger::list(db, Some(&Status::Pending), 200))?
            .iter()
            .map(|p| p.id)
            .collect();
        ids.extend(summary.proposals.iter().copied());
        ids.sort_unstable();
        ids.dedup();
        if !ids.is_empty() {
            let (applied, held) = auto_apply(store, cfg, &ids, now, notice)?;
            summary.auto_applied = applied;
            summary.held_for_review = held;
            // The next prompt may need what was just learned, and a hook never embeds a node.
            if !summary.auto_applied.is_empty()
                && !memb_rag::complete_index(store, std::time::Duration::from_secs(120))
            {
                let _ = writeln!(
                    notice,
                    "memb: the search index is not complete yet; new nodes are found by keywords until it is"
                );
            }
        }
    }
    Ok(summary)
}

/// The store revisions an action writes, so they can be recorded and reversed together.
/// The action of a stored proposal with the nodes of the proposals it waits for added as
/// parents. `Err` while one of them is not applied yet.
fn resolve_after(store: &Store, p: &ledger::StoredProposal) -> Result<Value, String> {
    let mut action = p.action.clone();
    for dep in &p.after {
        let d = store
            .with_db(|db| ledger::get(db, *dep))?
            .ok_or_else(|| format!("proposal {dep} is gone"))?;
        let node = match (d.status, d.node_id) {
            (Status::Applied, Some(n)) => n,
            _ => {
                return Err(format!(
                    "apply proposal {dep} first: this one hangs under its node"
                ))
            }
        };
        let obj = action
            .as_object_mut()
            .ok_or("stored proposal is not an object")?;
        let parents = obj.entry("parents").or_insert_with(|| json!([]));
        if let Some(list) = parents.as_array_mut() {
            list.push(json!(node));
        }
    }
    Ok(action)
}

fn revision_ops(action: &CuratorAction) -> &'static [&'static str] {
    match action {
        CuratorAction::Defer {} => &[],
        CuratorAction::KnowledgeUpsert { .. }
        | CuratorAction::TopicAdd { .. }
        | CuratorAction::ClaimAdd { .. }
        | CuratorAction::LessonAdd { .. } => &["remember"],
        CuratorAction::ClaimSupersede { .. } => &["supersede_old", "supersede_new"],
        CuratorAction::LessonMerge { .. } => &["update", "retract"],
        CuratorAction::Update { .. } => &["update"],
        CuratorAction::Retract { .. } => &["retract"],
    }
}

/// Claims `id`, applies it and records the revisions it wrote. The caller has the user's
/// typed confirmation or, with `auto`, the `curator.auto_apply` setting.
fn apply_recorded(
    store: &Store,
    id: u64,
    prepared: Proposal,
    now: u64,
    auto: bool,
) -> Result<Option<u64>, String> {
    // Claim first: another process (or a second confirmation) cannot apply it again.
    store.with_db(|db| ledger::claim(db, id, now))?;
    let ops = revision_ops(prepared.action());
    let mark = store.latest_revision_id()?;
    match prepared.apply_after_user_approval(store) {
        Ok(node) => {
            let revisions: Vec<u64> = store
                .list_revisions(None, 200)?
                .into_iter()
                .filter(|r| r.rev_id > mark && ops.contains(&r.op.as_str()))
                .map(|r| r.rev_id)
                .rev()
                .collect();
            store.with_db(|db| ledger::finish_recorded(db, id, now, node, revisions, auto))?;
            Ok(node)
        }
        Err(reason) => {
            // It cannot be applied as proposed (for example the node changed); it is
            // not retried silently.
            let _ = store.with_db(|db| ledger::reject(db, id, now));
            Err(reason)
        }
    }
}

/// True when the action would leave other nodes without their anchor; those are never applied
/// automatically. A merge of two lessons is not one: it moves everything over and is undone as one.
fn is_cascade(store: &Store, action: &CuratorAction) -> Result<bool, String> {
    let CuratorAction::Retract { id, .. } = action else {
        return Ok(false);
    };
    let all = store.load_all_nodes()?;
    let Some(target) = all.get(id) else {
        return Ok(false);
    };
    Ok(match target.form {
        memb_core::Form::Topic => true,
        memb_core::Form::Fact => all
            .values()
            .any(|n| n.status == memb_core::NodeStatus::Active && n.has_edge_to(*id)),
        memb_core::Form::Claim | memb_core::Form::Lesson => false,
        // The curator only ever works on the Memory Pocket, which holds built-in forms only; a
        // custom form would be held for review like a cascade.
        memb_core::Form::Custom(_) => true,
    })
}

/// True when the action adds a fact or claim that means nearly what the graph holds already. The
/// fact a claim is about does not count: they are naturally near.
fn may_repeat(store: &Store, action: &CuratorAction) -> Result<bool, String> {
    let (title, desc, under): (_, _, &[u64]) = match action {
        CuratorAction::KnowledgeUpsert { title, desc, .. } => (title, desc, &[]),
        CuratorAction::ClaimAdd {
            title,
            desc,
            parents,
            ..
        } => (title, desc, parents),
        _ => return Ok(false),
    };
    let nodes = store.load_all_nodes()?;
    Ok(memb_rag::memories_near(store, &nodes, title, desc)?
        .is_some_and(|near| near.iter().any(|id| !under.contains(id))))
}

/// True when the action adds, changes or removes a lesson.
fn is_about_a_lesson(store: &Store, action: &CuratorAction) -> Result<bool, String> {
    let id = match action {
        CuratorAction::LessonAdd { .. } | CuratorAction::LessonMerge { .. } => return Ok(true),
        CuratorAction::Update { id, .. } | CuratorAction::Retract { id, .. } => *id,
        _ => return Ok(false),
    };
    Ok(store
        .inspect(id)?
        .is_some_and(|n| n.form == memb_core::Form::Lesson))
}

/// Applies the proposals of one run by itself, within the rails: not while paused, no lesson
/// when `curator.auto_apply_lessons` is off, at most
/// `curator.max_auto_edits` per run (0, the default, is no limit), never a cascading
/// retraction. Anything held stays pending for `proposals apply`. Returns the ids
/// applied and the number held.
fn auto_apply(
    store: &Store,
    cfg: &Config,
    ids: &[u64],
    now: u64,
    notice: &mut impl Write,
) -> Result<(Vec<u64>, usize), String> {
    if store.with_db(links::auto_apply_paused)? {
        writeln!(
            notice,
            "memb: auto-apply is paused; {} proposal(s) left pending",
            ids.len()
        )
        .map_err(|_| "output failed")?;
        return Ok((Vec::new(), ids.len()));
    }
    let limit = match cfg.curator.max_auto_edits {
        0 => usize::MAX,
        n => n as usize,
    };
    let (mut applied, mut held) = (Vec::new(), 0);
    let mut repeats = 0usize;
    for &id in ids {
        let Some(p) = store.with_db(|db| ledger::get(db, id))? else {
            continue;
        };
        let mut decide = || -> Result<Option<Proposal>, String> {
            // A proposal that hangs under another waits until that one is applied.
            let Ok(resolved) = resolve_after(store, &p) else {
                return Ok(None);
            };
            let action: CuratorAction =
                serde_json::from_value(resolved).map_err(|e| e.to_string())?;
            let waits = !cfg.curator.auto_apply_lessons && is_about_a_lesson(store, &action)?;
            if applied.len() >= limit || waits || is_cascade(store, &action)? {
                return Ok(None);
            }
            // An agent was shown what is near its proposal and answered. A text model gets no
            // answer from memb, so what it may repeat waits for the person.
            let by_text = p.run.as_ref().is_some_and(|r| r.starts_with('t'));
            if by_text && may_repeat(store, &action)? {
                repeats += 1;
                return Ok(None);
            }
            Ok(Some(Proposal::prepare(action, &p.sources)?))
        };
        match decide() {
            Ok(Some(prepared)) => match apply_recorded(store, id, prepared, now, true) {
                Ok(_) => applied.push(id),
                Err(reason) => {
                    writeln!(
                        notice,
                        "memb: proposal {id} could not be applied and was rejected: {reason}"
                    )
                    .map_err(|_| "output failed")?;
                }
            },
            _ => held += 1,
        }
    }
    if repeats > 0 {
        let _ = writeln!(
            notice,
            "memb: {repeats} of the proposals left for review may repeat a memory"
        );
    }
    writeln!(
        notice,
        "memb: auto-applied {} proposal(s), {held} left for review (undo with `memb proposals rollback <id>`)",
        applied.len()
    )
    .map_err(|_| "output failed")?;
    Ok((applied, held))
}

/// Reverses every node edit a proposal made, after a typed `ROLLBACK <id>`. Returns false
/// when the user did not confirm.
pub fn rollback_interactive(
    store: &Store,
    id: u64,
    now: u64,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool, String> {
    let p = store
        .with_db(|db| ledger::get(db, id))?
        .ok_or("proposal not found")?;
    if p.status != Status::Applied {
        return Err(format!("proposal is {:?}, not applied", p.status).to_lowercase());
    }
    if p.revisions.is_empty() {
        return Err(
            "this proposal recorded no node edits (applied before rollback records existed)".into(),
        );
    }
    let revisions: Vec<Value> = p
        .revisions
        .iter()
        .filter_map(|r| store.revision(*r).ok().flatten())
        .map(|r| {
            json!({"revision": r.rev_id, "op": r.op, "node": r.node_id,
                   "before": r.before.map(|n| json!({"title": n.title, "status": n.status})),
                   "after": r.after.map(|n| json!({"title": n.title, "status": n.status}))})
        })
        .collect();
    let display = serde_json::to_string(&json!({"proposal": brief(&p), "undoes": revisions}))
        .map_err(|_| "preview failed")?;
    writeln!(
        output,
        "{display}\nType ROLLBACK {id} to confirm, or anything else to cancel:"
    )
    .map_err(|_| "output failed")?;
    output.flush().map_err(|_| "output failed")?;
    let mut line = String::new();
    input.read_line(&mut line).map_err(|_| "input failed")?;
    if line.trim_end_matches(['\r', '\n']) != format!("ROLLBACK {id}") {
        return Ok(false);
    }
    store.rollback_revisions(&p.revisions)?;
    store.with_db(|db| ledger::mark_rolled_back(db, id, now))?;
    writeln!(output, "Rolled back proposal {id}.").map_err(|_| "output failed")?;
    Ok(true)
}

/// The proposals one curation run queued (newest 200 of the ledger), whatever their status.
pub fn list_run(store: &Store, run: &str) -> Result<Vec<Value>, String> {
    let rows = store.with_db(|db| ledger::list(db, None, 200))?;
    Ok(rows
        .iter()
        .filter(|p| p.run.as_deref() == Some(run))
        .map(brief)
        .collect())
}

/// Reverses everything one curation run applied (newest proposal first, so what hangs under
/// another goes first), after one typed `ROLLBACK RUN <run>`. Returns false when the user did
/// not confirm. Proposals of the run that were never applied are left as they are.
pub fn rollback_run_interactive(
    store: &Store,
    run: &str,
    now: u64,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool, String> {
    let rows = store.with_db(|db| ledger::list(db, None, 200))?;
    let mut applied: Vec<&StoredProposal> = rows
        .iter()
        .filter(|p| p.run.as_deref() == Some(run) && p.status == Status::Applied)
        .collect();
    if applied.is_empty() {
        return Err("no applied proposal belongs to that run".into());
    }
    applied.sort_by_key(|a| std::cmp::Reverse(a.id));
    let without_edits = applied.iter().filter(|p| p.revisions.is_empty()).count();
    let display = serde_json::to_string(&json!({
        "run": run,
        "will_undo": applied.iter().filter(|p| !p.revisions.is_empty()).map(|p| brief(p)).collect::<Vec<_>>(),
        "applied_without_edit_records": without_edits,
    }))
    .map_err(|_| "preview failed")?;
    writeln!(
        output,
        "{display}\nType ROLLBACK RUN {run} to confirm, or anything else to cancel:"
    )
    .map_err(|_| "output failed")?;
    output.flush().map_err(|_| "output failed")?;
    let mut line = String::new();
    input.read_line(&mut line).map_err(|_| "input failed")?;
    if line.trim_end_matches(['\r', '\n']) != format!("ROLLBACK RUN {run}") {
        return Ok(false);
    }
    let mut done = 0;
    for p in applied.iter().filter(|p| !p.revisions.is_empty()) {
        store
            .rollback_revisions(&p.revisions)
            .map_err(|e| format!("stopped after {done} proposal(s); proposal {}: {e}", p.id))?;
        store.with_db(|db| ledger::mark_rolled_back(db, p.id, now))?;
        done += 1;
    }
    writeln!(output, "Rolled back {done} proposal(s) of run {run}.")
        .map_err(|_| "output failed")?;
    Ok(true)
}

/// Uncurated chunks (staged or not) that make a curation run due between the daily
/// routines.
pub const THRESHOLD_CHUNKS: usize = 3;
/// Least time between two curation runs started by that trigger.
pub const THRESHOLD_COOLDOWN_MS: u64 = 60 * 60 * 1000;

/// Phase 3: curation also runs "whenever >= 3 uncurated chunks accumulate", not only
/// after the daily sweep. True when there are at least [`THRESHOLD_CHUNKS`] such chunks
/// and the last run (of any kind) was at least an hour ago.
pub fn threshold_due(store: &Store, now: u64) -> Result<bool, String> {
    let unstaged = store
        .with_db(|db| memb_scroll::list_uncurated_chunks(db, THRESHOLD_CHUNKS))?
        .len();
    let staged = store
        .with_db(|db| memb_scroll::list_staged_chunks(db, THRESHOLD_CHUNKS))?
        .len();
    if unstaged + staged < THRESHOLD_CHUNKS {
        return Ok(false);
    }
    let last = store.with_db(links::last_curation_ms)?;
    Ok(now.saturating_sub(last) >= THRESHOLD_COOLDOWN_MS)
}

/// Merge plans one routine run may turn into proposals (two proposals each).
const MAX_MERGES_PER_RUN: usize = 3;

/// Phase 4 graph consolidation: turns near-duplicate knowledge or claim nodes into pending
/// proposals (an update of the survivor and a retraction of the duplicate), at most
/// [`MAX_MERGES_PER_RUN`] per run, and never the same pair twice until one of the two
/// nodes changes. Nothing is applied here: the proposals wait for you like any other, and
/// `memb proposals rollback` reverses an applied merge. Returns how many merges were proposed.
pub fn consolidation_pass(
    store: &Store,
    cfg: &Config,
    now: u64,
    vectors: &[(u64, memb_embed::QuantizedVec)],
) -> Result<usize, String> {
    let pending = store
        .with_db(|db| ledger::list(db, Some(&Status::Pending), 200))?
        .len();
    if pending + 2 * MAX_MERGES_PER_RUN > ledger::MAX_PENDING {
        return Ok(0);
    }
    let nodes = store.load_all_nodes()?;
    let ttl = ttl_ms(cfg);
    let mut made = 0;
    let mut fresh = |plan: &memb_curator::consolidate::MergePlan| {
        store.with_db(|db| links::hash_seen(db, &plan.hash, now, ttl)) == Ok(false)
    };
    let (plans, _) =
        memb_curator::consolidate::find_pairs(&nodes, vectors, MAX_MERGES_PER_RUN, &mut fresh);
    for plan in plans {
        let (update, retract) = plan.action_json();
        // Validated now and again when applied, like every other proposal.
        let valid = [&update, &retract].iter().all(|json| {
            serde_json::from_value::<CuratorAction>((*json).clone())
                .ok()
                .is_some_and(|action| Proposal::prepare(action, &plan.sources).is_ok())
        });
        if !valid {
            continue;
        }
        store.with_db(|db| {
            ledger::add(db, now, update.clone(), plan.sources.clone())?;
            ledger::add(db, now, retract.clone(), plan.sources.clone())?;
            links::record_hashes(db, std::slice::from_ref(&plan.hash), now, ttl)
        })?;
        made += 1;
    }
    Ok(made)
}

/// The routine's consolidation step: needs an embedding backend (without one there are no
/// vectors, so nothing is proposed). Failures never fail the routine.
pub fn consolidate_routine(store: &Store, cfg: &Config, now: u64) -> usize {
    match memb_rag::node_vectors(store) {
        Ok(Some((_tag, vectors))) => consolidation_pass(store, cfg, now, &vectors).unwrap_or(0),
        _ => 0,
    }
}

/// Layer 1: one model call per staged chunk that has no summary yet (at most
/// `MAX_SUMMARIES_PER_RUN`), then a local embedding of each summary. A model that
/// cannot start or fails aborts the run before anything is recorded for that chunk; a
/// reply that cannot be used skips only that chunk, which is retried next run. The
/// embedding is best-effort: with no embedding backend the chunk simply has no vector.
/// Returns (summarized, embedded) counts.
fn summarize_staged(
    store: &Store,
    models: &Models,
    now: u64,
    staged: &[memb_scroll::ScrollChunk],
    notice: &mut impl Write,
) -> Result<(usize, usize), String> {
    let todo: Vec<&memb_scroll::ScrollChunk> = staged
        .iter()
        .filter(|c| c.summary.is_none())
        .take(MAX_SUMMARIES_PER_RUN)
        .collect();
    let (mut summarized, mut embedded) = (0, 0);
    if !todo.is_empty() {
        writeln!(
            notice,
            "memb: sending {} chunk(s) of private conversation text to `{}` for summaries",
            todo.len(),
            models.names()
        )
        .map_err(|_| "output failed")?;
    }
    for chunk in todo {
        let prompt = backend::build_summary_prompt(&flatten(&chunk.messages));
        let reply = models.run(store, now, "summary", &prompt, notice)?;
        let Ok((text, explicit)) = backend::parse_summary(&reply) else {
            continue;
        };
        if store
            .with_db(|db| memb_scroll::set_chunk_summary(db, &chunk.chunk_id, &text, explicit))?
        {
            summarized += 1;
        }
    }
    // Vectors for every staged chunk that has a summary but no vector yet.
    let fresh = store.with_db(|db| memb_scroll::list_staged_chunks(db, MAX_CHUNKS_PER_RUN))?;
    let started = std::time::Instant::now();
    let (mut tag_used, mut no_backend, mut failed): (Option<String>, usize, usize) = (None, 0, 0);
    let mut first_error: Option<String> = None;
    for chunk in fresh.iter().filter(|c| c.summary_vec.is_none()) {
        let Some(text) = &chunk.summary else { continue };
        let (model, vector) = match memb_rag::embed_text(text, false) {
            Ok(Some(v)) => v,
            Ok(None) => {
                no_backend += 1;
                continue;
            }
            Err(reason) => {
                failed += 1;
                first_error.get_or_insert(reason);
                continue;
            }
        };
        tag_used = Some(model.clone());
        let stored = memb_scroll::ChunkVec {
            model,
            scale: vector.scale,
            data: vector.data,
        };
        if store.with_db(|db| memb_scroll::set_chunk_vector(db, &chunk.chunk_id, stored))? {
            embedded += 1;
        }
    }
    // Said in the log whenever there was something to embed: which model made the vectors,
    // how many, how long it took, and why any were skipped (this used to be silent).
    if embedded + no_backend + failed > 0 {
        let _ = writeln!(
            notice,
            "memb: embeddings [chunk summaries] model {}: {embedded} vector(s) stored in {} ms{}{}",
            tag_used.as_deref().unwrap_or("none"),
            started.elapsed().as_millis(),
            if no_backend > 0 {
                format!("; {no_backend} skipped (no embedding backend configured or MEMB_EMBED_DISABLE=1)")
            } else {
                String::new()
            },
            if failed > 0 {
                format!("; {failed} failed ({})", first_error.unwrap_or_default())
            } else {
                String::new()
            }
        );
    }
    Ok((summarized, embedded))
}

fn action_name(action: &Value) -> &str {
    action["action"].as_str().unwrap_or("?")
}

fn brief(p: &StoredProposal) -> Value {
    let target = p
        .action
        .get("id")
        .or_else(|| p.action.get("old_id"))
        .cloned()
        .unwrap_or(Value::Null);
    json!({"id": p.id, "status": p.status, "created_ms": p.created_ms,
           "action": action_name(&p.action), "node": target, "sources": p.sources.len(),
           "applied_node": p.node_id, "run": p.run})
}

pub fn list(store: &Store, status: Option<Status>, limit: usize) -> Result<Vec<Value>, String> {
    let rows = store.with_db(|db| ledger::list(db, status.as_ref(), limit))?;
    Ok(rows.iter().map(brief).collect())
}

/// Everything the user needs to judge one proposal: the exact action, its sources and
/// the current text of the node it would change.
pub fn show(store: &Store, id: u64) -> Result<Value, String> {
    let p = store
        .with_db(|db| ledger::get(db, id))?
        .ok_or("proposal not found")?;
    let target = p
        .action
        .get("id")
        .or_else(|| p.action.get("old_id"))
        .and_then(Value::as_u64);
    let current = match target {
        Some(node) => store.inspect(node)?,
        None => None,
    };
    Ok(json!({"proposal": brief(&p), "action": p.action,
              "sources": p.sources.iter().map(|(s, c)| json!({"session_id": s, "chunk_id": c})).collect::<Vec<_>>(),
              "current_node": current,
              "notice": "Review the exact action. Applying needs the typed confirmation and can be done once."}))
}

/// Proposals memb applied by itself (newest first) with the revisions each wrote.
pub fn audit(store: &Store, limit: usize) -> Result<Vec<Value>, String> {
    let rows = store.with_db(|db| ledger::list(db, None, 200))?;
    Ok(rows
        .iter()
        .filter(|p| p.auto && matches!(p.status, Status::Applied | Status::RolledBack))
        .take(limit)
        .map(|p| {
            let mut row = brief(p);
            row["revisions"] = json!(p.revisions);
            row
        })
        .collect())
}

pub fn reject(store: &Store, id: u64, now: u64) -> Result<(), String> {
    store.with_db(|db| ledger::reject(db, id, now))
}

/// Shows the proposal, asks for `APPLY <id>`, then applies it exactly once. Returns
/// false when the user did not confirm.
pub fn apply_interactive(
    store: &Store,
    cfg: &Config,
    id: u64,
    now: u64,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<bool, String> {
    expire_old(store, cfg, now)?;
    let proposal = store
        .with_db(|db| ledger::get(db, id))?
        .ok_or("proposal not found")?;
    if proposal.status != Status::Pending {
        return Err(format!("proposal is {:?}, not pending", proposal.status).to_lowercase());
    }
    let action: CuratorAction = serde_json::from_value(resolve_after(store, &proposal)?)
        .map_err(|_| "stored proposal is not a valid action")?;
    let prepared = Proposal::prepare(action, &proposal.sources)?;
    let display = serde_json::to_string(&show(store, id)?).map_err(|_| "preview failed")?;
    writeln!(
        output,
        "{display}\nType APPLY {id} to confirm, or anything else to cancel:"
    )
    .map_err(|_| "output failed")?;
    output.flush().map_err(|_| "output failed")?;
    let mut line = String::new();
    input.read_line(&mut line).map_err(|_| "input failed")?;
    if line.trim_end_matches(['\r', '\n']) != format!("APPLY {id}") {
        return Ok(false);
    }
    match apply_recorded(store, id, prepared, now, false) {
        Ok(node) => {
            writeln!(
                output,
                "Applied; node {}.",
                node.map_or_else(|| "unchanged".into(), |n| n.to_string())
            )
            .map_err(|_| "output failed after apply")?;
            Ok(true)
        }
        Err(reason) => Err(format!("could not be applied and was rejected: {reason}")),
    }
}

fn parse_status(name: &str) -> Option<Status> {
    match name {
        "pending" => Some(Status::Pending),
        "applying" => Some(Status::Applying),
        "applied" => Some(Status::Applied),
        "rolledback" | "rolled-back" => Some(Status::RolledBack),
        "rejected" => Some(Status::Rejected),
        "expired" => Some(Status::Expired),
        _ => None,
    }
}

pub const CURATE_USAGE: &str =
    "Usage: memb curate [--dry-run | --retry-now | --test] | memb curate report [--since <N>d|<N>h]";
pub const PROPOSALS_USAGE: &str = "Usage: memb proposals [--status pending|applying|applied|rejected|expired] [--limit <1-200>] | memb proposals show <id> | memb proposals apply <id> | memb proposals reject <id> | memb proposals rollback <id> | memb proposals rollback --run <run> | memb proposals --run <run> | memb proposals audit [<limit>] | memb proposals pause | memb proposals resume";

/// What a `proposals` command line asks for.
#[derive(Debug, PartialEq)]
pub enum ProposalsCommand {
    List(Option<Status>, usize),
    Show(u64),
    Apply(u64),
    Reject(u64),
    /// Undo every node edit of an applied proposal (typed confirmation).
    Rollback(u64),
    /// The proposals one curation run queued, whatever their status (0.36.0).
    ListRun(String),
    /// Undo every proposal a curation run applied, with one typed confirmation (0.36.0).
    RollbackRun(String),
    /// What memb applied by itself, newest first.
    Audit(usize),
    /// Kill switch for auto-apply, and its release.
    Pause,
    Resume,
}

/// A run id as `memb` writes it: letters, digits, `-` and `_`, 1 to 64 characters.
fn run_id(s: &str) -> Option<String> {
    (!s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
    .then(|| s.to_string())
}

pub fn parse_proposals(args: &[String]) -> Option<ProposalsCommand> {
    let id = |s: &String| s.parse::<u64>().ok().filter(|n| *n > 0);
    let limit = |s: &String| s.parse::<usize>().ok().filter(|n| (1..=200).contains(n));
    match args {
        [] => Some(ProposalsCommand::List(None, 20)),
        [c, i] if c == "show" => id(i).map(ProposalsCommand::Show),
        [c, i] if c == "apply" => id(i).map(ProposalsCommand::Apply),
        [c, i] if c == "reject" => id(i).map(ProposalsCommand::Reject),
        [c, i] if c == "rollback" => id(i).map(ProposalsCommand::Rollback),
        [c, f, r] if c == "rollback" && f == "--run" => {
            run_id(r).map(ProposalsCommand::RollbackRun)
        }
        [f, r] if f == "--run" => run_id(r).map(ProposalsCommand::ListRun),
        [c] if c == "audit" => Some(ProposalsCommand::Audit(20)),
        [c, n] if c == "audit" => limit(n).map(ProposalsCommand::Audit),
        [c] if c == "pause" => Some(ProposalsCommand::Pause),
        [c] if c == "resume" => Some(ProposalsCommand::Resume),
        [f, s] if f == "--status" => parse_status(s).map(|s| ProposalsCommand::List(Some(s), 20)),
        [f, n] if f == "--limit" => limit(n).map(|n| ProposalsCommand::List(None, n)),
        [f1, s, f2, n] if f1 == "--status" && f2 == "--limit" => parse_status(s)
            .zip(limit(n))
            .map(|(s, n)| ProposalsCommand::List(Some(s), n)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_commands_are_parsed_strictly() {
        let s = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_proposals(&s(&["--run", "r17-0_abc"])),
            Some(ProposalsCommand::ListRun("r17-0_abc".into()))
        );
        assert_eq!(
            parse_proposals(&s(&["rollback", "--run", "t42"])),
            Some(ProposalsCommand::RollbackRun("t42".into()))
        );
        for bad in [
            s(&["--run"]),
            s(&["--run", ""]),
            s(&["--run", "a/b"]),
            s(&["--run", "a b"]),
            s(&["rollback", "--run"]),
            s(&["rollback", "--run", "x".repeat(65).as_str()]),
            s(&["rollback", "--run", "r1", "extra"]),
        ] {
            assert_eq!(parse_proposals(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn logs_older_than_the_keep_time_go_and_the_rest_stay() {
        let dir = std::env::temp_dir().join(format!("memb-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["agent-calls.jsonl.1", "agent-calls.jsonl.2", "other.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 86_400);
        std::fs::File::options()
            .write(true)
            .open(dir.join("agent-calls.jsonl.1"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(dir.join("other.txt"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        prune_logs(&dir, "agent-calls.jsonl.", 30);
        assert!(!dir.join("agent-calls.jsonl.1").exists());
        assert!(dir.join("agent-calls.jsonl.2").exists());
        // A file that does not start with the prefix is never touched.
        assert!(dir.join("other.txt").exists());
        // With a longer keep time the old one stays.
        std::fs::write(dir.join("agent-calls.jsonl.3"), "x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(dir.join("agent-calls.jsonl.3"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        prune_logs(&dir, "agent-calls.jsonl.", 60);
        assert!(dir.join("agent-calls.jsonl.3").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn strings(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn proposals_command_lines_are_parsed_strictly() {
        assert_eq!(parse_proposals(&[]), Some(ProposalsCommand::List(None, 20)));
        assert_eq!(
            parse_proposals(&strings(&["show", "3"])),
            Some(ProposalsCommand::Show(3))
        );
        assert_eq!(
            parse_proposals(&strings(&["apply", "12"])),
            Some(ProposalsCommand::Apply(12))
        );
        assert_eq!(
            parse_proposals(&strings(&["reject", "1"])),
            Some(ProposalsCommand::Reject(1))
        );
        assert_eq!(
            parse_proposals(&strings(&["--status", "pending", "--limit", "5"])),
            Some(ProposalsCommand::List(Some(Status::Pending), 5))
        );
        for bad in [
            &["apply", "0"][..],
            &["apply", "x"],
            &["apply"],
            &["--limit", "201"],
            &["--limit", "0"],
            &["--status", "open"],
            &["delete", "1"],
            &["show", "1", "2"],
        ] {
            assert_eq!(parse_proposals(&strings(bad)), None, "{bad:?}");
        }
    }

    fn temp_store(name: &str) -> (Store, std::path::PathBuf) {
        let root =
            std::env::temp_dir().join(format!("memb-curate-unit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        (Store::open(&root).unwrap(), root)
    }

    #[test]
    fn the_call_log_names_the_call_but_holds_no_conversation_text() {
        let dir = std::env::temp_dir().join(format!("memb-calllog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = Models {
            list: Vec::new(),
            log_dir: Some(dir.clone()),
            agentic_root: None,
            second_look: false,
        };
        let info = backend::CallInfo {
            program: "agy".into(),
            model: Some("m1".into()),
            session_id: Some("sess-1".into()),
            ..Default::default()
        };
        let copy = models
            .record_call(
                ("curate", 0),
                1_700_000_000_000,
                "ok",
                &info,
                "SECRET-PROMPT-TEXT",
                Some("REPLY-TEXT"),
            )
            .unwrap();
        let jsonl = std::fs::read_to_string(dir.join("agent-calls.jsonl")).unwrap();
        assert!(
            jsonl.contains("sess-1") && jsonl.contains("\"model\":\"m1\""),
            "{jsonl}"
        );
        assert!(
            !jsonl.contains("SECRET-PROMPT-TEXT") && !jsonl.contains("REPLY-TEXT"),
            "{jsonl}"
        );
        let kept = std::fs::read_to_string(copy).unwrap();
        assert!(kept.contains("SECRET-PROMPT-TEXT") && kept.contains("REPLY-TEXT"));
        assert_eq!(utc_stamp(1_700_000_000_000), "2023-11-14T22:13:20Z");
        // A skipped call is recorded without a copy; the off-switch keeps no copies at all.
        let before = std::fs::read_dir(dir.join("agent-calls")).unwrap().count();
        assert!(models
            .record_call(
                ("summary", 1),
                1_700_000_000_001,
                "skipped: quota wait until x",
                &info,
                "",
                None
            )
            .is_none());
        assert_eq!(
            std::fs::read_dir(dir.join("agent-calls")).unwrap().count(),
            before
        );
        std::env::set_var("MEMB_NO_CALL_TRANSCRIPTS", "1");
        let off = models.record_call(
            ("curate", 0),
            1_700_000_000_002,
            "ok",
            &info,
            "P",
            Some("R"),
        );
        std::env::remove_var("MEMB_NO_CALL_TRANSCRIPTS");
        assert!(off.is_none());
        assert_eq!(
            std::fs::read_dir(dir.join("agent-calls")).unwrap().count(),
            before
        );
        let jsonl = std::fs::read_to_string(dir.join("agent-calls.jsonl")).unwrap();
        assert_eq!(jsonl.lines().count(), 3, "{jsonl}");
        assert!(
            jsonl.lines().last().unwrap().contains("\"memb_copy\":null"),
            "{jsonl}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stand-in model. Off Windows the few `cmd` lines used here run as the same shell script.
    fn fake(command: &str) -> Backend {
        if cfg!(windows) {
            return Backend::from_command(command).unwrap();
        }
        static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let script = std::env::temp_dir().join(format!(
            "memb-fake-model-{}-{}.sh",
            std::process::id(),
            COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let lines: Vec<String> = command
            .strip_prefix("cmd /C ")
            .unwrap()
            .split(" & ")
            .map(|part| match part.strip_prefix("echo ") {
                None => part.to_owned(),
                Some(said) => match said.strip_suffix(" 1>&2") {
                    Some(said) => format!("echo '{said}' 1>&2"),
                    None => format!("echo '{said}'"),
                },
            })
            .collect();
        std::fs::write(&script, lines.join("\n")).unwrap();
        Backend::from_command(&format!("sh {}", script.display())).unwrap()
    }

    #[test]
    fn a_model_that_answers_with_nothing_is_not_replaced_by_the_next_one() {
        // Known property: the next model is tried only when the first one fails, so a model
        // that defers everything (`[]`) ends the call.
        let (store, root) = temp_store("empty-answer");
        let models = Models {
            list: vec![fake("cmd /C echo []"), fake("cmd /C echo SECOND")],
            log_dir: None,
            agentic_root: None,
            second_look: false,
        };
        let reply = models.run(&store, 1, "test", "p", &mut Vec::new()).unwrap();
        assert!(reply.contains("[]") && !reply.contains("SECOND"), "{reply}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn agents_and_text_models_take_their_turns_in_the_configured_order() {
        let root = std::env::temp_dir().join(format!("memb-parts-{}", std::process::id()));
        let chain = [
            "opencode run -m a/b",
            "agy --model g",
            "codex exec",
            "claude --model c",
        ];
        let mut models = Models {
            list: chain
                .iter()
                .map(|c| build_backend(c, &root).unwrap())
                .collect(),
            log_dir: None,
            agentic_root: Some(root.clone()),
            second_look: false,
        };
        assert_eq!(
            models.parts(),
            vec![(0..1, true), (1..3, false), (3..4, true)]
        );
        models.agentic_root = None;
        assert_eq!(models.parts(), vec![(0..4, false)]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_four_model_chain_walks_to_the_last_model_and_each_has_its_own_quota_slot() {
        let (store, root) = temp_store("four-chain");
        let quota = "cmd /C echo usage limit reached. Try again in 5 minutes. 1>&2 & exit 1";
        let models = Models {
            list: vec![
                fake(quota),
                fake("cmd /C exit 1"),
                fake(quota),
                fake("cmd /C echo LAST"),
            ],
            log_dir: None,
            agentic_root: None,
            second_look: false,
        };
        let now = 2_000_000_000_000u64;
        let reply = models
            .run(&store, now, "test", "p", &mut Vec::new())
            .unwrap();
        assert!(reply.contains("LAST"), "{reply}");
        for (slot, waits) in [(0, true), (1, false), (2, true), (3, false)] {
            let (until, _) = store.with_db(|db| links::quota_backoff(db, slot)).unwrap();
            assert_eq!(until > now, waits, "slot {slot}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_model_that_used_up_its_quota_is_skipped_until_it_returns_and_the_fallback_answers() {
        let (store, root) = temp_store("quota-fallback");
        let quota_msg = "cmd /C echo ERROR: You have hit your usage limit. Try again in 5 minutes. 1>&2 & exit 1";
        let models = Models {
            list: vec![fake(quota_msg), fake("cmd /C echo FALLBACK-ANSWER")],
            log_dir: None,
            agentic_root: None,
            second_look: false,
        };
        let mut notice = Vec::new();
        let now = 1_000_000_000_000u64;
        let reply = models
            .run(&store, now, "test", "prompt", &mut notice)
            .unwrap();
        assert!(reply.contains("FALLBACK-ANSWER"), "{reply}");
        let (until, strikes) = store.with_db(|db| links::quota_backoff(db, 0)).unwrap();
        assert_eq!(
            (until, strikes),
            (now + 300_000, 1),
            "the wait it named, one strike"
        );
        assert_eq!(
            store.with_db(|db| links::quota_backoff(db, 1)).unwrap(),
            (0, 0)
        );
        assert!(String::from_utf8_lossy(&notice).contains("used up its quota"));
        // Two minutes later the first model is still resting: it is not called, so its
        // strike count and wait do not change; the fallback answers again.
        let reply = models
            .run(&store, now + 120_000, "test", "prompt", &mut Vec::new())
            .unwrap();
        assert!(reply.contains("FALLBACK-ANSWER"));
        assert_eq!(
            store.with_db(|db| links::quota_backoff(db, 0)).unwrap(),
            (until, 1)
        );
        // After the wait it is called again (and hits the quota again: second strike).
        models
            .run(&store, until + 1, "test", "prompt", &mut Vec::new())
            .unwrap();
        assert_eq!(
            store.with_db(|db| links::quota_backoff(db, 0)).unwrap().1,
            2
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn when_every_model_is_out_of_quota_the_error_says_when_to_come_back_and_nothing_is_retried() {
        let (store, root) = temp_store("quota-all");
        // No time named: the wait starts at 15 minutes and doubles.
        let msg =
            "cmd /C echo RESOURCE_EXHAUSTED (code 429): Individual quota reached. 1>&2 & exit 3";
        let models = Models {
            list: vec![fake(msg)],
            log_dir: None,
            agentic_root: None,
            second_look: false,
        };
        let now = 5_000_000_000_000u64;
        let e = models
            .run(&store, now, "test", "p", &mut Vec::new())
            .unwrap_err();
        assert!(e.contains("quota is used up") && e.contains("15m"), "{e}");
        assert_eq!(
            store.with_db(|db| links::quota_backoff(db, 0)).unwrap(),
            (now + 900_000, 1)
        );
        let again = models
            .run(&store, now + 60_000, "test", "p", &mut Vec::new())
            .unwrap_err();
        assert!(again.contains("14m"), "{again}");
        assert_eq!(
            store.with_db(|db| links::quota_backoff(db, 0)).unwrap().1,
            1,
            "not called while waiting"
        );
        assert!(!model_ready_for(&store, 1, now + 60_000));
        assert!(model_ready_for(&store, 1, now + 900_001));
        // A model that works again clears its wait.
        let ok = Models {
            list: vec![fake("cmd /C echo fine")],
            log_dir: None,
            agentic_root: None,
            second_look: false,
        };
        ok.run(&store, now + 900_001, "test", "p", &mut Vec::new())
            .unwrap();
        assert_eq!(
            store.with_db(|db| links::quota_backoff(db, 0)).unwrap(),
            (0, 0)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_ordinary_failure_falls_back_but_does_not_start_a_quota_wait() {
        let (store, root) = temp_store("plain-fail");
        let models = Models {
            list: vec![fake("cmd /C exit 1"), fake("cmd /C echo SECOND")],
            log_dir: None,
            agentic_root: None,
            second_look: false,
        };
        let reply = models.run(&store, 1, "test", "p", &mut Vec::new()).unwrap();
        assert!(reply.contains("SECOND"));
        assert_eq!(
            store.with_db(|db| links::quota_backoff(db, 0)).unwrap(),
            (0, 0)
        );
        let only = Models {
            list: vec![fake("cmd /C exit 1")],
            log_dir: None,
            agentic_root: None,
            second_look: false,
        };
        assert!(only
            .run(&store, 1, "test", "p", &mut Vec::new())
            .unwrap_err()
            .contains("exit 1"));
        let _ = std::fs::remove_dir_all(root);
    }

    fn model_ready_for(store: &Store, slots: usize, now: u64) -> bool {
        (0..slots).any(|slot| {
            store
                .with_db(|db| links::quota_backoff(db, slot))
                .unwrap()
                .0
                <= now
        })
    }

    fn knowledge(store: &Store, title: &str, parent: u64, chunk: &str) -> u64 {
        let mut properties = std::collections::BTreeMap::new();
        properties.insert(
            "source_chunks".to_owned(),
            json!([{"session_id": "s", "chunk_id": chunk}]),
        );
        store
            .remember(memb_core::Draft {
                title: title.into(),
                desc: format!("{title} body"),
                form: memb_core::Form::Fact,
                edges: memb_core::edges_to(&[parent]),
                properties,
            })
            .unwrap()
            .id
    }

    #[test]
    fn duplicates_of_different_projects_go_to_the_curator_with_their_conversations() {
        let (store, root) = temp_store("disputes");
        let topic = store
            .remember(memb_core::Draft {
                title: "Pier".into(),
                desc: "d".into(),
                form: memb_core::Form::Topic,
                edges: vec![],
                properties: Default::default(),
            })
            .unwrap()
            .id;
        // Two conversations, one a little later than the other, in the folder "harbour".
        let limits = memb_scroll::ScrollLimits {
            max_messages: 3,
            retain_tail: 1,
            ..Default::default()
        };
        let mut chunks = Vec::new();
        for (session, at) in [("cc_old", 1_000), ("cc_new", 90_000_000)] {
            for i in 0..3 {
                let made = store
                    .with_db(|db| {
                        memb_scroll::append_message_at(
                            db,
                            session,
                            "cc",
                            memb_scroll::Role::User,
                            format!("message {i}"),
                            true,
                            &limits,
                            at + i,
                        )
                    })
                    .unwrap();
                chunks.extend(made.map(|c| c.chunk_id));
            }
            store
                .with_db(|db| memb_scroll::set_session_folder(db, session, "harbour"))
                .unwrap();
        }
        let a = knowledge(&store, "deploys with hcx", topic, &chunks[0]);
        let b = knowledge(&store, "deployed with hcx", topic, &chunks[1]);
        let vectors = [(a, unit(1.0, 0.0)), (b, unit(1.0, 0.01))];
        assert!(disputes_of(&store, &vectors, 5, DAY_MS).unwrap().is_empty());
        for (id, project) in [(a, "pier"), (b, "harbour")] {
            let mut patch = memb_core::NodePatch::default();
            let projects = [("projects".to_owned(), json!([project]))];
            patch.properties = Some(projects.into_iter().collect());
            store.update(id, patch).unwrap();
        }
        assert_eq!(
            consolidation_pass(&store, &Config::default(), 5, &vectors).unwrap(),
            0,
            "code does not merge them"
        );
        let found = disputes_of(&store, &vectors, 5, DAY_MS).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].reason, packets::PROJECTS_DIFFER);
        let order: Vec<&str> = found[0].chunks.iter().map(|c| &*c.chunk_id).collect();
        assert_eq!(order, [&chunks[1], &chunks[0]], "the latest first");
        assert_eq!(found[0].related_nodes[1].projects, Some(json!(["harbour"])));
        assert_eq!(known_projects(&store).unwrap(), ["pier", "harbour"]);
        // Judged once, it does not come again while nothing changes.
        let judged = vec![found[0].hash.clone()];
        store
            .with_db(|db| links::record_hashes(db, &judged, 5, DAY_MS))
            .unwrap();
        let again = disputes_of(&store, &vectors, 5, DAY_MS).unwrap();
        assert!(again.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lessons_that_look_alike_reach_the_curator_and_a_merge_follows_the_lesson_setting() {
        let (store, root) = temp_store("lessons");
        let add = |form: &str, title: &str, edges: Value, props: Value| {
            let draft = json!({"title": title, "desc": "d", "form": form, "edges": edges, "properties": props});
            store
                .remember(serde_json::from_value(draft).unwrap())
                .unwrap()
                .id
        };
        let topic = add("topic", "Work", json!([]), json!({}));
        let under = json!([{"to": topic}]);
        let props = |t: &str| json!({"when": "w", "aim": "a", "triggers": [t]});
        let a = add("lesson", "Try it", under.clone(), props("it broke"));
        let b = add("lesson", "Open it first", under, props("you said so"));
        let vectors = [(a, unit(1.0, 0.0)), (b, unit(0.8, 0.6))];
        let found = alike_lessons(&store, &vectors, 5, DAY_MS).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].pair, Some([a, b]));
        assert!(found[0].chunks.is_empty(), "the person wrote both");
        let parts = found[0].related_nodes[1].lesson.as_ref().unwrap();
        assert_eq!(parts["triggers"], json!(["you said so"]));
        let judged = vec![found[0].hash.clone()];
        store
            .with_db(|db| links::record_hashes(db, &judged, 5, DAY_MS))
            .unwrap();
        assert!(alike_lessons(&store, &vectors, 5, DAY_MS)
            .unwrap()
            .is_empty());
        // Held when the person wants to see lessons first; applied and undone as one.
        let action = json!({"action": "LESSON_MERGE", "keep_id": a, "retire_id": b, "patch": {"desc": "both"}});
        let id = store
            .with_db(|db| ledger::add(db, 5, action.clone(), Vec::new()))
            .unwrap();
        let mut cfg = Config::default();
        cfg.curator.auto_apply = true;
        cfg.curator.auto_apply_lessons = false;
        let (applied, held) = auto_apply(&store, &cfg, &[id], 6, &mut Vec::new()).unwrap();
        assert_eq!((applied.len(), held), (0, 1));
        let state = |id| store.inspect(id).unwrap().unwrap();
        assert_eq!(state(b).status, memb_core::NodeStatus::Active);
        cfg.curator.auto_apply_lessons = true;
        let (applied, held) = auto_apply(&store, &cfg, &[id], 7, &mut Vec::new()).unwrap();
        assert_eq!((applied, held), (vec![id], 0));
        let mut out = Vec::new();
        assert_eq!(state(a).desc, "both");
        assert_eq!(
            state(a).properties["triggers"],
            json!(["it broke", "you said so"])
        );
        assert_eq!(state(b).status, memb_core::NodeStatus::Retracted);
        let yes = format!("ROLLBACK {id}\n").into_bytes();
        assert!(rollback_interactive(&store, id, 8, &mut &yes[..], &mut out).unwrap());
        assert_eq!(state(a).desc, "d");
        assert_eq!(state(b).status, memb_core::NodeStatus::Active);
        let _ = std::fs::remove_dir_all(root);
    }

    fn unit(x: f32, y: f32) -> memb_embed::QuantizedVec {
        let n = (x * x + y * y).sqrt();
        memb_embed::QuantizedVec::from_f32(&[x / n, y / n])
    }

    #[test]
    fn a_seeded_near_duplicate_pair_is_proposed_once_merged_on_approval_and_the_merge_is_reversible(
    ) {
        let (store, root) = temp_store("consolidate");
        let cfg = Config::default();
        let topic = store
            .remember(memb_core::Draft {
                title: "topic".into(),
                desc: "t".into(),
                form: memb_core::Form::Topic,
                edges: vec![],
                properties: Default::default(),
            })
            .unwrap()
            .id;
        let other_topic = store
            .remember(memb_core::Draft {
                title: "other".into(),
                desc: "t".into(),
                form: memb_core::Form::Topic,
                edges: vec![],
                properties: Default::default(),
            })
            .unwrap()
            .id;
        let a = knowledge(&store, "use redb", topic, "c1");
        let b = knowledge(&store, "we use redb", other_topic, "c2");
        let c = knowledge(&store, "something else", topic, "c3");
        let vectors = vec![
            (a, unit(1.0, 0.0)),
            (b, unit(0.99, 0.1)),
            (c, unit(0.0, 1.0)),
        ];
        let now = 5_000_000_000_000u64;
        assert_eq!(consolidation_pass(&store, &cfg, now, &vectors).unwrap(), 1);
        let pending = store
            .with_db(|db| ledger::list(db, Some(&Status::Pending), 50))
            .unwrap();
        assert_eq!(
            pending.len(),
            2,
            "an update of the survivor and a retraction of the duplicate"
        );
        // Not proposed again for the same pair at the same versions.
        assert_eq!(
            consolidation_pass(&store, &cfg, now + 1000, &vectors).unwrap(),
            0
        );
        assert_eq!(
            store
                .with_db(|db| ledger::list(db, Some(&Status::Pending), 50))
                .unwrap()
                .len(),
            2
        );
        // Nothing changed until the user approves.
        assert_eq!(
            store.load_all_nodes().unwrap().get(&b).unwrap().status,
            memb_core::NodeStatus::Active
        );
        let ids: Vec<u64> = pending.iter().map(|p| p.id).collect();
        for id in &ids {
            let mut out = Vec::new();
            let applied = apply_interactive(
                &store,
                &cfg,
                *id,
                now + 2000,
                &mut std::io::Cursor::new(format!("APPLY {id}\n")),
                &mut out,
            )
            .unwrap();
            assert!(applied, "{}", String::from_utf8_lossy(&out));
        }
        let nodes = store.load_all_nodes().unwrap();
        assert_eq!(
            nodes.get(&b).unwrap().status,
            memb_core::NodeStatus::Retracted
        );
        let survivor = nodes.get(&a).unwrap();
        assert_eq!(survivor.properties["merged_from"], json!([b]));
        assert!(
            survivor.has_edge_to(topic) && survivor.has_edge_to(other_topic),
            "the duplicate's parent edge moved to the survivor"
        );
        let sources = survivor.properties["source_chunks"].as_array().unwrap();
        assert!(sources.len() >= 2, "provenance of both nodes: {sources:?}");
        // Reversible: roll both proposals back and the graph is as it was.
        for id in ids.iter().rev() {
            let mut out = Vec::new();
            let done = rollback_interactive(
                &store,
                *id,
                now + 3000,
                &mut std::io::Cursor::new(format!("ROLLBACK {id}\n")),
                &mut out,
            )
            .unwrap();
            assert!(done, "{}", String::from_utf8_lossy(&out));
        }
        let nodes = store.load_all_nodes().unwrap();
        assert_eq!(nodes.get(&b).unwrap().status, memb_core::NodeStatus::Active);
        assert!(!nodes
            .get(&a)
            .unwrap()
            .properties
            .contains_key("merged_from"));
        assert_eq!(nodes.get(&a).unwrap().parent_ids(), vec![topic]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn staging_limit_expires_chunks_and_pending_proposals_and_blocks_applying() {
        let (store, root) = temp_store("ttl");
        let mut cfg = Config::default();
        cfg.curator.staging_ttl_days = 30;
        let limits = memb_scroll::ScrollLimits {
            max_messages: 10,
            retain_tail: 2,
            ..Default::default()
        };
        for i in 0..10 {
            store
                .with_db(|db| {
                    memb_scroll::append_message_with(
                        db,
                        "s1",
                        "cc",
                        memb_scroll::Role::User,
                        format!("message {i}"),
                        true,
                        &limits,
                    )
                })
                .unwrap();
        }
        let chunk = store
            .with_db(|db| memb_scroll::list_uncurated_chunks(db, 5))
            .unwrap()
            .remove(0);
        assert!(store
            .with_db(|db| memb_scroll::stage_chunk_evidence(db, &chunk.chunk_id))
            .unwrap());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let id = store
            .with_db(|db| {
                ledger::add(
                    db,
                    now,
                    json!({"action":"KNOWLEDGE_UPSERT","title":"t","desc":"d","parents":[1]}),
                    vec![("s1".into(), chunk.chunk_id.clone())],
                )
            })
            .unwrap();

        assert_eq!(expire_old(&store, &cfg, now + 29 * DAY_MS).unwrap(), (0, 0));
        // Past the limit: the staged chunk and the unanswered proposal both expire, and
        // applying is refused even with a correct confirmation.
        let mut input = std::io::Cursor::new(format!(
            "APPLY {id}
"
        ));
        let mut output = Vec::new();
        let err = apply_interactive(&store, &cfg, id, now + 31 * DAY_MS, &mut input, &mut output)
            .unwrap_err();
        assert!(err.contains("expired"), "{err}");
        assert!(
            output.is_empty(),
            "nothing was shown or asked for an expired proposal"
        );
        assert!(store
            .with_db(|db| memb_scroll::list_staged_chunks(db, 5))
            .unwrap()
            .is_empty());
        assert_eq!(store.load_all_nodes().unwrap().len(), 0);
        // The raw chunk is kept for the owner; it is only no longer offered for curation.
        assert!(store
            .with_db(|db| memb_scroll::read_chunk(db, &chunk.chunk_id, 0, 1))
            .unwrap()
            .is_some());
        // A configured shorter limit is honored.
        cfg.curator.staging_ttl_days = 1;
        assert_eq!(ttl_ms(&cfg), DAY_MS);
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn three_uncurated_chunks_make_curation_due_at_most_once_an_hour() {
        let (store, root) = temp_store("threshold");
        let limits = memb_scroll::ScrollLimits {
            max_messages: 10,
            retain_tail: 2,
            ..Default::default()
        };
        let add_chunk = |session: &str| {
            for i in 0..10 {
                store
                    .with_db(|db| {
                        memb_scroll::append_message_with(
                            db,
                            session,
                            "cc",
                            memb_scroll::Role::User,
                            format!("m{i}"),
                            true,
                            &limits,
                        )
                    })
                    .unwrap();
            }
        };
        let now = 10 * DAY_MS;
        add_chunk("a");
        add_chunk("b");
        assert!(
            !threshold_due(&store, now).unwrap(),
            "two chunks are not enough"
        );
        add_chunk("c");
        assert!(
            threshold_due(&store, now).unwrap(),
            "three uncurated chunks, never curated"
        );
        // Staged chunks still count (they are uncurated).
        for c in store
            .with_db(|db| memb_scroll::list_uncurated_chunks(db, 10))
            .unwrap()
        {
            store
                .with_db(|db| memb_scroll::stage_chunk_evidence(db, &c.chunk_id))
                .unwrap();
        }
        assert!(threshold_due(&store, now).unwrap());
        // A run just happened: not due again until an hour has passed.
        store
            .with_db(|db| links::set_last_curation_ms(db, now))
            .unwrap();
        assert!(!threshold_due(&store, now + THRESHOLD_COOLDOWN_MS - 1).unwrap());
        assert!(threshold_due(&store, now + THRESHOLD_COOLDOWN_MS).unwrap());
        // Curated chunks no longer count.
        let ids: Vec<String> = store
            .with_db(|db| memb_scroll::list_staged_chunks(db, 10))
            .unwrap()
            .into_iter()
            .map(|c| c.chunk_id)
            .collect();
        store
            .with_db(|db| memb_scroll::mark_chunks_curated(db, &ids[..2]))
            .unwrap();
        assert!(!threshold_due(&store, now + 2 * THRESHOLD_COOLDOWN_MS).unwrap());
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn memb_knows_whether_somebody_is_signed_in_to_agy() {
        let root = std::env::temp_dir().join(format!("memb-agy-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (real, home) = (root.join("real"), root.join("ours"));
        let mark = |at: &std::path::Path| at.join(".gemini/antigravity-unified-session");
        std::fs::create_dir_all(real.join(".gemini")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        follow_agy_sign_in(&real, &home);
        assert!(!mark(&home).exists());
        std::fs::write(mark(&real), "whatever it may hold one day").unwrap();
        follow_agy_sign_in(&real, &home);
        assert_eq!(std::fs::read(mark(&home)).unwrap(), b"", "never a copy");
        std::fs::remove_file(mark(&real)).unwrap();
        follow_agy_sign_in(&real, &home);
        assert!(!mark(&home).exists(), "signed out");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn chunk_text_is_cut_on_a_character_boundary() {
        let messages = vec![memb_scroll::ScrollMessage {
            role: memb_scroll::Role::User,
            content: "é".repeat(MAX_CHUNK_TEXT_BYTES),
            ts_ms: 0,
        }];
        let text = flatten(&messages);
        assert!(text.len() < MAX_CHUNK_TEXT_BYTES + 40);
        assert!(text.ends_with("[chunk text cut]\n"));
    }
}
