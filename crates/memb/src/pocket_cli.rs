//! `memb pocket` and `memb form` (T062 phase P4): the owner's side of the pocket and form tools.
//!
//! They run the same code as the tools (`pockets::call`), so every protection is the same: the
//! Memory Pocket and the built-in forms cannot be changed, a delete echoes the id and the live
//! node count and moves the pocket to the trash, a form in use cannot be deleted. What differs is
//! who is asking: the owner is not held back by `pockets.allow_agent_create` and
//! `pockets.allow_agent_delete` (those limit agents), and not by the switches they set
//! themselves (`MEMB_POCKETS`, `pockets.off`): these commands are how they turn pockets back on.
//! `disable`, `enable`, `read-only` and `read-write` write the owner's layer in config.toml
//! (`pockets.off`, `pockets.read_only`), the same keys `memb config set` edits.
//!
//! Only here can anything leave the trash: `restore` moves a pocket back, `purge` removes an entry
//! for good after the owner types its name. memb never purges by itself.

use crate::config::Config;
use crate::pockets;
use crate::setup;
use crate::switches::Switches;
use memb_store::{check_pocket_id, pocket_ids, trash_entries, Store, TrashEntry, MEMORY_POCKET};
use serde_json::{json, Map, Value};
use std::io::BufRead;
use std::path::Path;

const POCKET_USAGE: &str = "Usage: memb pocket list | show <id> | create <id> [--title <text>] [--description <text>] [--attach <form,form>] | update <id> [--title <text>] [--description <text>] [--attach <form,form>] [--detach <form,form>] | enable <id> | disable <id> | read-only <id> | read-write <id> | delete <id> [--yes] | reindex <id> | trash | restore <entry or id> | purge <entry> [--yes] | purge --expired [--yes]";
const FORM_USAGE: &str = "Usage: memb form list | show <name> | define <file.json or -> | update <file.json or -> | retire <name> | unretire <name> | delete <name> [--yes]";
const BUILTIN_POCKET: &str = "the Memory Pocket is built in and cannot be changed";
const NOTHING_CHANGED: &str = "nothing was changed";
/// The most a form file may be (the definition itself is limited to 8 KiB; this only bounds the read).
const MAX_FORM_FILE: u64 = 64 * 1024;

type Out = Result<(), String>;

fn obj(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// The owner's view of the switches: what is set is shown, but nothing is refused by it, and the
/// limits that apply to agents do not apply.
fn owner(cfg: &Config) -> Switches {
    Switches::from_config(cfg).owner()
}

fn call(
    tool: &str,
    args: Value,
    root: &Path,
    memory: &Store,
    sw: &Switches,
) -> Result<Value, String> {
    pockets::call(tool, obj(args), root, memory, sw).map_err(|m| m.into_owned())
}

/// `--flag value` pairs after the id; a flag twice, or one that is not listed, is refused.
fn flags(rest: &[String], allowed: &[&str]) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        if !allowed.contains(&flag.as_str()) || out.iter().any(|(f, _)| f == flag) {
            return Err("the arguments are not valid".into());
        }
        let value = it
            .next()
            .ok_or_else(|| "the arguments are not valid".to_string())?;
        out.push((flag.clone(), value.clone()));
    }
    Ok(out)
}

fn names(list: &str) -> Value {
    json!(list
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>())
}

/// Asks the owner to type `word`. `--yes` skips the question; an empty or wrong answer, or no
/// terminal to ask on, changes nothing.
fn confirm(yes: bool, prompt: &str, word: &str, stdin: &mut dyn BufRead) -> bool {
    if yes {
        return true;
    }
    eprint!("{prompt} Type {word} to confirm: ");
    let mut line = String::new();
    stdin.read_line(&mut line).is_ok() && line.trim() == word
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn days_old(entry: &TrashEntry, now: u64) -> Option<u64> {
    entry
        .deleted_ms()
        .map(|t| now.saturating_sub(t) / 86_400_000)
}

fn custom_id(id: &str) -> Out {
    if id == MEMORY_POCKET {
        return Err(BUILTIN_POCKET.into());
    }
    check_pocket_id(id).map_err(|e| e.replace("pocket id", "the pocket id"))
}

fn print_pockets(reply: &Value) {
    for p in reply["pockets"].as_array().into_iter().flatten() {
        let id = p["id"].as_str().unwrap_or("?");
        let state = p["state"].as_str().unwrap_or("?");
        let mut line = format!("{id:<14} {state:<8}");
        if let Some(mode) = p["mode"].as_str() {
            line.push_str(&format!(" {mode:<11}"));
        }
        if let Some(n) = p["nodes"].as_u64() {
            line.push_str(&format!(" {n} nodes"));
        }
        let forms: Vec<&str> = p["attached"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !forms.is_empty() {
            line.push_str(&format!("  forms: {}", forms.join(", ")));
        }
        if p["built_in"] == true {
            line.push_str("  (built in)");
        }
        println!("{}", line.trim_end());
        for key in ["off_reason", "mode_reason"] {
            if let Some(why) = p[key].as_str() {
                println!("{:<14} {why}", "");
            }
        }
    }
    if let Some(why) = reply["custom_pockets_off"].as_str() {
        println!("{why}");
    }
    let trashed = reply["trashed"].as_u64().unwrap_or(0);
    if trashed > 0 {
        println!("{trashed} pocket(s) in the trash: memb pocket trash");
    }
}

/// `memb pocket ...`
pub fn run_pocket(
    root: &Path,
    memory: &Store,
    cfg: &Config,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> i32 {
    match pocket(root, memory, cfg, args, stdin) {
        Ok(()) => 0,
        Err(m) if m == POCKET_USAGE => {
            eprintln!("{m}");
            2
        }
        Err(m) => {
            eprintln!("memb: {m}");
            1
        }
    }
}

fn pocket(
    root: &Path,
    memory: &Store,
    cfg: &Config,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> Out {
    let sw = owner(cfg);
    let usage = || POCKET_USAGE.to_string();
    let Some((cmd, rest)) = args.split_first() else {
        return Err(usage());
    };
    match (cmd.as_str(), rest) {
        ("list", []) => {
            print_pockets(&call("list_pockets", json!({}), root, memory, &sw)?);
            Ok(())
        }
        ("show", [id]) => {
            let reply = call("list_pockets", json!({"id": id}), root, memory, &sw)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&reply["pocket"]).unwrap_or_default()
            );
            Ok(())
        }
        ("create", [id, rest @ ..]) => {
            custom_id(id)?;
            let mut args = json!({"id": id, "confirmed": true});
            for (flag, value) in
                flags(rest, &["--title", "--description", "--attach"]).map_err(|_| usage())?
            {
                match flag.as_str() {
                    "--title" => args["title"] = json!(value),
                    "--description" => args["description"] = json!(value),
                    _ => args["attach"] = names(&value),
                }
            }
            let r = call("create_pocket", args, root, memory, &sw)?;
            println!(
                "Created pocket {} (forms: {}).",
                r["pocket"].as_str().unwrap_or(id),
                join(&r["attached"])
            );
            Ok(())
        }
        ("update", [id, rest @ ..]) => {
            custom_id(id)?;
            let mut args = json!({"id": id, "confirmed": true});
            let given = flags(rest, &["--title", "--description", "--attach", "--detach"])
                .map_err(|_| usage())?;
            if given.is_empty() {
                return Err(usage());
            }
            for (flag, value) in given {
                match flag.as_str() {
                    "--title" => args["title"] = json!(value),
                    "--description" => args["description"] = json!(value),
                    "--attach" => args["attach"] = names(&value),
                    _ => args["detach"] = names(&value),
                }
            }
            let r = call("update_pocket", args, root, memory, &sw)?;
            println!(
                "Updated pocket {} (forms: {}).",
                r["pocket"].as_str().unwrap_or(id),
                join(&r["attached"])
            );
            Ok(())
        }
        (which @ ("enable" | "disable" | "read-only" | "read-write"), [id]) => {
            switch_pocket(root, which, id)
        }
        ("reindex", [id]) => {
            // Derived data only: the saved vector index of a custom pocket. Its nodes, its record and
            // its saved document vectors are not touched. The Memory Pocket is refused like every
            // other owner command.
            custom_id(id)?;
            let (store, _) = Store::open_pocket(root, id).map_err(|e| pocket_open_error(&e))?;
            let dropped = store.with_db(memb_embed::clear_hot_sets).map_err(|_| "that pocket cannot be written right now (busy or damaged); memb doctor and memb.log say more".to_string())?;
            println!("Pocket {id}: dropped {dropped} saved index set(s). The next search of the pocket builds the index again from the saved vectors (a running memb mcp does this at its next change to the pocket or when it restarts).");
            Ok(())
        }
        ("delete", [id, rest @ ..]) => {
            let yes = match rest {
                [] => false,
                [flag] if flag == "--yes" => true,
                _ => return Err(usage()),
            };
            custom_id(id)?;
            let count = {
                let (store, _) = Store::open_pocket(root, id).map_err(|e| pocket_open_error(&e))?;
                store
                    .usage()
                    .map_err(|_| "that pocket cannot be read right now".to_string())?
                    .total
            };
            eprintln!("Pocket {id} holds {count} node(s). Deleting moves it to the trash; `memb pocket restore {id}` brings it back.");
            if !confirm(yes, "", id, stdin) {
                println!("{NOTHING_CHANGED}.");
                return Ok(());
            }
            let r = call(
                "delete_pocket",
                json!({"id": id, "confirm_id": id, "node_count": count, "confirmed": true}),
                root,
                memory,
                &sw,
            )?;
            println!(
                "Moved pocket {id} ({count} node(s)) to the trash as {}.",
                r["trash_entry"].as_str().unwrap_or("?")
            );
            Ok(())
        }
        ("trash", []) => {
            let entries =
                trash_entries(root).map_err(|_| "the trash cannot be read".to_string())?;
            if entries.is_empty() {
                println!("The trash is empty.");
                return Ok(());
            }
            let (now, keep) = (now_ms(), u64::from(cfg.pockets.trash_days));
            for e in &entries {
                let age = days_old(e, now);
                let age_text = match age {
                    Some(d) if d >= keep => format!("{d} days old, past the {keep}-day retention"),
                    Some(d) => format!("{d} days old"),
                    None => "age unknown".to_owned(),
                };
                println!("{}  ({age_text})", e.name);
            }
            Ok(())
        }
        ("restore", [what]) => {
            let entries =
                trash_entries(root).map_err(|_| "the trash cannot be read".to_string())?;
            let entry = pick_entry(&entries, what)?;
            let meta = Store::restore_pocket(root, &entry.name).map_err(|e| restore_error(&e))?;
            println!("Restored pocket {} from the trash.", meta.id);
            Ok(())
        }
        ("purge", [flag, rest @ ..]) if flag == "--expired" => {
            let yes = match rest {
                [] => false,
                [f] if f == "--yes" => true,
                _ => return Err(usage()),
            };
            let (now, keep) = (now_ms(), u64::from(cfg.pockets.trash_days));
            let entries =
                trash_entries(root).map_err(|_| "the trash cannot be read".to_string())?;
            let expired: Vec<&TrashEntry> = entries
                .iter()
                .filter(|e| days_old(e, now).is_some_and(|d| d >= keep))
                .collect();
            if expired.is_empty() {
                println!("Nothing in the trash is past the {keep}-day retention.");
                return Ok(());
            }
            for e in &expired {
                eprintln!("  {}", e.name);
            }
            eprintln!(
                "Purging removes {} pocket(s) and their nodes for good.",
                expired.len()
            );
            if !confirm(yes, "", "expired", stdin) {
                println!("{NOTHING_CHANGED}.");
                return Ok(());
            }
            for e in &expired {
                Store::purge_trash_entry(root, &e.name).map_err(|e| restore_error(&e))?;
                println!("Purged {}.", e.name);
            }
            Ok(())
        }
        ("purge", [name, rest @ ..]) => {
            let yes = match rest {
                [] => false,
                [f] if f == "--yes" => true,
                _ => return Err(usage()),
            };
            let entries =
                trash_entries(root).map_err(|_| "the trash cannot be read".to_string())?;
            let Some(entry) = entries.iter().find(|e| &e.name == name) else {
                return Err("no such trash entry: memb pocket trash lists them".into());
            };
            eprintln!(
                "Purging removes pocket {} and its nodes for good.",
                entry.id
            );
            if !confirm(yes, "", &entry.name, stdin) {
                println!("{NOTHING_CHANGED}.");
                return Ok(());
            }
            Store::purge_trash_entry(root, &entry.name).map_err(|e| restore_error(&e))?;
            println!("Purged {}.", entry.name);
            Ok(())
        }
        _ => Err(usage()),
    }
}

fn join(v: &Value) -> String {
    let all: Vec<&str> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if all.is_empty() {
        "none".to_owned()
    } else {
        all.join(", ")
    }
}

fn pocket_open_error(e: &str) -> String {
    if e == "no such pocket" {
        "no such pocket".to_owned()
    } else {
        "that pocket cannot be opened right now (busy or damaged); memb doctor and memb.log say more".to_owned()
    }
}

fn restore_error(e: &str) -> String {
    match e {
        "no such trash entry" | "a pocket with that id already exists" | "pocket metadata is damaged" => e.to_owned(),
        _ if e.starts_with("pocket limit reached") => e.to_owned(),
        _ => "the trash entry cannot be used right now (busy or damaged); memb doctor and memb.log say more".to_owned(),
    }
}

fn pick_entry<'a>(entries: &'a [TrashEntry], what: &str) -> Result<&'a TrashEntry, String> {
    if let Some(e) = entries.iter().find(|e| e.name == what) {
        return Ok(e);
    }
    let by_id: Vec<&TrashEntry> = entries.iter().filter(|e| e.id == what).collect();
    match by_id.as_slice() {
        [one] => Ok(one),
        [] => Err("no such trash entry: memb pocket trash lists them".into()),
        _ => Err(
            "several trash entries have that pocket id: give the entry name from memb pocket trash"
                .into(),
        ),
    }
}

/// `enable`, `disable`, `read-only` and `read-write`: the owner's layer in config.toml. The
/// pocket must exist; the Memory Pocket is refused.
fn switch_pocket(root: &Path, which: &str, id: &str) -> Out {
    custom_id(id)?;
    if !pocket_ids(root)
        .map_err(|_| "the pockets folder cannot be read".to_string())?
        .iter()
        .any(|p| p == id)
    {
        return Err("no such pocket".into());
    }
    let (key, add, said) = match which {
        "disable" => ("pockets.off", true, "is switched off (config pockets.off)"),
        "enable" => ("pockets.off", false, "is switched on by the owner's layer (a pocket's own setting or the environment can still keep it off)"),
        "read-only" => ("pockets.read_only", true, "is read-only (config pockets.read_only)"),
        _ => ("pockets.read_only", false, "takes writes from the owner's layer (a pocket's own mode can still say read-only)"),
    };
    let (_, table_left) = setup::edit_config_ids(root, key, |ids| {
        if add {
            ids.push(id.to_owned());
        } else {
            ids.retain(|i| i != id);
        }
    })?;
    println!("Pocket {id} {said}.");
    if table_left {
        println!("{}", setup::OLDER_MEMB_CONFIG);
    }
    Ok(())
}

/// `memb form ...`
pub fn run_form(
    root: &Path,
    memory: &Store,
    cfg: &Config,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> i32 {
    match form(root, memory, cfg, args, stdin) {
        Ok(()) => 0,
        Err(m) if m == FORM_USAGE => {
            eprintln!("{m}");
            2
        }
        Err(m) => {
            eprintln!("memb: {m}");
            1
        }
    }
}

fn read_definition(path: &str, stdin: &mut dyn BufRead) -> Result<Value, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    if path == "-" {
        stdin
            .take(MAX_FORM_FILE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "the definition cannot be read".to_string())?;
    } else {
        let file = std::fs::File::open(path)
            .map_err(|_| "the definition file cannot be opened".to_string())?;
        file.take(MAX_FORM_FILE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "the definition file cannot be read".to_string())?;
    }
    if bytes.len() as u64 > MAX_FORM_FILE {
        return Err("the definition is larger than a form definition can be (8 KiB)".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "the definition is not valid JSON".to_string())
}

fn form(
    root: &Path,
    memory: &Store,
    cfg: &Config,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> Out {
    let sw = owner(cfg);
    let usage = || FORM_USAGE.to_string();
    let Some((cmd, rest)) = args.split_first() else {
        return Err(usage());
    };
    match (cmd.as_str(), rest) {
        ("list", []) => {
            let r = call("describe_form", json!({}), root, memory, &sw)?;
            for f in r["forms"].as_array().into_iter().flatten() {
                let mut line = format!(
                    "{:<20} v{}",
                    f["form"].as_str().unwrap_or("?"),
                    f["version"]
                );
                if f["builtin"] == true {
                    line.push_str("  built in");
                }
                if f["retired"] == true {
                    line.push_str("  retired");
                }
                let pockets = join(&f["attached_to"]);
                line.push_str(&format!("  pockets: {pockets}"));
                println!("{line}");
            }
            Ok(())
        }
        ("show", [name]) => {
            let r = call("describe_form", json!({"form": name}), root, memory, &sw)?;
            println!("{}", r["template"].as_str().unwrap_or(""));
            Ok(())
        }
        ("define", [path]) => {
            let definition = read_definition(path, stdin)?;
            let r = call(
                "define_form",
                json!({"definition": definition, "confirmed": true}),
                root,
                memory,
                &sw,
            )?;
            println!(
                "Defined form {} (version {}).",
                r["form"].as_str().unwrap_or("?"),
                r["version"]
            );
            Ok(())
        }
        ("update", [path]) => {
            let definition = read_definition(path, stdin)?;
            let name = definition["name"]
                .as_str()
                .ok_or_else(|| "the definition has no name".to_string())?
                .to_owned();
            let r = call(
                "update_form",
                json!({"name": name, "definition": definition, "confirmed": true}),
                root,
                memory,
                &sw,
            )?;
            println!(
                "Updated form {} to version {}: {}.",
                r["form"].as_str().unwrap_or("?"),
                r["version"],
                join(&r["changes"])
            );
            Ok(())
        }
        (which @ ("retire" | "unretire"), [name]) => {
            let r = call(
                "update_form",
                json!({"name": name, "retired": which == "retire", "confirmed": true}),
                root,
                memory,
                &sw,
            )?;
            println!(
                "Form {} is {}.",
                r["form"].as_str().unwrap_or("?"),
                if which == "retire" {
                    "retired: no new nodes of it can be written"
                } else {
                    "no longer retired"
                }
            );
            Ok(())
        }
        ("delete", [name, rest @ ..]) => {
            let yes = match rest {
                [] => false,
                [f] if f == "--yes" => true,
                _ => return Err(usage()),
            };
            // The protections are the tool's (built-in, in use, attached, named by another form):
            // a refusal comes after the question, nothing is deleted before the tool agrees.
            eprintln!("Deleting form {name} removes all its versions for good; it can be defined again as a new form.");
            if !confirm(yes, "", name, stdin) {
                println!("{NOTHING_CHANGED}.");
                return Ok(());
            }
            let r = call(
                "delete_form",
                json!({"name": name, "confirmed": true}),
                root,
                memory,
                &sw,
            )?;
            println!(
                "Deleted form {} ({} version(s)).",
                r["deleted"].as_str().unwrap_or("?"),
                r["versions_removed"]
            );
            Ok(())
        }
        _ => Err(usage()),
    }
}
