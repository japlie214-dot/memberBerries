use crate::switches::Switches;
use memb_core::handbook;
use memb_store::{check_pocket_id, Store, MEMORY_POCKET};
use serde_json::Value;

/// The whole graph of one pocket: the Memory Pocket by default, or `pocket=<id>`; `retired=1` adds
/// the superseded and retracted nodes. A pocket the owner switched off is not opened.
pub fn graph(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "pocket" | "retired"))
    {
        return Err("unexpected argument".into());
    }
    let retired = match args.get("retired").and_then(Value::as_str) {
        None => false,
        Some("1") => true,
        Some(_) => return Err("retired is 1 or absent".into()),
    };
    let pocket = args
        .get("pocket")
        .map(|v| v.as_str().ok_or("invalid pocket"))
        .transpose()?
        .unwrap_or(MEMORY_POCKET);
    let read_err = || "Cannot read the local store.".to_string();
    let mut graph = if pocket == MEMORY_POCKET {
        store.graph(retired).map_err(|_| read_err())?
    } else if pocket == handbook::POCKET {
        memb_store::graph_json(&handbook::nodes(sw.long_chat()), retired)
    } else {
        check_pocket_id(pocket).map_err(|_| "no such pocket".to_string())?;
        if sw.pockets_off_reason().is_some() || sw.pocket_off_reason(pocket).is_some() {
            return Err("that pocket is switched off by the owner".into());
        }
        let (opened, meta) =
            Store::open_pocket(store.root(), pocket).map_err(|_| "no such pocket".to_string())?;
        if !meta.enabled {
            return Err("that pocket is switched off by the owner".into());
        }
        opened.graph(retired).map_err(|_| read_err())?
    };
    graph["pocket"] = Value::String(pocket.to_string());
    graph["retired_included"] = Value::Bool(retired);
    Ok(graph)
}

/// The pockets and their state, or one pocket in detail (`id=`): the reply of `list_pockets`.
pub fn pockets(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "id") {
        return Err("unexpected argument".into());
    }
    crate::pockets::call("list_pockets", args.clone(), store.root(), store, sw)
        .map_err(|e| e.into_owned())
}

/// The forms, or one form in detail (`form=`): the reply of `describe_form`.
pub fn forms(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "form") {
        return Err("unexpected argument".into());
    }
    let mut reply = crate::pockets::call("describe_form", args.clone(), store.root(), store, sw)
        .map_err(|e| e.into_owned())?;
    // The ready-made template repeats the definition; the page shows the definition itself.
    // A form's own `instruction` stays: it is text written by whoever defined the form, shown as text.
    if let Some(object) = reply.as_object_mut() {
        object.remove("template");
    }
    Ok(reply)
}

/// The custom pocket named by `pocket`, opened; `None` for the Memory Pocket (the store itself). A
/// pocket the owner switched off is not opened.
fn open_pocket_of(
    store: &Store,
    sw: &Switches,
    pocket: Option<&str>,
) -> Result<Option<Store>, String> {
    let Some(id) = pocket.filter(|p| *p != MEMORY_POCKET) else {
        return Ok(None);
    };
    check_pocket_id(id).map_err(|_| "no such pocket".to_string())?;
    if sw.pockets_off_reason().is_some() || sw.pocket_off_reason(id).is_some() {
        return Err("that pocket is switched off by the owner".into());
    }
    let (opened, meta) =
        Store::open_pocket(store.root(), id).map_err(|_| "no such pocket".to_string())?;
    if !meta.enabled {
        return Err("that pocket is switched off by the owner".into());
    }
    Ok(Some(opened))
}

/// `memb search` for the page: the grouped reply of `memb search --json` (hits with how they
/// matched and their score, related nodes with the edge that led to them, and the notice when the
/// answer is partial), for the Memory Pocket or one pocket.
pub fn search(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "query" | "pocket" | "form" | "where"))
    {
        return Err("unexpected argument".into());
    }
    if sw.is_all_off() {
        return Err(crate::switches::ALL_OFF.into());
    }
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty() && q.len() <= 512)
        .ok_or("query is 1 to 512 bytes")?;
    let pocket = args
        .get("pocket")
        .map(|v| v.as_str().ok_or("invalid pocket"))
        .transpose()?;
    // The filters are the ones `search` takes: `form` is a name, `where` is a JSON object text.
    let mut filter_args = serde_json::Map::new();
    if let Some(form) = args.get("form") {
        filter_args.insert("form".into(), form.clone());
    }
    if let Some(text) = args.get("where") {
        let text = text.as_str().ok_or("where must be properties")?;
        let parsed: Value = serde_json::from_str(text).map_err(|_| "where must be properties")?;
        filter_args.insert("where".into(), parsed);
    }
    let filter = crate::search_filter(&mut filter_args).map_err(String::from)?;
    if pocket == Some(handbook::POCKET) {
        let view = crate::handbook::search(query, &filter, sw.long_chat());
        return serde_json::from_str(&view.json()).map_err(|_| "search failed".to_string());
    }
    let opened = open_pocket_of(store, sw, pocket)?;
    let target = opened.as_ref().unwrap_or(store);
    let view = crate::run_search_filtered(target, query, &filter)
        .map_err(|_| "search failed".to_string())?;
    serde_json::from_str(&view.json()).map_err(|_| "search failed".to_string())
}

fn id_arg(args: &serde_json::Map<String, Value>) -> Result<u64, String> {
    args.get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "id is a number".to_string())
}

/// The proposals of the curator, newest first, optionally of one status.
pub fn proposals(store: &Store, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "status") {
        return Err("unexpected argument".into());
    }
    let status = match args.get("status").and_then(Value::as_str) {
        None => None,
        Some(s) => Some(
            serde_json::from_value::<memb_curator::ledger::Status>(Value::String(s.to_string()))
                .map_err(|_| {
                    "status is pending, applying, applied, rejected, expired or rolledback"
                        .to_string()
                })?,
        ),
    };
    let rows = crate::curate::list(store, status, 200)
        .map_err(|_| "Cannot read the local store.".to_string())?;
    Ok(serde_json::json!({"proposals": rows}))
}

/// A node as a before or after image: its own fields only.
fn node_image(node: &memb_core::Node) -> Value {
    let mut v = serde_json::to_value(node).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.retain(|k, _| {
            matches!(
                k.as_str(),
                "title" | "desc" | "form" | "status" | "edges" | "properties"
            )
        });
    }
    v
}

/// One proposal in full: the exact action, its sources (ids only), the current node it touches and,
/// once applied, the before and after of every node edit it made.
pub fn proposal(store: &Store, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "id") {
        return Err("unexpected argument".into());
    }
    let id = id_arg(args)?;
    let mut shown = crate::curate::show(store, id).map_err(|e| {
        if e == "proposal not found" {
            e
        } else {
            "Cannot read the local store.".to_string()
        }
    })?;
    let stored = store
        .with_db(|db| memb_curator::ledger::get(db, id))
        .ok()
        .flatten();
    let mut edits = Vec::new();
    if let Some(p) = stored {
        for rev in p.revisions.iter().take(20) {
            if let Ok(Some(r)) = store.revision(*rev) {
                edits.push(serde_json::json!({
                    "revision": r.rev_id, "op": r.op, "node": r.node_id, "ts_ms": r.ts_ms,
                    "before": r.before.as_ref().map(node_image),
                    "after": r.after.as_ref().map(node_image),
                }));
            }
        }
    }
    shown["edits"] = Value::Array(edits);
    Ok(shown)
}

/// One curator run, read from its event log: what the agent called, what was refused, which
/// proposals it queued and which chunks it set aside. The log holds tool names, ids and fixed
/// sentences, never chunk text.
pub fn run(store: &Store, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "id") {
        return Err("unexpected argument".into());
    }
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| {
            s.len() <= 64
                && s.starts_with('r')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or("invalid run id")?;
    let path = store
        .root()
        .join("logs")
        .join("curator-runs")
        .join(format!("{id}.jsonl"));
    match std::fs::metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= 2 * 1024 * 1024 => {}
        _ => return Err("no log of that run".into()),
    }
    let text = std::fs::read_to_string(&path).map_err(|_| "no log of that run".to_string())?;
    let outcome = memb_curator::agentic::Outcome::read(&text);
    let keep = [
        "ts_ms",
        "tool",
        "ok",
        "error",
        "proposal",
        "kind",
        "chunks",
        "after",
        "withdrawn",
        "reason",
        "remark",
    ];
    let events: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .take(400)
        .map(|v| {
            let mut o = serde_json::Map::new();
            for k in keep {
                if let Some(x) = v.get(k) {
                    o.insert(k.to_string(), x.clone());
                }
            }
            Value::Object(o)
        })
        .collect();
    Ok(serde_json::json!({
        "run": id,
        "events": events,
        "summary": {
            "tool_calls": outcome.tool_calls, "tools": outcome.tools, "tool_errors": outcome.tool_errors,
            "first_errors": outcome.first_errors, "proposals": outcome.proposals, "withdrawn": outcome.withdrawn,
            "deferred": outcome.deferred, "cited_chunks": outcome.cited.len(), "finished": outcome.finished,
        },
    }))
}

/// Every kept version of one node, oldest first, each as the node's fields after that change (the
/// first one, a creation, is its first state), so the page can compare any two. `pocket=<id>`
/// reads a custom pocket. A retracted or superseded node keeps its versions.
pub fn versions(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| !matches!(k.as_str(), "id" | "pocket")) {
        return Err("unexpected argument".into());
    }
    let id = id_arg(args)?;
    let pocket = args.get("pocket").and_then(Value::as_str);
    if pocket == Some(handbook::POCKET) {
        // It changes with memb itself, so there is nothing to compare.
        return Ok(serde_json::json!({"node": id, "kept": 0, "versions": []}));
    }
    let opened = open_pocket_of(store, sw, pocket)?;
    let target = opened.as_ref().unwrap_or(store);
    let mut revs = target
        .list_revisions(Some(id), 200)
        .map_err(|_| "Cannot read the local store.".to_string())?;
    revs.sort_by_key(|r| r.rev_id);
    let rows: Vec<Value> = revs
        .iter()
        .map(|r| {
            serde_json::json!({
                "revision": r.rev_id, "op": r.op, "ts_ms": r.ts_ms,
                "node": r.after.as_ref().or(r.before.as_ref()).map(node_image),
                "deleted": r.after.is_none(),
            })
        })
        .collect();
    Ok(serde_json::json!({"node": id, "kept": memb_store::MAX_NODE_VERSIONS, "versions": rows}))
}

/// The words of one captured chunk, for the owner's own viewer: the same read as `memb chunk read`
/// and behind the same gate (capture on, memory not switched off), with the same refusal when a
/// credential-looking string is in the part asked for. `offset` and `limit` (1 to 50) page through
/// its messages.
pub fn chunk(store: &Store, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "id" | "offset" | "limit"))
    {
        return Err("unexpected argument".into());
    }
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 160
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        .ok_or("invalid chunk id")?;
    let number = |name: &str, default: usize, lo: usize, hi: usize| -> Result<usize, String> {
        match args.get(name).and_then(Value::as_str) {
            None => Ok(default),
            Some(s) if !s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()) => s
                .parse::<usize>()
                .ok()
                .filter(|n| (lo..=hi).contains(n))
                .ok_or_else(|| format!("{name} is a number from {lo} to {hi}")),
            Some(_) => Err(format!("{name} is a number from {lo} to {hi}")),
        }
    };
    let offset = number("offset", 0, 0, 1_000_000)?;
    let limit = number("limit", 10, 1, 50)?;
    scroll_gate(
        crate::capture_enabled(),
        memb_scroll::is_memory_disabled(None, &[]),
    )?;
    let chunk = store
        .with_db(|db| memb_scroll::read_chunk(db, id, offset, limit))
        .map_err(|_| "Cannot read the local store.".to_string())?
        .ok_or("no such chunk")?;
    Ok(chunk)
}

/// Chunk words are shown only while capture is on and memory is not switched off.
fn scroll_gate(capture_on: bool, memory_off: bool) -> Result<(), String> {
    if !capture_on || memory_off {
        return Err("scroll access is disabled (capture is off or memory is switched off)".into());
    }
    Ok(())
}

/// What the captured sessions hold (`memb_scroll::evidence_overview`): counts, times and states,
/// never any conversation text. Reading a chunk is `/api/chunk`.
pub fn evidence(store: &Store, args: &Value) -> Result<Value, String> {
    if !args.as_object().ok_or("invalid arguments")?.is_empty() {
        return Err("unexpected argument".into());
    }
    store
        .with_db(|db| memb_scroll::evidence_overview(db, 100, 300))
        .map_err(|_| "Cannot read the local store.".to_string())
}

/// What names each captured session in the list (0.52.4): the opening of its first summary or of
/// its live scroll, one line each. This is conversation text, so it is behind the same gate as
/// reading a scroll.
pub fn scroll_titles(store: &Store, args: &Value) -> Result<Value, String> {
    if !args.as_object().ok_or("invalid arguments")?.is_empty() {
        return Err("unexpected argument".into());
    }
    scroll_gate(
        crate::capture_enabled(),
        memb_scroll::is_memory_disabled(None, &[]),
    )?;
    store
        .with_db(|db| memb_scroll::session_openers(db, 100))
        .map_err(|_| "Cannot read the local store.".to_string())
}

/// The owner's name for a session, checked and, with `apply`, stored: the name it has now and the
/// one it gets, both empty when it goes by its own words. Behind the same gate as the titles.
pub fn name_scroll(
    store: &Store,
    session: &str,
    title: &str,
    apply: bool,
) -> Result<(String, String), String> {
    scroll_gate(
        crate::capture_enabled(),
        memb_scroll::is_memory_disabled(None, &[]),
    )?;
    let to = memb_scroll::session_title(title)?;
    if !store.with_db(|db| memb_scroll::session_exists(db, session))? {
        return Err("no such session".into());
    }
    let titles = scroll_titles(store, &serde_json::json!({}))?;
    let from = titles["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["session"] == session)
        .and_then(|t| t["name"].as_str())
        .unwrap_or("")
        .to_string();
    if apply {
        store.with_db(|db| memb_scroll::set_session_title(db, session, &to))?;
    }
    Ok((from, to))
}

/// One session's live scroll (0.51.0): its client, state and the messages still open, a page at a
/// time. This is conversation text, so it is behind the same gate as a chunk.
pub fn scroll(store: &Store, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "id" | "offset" | "limit"))
    {
        return Err("unexpected argument".into());
    }
    let id = args
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 160
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        .ok_or("invalid session id")?;
    let number = |name: &str, default: usize, lo: usize, hi: usize| -> Result<usize, String> {
        match args.get(name).and_then(Value::as_str) {
            None => Ok(default),
            Some(s) if !s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()) => s
                .parse::<usize>()
                .ok()
                .filter(|n| (lo..=hi).contains(n))
                .ok_or_else(|| format!("{name} is a number from {lo} to {hi}")),
            Some(_) => Err(format!("{name} is a number from {lo} to {hi}")),
        }
    };
    let offset = number("offset", 0, 0, 1_000_000)?;
    let limit = number("limit", 10, 1, 50)?;
    scroll_gate(
        crate::capture_enabled(),
        memb_scroll::is_memory_disabled(None, &[]),
    )?;
    let reset = crate::config::Config::load(store.root())
        .map(|c| c.scroll.dedup_reset_every_n_chunks)
        .unwrap_or(7);
    let (scroll, state) = store
        .with_db(|db| {
            Ok((
                memb_scroll::read_scroll(db, id)?,
                memb_scroll::session_state(db, id, reset)?,
            ))
        })
        .map_err(|_| "Cannot read the local store.".to_string())?;
    let (scroll, state) = scroll.zip(state).ok_or("no such session")?;
    let total = scroll.messages.len();
    let shown: Vec<&memb_scroll::ScrollMessage> =
        scroll.messages.iter().skip(offset).take(limit).collect();
    Ok(serde_json::json!({
        "session": id,
        "cli": scroll.cli,
        "updated_at_ms": scroll.updated_at_ms,
        "total_messages": total,
        "offset": offset,
        "messages": shown,
        "state": {
            "total_chunks": state.total_chunks,
            "last_active_ms": state.last_active_ms,
            "dedup_epoch": state.dedup_epoch,
            "injected_node_ids": state.injected_node_ids,
        },
    }))
}

/// The revision history, newest first (`memb history`): operation, node and the title before and
/// after. No node text beyond the titles.
pub fn history(store: &Store, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| !matches!(k.as_str(), "node" | "limit")) {
        return Err("unexpected argument".into());
    }
    let number = |name: &str, lo: usize, hi: usize| -> Result<Option<usize>, String> {
        match args.get(name).and_then(Value::as_str) {
            None => Ok(None),
            Some(s) if !s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()) => s
                .parse::<usize>()
                .ok()
                .filter(|n| (lo..=hi).contains(n))
                .map(Some)
                .ok_or_else(|| format!("{name} is a number from {lo} to {hi}")),
            Some(_) => Err(format!("{name} is a number from {lo} to {hi}")),
        }
    };
    let node = number("node", 1, 999_999_999)?.map(|n| n as u64);
    let limit = number("limit", 1, 200)?.unwrap_or(20);
    let revisions = store
        .list_revisions(node, limit)
        .map_err(|_| "Cannot read the local store.".to_string())?;
    let rows: Vec<Value> = revisions
        .iter()
        .map(|r| {
            let title = |n: &Option<memb_core::Node>| n.as_ref().map(|n| n.title.clone());
            serde_json::json!({
                "rev_id": r.rev_id,
                "ts_ms": r.ts_ms,
                "op": r.op,
                "node_id": r.node_id,
                "before": title(&r.before),
                "after": title(&r.after),
            })
        })
        .collect();
    Ok(serde_json::json!({ "revisions": rows }))
}

/// `memb graph check` as data: the active nodes that break the built-in edge rules.
pub fn graph_check(store: &Store, args: &Value) -> Result<Value, String> {
    if !args.as_object().ok_or("invalid arguments")?.is_empty() {
        return Err("unexpected argument".into());
    }
    let (checked, issues) = store
        .graph_check()
        .map_err(|_| "Cannot read the local store.".to_string())?;
    let rows: Vec<Value> = issues
        .iter()
        .map(|i| serde_json::json!({"id": i.id, "form": format!("{:?}", i.form).to_lowercase(), "rule": i.rule}))
        .collect();
    Ok(serde_json::json!({"checked": checked, "issues": rows}))
}

/// `memb curate report` as text (the same sentences), with every path taken out.
pub fn report(store: &Store, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "since") {
        return Err("unexpected argument".into());
    }
    let span = crate::curator_report::parse_since(args.get("since").and_then(Value::as_str))
        .ok_or("since is a number of days or hours: 7d or 24h")?;
    let now = crate::now_ms().map_err(|_| "clock unavailable".to_string())?;
    let since = now.saturating_sub(span);
    let records = crate::curator_report::read_records(&store.root().join("logs"), since);
    let proposals = store
        .with_db(|db| memb_curator::ledger::list(db, None, 200))
        .map_err(|_| "Cannot read the local store.".to_string())?;
    let text = crate::curator_report::render(&records, &proposals, since, now);
    Ok(serde_json::json!({"text": scrub_paths(&text, store.root())}))
}

/// `memb models status` as lines (no hashing), with every path taken out.
pub fn models(store: &Store, args: &Value) -> Result<Value, String> {
    if !args.as_object().ok_or("invalid arguments")?.is_empty() {
        return Err("unexpected argument".into());
    }
    let hw = memb_win::probe_hardware();
    let (lines, ready) = crate::models::status_lines(store.root(), &hw, false);
    let lines: Vec<String> = lines.iter().map(|l| scrub_paths(l, store.root())).collect();
    Ok(serde_json::json!({"lines": lines, "ready": ready == 0}))
}

/// Every setting of `memb config list` with its effective value, and the state of the switches.
pub fn config(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    if !args.as_object().ok_or("invalid arguments")?.is_empty() {
        return Err("unexpected argument".into());
    }
    let entries = crate::setup::config_entries(store.root())
        .map_err(|_| "config.toml cannot be read".to_string())?;
    let rows: Vec<Value> = entries
        .iter()
        .map(|(k, v)| serde_json::json!({"key": k, "value": scrub_paths(v, store.root())}))
        .collect();
    Ok(serde_json::json!({"entries": rows, "switches": sw.lines()}))
}

/// The checks of `memb doctor` as data, with every folder and file path taken out of the text.
pub fn health(store: &Store, args: &Value) -> Result<Value, String> {
    if !args.as_object().ok_or("invalid arguments")?.is_empty() {
        return Err("unexpected argument".into());
    }
    let root = store.root();
    let config = crate::config::Config::load(root);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let checks = crate::diag::doctor(root, &config, Some(store), now);
    let rows: Vec<Value> = checks
        .iter()
        .map(|c| {
            let status = match c.status {
                crate::diag::Status::Ok => "ok",
                crate::diag::Status::Info => "info",
                crate::diag::Status::Warn => "warn",
                crate::diag::Status::Fail => "fail",
            };
            serde_json::json!({"name": c.name.as_ref(), "status": status, "detail": scrub_paths(&c.detail, root)})
        })
        .collect();
    Ok(serde_json::json!({"checks": rows, "version": env!("CARGO_PKG_VERSION")}))
}

/// Where a path inside a sentence ends: at a `;`, a line end, or the quote the path was
/// opened with. Nothing else ends it, not a space, a comma or a bracket inside a folder name
/// (`Program Files (x86)`, `Gemma Model (Quantized Build)`), so no part of a path is left behind;
/// the words after a path in the same clause go with it, which is the price of that guarantee.
fn path_ends_at(chars: &[char], i: usize, closer: Option<char>) -> bool {
    matches!(chars[i], ';' | '\n' | '\t') || closer == Some(chars[i])
}

/// The quote that closes what opened right before a path, if one did. A bracket is not used: a
/// folder name can hold brackets, so a path that follows one runs to the end of its clause.
fn closer_for(chars: &[char], start: usize) -> Option<char> {
    match start.checked_sub(1).map(|k| chars[k]) {
        Some('`') => Some('`'),
        Some('"') => Some('"'),
        Some('\'') => Some('\''),
        _ => None,
    }
}

/// Replaces the data folder, the user's folders and any other path (`X:\...`, `X:/...` or
/// `\\server\share`, and off Windows `/...`) with a marker, so a health line never says where anything lives.
pub(crate) fn scrub_paths(text: &str, root: &std::path::Path) -> String {
    const MARKERS: [&str; 2] = ["<data folder>", "<home>"];
    let mut s = text.to_string();
    let mut known = vec![(root.display().to_string(), MARKERS[0])];
    for var in ["LOCALAPPDATA", "APPDATA", "USERPROFILE", "HOME"] {
        if let Ok(v) = std::env::var(var) {
            if v.len() > 3 {
                known.push((v, MARKERS[1]));
            }
        }
    }
    known.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
    for (path, marker) in known {
        s = s.replace(&path, marker);
        s = s.replace(&path.replace('\\', "/"), marker);
    }
    let chars: Vec<char> = s.chars().collect();
    let starts = |i: usize, pat: &str| {
        pat.chars()
            .enumerate()
            .all(|(k, c)| chars.get(i + k) == Some(&c))
    };
    let (mut out, mut i) = (String::new(), 0);
    'outer: while i < chars.len() {
        // A marker keeps its own text but takes whatever path continues after it.
        for marker in MARKERS {
            if starts(i, marker) {
                let closer = closer_for(&chars, i);
                out.push_str(marker);
                i += marker.chars().count();
                if matches!(chars.get(i), Some('\\') | Some('/')) {
                    while i < chars.len() && !path_ends_at(&chars, i, closer) {
                        i += 1;
                    }
                }
                continue 'outer;
            }
        }
        let lone = i == 0 || !chars[i - 1].is_ascii_alphanumeric();
        let drive = lone
            && i + 2 < chars.len()
            && chars[i].is_ascii_alphabetic()
            && chars[i + 1] == ':'
            && (chars[i + 2] == '\\' || chars[i + 2] == '/');
        let unc = lone
            && chars[i] == '\\'
            && chars.get(i + 1) == Some(&'\\')
            && chars.get(i + 2).is_some_and(|c| c.is_ascii_alphanumeric());
        // A lone `/` between words, a web address and `and/or` are no paths.
        let unix = !cfg!(windows)
            && lone
            && chars[i] == '/'
            && chars
                .get(i + 1)
                .is_some_and(|c| !c.is_whitespace() && *c != '/')
            && !(i > 0 && chars[i - 1] == '<')
            && !(i > 1 && chars[i - 1] == '/' && chars[i - 2] != '/');
        if drive || unc || unix {
            let closer = closer_for(&chars, i);
            out.push_str("<path>");
            i += if drive { 3 } else { 1 };
            while i < chars.len() && !path_ends_at(&chars, i, closer) {
                i += 1;
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

pub fn snapshot(store: &Store, args: &Value) -> Result<Value, &'static str> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "query" | "after"))
    {
        return Err("unexpected argument");
    }
    let query = args
        .get("query")
        .map(|v| v.as_str().ok_or("invalid query"))
        .transpose()?;
    if query.is_some_and(|q| q.len() > 512) {
        return Err("query exceeds 512 bytes");
    }
    let after = args
        .get("after")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or("invalid page cursor")
        })
        .transpose()?;
    let mut page = store
        .snapshot(query, after)
        .map_err(|_| "Cannot read the local store.")?;
    if let Some(nodes) = page.get_mut("nodes").and_then(Value::as_array_mut) {
        for node in nodes {
            if let Some(id) = node.get("id").and_then(Value::as_u64) {
                node["id"] = Value::String(id.to_string());
            }
            // The page draws one line per out-edge; it reads them as `parents` (string ids).
            let parents: Vec<Value> = node
                .get("edges")
                .and_then(Value::as_array)
                .map(|edges| {
                    edges
                        .iter()
                        .filter(|e| e.get("dir").is_none_or(|d| d == "out"))
                        .filter_map(|e| e.get("to").and_then(Value::as_u64))
                        .map(|id| Value::String(id.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            node["parents"] = Value::Array(parents);
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snapshots_allow_bounded_navigation_and_search() {
        let root = std::env::temp_dir().join(format!(
            "memb-viewer-page-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        for i in 0..13 {
            let draft = serde_json::from_value(
                json!({"title":format!("Node {i}"),"desc":"Synthetic", "form":"topic"}),
            )
            .unwrap();
            store.remember(draft).unwrap();
        }
        let first = snapshot(&store, &json!({})).unwrap();
        assert_eq!(first["nodes"].as_array().unwrap().len(), 12);
        assert_eq!(first["nodes"][0]["id"], "1");
        let second = snapshot(&store, &json!({"after":first["next"]})).unwrap();
        assert_eq!(second["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(second["nodes"][0]["id"], "13");
        assert!(second["next"].is_null());
        let search = snapshot(&store, &json!({"query":"Node 12"})).unwrap();
        assert_eq!(search["nodes"][0]["id"], "13");
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chunk_words_are_gated() {
        assert!(scroll_gate(true, false).is_ok());
        assert!(scroll_gate(false, false).is_err());
        assert!(scroll_gate(true, true).is_err());
    }

    #[test]
    fn graph_counts_cover_live_nodes_and_retired_ones_are_listed_apart() {
        let root = std::env::temp_dir().join(format!(
            "memb-viewer-graph-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        let sw = Switches::from_config(&crate::config::Config::default());
        let mut ids = vec![];
        for t in ["Plum", "Pear"] {
            let draft =
                serde_json::from_value(json!({"title":t,"desc":"d","form":"topic"})).unwrap();
            ids.push(store.remember(draft).unwrap().id);
        }
        store.retract(ids[1], None, false).unwrap();
        let live = graph(&store, &sw, &json!({})).unwrap();
        assert_eq!(live["counts"]["total"], 1);
        assert_eq!(live["retired"], 0);
        let all = graph(&store, &sw, &json!({"retired":"1"})).unwrap();
        assert_eq!(all["nodes"].as_array().unwrap().len(), 2);
        assert_eq!(all["counts"]["total"], 1);
        assert_eq!(all["counts"]["topics"], 1);
        assert_eq!(all["retired"], 1);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn versions_list_every_kept_state_and_a_chunk_is_read_by_its_id_only() {
        let root = std::env::temp_dir().join(format!(
            "memb-viewer-versions-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        let sw = Switches::from_config(&crate::config::Config::default());
        let draft =
            serde_json::from_value(json!({"title":"Plum","desc":"first words","form":"topic"}))
                .unwrap();
        let node = store.remember(draft).unwrap();
        let patch = serde_json::from_value(json!({"desc":"second words"})).unwrap();
        store.update(node.id, patch).unwrap();
        let got = versions(&store, &sw, &json!({"id": node.id.to_string()})).unwrap();
        let rows = got["versions"].as_array().unwrap();
        assert!(rows.len() >= 2, "{got}");
        assert!(rows[0]["revision"].as_u64() < rows[1]["revision"].as_u64());
        assert_eq!(rows[0]["node"]["desc"], "first words");
        assert_eq!(rows[rows.len() - 1]["node"]["desc"], "second words");
        assert!(versions(&store, &sw, &json!({"id":"abc"})).is_err());
        assert!(versions(&store, &sw, &json!({"id":"1","x":"1"})).is_err());
        assert!(versions(&store, &sw, &json!({"id":"1","pocket":"nope"})).is_err());
        let none = versions(&store, &sw, &json!({"id":"999"})).unwrap();
        assert!(none["versions"].as_array().unwrap().is_empty());

        let limits = memb_scroll::ScrollLimits {
            max_messages: 4,
            retain_tail: 1,
            ..memb_scroll::ScrollLimits::default()
        };
        store
            .with_db(|db| {
                for i in 0..9 {
                    memb_scroll::append_message_with(
                        db,
                        "cc_v",
                        "cc",
                        memb_scroll::Role::User,
                        format!("viewer words {i}"),
                        true,
                        &limits,
                    )?;
                }
                Ok(())
            })
            .expect("scroll setup");
        let read = chunk(&store, &json!({"id":"chk_cc_v_0000","limit":"2"})).unwrap();
        assert_eq!(read["messages"].as_array().unwrap().len(), 2, "{read}");
        assert!(read.to_string().contains("viewer words 0"));
        let later = chunk(
            &store,
            &json!({"id":"chk_cc_v_0000","offset":"2","limit":"2"}),
        )
        .unwrap();
        assert_eq!(later["offset"], 2);
        assert_eq!(
            chunk(&store, &json!({"id":"chk_nope_0000"})).unwrap_err(),
            "no such chunk"
        );
        for bad in [
            json!({}),
            json!({"id":"../x"}),
            json!({"id":"chk_cc_v_0000","limit":"0"}),
            json!({"id":"chk_cc_v_0000","limit":"51"}),
            json!({"id":"chk_cc_v_0000","offset":"-1"}),
            json!({"id":"chk_cc_v_0000","extra":"1"}),
        ] {
            assert!(chunk(&store, &bad).is_err(), "{bad}");
        }
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_run_log_is_read_whole_and_only_by_a_plain_run_id() {
        let root = std::env::temp_dir().join(format!(
            "memb-viewer-run-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        let dir = root.join("logs").join("curator-runs");
        std::fs::create_dir_all(&dir).unwrap();
        let log = [
            r#"{"ts_ms":1,"tool":"curator_packets","ok":true}"#,
            r#"{"ts_ms":2,"tool":"propose","ok":true,"proposal":7,"kind":"KNOWLEDGE_UPSERT","chunks":["chk_a_0000"],"secret_field":"left out"}"#,
            r#"{"ts_ms":3,"tool":"scroll_chunk_read","ok":false,"error":"the chunk holds something that looks like a credential; it is not shown"}"#,
            r#"{"ts_ms":4,"tool":"finish","ok":true}"#,
        ]
        .join("\n");
        std::fs::write(dir.join("r1-0-abcd1234.jsonl"), log).unwrap();
        let got = run(&store, &json!({"id":"r1-0-abcd1234"})).unwrap();
        assert_eq!(got["events"].as_array().unwrap().len(), 4);
        assert!(
            got["events"][1].get("secret_field").is_none(),
            "only known fields are passed on"
        );
        assert_eq!(got["summary"]["tool_calls"], 4);
        assert_eq!(got["summary"]["tool_errors"], 1);
        assert_eq!(got["summary"]["proposals"], json!([7]));
        assert_eq!(got["summary"]["finished"], true);
        for bad in ["../x", "r1/..", "x1", "r1-0-missing0", ""] {
            assert!(run(&store, &json!({"id":bad})).is_err(), "{bad}");
        }
        assert!(
            run(&store, &json!({})).is_err() && run(&store, &json!({"id":"r1","x":"y"})).is_err()
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn health_text_never_names_a_path() {
        let root = std::path::Path::new(r"C:\Users\someone\.memberBerries\data");
        let text = r"memory.redb opens in C:\Users\someone\.memberBerries\data; found at D:\tools\bin\agy.exe, runs E:/x/memb.exe (ok) and C:\Users\someone\.memberBerries\data\memb.log";
        let clean = scrub_paths(text, root);
        for leak in [
            "someone", "tools", "agy.exe", "memb.exe", "memb.log", "C:\\", "D:\\", "E:/",
        ] {
            assert!(!clean.contains(leak), "{leak} in {clean}");
        }
        assert!(
            clean.contains("<data folder>") && clean.contains("<path>"),
            "{clean}"
        );
        assert_eq!(
            scrub_paths("version memb 0.39.0, 3 of 19 nodes", root),
            "version memb 0.39.0, 3 of 19 nodes"
        );
        // A folder name with a space, a bracket, or a network path goes whole; a `;` ends the clause.
        let spaced = r"found at C:\Program Files\nodejs\npx.cmd, then \\server\share\tools\x.exe and D:\My Tools\bin\a.exe; done";
        let clean = scrub_paths(spaced, root);
        for leak in [
            "Program", "nodejs", "npx", "server", "share", "tools", "My Tools", "a.exe", "x.exe",
        ] {
            assert!(!clean.contains(leak), "{leak} in {clean}");
        }
        assert!(clean.ends_with("; done"), "{clean}");
        for (input, leaks) in [
            (
                r"shim for C:\Program Files (x86)\nodejs\npx.cmd (ok); done",
                vec!["x86", "nodejs", "npx"],
            ),
            (
                r"model files present in D:\models\Gemma Model (Quantized Build 2026)",
                vec!["Gemma", "Quantized", "2026", "models"],
            ),
            (
                r"MEMB_GEMMA_MODEL_DIR=D:\models\Gemma Model (Quantized Build 2026) lacks tokenizer.json, next; done",
                vec!["Gemma", "Quantized", "models"],
            ),
            (r"at C:\Program Files (x86)", vec!["x86", "Program"]),
            (
                r"found `C:\Tools (old)\a.exe` on PATH",
                vec!["Tools", "old", "a.exe"],
            ),
            (r"(see D:\a b (c)\d.exe) then", vec!["a b", "d.exe"]),
        ] {
            let got = scrub_paths(input, root);
            for leak in leaks {
                assert!(!got.contains(leak), "{leak} in {got} (from {input})");
            }
        }
        assert!(scrub_paths(r"found `C:\x\y.exe` on PATH", root).ends_with("` on PATH"));
    }

    #[cfg(not(windows))]
    #[test]
    fn health_text_never_names_a_unix_path_and_leaves_other_slashes_alone() {
        let root = std::path::Path::new("/home/someone/.memberBerries/data");
        let clean = scrub_paths(
            "opens in /home/someone/.memberBerries/data/x.log; found at /opt/My Tools (old)/agy; `/usr/bin/codex` runs; DIR=/srv/m",
            root,
        );
        assert_eq!(
            clean,
            "opens in <data folder>; found at <path>; `<path>` runs; DIR=<path>"
        );
        assert_eq!(
            scrub_paths("at file:///srv/x; ok", root),
            "at file://<path>; ok"
        );
        for kept in ["3/4 of a / b and/or c", "see https://cli.github.com/x now"] {
            assert_eq!(scrub_paths(kept, root), kept);
        }
    }

    #[test]
    fn the_page_gets_one_parents_entry_per_out_edge_as_string_ids() {
        let root = std::env::temp_dir().join(format!(
            "memb-viewer-edges-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        let topic = store
            .remember(
                serde_json::from_value(json!({"title":"Topic","desc":"Synthetic","form":"topic"}))
                    .unwrap(),
            )
            .unwrap();
        store
            .remember(
                serde_json::from_value(
                    json!({"title":"Fact","desc":"Synthetic","form":"fact","edges":[{"to":topic.id,"label":"inside"}]}),
                )
                .unwrap(),
            )
            .unwrap();
        let page = snapshot(&store, &json!({})).unwrap();
        let nodes = page["nodes"].as_array().unwrap();
        assert_eq!(nodes[0]["parents"], json!([]), "a topic points at nothing");
        assert_eq!(nodes[1]["parents"], json!([topic.id.to_string()]));
        assert_eq!(
            nodes[1]["edges"][0]["label"], "inside",
            "the page data keeps the label"
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
