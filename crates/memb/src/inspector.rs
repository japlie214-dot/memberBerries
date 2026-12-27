//! The Inspector's pages, rendered with Laravel views. `web.rs` still owns the listener, the access
//! rules and the store; this module turns the read-only data of `viewer.rs` into HTML. Each screen is
//! a fragment the page swaps in, so the page itself holds little more than the graph and a router.
//! Every value is escaped by the view engine; nothing captured is ever marked safe.
use crate::{errlog, monitor, switches::Switches, viewer};
use laravel::{config::Env, Application};
use memb_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use tokio::runtime::Runtime;

static RENDERER: OnceLock<Result<(Runtime, Application), &'static str>> = OnceLock::new();

const CSS: &str = include_str!("inspector_views/app.css");
const JS: &str = include_str!("inspector_views/app.js");
/// Messages on one page of the reader.
const PAGE: u64 = 20;
const DAY_MS: i64 = 86_400_000;

/// The screens the page may ask for as `/ui/<name>`, with the arguments each one takes.
const SCREENS: [(&str, &[&str]); 19] = [
    ("logs", &["source", "problems", "offset"]),
    ("status", &[]),
    ("pockets", &[]),
    ("pocket", &["id"]),
    ("search", &["query", "pocket", "form", "where"]),
    ("forms", &[]),
    ("form", &["form"]),
    ("pulse", &["tz"]),
    ("activity", &[]),
    ("curator", &["status"]),
    ("proposal", &["id"]),
    ("run", &["id"]),
    ("scrolls", &[]),
    ("reader", &["session", "chunk", "offset"]),
    ("history", &["node"]),
    ("versions", &["id", "pocket", "from", "to"]),
    ("checks", &["since"]),
    ("settings", &[]),
    ("health", &[]),
];

/// The screen a path names, if it is one.
pub fn screen_of(path: &str) -> Option<&'static str> {
    let name = path.strip_prefix("/ui/")?;
    SCREENS.iter().find(|s| s.0 == name).map(|s| s.0)
}

fn start() -> Result<(Runtime, Application), &'static str> {
    let unavailable = "Cannot start the Inspector renderer.";
    // A file cannot contain resource directories. This prevents the launch directory from
    // supplying overrides for views that must be embedded in the executable.
    let base = std::env::current_exe().map_err(|_| unavailable)?;
    let app = Application::configure()
        .replace_env(Env::default())
        .with_config(move |config, _| config.app.base_path = base)
        .with_views(|views, _| {
            views.namespace("memb", laravel::embed!("src/inspector_views"));
        })
        .try_create()
        .map_err(|_| unavailable)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|_| unavailable)?;
    runtime.block_on(app.boot()).map_err(|_| unavailable)?;
    Ok((runtime, app))
}

fn render(name: &str, data: Value) -> Result<String, String> {
    let (runtime, app) = RENDERER.get_or_init(start).as_ref().map_err(|e| *e)?;
    let view = format!("memb::{name}");
    runtime.block_on(app.scope(async move || {
        laravel::view(view, data)
            .render()
            .map(|html| html.into_string())
            .map_err(|e| {
                if cfg!(debug_assertions) {
                    eprintln!("memb: inspector view: {e:?}");
                }
                "Cannot render this screen.".to_string()
            })
    }))
}

/// The page: the shell, its style and its script, tagged with this answer's nonce.
pub fn page(nonce: &str) -> Result<String, String> {
    render(
        "layout",
        json!({"nonce": nonce, "css": CSS, "js": JS, "version": env!("CARGO_PKG_VERSION")}),
    )
}

/// One screen as an HTML fragment. `args` are the query parameters, all text.
pub fn screen(store: &Store, sw: &Switches, name: &str, args: &Value) -> Result<String, String> {
    let allowed = SCREENS
        .iter()
        .find(|s| s.0 == name)
        .ok_or("no such screen")?
        .1;
    let given = args.as_object().ok_or("invalid arguments")?;
    if given.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("unexpected argument".into());
    }
    let arg = |k: &str| given.get(k).and_then(Value::as_str).unwrap_or("");
    let none = json!({});
    let data = match name {
        "status" => monitor::snapshot(store)?,
        "pockets" => viewer::pockets(store, sw, &none)?,
        "pocket" => viewer::pockets(store, sw, args)?,
        "search" => {
            let mut d = viewer::search(store, sw, args)?;
            d["pocket"] = json!(if arg("pocket").is_empty() {
                "memory"
            } else {
                arg("pocket")
            });
            d
        }
        "forms" => forms(store, sw)?,
        "form" => form(store, sw, args, arg("form"))?,
        "pulse" => pulse(store, sw, arg("tz").parse().unwrap_or(0))?,
        "activity" => activity(store)?,
        "curator" => curator(store, arg("status"))?,
        "proposal" => proposal(store, args)?,
        "run" => viewer::run(store, args)?,
        "scrolls" => scrolls(store)?,
        "reader" => reader(store, arg("session"), arg("chunk"), arg("offset"))?,
        "history" => {
            let query = if arg("node").is_empty() {
                json!({"limit": "60"})
            } else {
                json!({"limit": "60", "node": arg("node")})
            };
            let mut d = viewer::history(store, &query)?;
            d["node"] = json!(arg("node"));
            d
        }
        "versions" => versions(store, sw, given)?,
        "checks" => {
            let since = if arg("since").is_empty() {
                "7d"
            } else {
                arg("since")
            };
            json!({
                "graph": viewer::graph_check(store, &none)?,
                "report": viewer::report(store, &json!({"since": since}))?["text"],
                "models": viewer::models(store, &none)?,
                "since": since,
            })
        }
        "logs" => logs(
            store.root(),
            arg("source"),
            arg("problems") == "1",
            arg("offset").parse().unwrap_or(0),
        )?,
        "settings" => settings(store, sw)?,
        _ => health(store)?,
    };
    render(name, data)
}

/// Every form definition, from the registry alone: asking the viewer form by form would open
/// every pocket again for each one.
fn definitions(store: &Store) -> Result<Vec<Value>, String> {
    memb_forms::Registry::at(store.root())?
        .all()?
        .iter()
        .map(|f| serde_json::to_value(&f.def).map_err(|e| e.to_string()))
        .collect()
}

/// The forms, each with the sentence that says what it is for.
fn forms(store: &Store, sw: &Switches) -> Result<Value, String> {
    let mut d = viewer::forms(store, sw, &json!({}))?;
    let defs = definitions(store)?;
    for f in d["forms"].as_array_mut().into_iter().flatten() {
        if let Some(def) = defs.iter().find(|def| def["name"] == f["form"]) {
            f["instruction"] = def["instruction"].clone();
        }
    }
    Ok(d)
}

/// `1 to 8`, `exactly 1`, `up to 8, optional`.
fn how_many(min: u64, max: u64) -> String {
    match (min, max) {
        (0, 1) => "one, optional".into(),
        (0, _) => format!("up to {max}, optional"),
        _ if min == max => format!("exactly {min}"),
        _ => format!("{min} to {max}"),
    }
}

/// What one field accepts, in words.
fn accepts(f: &Value) -> String {
    let number = |k: &str| f[k].as_f64();
    let range = match (number("min"), number("max")) {
        (Some(a), Some(b)) => format!(" from {a} to {b}"),
        (Some(a), None) => format!(", {a} or more"),
        (None, Some(b)) => format!(", {b} or less"),
        _ => String::new(),
    };
    let bytes = f["max_bytes"]
        .as_u64()
        .map_or(String::new(), |n| format!(", up to {n} bytes"));
    match f["type"].as_str().unwrap_or("") {
        "string" => format!("one line{bytes}"),
        "text" => format!("text{bytes}"),
        "integer" => format!("whole number{range}"),
        "number" => format!("number{range}"),
        "boolean" => "yes or no".into(),
        "enum" => "one of these".into(),
        "list" => {
            let of = match f["items"].as_str() {
                Some("integer") => "whole numbers",
                _ => "short texts",
            };
            let most = f["max_items"]
                .as_u64()
                .map_or(String::new(), |n| format!(", up to {n}"));
            format!("list of {of}{most}")
        }
        other => other.to_string(),
    }
}

/// One form as the sheet an agent fills in: its fields, the memories it is tied to in both
/// directions and its rules, with the stored definition beside it.
fn form(store: &Store, sw: &Switches, args: &Value, name: &str) -> Result<Value, String> {
    let mut d = viewer::forms(store, sw, args)?;
    let mut rows = Vec::new();
    flatten(&d["definition"], 0, &mut rows);
    d["rows"] = Value::Array(rows);
    // The detail names the custom pockets only; the Memory Pocket takes the built-in forms.
    let mut used = d["pockets"].as_array().cloned().unwrap_or_default();
    if d["builtin"] == true {
        used.insert(0, json!({"pocket": "memory", "state": ""}));
    }
    let mut incoming = Vec::new();
    for def in definitions(store)? {
        for slot in def["edges"].as_array().into_iter().flatten() {
            let targets = slot["targets"].as_array();
            if targets.is_some_and(|t| t.iter().any(|t| t == name)) {
                incoming.push(
                    json!({"form": def["name"], "label": label_of(slot), "dir": slot["direction"]}),
                );
            }
        }
    }
    let fields: Vec<Value> = d["definition"]["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            json!({"name": f["name"], "required": f["required"] == true, "accepts": accepts(f),
                   "description": f["description"], "values": f["values"], "default": f["default"]})
        })
        .collect();
    let ties: Vec<Value> = d["definition"]["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            let n = |k: &str| s[k].as_u64().unwrap_or(0);
            json!({"label": label_of(s), "free": s["label"]["mode"] == "free", "dir": s["direction"],
                   "targets": s["targets"], "many": how_many(n("min"), n("max")), "required": n("min") > 0,
                   "description": s["description"]})
        })
        .collect();
    d["pockets"] = Value::Array(used);
    d["incoming"] = json!(incoming);
    d["fields"] = json!(fields);
    d["ties"] = json!(ties);
    d["name"] = json!(name);
    Ok(d)
}

/// The label an edge of this slot gets: the fixed one, or the default.
fn label_of(slot: &Value) -> Value {
    let label = &slot["label"];
    let key = if label["mode"] == "exact" {
        "value"
    } else {
        "default"
    };
    label[key].clone()
}

/// A nested value as flat rows with a depth, for a view without recursion.
fn flatten(value: &Value, depth: usize, out: &mut Vec<Value>) {
    let mut row = |key: String, x: &Value| {
        let text = match x {
            Value::String(s) => s.clone(),
            Value::Null => "none".into(),
            Value::Object(_) | Value::Array(_) => String::new(),
            other => other.to_string(),
        };
        out.push(json!({"depth": depth.min(6), "key": key, "text": text}));
        if x.is_object() || x.is_array() {
            flatten(x, depth + 1, out);
        }
    };
    match value {
        Value::Object(o) => o.iter().for_each(|(k, x)| row(k.clone(), x)),
        Value::Array(a) if a.iter().all(|x| !x.is_object() && !x.is_array()) => {
            let line: Vec<String> = a
                .iter()
                .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_owned))
                .collect();
            if !line.is_empty() {
                row(String::new(), &json!(line.join(", ")));
            }
        }
        Value::Array(a) => a
            .iter()
            .enumerate()
            .for_each(|(i, x)| row(format!("{}", i + 1), x)),
        _ => {}
    }
}

/// Text cut at its code fences, so the reader can set code apart. The text stays text.
fn segments(text: &str) -> Vec<Value> {
    let (mut out, mut buf, mut code) = (Vec::new(), String::new(), false);
    let mut push = |buf: &mut String, code: bool| {
        let t = buf.trim_matches('\n');
        if !t.trim().is_empty() {
            let lines = if code { Vec::new() } else { lines_of(t) };
            out.push(json!({"code": code, "text": if code { t } else { "" }, "lines": lines}));
        }
        buf.clear();
    };
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            push(&mut buf, code);
            code = !code;
        } else {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    push(&mut buf, code);
    out
}

/// A line cut at `**bold**` and `` `code` `` marks: `kind` is `b`, `code` or empty. A mark without its
/// partner stays as it was written.
fn runs(line: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        let mark = ["**", "`"].into_iter().find(|m| rest.starts_with(m));
        let inner = mark.and_then(|m| {
            let end = rest[m.len()..].find(m).filter(|n| *n > 0)?;
            Some((m, &rest[m.len()..m.len() + end]))
        });
        if let Some((m, text)) = inner {
            if !plain.is_empty() {
                out.push(json!({"kind": "", "text": std::mem::take(&mut plain)}));
            }
            out.push(json!({"kind": if m == "`" { "code" } else { "b" }, "text": text}));
            rest = &rest[text.len() + 2 * m.len()..];
        } else {
            plain.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if !plain.is_empty() {
        out.push(json!({"kind": "", "text": plain}));
    }
    out
}

/// The lines of a message with headings and list items told apart. Only the look changes: every
/// word is still text the view escapes.
fn lines_of(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| {
            let body = line.trim_start();
            let level = body.bytes().take_while(|b| *b == b'#').count();
            if (1..=6).contains(&level) && body[level..].starts_with(' ') {
                return json!({"kind": "head", "runs": runs(body[level..].trim())});
            }
            let deep = line.len() - body.len() >= 2;
            match body.strip_prefix("- ").or(body.strip_prefix("* ")) {
                Some(item) => {
                    json!({"kind": if deep { "item deep" } else { "item" }, "runs": runs(item)})
                }
                None if body.is_empty() => json!({"kind": "gap", "runs": []}),
                None => json!({"kind": "", "runs": runs(line)}),
            }
        })
        .collect()
}

/// A session's opening words without the tags and marks a program put around them.
fn tidy_title(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        let tag = &rest[at + 1..];
        let named = tag
            .trim_start_matches('/')
            .starts_with(|c: char| c.is_ascii_lowercase());
        out.push_str(&rest[..at]);
        match tag.find('>').filter(|_| named) {
            Some(end) => rest = &tag[end + 1..],
            None => {
                out.push('<');
                rest = tag;
            }
        }
    }
    out.push_str(rest);
    let words: Vec<&str> = out
        .split_whitespace()
        .filter(|w| !w.bytes().all(|b| b"#-*".contains(&b)))
        .collect();
    words.join(" ").replace("**", "").replace('`', "")
}

/// One field of a node as readable text.
fn field(node: &Value, name: &str) -> String {
    match (&node[name], name) {
        (Value::Null, _) => String::new(),
        (Value::Array(edges), "edges") => edges
            .iter()
            .map(|e| {
                let arrow = match e["dir"].as_str() {
                    Some("in") => "←",
                    Some("both") => "↔",
                    _ => "→",
                };
                format!("{arrow} {} #{}", e["label"].as_str().unwrap_or(""), e["to"])
            })
            .collect::<Vec<_>>()
            .join("\n"),
        (Value::String(s), _) => s.clone(),
        (Value::Object(o), _) if o.is_empty() => String::new(),
        (v, _) => serde_json::to_string_pretty(v).unwrap_or_default(),
    }
}

fn compare(before: &Value, after: &Value) -> Vec<Value> {
    ["title", "desc", "status", "edges", "properties"]
        .iter()
        .filter_map(|f| {
            let (b, a) = (field(before, f), field(after, f));
            (!(b.is_empty() && a.is_empty()))
                .then(|| json!({"field": f, "before": b, "after": a, "changed": a != b}))
        })
        .collect()
}

/// The runs with what the pulse and the lists need: whether one ended well and its share of the
/// longest one.
fn dress_runs(d: &mut Value) {
    let Some(runs) = d["runs"].as_array_mut() else {
        return;
    };
    let longest = runs
        .iter()
        .filter_map(|r| r["duration_ms"].as_u64())
        .max()
        .unwrap_or(0)
        .max(1);
    for r in runs {
        let end = r["terminal"]
            .as_str()
            .or(r["outcome"].as_str())
            .unwrap_or("unknown")
            .to_string();
        let low = end.to_lowercase();
        r["good"] = json!(["finish", "done", "ok"].iter().any(|w| low.contains(w)));
        // Waiting for a quota is neither a clean run nor a failure.
        r["skipped"] = json!(low.starts_with("skipped"));
        r["end"] = json!(end);
        r["share"] = json!(r["duration_ms"].as_u64().unwrap_or(0) * 100 / longest);
    }
}

/// The last two weeks by day, as bars on an 840 by 240 field.
fn growth(nodes: &[Value], now: i64, tz_minutes: i64) -> Value {
    const DAYS: usize = 14;
    const FORMS: [&str; 5] = ["topic", "fact", "claim", "lesson", "other"];
    let shift = tz_minutes.clamp(-900, 900) * 60_000;
    let today = (now + shift).div_euclid(DAY_MS);
    let first = today - DAYS as i64 + 1;
    let mut days = vec![[0u64; 5]; DAYS];
    let mut before = 0u64;
    for n in nodes {
        let day = (n["created_at_ms"].as_i64().unwrap_or(0) + shift).div_euclid(DAY_MS);
        if day < first {
            before += 1;
            continue;
        }
        let form = n["form"].as_str().unwrap_or("");
        let f = FORMS.iter().position(|x| *x == form).unwrap_or(4);
        days[((day - first) as usize).min(DAYS - 1)][f] += 1;
    }
    let added: u64 = days.iter().flatten().sum();
    let top = days
        .iter()
        .map(|d| d.iter().sum::<u64>())
        .max()
        .unwrap_or(0)
        .max(4);
    let mut total = before;
    let bars: Vec<Value> = days
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let sum: u64 = d.iter().sum();
            total += sum;
            let mut y = 240.0;
            let parts: Vec<Value> = FORMS
                .iter()
                .zip(d)
                .filter(|(_, n)| **n > 0)
                .map(|(f, n)| {
                    let h = *n as f64 / top as f64 * 220.0;
                    y -= h;
                    json!({"form": f, "y": y + 1.0, "h": (h - 2.0).max(1.0), "n": n})
                })
                .collect();
            json!({"x": i * 60 + 12, "ms": (first + i as i64) * DAY_MS - shift + DAY_MS / 2,
                   "sum": sum, "total": total, "parts": parts, "top": y - 8.0})
        })
        .collect();
    json!({"bars": bars, "added": added, "total": total})
}

fn pulse(store: &Store, sw: &Switches, tz: i64) -> Result<Value, String> {
    let mut d = monitor::snapshot(store)?;
    let graph = viewer::graph(store, sw, &json!({}))?;
    let empty = Vec::new();
    d["growth"] = growth(
        graph["nodes"].as_array().unwrap_or(&empty),
        d["now_ms"].as_i64().unwrap_or(0),
        tz,
    );
    let (mut forms, mut active, mut retired) = (Vec::new(), 0, 0);
    for (form, by) in d["nodes"].as_object().into_iter().flatten() {
        for (status, n) in by.as_object().into_iter().flatten() {
            let n = n.as_u64().unwrap_or(0);
            if status == "active" {
                active += n;
                forms.push((n, form.clone()));
            } else {
                retired += n;
            }
        }
    }
    forms.sort_by(|a, b| b.cmp(a));
    d["forms"] = forms
        .iter()
        .map(|(n, f)| json!({"form": f, "n": n, "share": n * 100 / forms[0].0.max(1)}))
        .collect();
    d["active"] = json!(active);
    d["retired"] = json!(retired);
    dress_runs(&mut d);
    let sum = |key: &str| -> u64 {
        d["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r[key].as_u64())
            .sum()
    };
    let clean = d["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["good"] == true)
        .count();
    d["run_totals"] =
        json!({"calls": sum("tool_calls"), "refused": sum("refusals"), "clean": clean});
    Ok(d)
}

/// The monitor's latest changes, each with the title the memory had after it.
fn activity(store: &Store) -> Result<Value, String> {
    let mut d = monitor::snapshot(store)?;
    let titles = viewer::history(store, &json!({"limit": "40"}))?;
    for r in d["versions"]["recent"].as_array_mut().into_iter().flatten() {
        let row = titles["revisions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["rev_id"] == r["revision"]);
        r["title"] = row.map_or(Value::Null, |t| {
            t["after"].as_str().or(t["before"].as_str()).into()
        });
    }
    Ok(d)
}

fn curator(store: &Store, status: &str) -> Result<Value, String> {
    let mut d = monitor::snapshot(store)?;
    dress_runs(&mut d);
    let all = viewer::proposals(store, &json!({}))?;
    let mut rows = all["proposals"].as_array().cloned().unwrap_or_default();
    // The list names no titles; the ledger has them.
    let titles: BTreeMap<u64, String> = store
        .with_db(|db| memb_curator::ledger::list(db, None, 200))
        .map_err(|_| "Cannot read the local store.".to_string())?
        .into_iter()
        .filter_map(|p| Some((p.id, p.action["title"].as_str()?.to_string())))
        .collect();
    for p in &mut rows {
        p["title"] = json!(p["id"].as_u64().and_then(|id| titles.get(&id)));
    }
    let mut by: BTreeMap<String, u64> = BTreeMap::new();
    for p in &rows {
        *by.entry(p["status"].as_str().unwrap_or("").to_string())
            .or_default() += 1;
    }
    let shown: Vec<&Value> = rows
        .iter()
        .filter(|p| status.is_empty() || p["status"] == status)
        .take(60)
        .collect();
    Ok(
        json!({"runs": d["runs"], "proposals": shown, "by": by, "all": rows.len(), "status": status,
              "evidence": d["evidence"], "curator": d["curator"], "daemon": d["daemon"]}),
    )
}

fn proposal(store: &Store, args: &Value) -> Result<Value, String> {
    let mut d = viewer::proposal(store, args)?;
    let mut rows = Vec::new();
    flatten(&d["action"], 0, &mut rows);
    d["rows"] = Value::Array(rows);
    for e in d["edits"].as_array_mut().into_iter().flatten() {
        e["rows"] = Value::Array(compare(&e["before"], &e["after"]));
    }
    let mut now = Vec::new();
    flatten(&d["current_node"], 0, &mut now);
    d["current"] = Value::Array(now);
    Ok(d)
}

fn title_of(titles: &Value, session: &str) -> (String, &'static str) {
    let row = titles["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["session"] == session);
    let name = row.and_then(|r| r["name"].as_str()).unwrap_or("");
    if !name.is_empty() {
        return (name.to_string(), "yours");
    }
    let text = |k: &str| tidy_title(row.and_then(|r| r[k].as_str()).unwrap_or(""));
    match (text("topic"), text("opens_with")) {
        (t, _) if !t.is_empty() => (t, "summary"),
        (_, t) if !t.is_empty() => (t, "opening words"),
        _ => (String::new(), ""),
    }
}

/// The chunks of one session in the order they were cut.
fn chunks_of(evidence: &Value, session: &str) -> Vec<Value> {
    let mut list: Vec<Value> = evidence["chunks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["session"] == session)
        .cloned()
        .collect();
    list.sort_by_key(|c| c["index"].as_u64());
    list
}

fn scrolls(store: &Store) -> Result<Value, String> {
    let d = viewer::evidence(store, &json!({}))?;
    // The titles are conversation text behind their own gate; without them the list still works.
    let titles = viewer::scroll_titles(store, &json!({}));
    let why = titles.as_ref().err().cloned();
    let titles = titles.unwrap_or_default();
    let (mut waiting, mut done) = (Vec::new(), Vec::new());
    for s in d["sessions"].as_array().into_iter().flatten() {
        let id = s["session"].as_str().unwrap_or("");
        let chunks = chunks_of(&d, id);
        let first = [
            s["first_ms"].as_u64(),
            chunks.first().and_then(|c| c["created_ms"].as_u64()),
        ]
        .into_iter()
        .flatten()
        .filter(|t| *t > 0)
        .min();
        let open = chunks.iter().any(|c| c["state"] != "curated")
            || (s["chunks"] == 0 && s["open_messages"].as_u64() > Some(0));
        let mut row = s.clone();
        row["title"] = json!(title_of(&titles, id).0);
        row["first"] = json!(first);
        row["beads"] = json!(chunks);
        if open { &mut waiting } else { &mut done }.push(row);
    }
    Ok(json!({"waiting": waiting, "done": done, "totals": d["totals"], "why": why}))
}

/// One page of a session: its live scroll or one of its chunks, and where reading goes on.
fn reader(store: &Store, session: &str, chunk: &str, offset: &str) -> Result<Value, String> {
    let offset = if offset.is_empty() { "0" } else { offset };
    let limit = PAGE.to_string();
    let mut d = if chunk.is_empty() {
        viewer::scroll(
            store,
            &json!({"id": session, "offset": offset, "limit": limit}),
        )?
    } else {
        viewer::chunk(
            store,
            &json!({"id": chunk, "offset": offset, "limit": limit}),
        )?
    };
    let session = d["session"]
        .as_str()
        .or(d["session_id"].as_str())
        .unwrap_or(session)
        .to_string();
    let recalls = store
        .with_db(|db| memb_scroll::recalls(db, &session))
        .unwrap_or_default();
    // A lesson of the Handbook is no memory, but a chat is given it the same way. It keeps its title
    // here when the watch is off by now.
    let mut nodes = store.load_all_nodes().unwrap_or_default();
    nodes.extend(memb_core::handbook::nodes(true));
    let named = |id: u64| {
        let ours = memb_core::handbook::is_ours(id);
        let pocket = if ours {
            memb_core::handbook::POCKET
        } else {
            "memory"
        };
        json!({"id": id, "title": nodes.get(&id).map(|n| n.title.as_str()), "pocket": pocket})
    };
    d["shown"] = d["state"]["injected_node_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| Some(named(id.as_u64()?)))
        .collect();
    for m in d["messages"].as_array_mut().into_iter().flatten() {
        let brought = (m["role"] == "user")
            .then(|| recalls.get(&m["ts_ms"].as_u64()?))
            .flatten();
        m["recalled"] = brought.into_iter().flatten().map(|id| named(*id)).collect();
        m["notice"] = json!(memb_scroll::is_host_notice(
            m["content"].as_str().unwrap_or("")
        ));
        m["parts"] = Value::Array(segments(m["content"].as_str().unwrap_or("")));
        m["content"] = Value::Null;
    }
    let evidence = viewer::evidence(store, &json!({})).unwrap_or_default();
    let chunks = chunks_of(&evidence, &session);
    let here = chunks.iter().position(|c| c["chunk"] == chunk);
    let (from, total) = (
        offset.parse::<u64>().unwrap_or(0),
        d["total_messages"].as_u64().unwrap_or(0),
    );
    let link =
        |chunk: &str, at: u64, text: String| json!({"chunk": chunk, "offset": at, "text": text});
    let of = |c: &Value, at: u64, word: &str| {
        link(
            c["chunk"].as_str().unwrap_or(""),
            at,
            format!("{word} chunk {}", c["index"]),
        )
    };
    let last_page = |n: u64| n.saturating_sub(1) / PAGE * PAGE;
    let before = if chunk.is_empty() {
        chunks.last()
    } else {
        here.and_then(|i| i.checked_sub(1)).map(|i| &chunks[i])
    };
    let earlier = if from > 0 {
        link(chunk, from.saturating_sub(PAGE), "Earlier messages".into())
    } else {
        before.map_or(Value::Null, |c| {
            of(c, last_page(c["messages"].as_u64().unwrap_or(0)), "Back to")
        })
    };
    let later = if from + PAGE < total {
        link(chunk, from + PAGE, "Later messages".into())
    } else if chunk.is_empty() {
        Value::Null
    } else {
        match here.and_then(|i| chunks.get(i + 1)) {
            Some(c) => of(c, 0, "On to"),
            None => link("", 0, "On to the open messages".into()),
        }
    };
    let titles = viewer::scroll_titles(store, &json!({})).unwrap_or_default();
    let (title, kind) = title_of(&titles, &session);
    d["title"] = json!(title);
    d["title_kind"] = json!(kind);
    d["session"] = json!(session);
    d["chunk"] = json!(chunk);
    d["beads"] = json!(chunks);
    d["from"] = json!(if total == 0 { 0 } else { from + 1 });
    d["to"] = json!((from + PAGE).min(total));
    d["earlier"] = earlier;
    d["later"] = later;
    d["state_of"] = here.map_or(Value::Null, |i| chunks[i]["state"].clone());
    Ok(d)
}

fn versions(
    store: &Store,
    sw: &Switches,
    given: &serde_json::Map<String, Value>,
) -> Result<Value, String> {
    let mut query = given.clone();
    let mut pick = |k: &str| {
        query
            .remove(k)
            .and_then(|v| v.as_str()?.parse::<u64>().ok())
    };
    let (from, to) = (pick("from"), pick("to"));
    let pocket = query.get("pocket").cloned().unwrap_or(json!("memory"));
    let mut d = viewer::versions(store, sw, &Value::Object(query))?;
    let list = d["versions"].as_array().cloned().unwrap_or_default();
    let at = |rev: Option<u64>, or: usize| {
        rev.and_then(|r| list.iter().position(|v| v["revision"] == r))
            .unwrap_or(or)
    };
    if let Some(last) = list.len().checked_sub(1) {
        let (a, b) = (at(from, last.saturating_sub(1)), at(to, last));
        d["from"] = list[a]["revision"].clone();
        d["to"] = list[b]["revision"].clone();
        d["rows"] = Value::Array(compare(&list[a]["node"], &list[b]["node"]));
        d["title"] = list[last]["node"]["title"].clone();
    }
    d["pocket"] = pocket;
    Ok(d)
}

/// One line of a log in plain words. `tone` is `quiet` when nothing came of it, `bad` for a failure.
struct Entry {
    ms: u64,
    source: &'static str,
    tone: &'static str,
    text: String,
    meta: Vec<String>,
    /// For a hook that searched: whether memories came back, and how long it took.
    recall: Option<(bool, u64)>,
}

/// `<secs> host=cc event=prompt-submit outcome=.. stage=.. captured=1 matched=0 injected=0 elapsed_ms=9`
fn hook_entry(line: &str) -> Option<Entry> {
    let (secs, rest) = line.split_once(' ')?;
    let fields: BTreeMap<&str, &str> = rest.split(' ').filter_map(|f| f.split_once('=')).collect();
    let get = |k: &str| fields.get(k).copied().unwrap_or("");
    let n = |k: &str| get(k).parse::<u64>().unwrap_or(0);
    let (outcome, took) = (get("outcome"), n("elapsed_ms"));
    let (tone, text) = match outcome {
        "recall-injected" if n("injected") == 0 && n("hints") > 0 => {
            ("", "Pointed to another project".to_string())
        }
        "recall-injected" if n("injected") == 1 => ("", "Recalled 1 memory".to_string()),
        "recall-injected" => ("", format!("Recalled {} memories", n("injected"))),
        "recall-empty" if get("why") == "model-not-ready" => (
            "",
            "Searched by words only, the model was not ready; found nothing".into(),
        ),
        "recall-empty" => ("quiet", "Searched, found nothing".into()),
        "recall-filtered" => (
            "quiet",
            if !get("already").is_empty() && n("matched") == n("already") {
                format!("Found {}, all shown before in this session", n("matched"))
            } else if get("already").is_empty() {
                format!("Found {}, nothing new to add", n("matched"))
            } else {
                format!("Found {}, the new ones did not fit the limit", n("matched"))
            },
        ),
        "recall-skipped" => (
            "quiet",
            match get("why") {
                "short" => "Kept the prompt, too short to search".into(),
                "slash-command" => "Kept a slash command, no search".into(),
                "host-notice" => "Kept a notice of the host, no search".into(),
                _ => "Kept the prompt, no search needed".into(),
            },
        ),
        "project-shown" => (
            "",
            format!("Session started with {} project memories", n("lines")),
        ),
        "project-empty" => ("quiet", "Session started, no project memories".into()),
        "slow" => (
            "bad",
            "Hook took too long, the host may have ended it".into(),
        ),
        "captured" if n("captured") == 1 => ("quiet", "Kept 1 message".into()),
        "captured" => ("quiet", format!("Kept {} messages", n("captured"))),
        "kept-for-later" => ("", "Memory was busy, message kept for the next hook".into()),
        "recall-busy" => ("", "Kept the prompt; memory was busy, no search".into()),
        "duplicate" => ("quiet", "Same reply again, not kept twice".into()),
        "excluded" => ("quiet", "Folder is on the ignore list".into()),
        "capture-disabled" => ("quiet", "Capture is off".into()),
        "not-idle" => ("quiet", "Agent still working, waited".into()),
        "failed" => ("bad", format!("Hook failed at the {} step", get("stage"))),
        other => ("quiet", other.replace('-', " ")),
    };
    let host = match get("host") {
        "cc" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        other => other,
    };
    let event = match get("event") {
        "session-start" => "start",
        "compacted" => "compacted",
        "prompt-submit" => "prompt",
        "assistant-stop" => "reply",
        other => other,
    };
    Some(Entry {
        ms: secs.parse::<u64>().ok()? * 1000,
        source: "hooks",
        tone,
        text,
        meta: [host, event, &format!("{took} ms")]
            .map(String::from)
            .into_iter()
            .chain((!get("ids").is_empty()).then(|| format!("#{}", get("ids").replace(',', " #"))))
            .chain(
                (outcome != "project-shown" && n("lines") > 0)
                    .then(|| format!("{} project memories", n("lines"))),
            )
            .collect(),
        recall: ["recall-injected", "recall-empty", "recall-filtered"]
            .contains(&outcome)
            .then_some((outcome == "recall-injected", took)),
    })
}

/// The time of a `2026-12-01 04:27:42Z` stamp.
fn stamp_ms(stamp: &str) -> Option<u64> {
    let mut parts = stamp
        .trim_end_matches('Z')
        .split(['-', ' ', ':'])
        .map(|p| p.parse::<i64>().ok());
    let mut next = || parts.next().flatten();
    let (y, m, d) = (next()?, next()?, next()?);
    let (hour, min, sec) = (next()?, next()?, next()?);
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = y - i64::from(m <= 2);
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from((days * 86_400 + hour * 3_600 + min * 60 + sec) * 1000).ok()
}

/// `2026-12-01 04:27:42Z memb: routine done; ...`
fn daemon_entry(line: &str, root: &std::path::Path) -> Option<Entry> {
    let (stamp, text) = line.split_at_checked(20)?;
    let mut chars = text.trim().trim_start_matches("memb: ").chars();
    let text: String = chars.next()?.to_uppercase().chain(chars).collect();
    Some(Entry {
        ms: stamp_ms(stamp)?,
        source: "daemon",
        tone: if text.contains("failed") { "bad" } else { "" },
        text: viewer::scrub_paths(&text, root),
        meta: vec!["daily routine".into()],
        recall: None,
    })
}

/// `<secs> <tool> <kind> <technical text>`; the text may name a path, which is taken out.
fn error_entry(line: &str, root: &std::path::Path) -> Option<Entry> {
    let mut parts = line.splitn(4, ' ');
    let (secs, tool, kind) = (parts.next()?, parts.next()?, parts.next()?);
    Some(Entry {
        ms: secs.parse::<u64>().ok()? * 1000,
        source: "errors",
        tone: "bad",
        text: viewer::scrub_paths(parts.next().unwrap_or(""), root),
        meta: vec![tool.into(), kind.into()],
        recall: None,
    })
}

/// The three logs memb keeps as one list, newest first, a page at a time.
fn logs(
    root: &std::path::Path,
    source: &str,
    problems: bool,
    offset: usize,
) -> Result<Value, String> {
    const LOG_PAGE: usize = 100;
    if !["", "hooks", "daemon", "errors"].contains(&source) {
        return Err("source is hooks, daemon or errors".into());
    }
    let read = |name: &str| errlog::lines(root, name);
    let mut all: Vec<Entry> = Vec::new();
    all.extend(read("hooks.log").iter().filter_map(|l| hook_entry(l)));
    all.extend(
        read("daemon.log")
            .iter()
            .filter_map(|l| daemon_entry(l, root)),
    );
    all.extend(
        read(errlog::LOG_NAME)
            .iter()
            .filter_map(|l| error_entry(l, root)),
    );
    // Stable, so lines of the same second keep the order they were written in.
    all.sort_by_key(|e| e.ms);
    all.reverse();
    let mut recalls: Vec<(bool, u64)> = all.iter().filter_map(|e| e.recall).collect();
    let helped = recalls.iter().filter(|r| r.0).count();
    recalls.sort_by_key(|r| r.1);
    let typical = recalls.get(recalls.len() / 2).map(|r| r.1);
    let count = |s: &str| all.iter().filter(|e| e.source == s).count();
    let bad = all.iter().filter(|e| e.tone == "bad").count();
    // The same failure again within ten minutes is one row that says how often.
    let mut kept: Vec<(&Entry, usize, u64, Vec<&str>)> = Vec::new();
    for e in all
        .iter()
        .filter(|e| (source.is_empty() || e.source == source) && (!problems || e.tone == "bad"))
    {
        match kept.last_mut() {
            Some((first, times, oldest, meta))
                if e.tone == "bad"
                    && (first.source, &first.text) == (e.source, &e.text)
                    && *oldest - e.ms <= 600_000 =>
            {
                *times += 1;
                *oldest = e.ms;
                for m in &e.meta {
                    if !meta.contains(&m.as_str()) {
                        meta.push(m);
                    }
                }
            }
            _ => kept.push((e, 1, e.ms, e.meta.iter().map(String::as_str).collect())),
        }
    }
    let rows: Vec<Value> = kept
        .iter()
        .skip(offset)
        .take(LOG_PAGE)
        .map(|(e, times, _, meta)| {
            json!({"ms": e.ms, "source": e.source, "tone": e.tone, "text": e.text, "meta": meta, "times": times})
        })
        .collect();
    let end = offset + rows.len();
    Ok(json!({
        "rows": rows, "source": source, "problems": problems, "bad": bad,
        "tabs": [["", "All", all.len()], ["hooks", "Hooks", count("hooks")],
                 ["daemon", "Daemon", count("daemon")], ["errors", "Errors", count("errors")]],
        "recalls": recalls.len(), "helped": helped, "typical": typical,
        "since": all.last().map(|e| e.ms),
        "first": offset + 1, "last": end, "total": kept.len(),
        "newer": (offset > 0).then(|| offset.saturating_sub(LOG_PAGE)),
        "older": (end < kept.len()).then_some(end),
    }))
}

fn settings(store: &Store, sw: &Switches) -> Result<Value, String> {
    let d = viewer::config(store, sw, &json!({}))?;
    let entries = d["entries"].as_array().cloned().unwrap_or_default();
    let on = |key: &str| {
        entries
            .iter()
            .any(|e| e["key"] == key && e["value"] == "true")
    };
    let flips: Vec<Value> = [
        (
            "scroll.capture",
            "Session capture",
            "Keep the words of each session as scrolls",
        ),
        (
            "curator.daemon_enabled",
            "Daily curation",
            "Let the curator read new chunks every day",
        ),
        (
            "curator.auto_apply",
            "Automatic apply",
            "Let memb apply what the curator proposes",
        ),
        (
            "pockets.enabled",
            "Custom pockets",
            "Allow pockets beside the Memory Pocket",
        ),
    ]
    .iter()
    .map(|(key, name, what)| json!({"key": key, "name": name, "what": what, "on": on(key)}))
    .collect();
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for e in &entries {
        let key = e["key"].as_str().unwrap_or("");
        let (group, short) = key.split_once('.').unwrap_or(("general", key));
        let row = json!({"key": key, "short": short, "value": e["value"]});
        match groups.iter_mut().find(|g| g.0 == group) {
            Some(g) => g.1.push(row),
            None => groups.push((group.to_string(), vec![row])),
        }
    }
    let groups: Vec<Value> = groups
        .into_iter()
        .map(|(name, rows)| json!({"name": name, "rows": rows}))
        .collect();
    Ok(json!({"flips": flips, "groups": groups, "switches": d["switches"], "count": entries.len()}))
}

fn health(store: &Store) -> Result<Value, String> {
    let d = viewer::health(store, &json!({}))?;
    let order = ["fail", "warn", "info", "ok"];
    let mut checks = d["checks"].as_array().cloned().unwrap_or_default();
    checks.sort_by_key(|c| order.iter().position(|o| c["status"] == *o));
    let count = |s: &str| checks.iter().filter(|c| c["status"] == s).count();
    Ok(json!({"fail": count("fail"), "warn": count("warn"), "ok": count("ok"), "checks": checks}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> Value {
        json!({"role": "user", "ts_ms": 1, "parts": segments(text)})
    }

    #[test]
    fn captured_text_is_escaped() {
        let html = render(
            "reader",
            json!({"messages": [message("<img src=x onerror=1> & more\n```\n<b>code</b>\n```")], "title": "<i>t</i>",
                   "title_kind": "summary", "session": "cc_a", "chunk": "", "beads": [], "from": 1, "to": 1,
                   "total_messages": 1, "earlier": null, "later": null, "state_of": null, "cli": "cc",
                   "state": {"total_chunks": 0, "last_active_ms": 1, "dedup_epoch": 0, "injected_node_ids": []}}),
        )
        .unwrap();
        assert!(
            html.contains("&lt;img src=x onerror=1&gt; &amp; more"),
            "{html}"
        );
        assert!(html.contains("&lt;b&gt;code&lt;"), "{html}");
        assert!(!html.contains("<img") && !html.contains("<b>code") && !html.contains("<i>t"));
    }

    #[test]
    fn a_chat_names_the_lessons_of_the_handbook_it_was_given() {
        use memb_core::handbook::COMMIT;
        let root = std::env::temp_dir().join(format!("memb-inspector-book-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        store
            .with_db(|db| {
                let limits = memb_scroll::ScrollLimits::default();
                let (role, said) = (memb_scroll::Role::User, "commit".to_owned());
                memb_scroll::append_message_at(db, "cc_a", "cc", role, said, true, &limits, 5)?;
                memb_scroll::record_recall(db, "cc_a", 5, &[(COMMIT, 1), (7, 1)], 0)
            })
            .unwrap();
        let sw = Switches::from_config(&crate::config::Config::default());
        let html = screen(&store, &sw, "reader", &json!({"session": "cc_a"})).unwrap();
        let link = format!("href=\"#/graph/Handbook/{0}\"", COMMIT);
        // Once with the message, once in the list of what the chat was shown.
        assert_eq!(html.matches(&link).count(), 2, "{html}");
        assert!(html.contains("Write commit messages") && html.contains("#/graph/memory/7"));
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_page_carries_the_nonce_and_loads_nothing_from_elsewhere() {
        let html = page("abc123").unwrap();
        assert!(html.contains("<script nonce=\"abc123\">"));
        assert!(html.contains("<style nonce=\"abc123\">"));
        assert!(!html.contains("https://") && !html.contains(" style=\""));
    }

    #[test]
    fn every_screen_renders_on_an_empty_store() {
        let root = std::env::temp_dir().join(format!("memb-inspector-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let sw = Switches::from_config(&crate::config::Config::default());
        for (name, args) in SCREENS {
            if args
                .iter()
                .any(|a| ["id", "form", "session", "query"].contains(a))
            {
                continue;
            }
            let html = screen(&store, &sw, name, &json!({}));
            assert!(html.is_ok(), "{name}: {html:?}");
            assert!(screen(&store, &sw, name, &json!({"x": "1"})).is_err());
        }
        assert!(screen(&store, &sw, "pocket", &json!({"id": "memory"})).is_ok());
        assert!(screen(&store, &sw, "form", &json!({"form": "fact"})).is_ok());
        drop(store);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn logs_become_one_list_without_paths() {
        let root = std::env::temp_dir().join(format!("memb-inspector-logs-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let hook = |secs: u32, outcome: &str, n: u32, ms: u32| {
            format!("{secs} host=cc event=prompt-submit outcome={outcome} stage=recall captured=1 matched=5 injected={n} elapsed_ms={ms}\n")
        };
        for (name, text) in [
            ("hooks.log.1", hook(100, "recall-empty", 0, 40)),
            (
                "hooks.log",
                hook(300, "recall-injected", 2, 90) + "not a line\n",
            ),
            (
                "daemon.log",
                "1970-01-01 00:03:20Z memb: routine failed at mirror: could not write the snapshot\n"
                    .into(),
            ),
            (
                "memb.log",
                "400 search internal cannot open C:\\Users\\someone\\store.redb\n".into(),
            ),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let all = logs(&root, "", false, 0).unwrap();
        let text = |i: usize| all["rows"][i]["text"].as_str().unwrap().to_string();
        assert_eq!(all["total"], 4);
        assert!(!text(0).contains("someone"), "{}", text(0));
        assert_eq!(text(1), "Recalled 2 memories");
        assert!(text(2).starts_with("Routine failed at mirror"));
        assert_eq!(text(3), "Searched, found nothing");
        assert_eq!(
            (&all["recalls"], &all["helped"], &all["typical"]),
            (&json!(2), &json!(1), &json!(90))
        );
        assert_eq!(logs(&root, "", true, 0).unwrap()["total"], 2);
        assert_eq!(logs(&root, "hooks", false, 0).unwrap()["total"], 2);
        assert!(logs(&root, "other", false, 0).is_err());
        render("logs", all).unwrap();
        assert_eq!(stamp_ms("2026-12-01 04:27:42Z"), Some(1_796_099_262_000));
        assert_eq!(stamp_ms("2000-02-29 00:00:00Z"), Some(951_782_400_000));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_pointer_to_another_project_is_not_told_as_nothing_recalled() {
        let told = |injected: u32, hints: &str| {
            let line = format!("300 host=cc event=prompt-submit outcome=recall-injected stage=recall captured=1 matched=0 injected={injected} elapsed_ms=90 why= ids=7 lines=0 already=0 lessons=0{hints}");
            hook_entry(&line).unwrap().text
        };
        assert_eq!(told(0, " hints=1"), "Pointed to another project");
        assert_eq!(told(2, " hints=1"), "Recalled 2 memories");
        // A line from before there were pointers.
        assert_eq!(told(1, ""), "Recalled 1 memory");
    }

    #[test]
    fn titles_lose_their_wrapping_and_lines_keep_every_word() {
        assert_eq!(
            tidy_title("<pasted_content id=\"e7\"> ## Summary **Your ask:** 2 < 3"),
            "Summary Your ask: 2 < 3"
        );
        let lines = lines_of("## Head\n- one `x` **two**\n  - deep\n2 ** 3 and ` left");
        assert_eq!(lines[0]["kind"], "head");
        assert_eq!(lines[1]["runs"][1], json!({"kind": "code", "text": "x"}));
        assert_eq!(lines[1]["runs"][3], json!({"kind": "b", "text": "two"}));
        assert_eq!(lines[2]["kind"], "item deep");
        assert_eq!(
            lines[3]["runs"],
            json!([{"kind": "", "text": "2 ** 3 and ` left"}])
        );
    }

    #[test]
    fn a_form_is_told_in_words() {
        assert_eq!(how_many(0, 1), "one, optional");
        assert_eq!(how_many(0, 8), "up to 8, optional");
        assert_eq!(how_many(2, 2), "exactly 2");
        assert_eq!(how_many(1, 8), "1 to 8");
        assert_eq!(
            accepts(&json!({"type": "integer", "min": 1.0, "max": 365.0})),
            "whole number from 1 to 365"
        );
        assert_eq!(
            accepts(&json!({"type": "list", "items": "string", "max_items": 6})),
            "list of short texts, up to 6"
        );
        assert_eq!(
            label_of(&json!({"label": {"mode": "exact", "value": "rests on"}})),
            "rests on"
        );
    }

    #[test]
    fn growth_counts_days_in_the_readers_time_zone() {
        let now = 20 * DAY_MS + 3_600_000; // 01:00 UTC
        let nodes = [json!({"form": "fact", "created_at_ms": now - 2 * 3_600_000})];
        let last = |tz| growth(&nodes, now, tz)["bars"][13]["sum"].clone();
        assert_eq!(last(0), 0);
        assert_eq!(last(420), 1);
    }
}
