//! First run, settings and removal: where the data folder is, the first-run bootstrap,
//! `memb config`, `memb setup` and `memb uninstall`.
//!
//! Everything that touches the machine outside the data folder (Task Scheduler, the user
//! environment variables, other processes) goes through a few small helpers that tests can
//! point at throwaway names or files (`MEMB_DAEMON_TASK_NAME`, `MEMB_NO_TASK_SETUP`,
//! `MEMB_NO_TASK_START`, `MEMB_FAKE_USER_ENV`); nothing here has a hidden default that could
//! reach the real task from a test that sets those.

use crate::config::Config;
use std::{
    env,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_TASK: &str = "MemberBerriesDaemon";
const EXAMPLE: &str = include_str!("../../../config.example.toml");
const TASK_SCRIPT: &str = include_str!("../../../scripts/install-daemon-task.ps1");
/// Written into the data folder LAST, once the first-run bootstrap has finished.
const MARKER: &str = ".first-run-done";
/// Written FIRST by a bootstrap that is about to change the folder: a folder that has this but
/// not `MARKER` was interrupted and is finished by the next run (every step is idempotent).
const STARTED: &str = ".first-run-started";
/// A lock file (created with create_new) that keeps two memb processes from bootstrapping the
/// same folder at once.
const LOCK: &str = ".first-run-lock";

// ---------------------------------------------------------------------------------------------
// Where the data folder is

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `MEMB_DATA_DIR` was set.
    Env,
    /// `%USERPROFILE%\.memberBerries\data` (`~/.memberBerries/data`), memb's own per-user folder.
    UserDefault,
    /// The old `%LOCALAPPDATA%\memberBerries` folder.
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub root: PathBuf,
    pub source: Source,
}

/// Pure resolution: `MEMB_DATA_DIR`, then `<profile>/.memberBerries/data` when it exists, then the
/// old `<localappdata>\memberBerries` folder (Windows only) when it holds a database, and otherwise
/// the per-user folder (created on first run).
pub fn resolve(
    env_dir: Option<PathBuf>,
    profile: Option<PathBuf>,
    local: Option<PathBuf>,
) -> Result<Resolved, String> {
    if let Some(root) = env_dir {
        return Ok(Resolved {
            root,
            source: Source::Env,
        });
    }
    let legacy = local.map(|p| p.join("memberBerries"));
    let Some(profile) = profile else {
        return legacy
            .map(|root| Resolved {
                root,
                source: Source::Legacy,
            })
            .ok_or_else(|| "no local data directory".to_string());
    };
    let user = profile.join(".memberBerries").join("data");
    if !user.exists() {
        if let Some(old) = legacy.filter(|l| l.join("memory.redb").is_file()) {
            return Ok(Resolved {
                root: old,
                source: Source::Legacy,
            });
        }
    }
    Ok(Resolved {
        root: user,
        source: Source::UserDefault,
    })
}

pub fn resolve_from_env() -> Result<Resolved, String> {
    resolve(
        env::var_os("MEMB_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        profile_folder(),
        local_folder(),
    )
}

/// An environment variable that holds an absolute path (empty or relative values count as unset:
/// memb never guesses a folder from them).
fn absolute_env(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// The variable that names the user's own folder here.
pub const PROFILE_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// The variables `memb uninstall` must be able to trust.
pub const PROFILE_VARS: &[&str] = if cfg!(windows) {
    &["USERPROFILE", "LOCALAPPDATA"]
} else {
    &["HOME"]
};

/// The user's own folder. Off Windows a home that is reached through a link (`/home` is one on
/// some systems) is taken by its real path, because memb refuses to write or delete through links.
fn profile_folder() -> Option<PathBuf> {
    let home = absolute_env(PROFILE_VAR)?;
    if cfg!(windows) {
        return Some(home);
    }
    Some(home.canonicalize().unwrap_or(home))
}

/// `%LOCALAPPDATA%`, which holds the data folder of old Windows versions of memb; nothing elsewhere.
fn local_folder() -> Option<PathBuf> {
    absolute_env("LOCALAPPDATA").filter(|_| cfg!(windows))
}

pub(crate) fn memb_home() -> Option<PathBuf> {
    profile_folder().map(|p| p.join(".memberBerries"))
}

fn legacy_folder() -> Option<PathBuf> {
    local_folder().map(|p| p.join("memberBerries"))
}

/// The only task names memb will register, re-point, start or unregister: exactly
/// `MemberBerriesDaemon`, or `MemberBerriesDaemon-` plus 1 to 40 ASCII letters, digits, `-` or
/// `_` (so tests and a second install can use their own). Anything else (spaces, wildcards,
/// path separators, quotes, `..`, look-alike letters, a longer name, someone else's task such as
/// `MembershipQA`) is refused before it can reach Task Scheduler or PowerShell.
pub fn valid_task_name(name: &str) -> Result<(), String> {
    let base = DEFAULT_TASK;
    let rest = if name.len() >= base.len()
        && name.is_char_boundary(base.len())
        && &name[..base.len()] == base
    {
        Some(&name[base.len()..])
    } else {
        None
    };
    let ok = match rest {
        Some("") => true,
        Some(r) => {
            r.len() >= 2
                && r.len() <= 41
                && r.starts_with('-')
                && r[1..]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }
        None => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "MEMB_DAEMON_TASK_NAME={name:?} is refused: the task name must be exactly MemberBerriesDaemon, or MemberBerriesDaemon- followed by 1 to 40 letters, digits, - or _ (memb never registers, re-points or removes any other task)"
        ))
    }
}

fn task_name() -> Result<String, String> {
    let name = match env::var_os("MEMB_DAEMON_TASK_NAME") {
        None => DEFAULT_TASK.to_owned(),
        Some(v) => v
            .into_string()
            .map_err(|_| "MEMB_DAEMON_TASK_NAME is not valid text; refused".to_string())?,
    };
    valid_task_name(&name)?;
    Ok(name)
}

/// Run a Task Scheduler script for one task. The name is validated first and passed as an
/// environment variable (never spliced into the script text).
fn task_ps(script: &str, name: &str) -> Result<(bool, String), String> {
    valid_task_name(name)?;
    ps(script, &[("MEMB_PS_TASK", name)])
}

/// Tests set this so no Task Scheduler or systemd call is made at all.
fn scheduler_off() -> bool {
    env::var("MEMB_NO_TASK_SETUP").ok().as_deref() == Some("1")
        || !cfg!(any(windows, target_os = "linux"))
}

// ---------------------------------------------------------------------------------------------
// Editing config.toml without losing its comments

type Getter = fn(&Config) -> String;

fn opt<T: ToString>(v: &Option<T>) -> String {
    v.as_ref()
        .map_or("(unset)".to_string(), ToString::to_string)
}

/// Every setting `memb config` can read and write, with its effective value. The Snowflake
/// table, the fixed curator thresholds and the curator backend are edited by hand.
const KEYS: &[(&str, Getter)] = &[
    ("storage.max_nodes", |c: &Config| {
        c.storage.max_nodes.to_string()
    }),
    ("scroll.capture", |c: &Config| c.scroll.capture.to_string()),
    ("scroll.max_messages", |c: &Config| {
        c.scroll.max_messages.to_string()
    }),
    ("scroll.retain_tail", |c: &Config| {
        c.scroll.retain_tail.to_string()
    }),
    ("scroll.min_prompt_chars", |c: &Config| {
        c.scroll.min_prompt_chars.to_string()
    }),
    ("scroll.dedup_reset_every_n_chunks", |c: &Config| {
        c.scroll.dedup_reset_every_n_chunks.to_string()
    }),
    ("scroll.ignore_dirs", |c: &Config| {
        format!(
            "[{}]",
            c.scroll
                .ignore_dirs
                .iter()
                .map(|d| format!("\"{d}\""))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }),
    ("embeddings.enabled", |c: &Config| {
        c.embeddings.enabled.to_string()
    }),
    ("embeddings.auto_download", |c: &Config| {
        c.embeddings.auto_download.to_string()
    }),
    ("embeddings.keep_loaded", |c: &Config| {
        c.embeddings.keep_loaded.to_string()
    }),
    ("embeddings.threads", |c: &Config| {
        opt(&c.embeddings.threads)
    }),
    ("embeddings.mrl_dim", |c: &Config| {
        opt(&c.embeddings.mrl_dim)
    }),
    ("embeddings.port", |c: &Config| opt(&c.embeddings.port)),
    ("embeddings.model_id", |c: &Config| {
        opt(&c.embeddings.model_id)
    }),
    ("embeddings.gemma_model_dir", |c: &Config| {
        opt(&c.embeddings.gemma_model_dir)
    }),
    ("curator.cli_command", |c: &Config| {
        c.curator.cli_command.clone()
    }),
    ("curator.fallback_command", |c: &Config| {
        opt(&c.curator.fallback_command)
    }),
    ("curator.fallback_command_2", |c: &Config| {
        opt(&c.curator.fallback_command_2)
    }),
    ("curator.fallback_command_3", |c: &Config| {
        opt(&c.curator.fallback_command_3)
    }),
    ("curator.protocol", |c: &Config| c.curator.protocol.clone()),
    ("curator.staging_ttl_days", |c: &Config| {
        c.curator.staging_ttl_days.to_string()
    }),
    ("curator.daemon_enabled", |c: &Config| {
        c.curator.daemon_enabled.to_string()
    }),
    ("curator.auto_apply", |c: &Config| {
        c.curator.auto_apply.to_string()
    }),
    ("curator.max_auto_edits", |c: &Config| {
        c.curator.max_auto_edits.to_string()
    }),
    ("curator.auto_apply_lessons", |c: &Config| {
        c.curator.auto_apply_lessons.to_string()
    }),
    ("curator.second_look", |c: &Config| {
        c.curator.second_look.to_string()
    }),
    ("scheduler.routine_wib_hour", |c: &Config| {
        c.scheduler.routine_wib_hour.to_string()
    }),
    ("scheduler.routine_wib_minute", |c: &Config| {
        c.scheduler.routine_wib_minute.to_string()
    }),
    ("scheduler.cooldown_hours", |c: &Config| {
        c.scheduler.cooldown_hours.to_string()
    }),
    ("scheduler.idle_sweep_hours", |c: &Config| {
        c.scheduler.idle_sweep_hours.to_string()
    }),
    ("scheduler.idle_sweep_min_messages", |c: &Config| {
        c.scheduler.idle_sweep_min_messages.to_string()
    }),
    ("scheduler.obsidian_mirror_dir", |c: &Config| {
        opt(&c.scheduler.obsidian_mirror_dir)
    }),
    ("retrieval.max_inject_tokens", |c: &Config| {
        c.retrieval.max_inject_tokens.to_string()
    }),
    ("retrieval.top_k", |c: &Config| {
        c.retrieval.top_k.to_string()
    }),
    ("retrieval.score_floor", |c: &Config| {
        opt(&c.retrieval.score_floor)
    }),
    ("retrieval.edge_boost", |c: &Config| {
        c.retrieval.edge_boost.to_string()
    }),
    ("retrieval.edge_fill", |c: &Config| {
        c.retrieval.edge_fill.to_string()
    }),
    ("retrieval.edge_text", |c: &Config| {
        c.retrieval.edge_text.to_string()
    }),
    ("pockets.enabled", |c: &Config| {
        c.pockets.enabled.to_string()
    }),
    ("pockets.allow_agent_create", |c: &Config| {
        c.pockets.allow_agent_create.to_string()
    }),
    ("pockets.allow_agent_delete", |c: &Config| {
        c.pockets.allow_agent_delete.to_string()
    }),
    ("pockets.off", |c: &Config| ids_literal(&c.pockets.off)),
    ("pockets.read_only", |c: &Config| {
        ids_literal(&c.pockets.read_only)
    }),
    ("pockets.trash_days", |c: &Config| {
        c.pockets.trash_days.to_string()
    }),
    ("backup.auto", |c: &Config| c.backup.auto.to_string()),
    ("backup.every_days", |c: &Config| {
        c.backup.every_days.to_string()
    }),
    ("backup.keep", |c: &Config| c.backup.keep.to_string()),
    ("backup.dir", |c: &Config| opt(&c.backup.dir)),
    ("backup.github", |c: &Config| opt(&c.backup.github)),
    ("backup.device", |c: &Config| opt(&c.backup.device)),
    ("attention.enabled", |c: &Config| {
        c.attention.enabled.to_string()
    }),
    ("attention.compact", |c: &Config| {
        c.attention.compact.to_string()
    }),
    ("attention.strikes", |c: &Config| {
        c.attention.strikes.to_string()
    }),
    ("attention.window", |c: &Config| {
        c.attention.window.to_string()
    }),
    ("attention.min_tokens", |c: &Config| {
        c.attention.min_tokens.to_string()
    }),
    ("web.enabled", |c: &Config| c.web.enabled.to_string()),
    ("web.port", |c: &Config| c.web.port.to_string()),
    ("web.require_key", |c: &Config| {
        c.web.require_key.to_string()
    }),
];

fn ids_literal(ids: &[String]) -> String {
    format!(
        "[{}]",
        ids.iter()
            .map(|d| format!("\"{d}\""))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Settings that were renamed: the old spelling is still accepted by `memb config` and in config.toml.
const KEY_ALIASES: &[(&str, &str)] = &[("storage.max_notes", "storage.max_nodes")];

fn canonical_key(key: &str) -> &str {
    KEY_ALIASES
        .iter()
        .find(|(old, _)| *old == key)
        .map_or(key, |(_, new)| new)
}

fn known_key(key: &str) -> Result<(), String> {
    if KEYS.iter().any(|(k, _)| *k == key) {
        Ok(())
    } else {
        Err(format!("unknown setting `{key}`; `memb config list` shows the settings memb can change (anything else is edited in config.toml by hand)"))
    }
}

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// `[table]` header on its own line (a trailing comment is allowed); `[[array]]` is not one.
fn header_of(line: &str) -> Option<String> {
    let t = line.trim_start();
    if !t.starts_with('[') || t.starts_with("[[") {
        return None;
    }
    let end = t.find(']')?;
    let rest = t[end + 1..].trim();
    if !(rest.is_empty() || rest.starts_with('#')) {
        return None;
    }
    Some(
        t[1..end]
            .split('.')
            .map(|p| p.trim())
            .collect::<Vec<_>>()
            .join("."),
    )
}

/// Does this line assign `name`? Returns the byte offset just after the `=` and its spaces.
fn assignment_of(line: &str, name: &str) -> Option<usize> {
    let t = line.trim_start();
    if t.starts_with('#') {
        return None;
    }
    let lead = line.len() - t.len();
    let rest = t.strip_prefix(name)?;
    let after = rest.trim_start();
    let eq = after.strip_prefix('=')?;
    let value_start = eq.len() - eq.trim_start().len();
    Some(lead + name.len() + (rest.len() - after.len()) + 1 + value_start)
}

/// Split `value   # comment` at the first `#` outside quotes. Values that continue on another
/// line (an unclosed `[` or quote) are refused: they are edited by hand.
fn split_value(rest: &str) -> Result<(&str, &str), String> {
    let (mut quote, mut depth) = (None::<char>, 0i32);
    let mut cut = rest.len();
    let mut prev = ' ';
    for (i, ch) in rest.char_indices() {
        match quote {
            Some(q) => {
                if ch == q && !(q == '"' && prev == '\\') {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '[' => depth += 1,
                ']' => depth -= 1,
                '#' => {
                    cut = i;
                    break;
                }
                _ => {}
            },
        }
        prev = ch;
    }
    if quote.is_some() || depth != 0 {
        return Err("this setting spans several lines; edit config.toml by hand".into());
    }
    let (value, comment) = rest.split_at(cut);
    Ok((value.trim_end(), comment))
}

/// Turn what the user typed into a TOML value: booleans, numbers, arrays and quoted strings
/// pass through, anything else becomes a quoted string.
pub fn to_literal(raw: &str) -> String {
    let t = raw.trim();
    let numeric = t.parse::<i64>().is_ok() || (t.contains('.') && t.parse::<f64>().is_ok());
    if t == "true"
        || t == "false"
        || numeric
        || t.starts_with('[')
        || t.starts_with('"')
        || t.starts_with('\'')
    {
        return t.to_owned();
    }
    format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Set `section.key` to `literal`, keeping every other line (and the trailing comment of the
/// replaced one). A missing key is inserted under its table; a missing table is appended.
pub fn set_key(text: &str, key: &str, literal: &str) -> Result<String, String> {
    // One setting is one line: a value with a line break could smuggle in another table or key.
    if literal.contains('\n') || literal.contains('\r') {
        return Err("a value cannot contain a line break".into());
    }
    let (table, name) = key
        .rsplit_once('.')
        .ok_or("settings are written as section.key, for example scroll.capture")?;
    let nl = newline_of(text);
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let mut current = String::new();
    let mut header_at = None;
    for i in 0..lines.len() {
        if let Some(h) = header_of(&lines[i]) {
            current = h;
            if current == table && header_at.is_none() {
                header_at = Some(i);
            }
            continue;
        }
        if current == table {
            if let Some(v) = assignment_of(&lines[i], name) {
                let new_line = {
                    let (_, comment) = split_value(&lines[i][v..])?;
                    let pad = if comment.is_empty() { "" } else { " " };
                    format!("{}{literal}{pad}{comment}", &lines[i][..v])
                };
                lines[i] = new_line;
                return Ok(join(&lines, nl));
            }
        }
    }
    match header_at {
        Some(at) => lines.insert(at + 1, format!("{name} = {literal}")),
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{table}]"));
            lines.push(format!("{name} = {literal}"));
        }
    }
    Ok(join(&lines, nl))
}

/// Remove `section.key` so the built-in default applies again. Absent: the text is unchanged.
pub fn unset_key(text: &str, key: &str) -> Result<String, String> {
    let (table, name) = key
        .rsplit_once('.')
        .ok_or("settings are written as section.key, for example scroll.capture")?;
    let nl = newline_of(text);
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let mut current = String::new();
    for i in 0..lines.len() {
        if let Some(h) = header_of(&lines[i]) {
            current = h;
            continue;
        }
        if current == table {
            if let Some(v) = assignment_of(&lines[i], name) {
                split_value(&lines[i][v..])?;
                lines.remove(i);
                return Ok(join(&lines, nl));
            }
        }
    }
    Ok(join(&lines, nl))
}

fn join(lines: &[String], nl: &str) -> String {
    let mut out = lines.join(nl);
    out.push_str(nl);
    out
}

/// What an owner command says after it leaves a `[pockets]` table in config.toml (T062 P5). A
/// memb from before pockets has a strict config reader and refuses any table it does not know, so
/// the generated file and the shipped example keep the table commented out, and only an owner
/// command that really needs a value writes it, with this sentence.
pub const OLDER_MEMB_CONFIG: &str =
    "A memb from before pockets refuses a config.toml that has a [pockets] table; remove the table (memb config unset pockets.<key> for each key in it) before you go back to one.";

/// The tables an older memb refuses, and the first version that knows each.
const NEWER_TABLES: &[(&str, &str)] = &[
    ("pockets", "pockets"),
    ("web", "0.52.0"),
    ("backup", "0.62.0"),
    ("attention", "0.64.0"),
];

/// The newer table a setting lives in.
fn newer_table(key: &str) -> Option<(&'static str, &'static str)> {
    let (table, _) = canonical_key(key).split_once('.')?;
    NEWER_TABLES.iter().copied().find(|(t, _)| *t == table)
}

/// What `config set` and `config unset` say about the table of a setting that is still in the file.
fn older_memb(key: &str) -> String {
    if canonical_key(key) == "backup.device" {
        return "A memb from before 0.66.1 refuses a config.toml that names backup.device; `memb config unset backup.device` before you go back to one.".into();
    }
    if canonical_key(key) == "attention.compact" {
        return "A memb from before 0.71.0 refuses a config.toml that names attention.compact; `memb config unset attention.compact` before you go back to one.".into();
    }
    match newer_table(key) {
        None | Some(("pockets", _)) => OLDER_MEMB_CONFIG.to_owned(),
        Some((t, since)) => format!("A memb from before {since} refuses a config.toml that has a [{t}] table; remove the table (memb config unset {t}.<key> for each key in it) before you go back to one."),
    }
}

/// Where `[table]` starts and ends (the index of its header and of the next header or the end).
fn table_span(lines: &[String], table: &str) -> Option<(usize, usize)> {
    let start = lines
        .iter()
        .position(|l| header_of(l).as_deref() == Some(table))?;
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, l)| header_of(l).is_some())
        .map_or(lines.len(), |(i, _)| i);
    Some((start, end))
}

fn split_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect();
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// Whether the text has an active `[table]` header.
pub fn has_table(text: &str, table: &str) -> bool {
    table_span(&split_lines(text), table).is_some()
}

/// Removes the header of `[table]` when no setting is left under it (only blank and comment
/// lines), so a file whose last `pockets.*` key was unset is readable by a memb from before
/// pockets again. A table that still holds a setting, or an absent one, is left as it is.
pub fn drop_empty_table(text: &str, table: &str) -> String {
    let nl = newline_of(text);
    let mut lines = split_lines(text);
    if let Some((start, end)) = table_span(&lines, table) {
        if lines[start + 1..end]
            .iter()
            .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
        {
            lines.remove(start);
            // The blank line that separated a last table from the one before it goes with it.
            if end == lines.len() + 1 && start > 0 && lines[start - 1].trim().is_empty() {
                lines.remove(start - 1);
            }
            return join(&lines, nl);
        }
    }
    text.to_owned()
}

/// The complete commented file memb writes on first run: the shipped example, with the
/// embedding model download switched on (the daily routine fetches it when none is installed).
pub fn generated_config() -> String {
    let text = set_key(EXAMPLE, "embeddings.auto_download", "true")
        .expect("the shipped example is well formed");
    if cfg!(windows) {
        return text;
    }
    // The commented example paths, as they are spelled here.
    text.replace(
        "%LOCALAPPDATA%\\\\memberBerries",
        "%HOME%/.memberBerries/data",
    )
    .lines()
    .map(|l| {
        let l = l.replace("%USERPROFILE%", "%HOME%");
        let path = l.contains("%HOME%");
        (if path {
            l.replace("\\\\", "/").replace('\\', "/")
        } else {
            l
        }) + "\n"
    })
    .collect()
}

/// A file memb writes with a fixed name (a marker, the temporary config) must not be written
/// through a link or into a folder that someone put in its place: refuse with a message.
fn plain_target(path: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(path).is_ok() && !is_plain_file(path) {
        return Err(format!(
            "{} exists and is not an ordinary file; refused",
            path.display()
        ));
    }
    Ok(())
}

/// Copy `from` to a NEW file `to` (never over an existing file or through a link).
fn save_copy(from: &Path, to: &Path) -> Result<(), String> {
    let bytes = std::fs::read(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    file.write_all(&bytes)
        .map_err(|e| format!("cannot write {}: {e}", to.display()))
}

/// Remove `path` only when it is an ordinary file (never a folder or a link; already gone is fine).
/// For files memb itself created in a data folder, which a user may have placed behind a junction
/// on purpose, so no boundary check is made here (unlike `remove_plain_file`, used for the program folder).
fn remove_own_file(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(_) if !is_plain_file(path) => Err(format!(
            "{} is not an ordinary file; left alone",
            path.display()
        )),
        Ok(_) => std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display())),
    }
}

fn write_marker(path: &Path, text: &str) -> Result<(), String> {
    plain_target(path)?;
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn write_atomically(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("toml.tmp");
    plain_target(&tmp)?;
    plain_target(path)?;
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", path.display())
    })
}

pub const CONFIG_USAGE: &str = "Usage: memb config list | memb config get <section.key> | memb config set <section.key> <value> | memb config unset <section.key> | memb config path";

/// `memb config ...`: validated reads and writes of config.toml. Returns the exit code.
/// Changes a list of pocket ids in config.toml (`pockets.off` or `pockets.read_only`) the way
/// `memb config set` does: the comments stay, the whole file must still be valid, and nothing is
/// written when it is not. `memb pocket disable`, `enable`, `read-only` and `read-write` use it.
///
/// The second value says whether config.toml has a `[pockets]` table afterwards (an empty list is
/// removed rather than written, and a table that is left with nothing in it goes with it, so the
/// file an older memb can read comes back when the last switch is undone).
pub fn edit_config_ids(
    root: &Path,
    key: &str,
    change: impl FnOnce(&mut Vec<String>),
) -> Result<(Vec<String>, bool), String> {
    let path = root.join("config.toml");
    let text = match std::fs::read(&path) {
        Ok(bytes) => {
            String::from_utf8(bytes).map_err(|_| "config.toml is not UTF-8".to_string())?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => generated_config(),
        Err(_) => return Err("config.toml cannot be read".to_string()),
    };
    let cfg = Config::parse(&text)?;
    let mut ids = match key {
        "pockets.off" => cfg.pockets.off.clone(),
        "pockets.read_only" => cfg.pockets.read_only.clone(),
        _ => return Err("not a list of pocket ids".into()),
    };
    change(&mut ids);
    ids.sort();
    ids.dedup();
    let edited = if ids.is_empty() {
        drop_empty_table(&unset_key(&text, key)?, "pockets")
    } else {
        set_key(&text, key, &ids_literal(&ids))?
    };
    Config::parse(&edited).map_err(|e| format!("{key} not changed: {e}"))?;
    std::fs::create_dir_all(root).map_err(|_| "cannot create the data folder".to_string())?;
    write_atomically(&path, &edited)?;
    Ok((ids, has_table(&edited, "pockets")))
}

fn read_config_text(root: &Path) -> Result<String, String> {
    match std::fs::read(root.join("config.toml")) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| "config.toml is not UTF-8".to_string()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(generated_config()),
        Err(_) => Err("config.toml cannot be read".to_string()),
    }
}

/// Every setting `memb config list` shows, with its effective value.
pub fn config_entries(root: &Path) -> Result<Vec<(String, String)>, String> {
    let cfg = Config::load(root)?;
    Ok(KEYS
        .iter()
        .map(|(key, get)| ((*key).to_string(), get(&cfg)))
        .collect())
}

/// The effective value of one setting, and the canonical key.
pub fn config_value(root: &Path, key: &str) -> Result<(String, String), String> {
    let key = canonical_key(key);
    known_key(key)?;
    let cfg = Config::load(root)?;
    let (_, get) = KEYS.iter().find(|(k, _)| *k == key).expect("checked");
    Ok((key.to_string(), get(&cfg)))
}

/// `memb config set`: the same checks and the same write (nothing written when `write` is false). Returns the key, its value as read back
/// and whether an older memb would refuse the file now.
pub fn config_set(
    root: &Path,
    key: &str,
    value: &str,
    write: bool,
) -> Result<(String, String, bool), String> {
    let path = root.join("config.toml");
    let key = canonical_key(key);
    known_key(key)?;
    // A line written under the old spelling is dropped first: both together would be a duplicate.
    let mut text = read_config_text(root)?;
    for (old, new) in KEY_ALIASES {
        if *new == key {
            text = unset_key(&text, old)?;
        }
    }
    let edited = set_key(&text, key, &to_literal(value))?;
    // The whole file must still be valid: a typo or an out-of-range value is refused with the
    // setting named and nothing is written.
    Config::parse(&edited).map_err(|e| format!("{key} not changed: {e}"))?;
    if write {
        std::fs::create_dir_all(root)
            .map_err(|e| format!("cannot create {}: {e}", root.display()))?;
        write_atomically(&path, &edited)?;
    }
    let cfg = Config::parse(&edited)?;
    let (_, get) = KEYS.iter().find(|(k, _)| *k == key).expect("checked");
    let older = newer_table(key).is_some_and(|(t, _)| has_table(&edited, t));
    Ok((key.to_string(), get(&cfg), older))
}

/// `memb config unset`: the setting goes back to its default. Returns the sentence and whether an
/// older memb would refuse the file now.
pub fn config_unset(root: &Path, key: &str, write: bool) -> Result<(String, bool), String> {
    let path = root.join("config.toml");
    let key = canonical_key(key);
    known_key(key)?;
    if !path.is_file() {
        return Ok((
            format!("{key}: nothing to unset (no config.toml; the default applies)"),
            false,
        ));
    }
    let mut edited = unset_key(&read_config_text(root)?, key)?;
    for (old, new) in KEY_ALIASES {
        if *new == key {
            edited = unset_key(&edited, old)?;
        }
    }
    if let Some((table, _)) = newer_table(key) {
        // The last key gone takes the table with it: an older memb reads the file again.
        edited = drop_empty_table(&edited, table);
    }
    Config::parse(&edited).map_err(|e| format!("{key} not changed: {e}"))?;
    if write {
        write_atomically(&path, &edited)?;
    }
    let older = newer_table(key).is_some_and(|(t, _)| has_table(&edited, t));
    Ok((format!("{key}: back to the default"), older))
}

/// A wait belongs to a place in the curator's chain, so a model that is put there would inherit the
/// one of the model before it. Where the store cannot be opened, says how to end it by hand.
fn forget_waits(root: &Path) {
    if !root.join("memory.redb").is_file() {
        return;
    }
    let done = memb_store::Store::open(root).and_then(|store| {
        (0..4).try_for_each(|slot| {
            store.with_db(|db| memb_curator::links::set_quota_backoff(db, slot, 0, 0))
        })
    });
    if done.is_err() {
        println!("A model that waits after a used-up quota or a refusal goes on waiting: the database is in use. `memb curate --retry-now` ends the wait.");
    }
}

pub fn run_config(root: &Path, args: &[String]) -> i32 {
    let path = root.join("config.toml");
    let effective = || Config::load(root);
    let result: Result<(), String> = (|| match args {
        [cmd] if cmd == "path" => {
            println!("{}", path.display());
            Ok(())
        }
        [cmd] if cmd == "list" => {
            let cfg = effective()?;
            for (key, get) in KEYS {
                println!("{key} = {}", get(&cfg));
            }
            Ok(())
        }
        [cmd, key] if cmd == "get" => {
            let key = canonical_key(key);
            known_key(key)?;
            let cfg = effective()?;
            let (_, get) = KEYS.iter().find(|(k, _)| *k == key).expect("checked");
            println!("{}", get(&cfg));
            Ok(())
        }
        [cmd, key, value] if cmd == "set" => {
            let (key, shown, older) = config_set(root, key, value, true)?;
            println!("{key} = {shown}");
            if crate::chain::KEYS.contains(&key.as_str()) {
                forget_waits(root);
                println!("The curator's chain, in the order it is tried:");
                for line in crate::chain::lines(&effective()?) {
                    println!("{line}");
                }
                println!("`memb curate --test` tries each of them on a made-up chat.");
            }
            if older {
                println!("{}", older_memb(&key));
            }
            Ok(())
        }
        [cmd, key] if cmd == "unset" => {
            let (message, older) = config_unset(root, key, true)?;
            println!("{message}");
            if crate::chain::KEYS.contains(&canonical_key(key)) {
                forget_waits(root);
            }
            if older {
                println!("{}", older_memb(key));
            }
            Ok(())
        }
        _ => Err(CONFIG_USAGE.to_string()),
    })();
    match result {
        Ok(()) => 0,
        Err(reason) if reason == CONFIG_USAGE => {
            eprintln!("{reason}");
            2
        }
        Err(reason) => {
            eprintln!("memb: config: {reason}");
            1
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Talking to Windows (Task Scheduler, user environment, processes)

fn ps(script: &str, vars: &[(&str, &str)]) -> Result<(bool, String), String> {
    if !cfg!(windows) {
        return Err("this step is only available on Windows".into());
    }
    let mut command = Command::new("powershell.exe");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .stdin(Stdio::null());
    for (k, v) in vars {
        command.env(k, v);
    }
    let out = command
        .output()
        .map_err(|e| format!("cannot run powershell: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok((out.status.success(), text.trim().to_owned()))
}

pub fn task_exists(name: &str) -> bool {
    if scheduler_off() {
        return false;
    }
    if !cfg!(windows) {
        return crate::systemd::exists(name);
    }
    task_ps("if (Get-ScheduledTask -TaskName $env:MEMB_PS_TASK -ErrorAction SilentlyContinue) { 'yes' } else { 'no' }", name)
        .map(|(_, text)| text.lines().any(|l| l.trim() == "yes"))
        .unwrap_or(false)
}

/// Copy this program to the stable folder and register (or re-point) the daemon task, then
/// start it unless `start` is false. Returns a one-line result.
pub fn ensure_task(start: bool) -> Result<String, String> {
    let name = task_name()?;
    if scheduler_off() {
        return Ok("skipped (no daemon task is used here)".into());
    }
    let bin = crate::stable_bin_dir()?;
    let (exe, changed) = crate::install_stable_exe(&bin)?;
    let start = start && env::var("MEMB_NO_TASK_START").ok().as_deref() != Some("1");
    if !cfg!(windows) {
        let home = absolute_env(PROFILE_VAR)
            .ok_or_else(|| format!("{PROFILE_VAR} is not set to an absolute folder"))?;
        let data_dir = env::var_os("MEMB_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        if let Some(dir) = data_dir.as_ref().filter(|d| !d.is_absolute()) {
            return Err(format!(
                "MEMB_DATA_DIR={} is not an absolute folder, so the daemon could not find it",
                dir.display()
            ));
        }
        let done =
            crate::systemd::install(&name, &exe, changed, start, &home, data_dir.as_deref())?;
        return Ok(format!(
            "{name} {done}, runs {} on the data folder {}",
            exe.display(),
            daemon_folder(&name)?.display()
        ));
    }
    let script = env::temp_dir().join(format!("memb-install-task-{}.ps1", std::process::id()));
    std::fs::write(&script, TASK_SCRIPT)
        .map_err(|e| format!("cannot write the task script: {e}"))?;
    let run = |extra: &[&str]| -> Result<(bool, String), String> {
        let out = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script)
            .arg("-ExePath")
            .arg(&exe)
            .arg("-TaskName")
            .arg(&name)
            .args(extra)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run powershell: {e}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok((out.status.success(), text.trim().to_owned()))
    };
    let registered = run(&[]).and_then(|(ok, text)| {
        if ok {
            Ok("registered".to_string())
        } else if text.contains("already exists") {
            run(&["-Repoint"]).and_then(|(ok, text)| {
                if ok {
                    Ok("re-pointed".to_string())
                } else {
                    Err(first_line(&text))
                }
            })
        } else {
            Err(first_line(&text))
        }
    });
    let _ = std::fs::remove_file(&script);
    let registered = registered?;
    let started = if start {
        match task_ps("Start-ScheduledTask -TaskName $env:MEMB_PS_TASK", &name) {
            Ok((true, _)) => "; started now (its console window is the daemon's log)",
            _ => "; starts at your next sign-in",
        }
    } else {
        "; starts at your next sign-in"
    };
    Ok(format!(
        "{name} {registered}, runs {}{started}",
        exe.display()
    ))
}

/// The data folder the daemon task serves: the one its service names (Linux), and otherwise the
/// user's default folder, because the task then runs memb with no data folder setting.
pub fn daemon_folder(name: &str) -> Result<PathBuf, String> {
    let (home, data_dir) = if !cfg!(windows) && task_exists(name) {
        crate::systemd::folders(name)
    } else {
        (None, None)
    };
    let home = home.map(|h| h.canonicalize().unwrap_or(h));
    resolve(data_dir, home.or_else(profile_folder), local_folder()).map(|r| r.root)
}

/// Whether the daemon task serves `root`. A page that reads another folder must not restart it.
pub fn daemon_serves(root: &Path) -> Result<(), String> {
    let served = daemon_folder(&task_name()?)?;
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    if same(root, &served) {
        Ok(())
    } else {
        Err("this inspector reads another data folder than the daemon's; open the inspector of that folder to restart the daemon".into())
    }
}

/// Stops the daemon of this data folder and starts it again through its scheduled task. The
/// daemon is found by its program (the stable copy memb installs for the task) and its `daemon`
/// argument, and stopped by process id; the task is ended first so the Task Scheduler does not
/// hold it. Nothing else is touched. Returns one sentence.
pub fn restart_daemon(root: &Path) -> Result<String, String> {
    daemon_serves(root)?;
    let name = task_name()?;
    if scheduler_off() {
        return Err("no daemon task is used here, so there is none to restart".into());
    }
    if !task_exists(&name) {
        return Err("memb has no daemon task here; `memb setup task` registers it".into());
    }
    if !cfg!(windows) {
        crate::systemd::restart(&name)?;
        return Ok(format!("the daemon was restarted (service {name})"));
    }
    let bin = crate::stable_bin_dir()?;
    let exe = bin.join("memb.exe");
    let exe = exe.to_string_lossy().to_string();
    // The daemon is chosen here, by its exact command line, not by a pattern in the script: a
    // `memb.exe search daemon` or any other process that merely ends in the word is not it.
    let (ok, listing) = ps(
        "Get-CimInstance Win32_Process -Filter \"Name='memb.exe'\" | ForEach-Object { ('{0}|{1}|{2}' -f $_.ProcessId, $_.ExecutablePath, $_.CommandLine) -replace '[\\r\\n]+', ' ' }",
        &[],
    )?;
    if !ok {
        return Err(first_line(&listing));
    }
    let ids: Vec<String> = daemon_pids(&listing, &exe)
        .iter()
        .map(u32::to_string)
        .collect();
    if ids.is_empty() && crate::monitor::daemon_running(root) == Some(true) {
        return Err("a daemon is running but memb could not tell which process it is; nothing was restarted".into());
    }
    let script = "Stop-ScheduledTask -TaskName $env:MEMB_PS_TASK -ErrorAction SilentlyContinue; \
        foreach ($id in ($env:MEMB_PS_PIDS -split ',' | Where-Object { $_ -match '^[0-9]+$' })) { Stop-Process -Id ([int]$id) -Force -ErrorAction SilentlyContinue }; \
        Start-Sleep -Seconds 2; \
        Start-ScheduledTask -TaskName $env:MEMB_PS_TASK";
    let (ok, text) = ps(
        script,
        &[("MEMB_PS_TASK", &name), ("MEMB_PS_PIDS", &ids.join(","))],
    )?;
    if !ok {
        return Err(first_line(&text));
    }
    if !ids.is_empty() {
        // The old daemon must have let go of its lock for the new one to start.
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
    Ok(format!(
        "the daemon was restarted (stopped {} process{}; task {name} started)",
        ids.len(),
        if ids.len() == 1 { "" } else { "es" }
    ))
}

/// The ids of the daemon processes in `listing` (lines `pid|exe path|command line`): the process
/// whose program is exactly `exe` and whose command line is that program, quoted or not, then the
/// one argument `daemon`, and nothing else.
pub fn daemon_pids(listing: &str, exe: &str) -> Vec<u32> {
    let quoted = format!("\"{exe}\" daemon");
    let bare = format!("{exe} daemon");
    listing
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '|');
            let pid = parts
                .next()?
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|p| *p > 0 && *p <= i32::MAX as u32)?;
            let path = parts.next()?.trim();
            let command = parts.next()?.trim();
            (path.eq_ignore_ascii_case(exe)
                && (command.eq_ignore_ascii_case(&quoted) || command.eq_ignore_ascii_case(&bare)))
            .then_some(pid)
        })
        .collect()
}

fn first_line(text: &str) -> String {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("failed")
        .trim()
        .to_owned()
}

// ---------------------------------------------------------------------------------------------
// User environment variables (the real ones, or a file for tests)

/// Test seam: a text file standing in for the user environment variables. It exists ONLY in
/// debug builds (which is what `cargo test` runs); a release binary has no such seam, so no
/// environment variable can make it read or rewrite a file here.
#[cfg(debug_assertions)]
fn fake_user_env() -> Option<std::ffi::OsString> {
    env::var_os("MEMB_FAKE_USER_ENV")
}

#[cfg(not(debug_assertions))]
fn fake_user_env() -> Option<std::ffi::OsString> {
    None
}

fn user_env_get(name: &str) -> Option<String> {
    if let Some(file) = fake_user_env() {
        let text = std::fs::read_to_string(file).ok()?;
        return text
            .lines()
            .find_map(|l| l.strip_prefix(&format!("{name}=")).map(str::to_owned));
    }
    if !cfg!(windows) {
        return None;
    }
    let (_, text) = ps(
        "[Environment]::GetEnvironmentVariable($env:MEMB_PS_NAME, 'User')",
        &[("MEMB_PS_NAME", name)],
    )
    .ok()?;
    Some(text).filter(|t| !t.is_empty())
}

fn user_env_remove(name: &str) -> Result<(), String> {
    if let Some(file) = fake_user_env() {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let kept: Vec<&str> = text
            .lines()
            .filter(|l| !l.starts_with(&format!("{name}=")))
            .collect();
        return std::fs::write(&file, kept.join("\n")).map_err(|e| e.to_string());
    }
    let (ok, text) = ps(
        "[Environment]::SetEnvironmentVariable($env:MEMB_PS_NAME, $null, 'User')",
        &[("MEMB_PS_NAME", name)],
    )?;
    if ok {
        Ok(())
    } else {
        Err(first_line(&text))
    }
}

// ---------------------------------------------------------------------------------------------
// First run

/// The one-time bootstrap. Runs only when memb chose its own per-user folder (no
/// `MEMB_DATA_DIR`, no old `%LOCALAPPDATA%` store) and has not run before there. Returns the
/// notice to print once. Never fails the command that triggered it: a step that did not work is
/// named in the notice and `memb setup` repairs it.
pub fn first_run_if_needed(r: &Resolved) -> Option<String> {
    keep_home_private(r);
    first_run_with(r, &LOCK_TIMING)
}

/// Nobody else may look into memb's own per-user folder. New files are private anyway (`umask`);
/// this is for a folder that was there before. One the user chose (`MEMB_DATA_DIR`) is left as it
/// is, `memb doctor` speaks up about it.
fn keep_home_private(r: &Resolved) {
    #[cfg(unix)]
    if r.source == Source::UserDefault {
        use std::os::unix::fs::PermissionsExt;
        let ours = |h: &&Path| h.ends_with(".memberBerries") && !is_link(h);
        let Some(home) = r.root.parent().filter(ours) else {
            return;
        };
        if std::fs::metadata(home).is_ok_and(|m| m.permissions().mode() & 0o777 != 0o700) {
            let _ = std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700));
        }
    }
    #[cfg(not(unix))]
    let _ = r;
}

/// How long a lock may sit before it counts as left behind by a run that died, and how long a
/// second starter waits for the first one. (Parameters so tests can use short times.)
struct LockTiming {
    stale: Duration,
    wait: Duration,
}

const LOCK_TIMING: LockTiming = LockTiming {
    stale: Duration::from_secs(180),
    wait: Duration::from_secs(20),
};

enum LockResult {
    /// This process holds the lock and may bootstrap.
    Held(LockGuard),
    /// The bootstrap finished while this process waited: nothing to do, the winner prints the notice.
    Done,
    /// Another process is still bootstrapping after the wait: do nothing (never block a host longer).
    Busy,
    Failed(String),
}

/// Removes the lock file on drop, but only if it is still the one this process wrote (a lock
/// taken over after a long stall belongs to its new owner).
struct LockGuard {
    path: PathBuf,
    token: String,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path)
            .map(|t| t == self.token)
            .unwrap_or(false)
        {
            let _ = remove_own_file(&self.path);
        }
    }
}

enum LockAge {
    /// The lock file is gone (the owner finished): try to take it.
    Missing,
    /// Older than the limit, or dated in the future, or with no readable time: left behind.
    Stale,
    Fresh,
}

/// How old the lock file at `path` is. A modification time in the future (a clock that was set
/// back, a copied file) counts as stale, never as fresh: otherwise such a lock would block every
/// start until someone deleted it by hand. A lock that is a folder or a link, or one that cannot
/// be inspected, is a loud error naming the path.
fn lock_state(path: &Path, stale: Duration) -> Result<LockAge, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(LockAge::Missing),
        Err(e) => {
            return Err(format!(
                "cannot inspect the lock file {}: {e}",
                path.display()
            ))
        }
    };
    if !meta.is_file() || is_link(path) {
        return Err(format!(
            "{} is a folder or a link, not a lock file; remove it and run memb again",
            path.display()
        ));
    }
    let Ok(modified) = meta.modified() else {
        return Ok(LockAge::Stale);
    };
    match SystemTime::now().duration_since(modified) {
        Ok(age) if age <= stale => Ok(LockAge::Fresh),
        Ok(_) | Err(_) => Ok(LockAge::Stale),
    }
}

fn take_lock(root: &Path, timing: &LockTiming) -> LockResult {
    let path = root.join(LOCK);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let token = format!("{} {nanos}", std::process::id());
    let deadline = Instant::now() + timing.wait;
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if file.write_all(token.as_bytes()).is_err() {
                    drop(file);
                    let _ = remove_own_file(&path);
                    return LockResult::Failed("cannot write the lock file".into());
                }
                return LockResult::Held(LockGuard { path, token });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if root.join(MARKER).is_file() {
                    return LockResult::Done;
                }
                match lock_state(&path, timing.stale) {
                    Err(reason) => return LockResult::Failed(reason),
                    // A lock left behind by a run that died: take it over. Every bootstrap step is
                    // idempotent, so even two processes taking over together do no harm.
                    Ok(LockAge::Stale) if remove_own_file(&path).is_ok() => continue,
                    Ok(LockAge::Missing) if Instant::now() < deadline => continue,
                    Ok(_) => {}
                }
                if Instant::now() >= deadline {
                    return LockResult::Busy;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                // Windows answers "access denied", not "exists", when a folder is in the lock's
                // place: say what is really in the way.
                if let Err(reason) = lock_state(&path, timing.stale) {
                    return LockResult::Failed(reason);
                }
                return LockResult::Failed(e.to_string());
            }
        }
    }
}

fn first_run_with(r: &Resolved, timing: &LockTiming) -> Option<String> {
    if r.source != Source::UserDefault || env::var("MEMB_NO_FIRST_RUN").ok().as_deref() == Some("1")
    {
        return None;
    }
    if r.root.join(MARKER).is_file() {
        return None;
    }
    if let Err(e) = std::fs::create_dir_all(&r.root) {
        return Some(format!(
            "memb: first run could not create {}: {e}; run `memb setup` after fixing that",
            r.root.display()
        ));
    }
    // One process bootstraps at a time. A process that loses the race waits for the winner and
    // prints nothing: the winner prints the notice (once).
    let _lock = match take_lock(&r.root, timing) {
        LockResult::Held(guard) => guard,
        LockResult::Done => return None,
        LockResult::Busy => {
            return Some(format!(
                "memb: another memb process has been setting up {0} for more than {1} s; continuing without waiting for it (if no other memb is running, delete {0}{3}{2} and run memb again)",
                r.root.display(),
                timing.wait.as_secs(),
                LOCK,
                std::path::MAIN_SEPARATOR
            ));
        }
        LockResult::Failed(e) => {
            return Some(format!("memb: first run could not take its lock in {}: {e}; run `memb setup` after fixing that", r.root.display()));
        }
    };
    if r.root.join(MARKER).is_file() {
        return None; // another process finished while this one waited
    }
    let resumed = r.root.join(STARTED).is_file();
    // A folder that already holds memb's data and was never started by a bootstrap was set up
    // before the bootstrap existed (or by hand): it is an existing install, and a host may start
    // memb in an environment that does not carry MEMB_DATA_DIR, so nothing here may touch it. No
    // program copy, no daemon exe moved aside, no task registered, re-pointed or started, no
    // config written. Only the marker goes in (so this runs once) and one short notice says what
    // the defaults now are. (A folder interrupted by an OLDER memb, which wrote no started
    // marker, looks like this too: `memb setup all` finishes it.)
    if !resumed && (r.root.join("memory.redb").is_file() || r.root.join("config.toml").is_file()) {
        if write_marker(&r.root.join(MARKER), "existing").is_err() {
            return None;
        }
        return Some(format!(
            "memb: {} already holds memb data (it was set up before first run existed). Nothing was changed there except a marker file: no program copy, no daemon task, no config.\n  - defaults now: session capture is ON and daily curation is ON when agy or codex is found (off: `memb config set scroll.capture false`, `memb config set curator.daemon_enabled false`; per session: MEMB_NO_MEMORY=1)\n  - to register or repair the daemon task yourself: `memb setup task`; to finish a full set-up: `memb setup all`; to remove everything memb put on this machine: `memb uninstall`",
            r.root.display()
        ));
    }
    // The started marker goes in FIRST, so a run that dies half way is finished by the next one.
    if let Err(e) = write_marker(&r.root.join(STARTED), "1") {
        return Some(format!("memb: first run could not write its marker in {}: {e}; run `memb setup` after fixing that", r.root.display()));
    }
    let mut lines = vec![if resumed {
        format!(
            "memb first run: finished the set-up of {} that an earlier run did not complete",
            r.root.display()
        )
    } else {
        format!("memb first run: set up {}", r.root.display())
    }];
    let config = r.root.join("config.toml");
    if config.exists() {
        // Only a resumed run can meet a config it did not write itself. Never overwrite what a
        // user may have written; replace a file that is empty, or that is a cut-off beginning of
        // the generated file (a write an older memb did not finish), and say so.
        if resumed {
            let full = generated_config();
            match std::fs::read_to_string(&config) {
                Ok(text) if text.trim().is_empty() => match write_atomically(&config, &full) {
                    Ok(()) => lines.push("  - config.toml was empty: wrote a complete one with every setting and its default".into()),
                    Err(e) => lines.push(format!("  - config.toml is empty and could not be rewritten ({e}); run `memb setup config`")),
                },
                Ok(text) => match Config::load(&r.root) {
                    Ok(_) => lines.push("  - config.toml was already there, is valid and is kept".into()),
                    Err(_) if text.len() < full.len() && full.starts_with(&text) => {
                        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                        let copy = r.root.join(format!("config.toml.bad-{secs}"));
                        match save_copy(&config, &copy).and_then(|_| write_atomically(&config, &full)) {
                            Ok(()) => lines.push(format!("  - config.toml was cut short by an interrupted write: kept a copy as {} and wrote a complete one", copy.display())),
                            Err(e) => lines.push(format!("  - config.toml was cut short and could not be replaced ({e}); fix it or run `memb setup config`")),
                        }
                    }
                    Err(reason) => lines.push(format!("  - config.toml is NOT valid and was left as it is: {reason}. memb commands stop until it is fixed (`memb config list` shows what is read), or move it away and run `memb setup config`")),
                },
                Err(e) => lines.push(format!("  - config.toml cannot be read ({e}) and was left as it is; fix it or move it away and run `memb setup config`")),
            }
        }
    } else {
        match write_atomically(&config, &generated_config()) {
            Ok(()) => lines.push("  - wrote config.toml with every setting and its default".into()),
            Err(e) => lines.push(format!(
                "  - could not write config.toml ({e}); run `memb setup config`"
            )),
        }
    }
    let owner = memb_store::Store::open(&r.root).and_then(|s| s.owner_topic());
    if let Err(e) = owner {
        lines.push(format!(
            "  - the topic About Owner could not be made ({e}); the daemon tries again when it starts"
        ));
    }
    lines.push("  - session capture is ON: the host hooks record your conversations in this folder (off: `memb config set scroll.capture false`; per session: MEMB_NO_MEMORY=1)".into());
    lines.push("  - daily curation is ON when agy, opencode, claude or a configured program is found: it reads the conversation text with its model and proposes nodes, and every proposal waits for your approval (off: `memb config set curator.daemon_enabled false`)".into());
    lines.push("  - in Claude Code memb gives each chat a few lessons and sees whether they are followed; a chat over 100,000 tokens in which half of them are broken is compacted by itself (only count: `memb config set attention.compact false`; what it saw: `memb attention report`; off: `memb config set attention.enabled false`)".into());
    lines.push("  - the daemon downloads the model for searching by meaning (207 MB) when it starts, loads it and keeps it loaded, about 290 MB of memory (to load it only when a search needs it: `memb config set embeddings.keep_loaded false`; no download: `memb config set embeddings.auto_download false`)".into());
    match ensure_task(true) {
        Ok(result) => lines.push(format!("  - daemon task: {result}")),
        Err(e) => lines.push(format!(
            "  - daemon task not set up ({e}); run `memb setup task`"
        )),
    }
    lines.push("  - to remove everything memb put on this machine: `memb uninstall`".into());
    let _ = write_marker(&r.root.join(MARKER), "1");
    Some(lines.join("\n"))
}

// ---------------------------------------------------------------------------------------------
// memb setup

pub const SETUP_USAGE: &str = "Usage: memb setup [status] | memb setup config | memb setup task [--no-start] | memb setup model | memb setup migrate | memb setup all";

fn model_installed(root: &Path) -> bool {
    root.join("models").join("embeddinggemma-2").is_dir()
}

pub fn run_setup(r: &Resolved, args: &[String]) -> i32 {
    keep_home_private(r);
    let root = &r.root;
    let result: Result<(), String> = (|| match args.first().map(String::as_str) {
        None | Some("status") if args.len() <= 1 => {
            let cfg = Config::load(root);
            println!("data folder: {} ({})", root.display(), match r.source {
                Source::Env => "MEMB_DATA_DIR",
                Source::UserDefault => "memb's per-user folder",
                Source::Legacy => "the old %LOCALAPPDATA% folder; `memb setup migrate` copies it to the per-user folder",
            });
            println!(
                "config:      {} ({})",
                root.join("config.toml").display(),
                if root.join("config.toml").is_file() {
                    "present"
                } else {
                    "absent: defaults apply"
                }
            );
            match &cfg {
                Ok(cfg) => {
                    println!(
                        "capture:     {}",
                        if crate::capture_enabled_for(cfg.scroll.capture) {
                            "on"
                        } else {
                            "off"
                        }
                    );
                    println!(
                        "curation:    daemon {}, auto-apply {}",
                        if cfg.curator.daemon_enabled {
                            "on"
                        } else {
                            "off"
                        },
                        if cfg.curator.auto_apply { "on" } else { "off" }
                    );
                }
                Err(e) => println!("config:      INVALID: {e}"),
            }
            println!(
                "model:       {}",
                if model_installed(root) {
                    "installed"
                } else {
                    "not installed (`memb setup model`)"
                }
            );
            match task_name() {
                Ok(name) => println!(
                    "daemon task: {name} {}",
                    if scheduler_off() {
                        "(not checked here)"
                    } else if task_exists(&name) {
                        "registered"
                    } else {
                        "not registered (`memb setup task`)"
                    }
                ),
                Err(e) => println!("daemon task: {e}"),
            }
            Ok(())
        }
        Some("config") if args.len() == 1 => {
            std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
            let path = root.join("config.toml");
            if path.exists() {
                println!("config.toml already exists; `memb config list` shows its settings");
            } else {
                std::fs::write(&path, generated_config()).map_err(|e| e.to_string())?;
                println!("wrote {}", path.display());
            }
            Ok(())
        }
        Some("task") if args.len() == 1 || (args.len() == 2 && args[1] == "--no-start") => {
            println!("{}", ensure_task(args.len() == 1)?);
            Ok(())
        }
        Some("model") if args.len() == 1 => {
            std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
            match crate::models::run(root, &["install".to_string()]) {
                0 => Ok(()),
                _ => Err("the model install did not finish (see above)".into()),
            }
        }
        Some("migrate") if args.len() == 1 => migrate(r),
        Some("all") if args.len() == 1 => {
            std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
            let path = root.join("config.toml");
            if !path.exists() {
                std::fs::write(&path, generated_config()).map_err(|e| e.to_string())?;
                println!("wrote {}", path.display());
            }
            match ensure_task(true) {
                Ok(line) => println!("{line}"),
                Err(e) => eprintln!("memb: setup: daemon task not set up: {e}"),
            }
            match crate::models::run(root, &["install".to_string()]) {
                0 => Ok(()),
                _ => Err("the model install did not finish (see above)".into()),
            }
        }
        _ => Err(SETUP_USAGE.to_string()),
    })();
    match result {
        Ok(()) => 0,
        Err(reason) if reason == SETUP_USAGE => {
            eprintln!("{reason}");
            2
        }
        Err(reason) => {
            eprintln!("memb: setup: {reason}");
            1
        }
    }
}

/// Copy the old `%LOCALAPPDATA%` store (database, config.toml, models) into the per-user
/// folder. Never overwrites a database there and leaves the old folder untouched.
fn migrate(r: &Resolved) -> Result<(), String> {
    let old = legacy_folder().ok_or("there is no old data folder on this system")?;
    let home = memb_home().ok_or(format!("no {PROFILE_VAR}"))?.join("data");
    if !old.join("memory.redb").is_file() {
        return Err(format!(
            "nothing to migrate: {} holds no memory.redb",
            old.display()
        ));
    }
    if home.join("memory.redb").exists() {
        return Err(format!(
            "{} already holds a database; nothing was copied",
            home.display()
        ));
    }
    let _ = r;
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    for name in ["memory.redb", "config.toml"] {
        let from = old.join(name);
        if from.is_file() && !home.join(name).exists() {
            std::fs::copy(&from, home.join(name))
                .map_err(|e| format!("cannot copy {name}: {e}"))?;
        }
    }
    let models = old.join("models");
    if models.is_dir() {
        copy_dir(&models, &home.join("models"))?;
    }
    println!("Copied the store from {} to {}. The old folder is untouched (`memb uninstall` removes it). Restart every host and the daemon so they use the new folder.", old.display(), home.display());
    println!("The secrets folder is not copied; a Snowflake key_file in config.toml still points where you put the key.");
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if !target.exists() {
            std::fs::copy(entry.path(), &target)
                .map_err(|e| format!("cannot copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// memb uninstall
//
// The rules that keep it from deleting anything that is not memb's. They are enforced by ONE
// path-safety layer (the next section); every comparison and every delete in `uninstall` goes
// through it:
//  * USERPROFILE and LOCALAPPDATA (Linux: HOME) must be set to absolute folders without `..`,
//    otherwise it refuses;
//  * every path is normalised first (`.`/`..` resolved, trailing separators and `\\?\` removed,
//    compared case-insensitively on Windows and exactly elsewhere) and, where it exists, also compared by its canonical form;
//  * it never deletes a drive root, the profile folder, the current folder or any folder that
//    contains either of them (by either form);
//  * it never follows a symbolic link or junction and never joins anything onto one: a link
//    inside a memb folder is removed as a link (what it points to is left alone); a link on the
//    way to a path it is about to delete makes it refuse that path;
//  * it removes a user environment variable only when `MEMB_DATA_DIR` points into the folders
//    being deleted (both forms agree), or with `--also-env` for the variables in `ALSO_ENV`
//    (`MEMB_SCROLL_CAPTURE`, `MEMB_NO_MEMORY`, `MEMB_OFF`, `MEMB_POCKETS`, `MEMB_POCKET_OFF`;
//    memb never writes them, so otherwise they are only listed);
//  * a data folder outside memb's own folders is left unless it is a plain folder (not a link,
//    no link on the way), holds memb's own files and `--data-dir-too` is given; then only memb's
//    own files in it are removed.

pub const UNINSTALL_USAGE: &str = "Usage: memb uninstall [--yes] [--also-env] [--data-dir-too]   (without --yes it only lists what would be removed)";

/// The files and folders memb itself creates in a data folder.
const OWN_ENTRIES: [&str; 13] = [
    "memory.redb",
    "config.toml",
    "config.toml.tmp",
    "kb.version",
    "store.lock",
    "store.queue",
    MARKER,
    STARTED,
    LOCK,
    "models",
    "curator-sandbox",
    // T062: the custom pockets (each a folder with its own store, and `.trash`) and the form registry.
    "pockets",
    "forms",
];

/// The variables `--also-env` removes from the user environment: the ones memb reads and never
/// writes. `MEMB_DATA_DIR` is handled on its own (removed when it points into a removed folder).
const ALSO_ENV: [&str; 5] = [
    "MEMB_SCROLL_CAPTURE",
    "MEMB_NO_MEMORY",
    "MEMB_OFF",
    "MEMB_POCKETS",
    "MEMB_POCKET_OFF",
];

/// What the data folder holds besides the Memory Pocket, counted from folder names and the form
/// registry (no pocket is opened, no node is read), so the plan can say what goes with it.
#[derive(Debug, Default, PartialEq, Eq, Clone)]
pub struct PocketCounts {
    pub pockets: usize,
    pub trash: usize,
    pub forms: usize,
    /// The pockets folder, the trash or the registry could not be read as plain folders (a link
    /// is removed as a link, never followed).
    pub unreadable: bool,
}

impl PocketCounts {
    pub fn is_empty(&self) -> bool {
        self.pockets == 0 && self.trash == 0 && self.forms == 0 && !self.unreadable
    }

    fn line(&self) -> String {
        let mut parts = vec![
            format!(
                "{} custom pocket{}",
                self.pockets,
                if self.pockets == 1 { "" } else { "s" }
            ),
            format!("{} in the pocket trash", self.trash),
            format!(
                "{} custom form{}",
                self.forms,
                if self.forms == 1 { "" } else { "s" }
            ),
        ];
        if self.unreadable {
            parts.push("a pockets or forms folder that is not a plain folder (a link there is removed as a link, never followed)".into());
        }
        parts.join(", ")
    }
}

/// Counts the custom pockets, the trash entries and the custom forms of the data folder `root`.
pub fn count_pockets(root: &Path) -> PocketCounts {
    let mut c = PocketCounts::default();
    match memb_store::pocket_ids(root) {
        Ok(ids) => c.pockets = ids.len(),
        Err(_) => c.unreadable = true,
    }
    match memb_store::trash_entries(root) {
        Ok(entries) => c.trash = entries.len(),
        Err(_) => c.unreadable = true,
    }
    match memb_forms::Registry::at(root).and_then(|r| r.list()) {
        Ok(forms) => c.forms = forms.iter().filter(|f| !f.builtin).count(),
        Err(_) => c.unreadable = true,
    }
    c
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub task: Option<String>,
    /// The data folder the daemon serves when it is none of those this plan speaks about.
    pub task_folder: Option<PathBuf>,
    /// User variables that will be removed.
    pub vars: Vec<(String, String)>,
    /// Variables that exist but memb did not set or that point elsewhere: listed, not removed.
    pub foreign_vars: Vec<(String, String)>,
    pub home: Option<PathBuf>,
    pub legacy: Option<PathBuf>,
    /// Folders named `secrets` inside the folders above: they may hold the user's own files
    /// (the Snowflake key), so they need their own confirmation.
    pub secrets: Vec<PathBuf>,
    /// A data folder outside the two folders above (MEMB_DATA_DIR): the normalised folder, and
    /// whether it may be touched (a plain folder that holds memb's own files). Only removed with
    /// `--data-dir-too`, and then only those files.
    pub custom: Option<(PathBuf, bool)>,
    /// Why a custom data folder is not touched, when that is more than "holds none of memb's files".
    pub custom_node: Option<String>,
    /// " (MEMB_DATA_DIR)" when the custom folder came from that variable, else empty (for example
    /// when the default per-user data folder is itself a link).
    pub custom_label: String,
    /// The custom pockets, trash entries and forms in the data folder that goes with the folders
    /// (or, for a data folder outside them, with `--data-dir-too`).
    pub counts: PocketCounts,
    /// The data folder is inside the folders above, so `counts` go with them.
    pub counts_inside: bool,
}

// ---- the path-safety layer ------------------------------------------------------------------

/// `\\?\C:\x` becomes `C:\x`, `\\?\UNC\s\x` becomes `\\s\x`, and `/` becomes `\` on Windows.
fn strip_verbatim(s: &str) -> String {
    if !cfg!(windows) {
        return s.to_owned();
    }
    let s = s.replace('/', "\\");
    if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
        rest.to_owned()
    } else {
        s
    }
}

/// The path with `.` and `..` resolved lexically and no trailing separator, or `None` when it is
/// not absolute or a `..` would climb above its root. The result has no `..` in it.
fn lexnorm(p: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let path = if cfg!(windows) {
        PathBuf::from(strip_verbatim(&p.display().to_string()))
    } else {
        p.to_path_buf()
    };
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for c in path.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return None;
                }
                out.pop();
                depth -= 1;
            }
            Component::Normal(n) => {
                out.push(n);
                depth += 1;
            }
        }
    }
    if out.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(out)
}

/// The path as text to compare. Off Windows a name need not be valid UTF-8, and `display` would
/// show any two such names alike: each invalid byte is written out behind a NUL, which no path can
/// contain. Never shown to the user as it is (see `shown`).
fn path_text(p: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut text = String::new();
        for chunk in p.as_os_str().as_bytes().utf8_chunks() {
            text.push_str(chunk.valid());
            for byte in chunk.invalid() {
                text.push_str(&format!("\0{byte:02x}"));
            }
        }
        text
    }
    #[cfg(not(unix))]
    p.display().to_string()
}

/// A comparison key as the user may see it.
fn shown(key: &str) -> String {
    key.replace('\0', "\\x")
}

/// Windows folder names differ only by more than case; elsewhere `Data` and `data` are two folders.
fn fold(s: &str) -> String {
    if cfg!(windows) {
        s.to_lowercase().trim_end_matches('\\').to_owned()
    } else {
        s.trim_end_matches('/').to_owned()
    }
}

/// The comparison key of the normalised path: no trailing separator, lower case on Windows.
fn lexkey(p: &Path) -> Option<String> {
    lexnorm(p).map(|n| fold(&path_text(&n)))
}

/// The comparison key of the canonical (real) form, when the path exists.
fn canon_key(p: &Path) -> Option<String> {
    std::fs::canonicalize(p)
        .ok()
        .map(|c| fold(&strip_verbatim(&path_text(&c))))
}

fn key_inside(path: &str, parent: &str) -> bool {
    path == parent
        || path
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with(std::path::MAIN_SEPARATOR))
}

/// Every form of this path used by the "refuse" checks: normalised, and canonical if different.
/// A path that cannot be normalised contributes its folded text, so it is still compared.
fn forms(p: &Path) -> Vec<String> {
    let mut v = vec![lexkey(p).unwrap_or_else(|| fold(&strip_verbatim(&path_text(p))))];
    if let Some(c) = canon_key(p) {
        if !v.contains(&c) {
            v.push(c);
        }
    }
    v
}

/// Is `path` inside (or equal to) `parent` in ANY form? Used to refuse: it errs towards "yes".
fn inside_any(path: &Path, parent: &Path) -> bool {
    let parents = forms(parent);
    forms(path)
        .iter()
        .any(|f| parents.iter().any(|q| key_inside(f, q)))
}

/// Is `path` inside (or equal to) `parent` in the normalised form AND, when it exists, in the
/// canonical form too? Used to decide "ours": it errs towards "no".
fn inside_all(path: &Path, parent: &Path) -> bool {
    let (Some(a), Some(b)) = (lexkey(path), lexkey(parent)) else {
        return false;
    };
    if !key_inside(&a, &b) {
        return false;
    }
    if std::fs::symlink_metadata(path).is_ok() {
        return match (canon_key(path), canon_key(parent)) {
            (Some(c), Some(d)) => key_inside(&c, &d),
            _ => false,
        };
    }
    true
}

/// Is this the same path in the normalised form?
fn same_lex(a: &Path, b: &Path) -> bool {
    matches!((lexkey(a), lexkey(b)), (Some(x), Some(y)) if x == y)
}

fn inside_lex(path: &Path, parent: &Path) -> bool {
    matches!((lexkey(path), lexkey(parent)), (Some(x), Some(y)) if key_inside(&x, &y))
}

/// Is this path itself a symbolic link or a junction (any reparse point)? It is never followed.
fn is_link(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(crate) fn is_plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.is_file() && !is_link(path))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------------------------
// The stable program folder: every file operation of `install_stable_exe` goes through here, so
// it has the same rules as uninstall (a link is never followed, nothing outside the folder is
// touched, no folder is ever deleted).

/// Is `p` an ordinary folder that is not a link and is not reached through one?
fn check_plain_folder(p: &Path) -> Result<(), String> {
    if is_link(p) {
        return Err(format!(
            "{} is a link (a junction or symbolic link); refused",
            p.display()
        ));
    }
    if let (Some(real), Some(lex)) = (canon_key(p), lexkey(p)) {
        if real != lex {
            return Err(format!(
                "{} is reached through a link or alias (it really is {}); refused",
                p.display(),
                shown(&real)
            ));
        }
    }
    if !p.is_dir() {
        return Err(format!("{} is not a folder; refused", p.display()));
    }
    Ok(())
}

/// Make sure the stable program folder exists and is an ordinary folder: absolute, no `..`, not a
/// link, not behind one (the nearest folder that exists is checked before anything is created,
/// the folder itself after).
pub(crate) fn prepare_bin_dir(bin: &Path) -> Result<(), String> {
    let Some(norm) = lexnorm(bin) else {
        return Err(format!(
            "{} is not an absolute path, or its `..` cannot be resolved; refused",
            bin.display()
        ));
    };
    let mut probe = norm.clone();
    while std::fs::symlink_metadata(&probe).is_err() {
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => break,
        }
    }
    check_plain_folder(&probe)?;
    std::fs::create_dir_all(&norm).map_err(|e| format!("cannot create {}: {e}", norm.display()))?;
    check_plain_folder(&norm)
}

/// Remove one ordinary file inside `boundary`. A folder, a link, or anything outside the boundary
/// is refused with a message; a file that is already gone is fine.
pub(crate) fn remove_plain_file(boundary: &Path, path: &Path) -> Result<(), String> {
    guard(boundary, path)?;
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
        Ok(_) if !is_plain_file(path) => {
            return Err(format!(
                "{} is not an ordinary file; left alone",
                path.display()
            ))
        }
        Ok(_) => {}
    }
    std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Rename inside `boundary`; both ends must pass the guard and an existing source must be an
/// ordinary file. (Renaming a link would only move the link, but nothing here ever needs to.)
pub(crate) fn guarded_rename(boundary: &Path, from: &Path, to: &Path) -> Result<(), String> {
    guard(boundary, from)?;
    guard(boundary, to)?;
    if !is_plain_file(from) {
        return Err(format!(
            "{} is not an ordinary file; refused",
            from.display()
        ));
    }
    if std::fs::symlink_metadata(to).is_ok() && !is_plain_file(to) {
        return Err(format!(
            "{} exists and is not an ordinary file; refused",
            to.display()
        ));
    }
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

/// Copy a program to `to` inside `boundary`; `to` must not exist as a folder or link (the copy
/// would be written through it).
pub(crate) fn guarded_copy(boundary: &Path, from: &Path, to: &Path) -> Result<(), String> {
    guard(boundary, to)?;
    if std::fs::symlink_metadata(to).is_ok() && !is_plain_file(to) {
        return Err(format!(
            "{} exists and is not an ordinary file; refused",
            to.display()
        ));
    }
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Is `file` exactly `<name>.old.<digits>` (`Some(false)`) or `<name>.new.<digits>` (`Some(true)`)?
pub(crate) fn exe_leftover(name: &str, file: &str) -> Option<bool> {
    let rest = file.strip_prefix(name)?.strip_prefix('.')?;
    let (kind, pid) = rest.split_once('.')?;
    if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match kind {
        "old" => Some(false),
        "new" => Some(true),
        _ => None,
    }
}

/// Refuse any target that is not an absolute, ordinary folder to delete: a drive root, the
/// profile folder, the current folder, or a folder that contains the profile or the current folder.
fn check_target(target: &Path, profile: &Path, cwd: &Path) -> Result<(), String> {
    let shown = target.display();
    let Some(norm) = lexnorm(target) else {
        return Err(format!(
            "{shown} is not an absolute path, or its `..` cannot be resolved"
        ));
    };
    if norm.parent().is_none() {
        return Err(format!("{shown} is a drive root"));
    }
    let tforms = forms(target);
    if forms(profile).iter().any(|f| tforms.contains(f)) {
        return Err(format!("{shown} is your profile folder"));
    }
    if inside_any(profile, target) {
        return Err(format!("{shown} contains your profile folder"));
    }
    if inside_any(cwd, target) {
        return Err(format!(
            "{shown} is, or contains, the current folder; change to another folder first"
        ));
    }
    Ok(())
}

/// The mount points in the text of `/proc/self/mountinfo`: the fifth word of each line, in which a
/// space, tab, line break or backslash is written as its octal number.
#[cfg(target_os = "linux")]
fn mount_points(mountinfo: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    mountinfo
        .split(|b| *b == b'\n')
        .filter_map(|line| line.split(|b| *b == b' ').nth(4))
        .map(|word| {
            let mut path = Vec::new();
            let mut rest = word;
            while let Some((first, after)) = rest.split_first() {
                let octal = after
                    .get(..3)
                    .filter(|_| *first == b'\\')
                    .and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
                path.push(octal.unwrap_or(*first));
                rest = if octal.is_some() { &after[3..] } else { after };
            }
            PathBuf::from(std::ffi::OsString::from_vec(path))
        })
        .collect()
}

/// Refuses a folder that another folder or disk is mounted on or in: emptying it would empty that
/// one too. A folder of the same disk can be mounted (a bind mount), so the device numbers do not
/// tell; the list of mounts does.
fn check_no_mount(folder: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if is_link(folder) || std::fs::symlink_metadata(folder).is_err() {
            return Ok(()); // a link goes as a link
        }
        let real = folder
            .canonicalize()
            .map_err(|e| format!("{}: {e}", folder.display()))?;
        let mounts = std::fs::read("/proc/self/mountinfo").map_err(|e| {
            format!(
                "cannot read /proc/self/mountinfo ({e}) to see whether something is mounted in {}",
                folder.display()
            )
        })?;
        if let Some(mount) = mount_points(&mounts).iter().find(|m| m.starts_with(&real)) {
            return Err(format!(
                "something is mounted at {}, and deleting {} would delete what is in it; unmount it first",
                mount.display(),
                folder.display()
            ));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = folder;
    Ok(())
}

/// May `path` be deleted as part of `boundary`? It must be inside the boundary (normalised, and
/// canonical when it exists), the boundary must not be a link, and no link may lie on the way
/// between the boundary and the path. The path itself may be a link: it is then removed as one.
fn guard(boundary: &Path, path: &Path) -> Result<(), String> {
    let (Some(nb), Some(np)) = (lexnorm(boundary), lexnorm(path)) else {
        return Err(format!(
            "{} cannot be normalised (relative, or a `..` that leaves its drive); refused",
            path.display()
        ));
    };
    if !inside_lex(&np, &nb) {
        return Err(format!(
            "{} is outside {}; refused",
            np.display(),
            nb.display()
        ));
    }
    if !same_lex(&np, &nb) {
        if is_link(&nb) {
            return Err(format!(
                "{} is a link; nothing is removed through it",
                nb.display()
            ));
        }
        let mut cur = np.parent();
        while let Some(a) = cur {
            if same_lex(a, &nb) || !inside_lex(a, &nb) {
                break;
            }
            if is_link(a) {
                return Err(format!(
                    "{} is a link on the way to {}; refused",
                    a.display(),
                    np.display()
                ));
            }
            cur = a.parent();
        }
        if std::fs::symlink_metadata(&np).is_ok() && !is_link(&np) {
            match (canon_key(&np), canon_key(&nb)) {
                (Some(c), Some(d)) if key_inside(&c, &d) => {}
                _ => {
                    return Err(format!(
                        "{} does not really lie inside {}; refused",
                        np.display(),
                        nb.display()
                    ))
                }
            }
        }
    }
    Ok(())
}

/// Remove the link itself. What it points to is never touched. Only `walk` and `safe_remove` call it.
fn remove_link(path: &Path) -> Result<(), String> {
    std::fs::remove_dir(path)
        .or_else(|_| std::fs::remove_file(path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn retry<F: FnMut() -> io::Result<()>>(path: &Path, mut op: F) -> Result<(), String> {
    for attempt in 0..4 {
        match op() {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt == 3 => return Err(format!("{}: {e}", path.display())),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(600)),
        }
    }
    Ok(())
}

/// Remove one entry below `path` without ever following a link: a link goes as a link, a folder
/// is walked (except for the paths in `keep` and the folders on the way to them), a file is
/// deleted. Private: callers go through `safe_remove`, which has checked `path` first.
fn walk(path: &Path, keep: &[PathBuf]) -> Result<(), String> {
    if is_link(path) {
        return remove_link(path);
    }
    if keep.iter().any(|k| same_lex(k, path)) {
        return Ok(());
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if !meta.is_dir() {
        return retry(path, || std::fs::remove_file(path));
    }
    let mut failed = Vec::new();
    match std::fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries.flatten() {
                if let Err(e) = walk(&entry.path(), keep) {
                    failed.push(e);
                }
            }
        }
        Err(e) => failed.push(format!("{}: {e}", path.display())),
    }
    if keep.iter().any(|k| inside_lex(k, path)) {
        return if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join("; "))
        };
    }
    if let Err(e) = retry(path, || std::fs::remove_dir(path)) {
        failed.push(e);
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

/// THE delete function of `uninstall`: remove `path` (a file, a folder tree, or a link as a link)
/// after `guard` has accepted it as part of `boundary`.
pub(crate) fn safe_remove(boundary: &Path, path: &Path, keep: &[PathBuf]) -> Result<(), String> {
    guard(boundary, path)?;
    check_no_mount(path)?;
    walk(path, keep)
}

/// Remove everything in `folder` except the program `keep_exe` (and the `keep` paths), walking
/// without following links. Used for the folder that holds the running program.
fn safe_remove_all_but(
    boundary: &Path,
    folder: &Path,
    keep_exe: Option<&Path>,
    keep: &[PathBuf],
) -> Result<(), String> {
    guard(boundary, folder)?;
    if is_link(folder) {
        return Err(format!("{} is a link; refused", folder.display()));
    }
    all_but(folder, keep_exe, keep)
}

fn all_but(folder: &Path, keep_exe: Option<&Path>, keep: &[PathBuf]) -> Result<(), String> {
    let mut failed = Vec::new();
    if let Ok(entries) = std::fs::read_dir(folder) {
        for entry in entries.flatten() {
            let p = entry.path();
            if is_link(&p) {
                if let Err(e) = remove_link(&p) {
                    failed.push(e);
                }
                continue;
            }
            if keep_exe.is_some_and(|e| same_lex(e, &p)) {
                continue;
            }
            let r = if keep_exe.is_some_and(|e| inside_lex(e, &p)) {
                all_but(&p, keep_exe, keep)
            } else {
                walk(&p, keep)
            };
            if let Err(e) = r {
                failed.push(e);
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

/// Remove `folder` if it is empty. Never a link; never a non-empty folder.
fn safe_remove_empty_dir(folder: &Path) {
    if guard(folder, folder).is_ok() && !is_link(folder) {
        let _ = std::fs::remove_dir(folder);
    }
}

/// Why a data folder outside memb's folders may not be touched, or `None` when it is a plain
/// folder (not a link, no link or alias on the way) that holds memb's own files.
fn custom_refusal(folder: &Path) -> Option<String> {
    let Some(norm) = lexnorm(folder) else {
        return Some("is not an absolute path, or its `..` cannot be resolved".into());
    };
    if is_link(&norm) || is_link(folder) {
        return Some("is a link (a junction or symbolic link), not a data folder".into());
    }
    if let Some(real) = canon_key(&norm) {
        if Some(&real) != lexkey(&norm).as_ref() {
            return Some(format!(
                "is reached through a link or alias (it really is {})",
                shown(&real)
            ));
        }
    }
    // Off Windows the system follows a link before a `..` that comes after it, so the folder in use
    // may be another one than the text says.
    if canon_key(folder) != canon_key(&norm) {
        return Some("has a `..` behind a link, so it is not the folder it seems to be".into());
    }
    if !(is_plain_file(&norm.join("memory.redb")) || is_plain_file(&norm.join("config.toml"))) {
        // An empty reason means "fine, but it holds none of memb's files".
        return Some(String::new());
    }
    None
}

/// Work out what an uninstall would remove, from the profile and environment of this process.
/// `also_env` adds the variables memb reads and never writes (`ALSO_ENV`) to those removed.
pub fn plan_uninstall(resolved: &Resolved, also_env: bool) -> Plan {
    let mut plan = Plan::default();
    // Only memb's own task name is ever unregistered (see `valid_task_name`).
    match task_name() {
        Ok(name) => {
            if task_exists(&name) {
                plan.task_folder = daemon_folder(&name).ok();
                plan.task = Some(name);
            }
        }
        Err(e) => eprintln!("memb: not touching any scheduled task: {e}"),
    }
    let exists = |p: &PathBuf| std::fs::symlink_metadata(p).is_ok();
    let home = memb_home().and_then(|p| lexnorm(&p)).filter(exists);
    let legacy = legacy_folder().and_then(|p| lexnorm(&p)).filter(exists);
    let covered = |p: &Path| {
        home.as_ref().is_some_and(|h| inside_all(p, h))
            || legacy.as_ref().is_some_and(|l| inside_all(p, l))
    };
    // MEMB_DATA_DIR only when it points into a folder being deleted. Everything else is listed.
    if let Some(value) = user_env_get("MEMB_DATA_DIR") {
        if covered(Path::new(&value)) {
            plan.vars.push(("MEMB_DATA_DIR".into(), value));
        } else {
            plan.foreign_vars.push(("MEMB_DATA_DIR".into(), value));
        }
    }
    for name in ALSO_ENV {
        if let Some(value) = user_env_get(name) {
            if also_env {
                plan.vars.push((name.into(), value));
            } else {
                plan.foreign_vars.push((name.into(), value));
            }
        }
    }
    // A secrets folder is listed only when no link lies on the way to it.
    for base in [home.as_ref(), legacy.as_ref()].into_iter().flatten() {
        if is_link(base) {
            continue;
        }
        for candidate in [base.join("secrets"), base.join("data").join("secrets")] {
            let via_link = candidate
                .parent()
                .is_some_and(|p| !same_lex(p, base) && is_link(p))
                || is_link(&candidate);
            if candidate.is_dir() && !via_link {
                plan.secrets.push(candidate);
            }
        }
    }
    let root = &resolved.root;
    plan.task_folder = plan
        .task_folder
        .filter(|f| !covered(f) && !same_lex(f, root) && std::fs::symlink_metadata(f).is_ok());
    if !covered(root) && std::fs::symlink_metadata(root).is_ok() {
        let shown = lexnorm(root).unwrap_or_else(|| root.clone());
        if resolved.source == Source::Env {
            plan.custom_label = " (MEMB_DATA_DIR)".into();
        }
        // The raw value is vetted (a `..` that runs through a link resolves differently on disk
        // than in the normalised text).
        match custom_refusal(root) {
            None => plan.custom = Some((shown, true)),
            Some(why) => {
                if !why.is_empty() {
                    plan.custom_node = Some(why);
                }
                plan.custom = Some((shown, false));
            }
        }
    }
    if std::fs::symlink_metadata(root).is_ok() {
        plan.counts = count_pockets(root);
        plan.counts_inside = covered(root);
    }
    plan.home = home;
    plan.legacy = legacy;
    plan
}

fn print_plan(plan: &Plan, header: &str, data_dir_too: bool) {
    println!("{header}");
    if let Some(t) = &plan.task {
        println!("  scheduled task {t} (stopped, then removed)");
    }
    for (name, value) in &plan.vars {
        println!("  user environment variable {name} (= {value})");
    }
    for (label, folder) in [("", &plan.home), ("the old data folder ", &plan.legacy)] {
        if let Some(f) = folder {
            if is_link(f) {
                println!(
                    "  {label}{} (a link: only the link is removed, never what it points to)",
                    f.display()
                );
            } else if label.is_empty() {
                println!("  folder {} (data, bin, models, pockets, forms, config.toml, backups: everything in it; links inside are removed as links)", f.display());
            } else {
                println!(
                    "  folder {} ({label}everything in it; links inside are removed as links)",
                    f.display()
                );
            }
        }
    }
    if let Some((folder, true)) = &plan.custom {
        if data_dir_too {
            println!("  memb's own files in {} (memory.redb, config.toml, models, pockets, forms and the like; nothing else in it)", folder.display());
        }
    }
    let counts_go = (plan.counts_inside && (plan.home.is_some() || plan.legacy.is_some()))
        || (data_dir_too && matches!(plan.custom, Some((_, true))));
    if counts_go && !plan.counts.is_empty() {
        println!("  with the data folder: {}", plan.counts.line());
    }
    if plan.task.is_none()
        && plan.vars.is_empty()
        && plan.home.is_none()
        && plan.legacy.is_none()
        && !(data_dir_too && matches!(plan.custom, Some((_, true))))
    {
        println!("  nothing: no memb task, variable or folder was found");
    }
    if !plan.secrets.is_empty() {
        println!("Kept unless you confirm separately (may hold your own files, such as a Snowflake key):");
        for s in &plan.secrets {
            println!("  {}", s.display());
        }
    }
    for (name, value) in &plan.foreign_vars {
        println!("Found, not set by memb, not removed: {name}={value}; remove it yourself or pass --also-env (that removes MEMB_SCROLL_CAPTURE, MEMB_NO_MEMORY, MEMB_OFF, MEMB_POCKETS and MEMB_POCKET_OFF only){}", if name == "MEMB_DATA_DIR" { "; this one points outside memb's folders" } else { "" });
    }
    if let Some(folder) = &plan.task_folder {
        println!("Not removed: the data folder {} that the daemon task uses; to remove memb's own files there, first run `memb uninstall --yes --data-dir-too` with MEMB_DATA_DIR set to it.", folder.display());
    }
    match &plan.custom {
        Some((folder, true)) if !data_dir_too => println!("Not removed: the data folder {} is outside memb's folders{} but holds memb's own files; pass --data-dir-too to remove those files (only them).", folder.display(), plan.custom_label),
        Some((folder, false)) => match &plan.custom_node {
            Some(why) => println!("Not removed: the data folder {}{} {why}; memb will not delete anything in it.", folder.display(), plan.custom_label),
            None => println!("Not removed: the data folder {} is outside memb's folders and holds none of memb's files (memory.redb, config.toml); memb will not delete it.", folder.display()),
        },
        _ => {}
    }
}

fn read_answer(input: &mut dyn BufRead) -> String {
    let mut line = String::new();
    let _ = input.read_line(&mut line);
    // Windows PowerShell can prefix what it pipes with a UTF-8 byte order mark; that is not part
    // of what the user typed.
    line.trim_start_matches('\u{feff}').trim().to_owned()
}

fn refuse(reason: &str) -> i32 {
    eprintln!("memb: uninstall refused: {reason}");
    1
}

/// Start `cmd` to remove `folder` after this program has exited. Detached from this process's
/// console and, if the parent allows it, from its job object (a job that is closed when the
/// launcher exits would otherwise kill the helper before it finishes).
#[cfg(windows)]
fn spawn_deferred_removal(folder: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    // The folder goes into a cmd command line, where `%`, `^`, `&`, `|`, `<`, `>`, `!` and `"` are
    // still special inside quotes; a folder name that has any of them is deleted by hand instead.
    if folder
        .display()
        .to_string()
        .chars()
        .any(|c| "%^&|<>!\"".contains(c))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the folder name contains a character cmd.exe would interpret",
        ));
    }
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    // The command string is passed raw: cmd does not understand the backslash-escaped quotes
    // that the standard argument quoting would produce around a path with spaces.
    let line = format!(
        "\"ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"\"",
        folder.display()
    );
    let start = |flags: u32| {
        Command::new("cmd.exe")
            .arg("/C")
            .raw_arg(&line)
            .creation_flags(flags)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    };
    start(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| start(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW))
}

/// Never needed: elsewhere the file of a running program can be removed at once.
#[cfg(not(windows))]
fn spawn_deferred_removal(_folder: &Path) -> io::Result<()> {
    Ok(())
}

/// Is this the file name of a memb program, as `/proc` shows it? An update moves the running one
/// aside (`memb.old.<pid>`), and one whose file is gone has ` (deleted)` behind its name.
fn is_memb_program(file: &str) -> bool {
    let file = file.strip_suffix(" (deleted)").unwrap_or(file);
    file == "memb" || exe_leftover("memb", file) == Some(false)
}

/// Stops the user's memb processes whose program lies in `folder`, except this one, and says which
/// could not be stopped. `/proc` shows only the program of a process this user may stop anyway.
fn stop_programs_in(folder: &Path) -> Vec<String> {
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return vec!["cannot read /proc to find running memb processes".into()];
    };
    let mut problems = Vec::new();
    for process in processes.flatten() {
        let Some(pid) = process
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|pid| *pid != std::process::id())
        else {
            continue;
        };
        // Compared by whole folder names, so a sibling such as `.memberBerries-old` never matches.
        let is_ours = || {
            std::fs::read_link(process.path().join("exe")).is_ok_and(|exe| {
                exe.starts_with(folder)
                    && exe
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(is_memb_program)
            })
        };
        if !is_ours() {
            continue;
        }
        let stopped = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stderr(Stdio::null())
            .status();
        match stopped {
            Err(e) => problems.push(format!("cannot run `kill` to stop memb process {pid}: {e}")),
            // One that ended by itself meanwhile is fine.
            Ok(s) if !s.success() && is_ours() => {
                problems.push(format!("memb process {pid} could not be stopped"))
            }
            Ok(_) => {}
        }
    }
    problems
}

/// `memb uninstall [--yes] [--also-env] [--data-dir-too]`. A dry run unless `--yes`, which then
/// asks for a typed word.
pub fn run_uninstall(resolved: &Resolved, args: &[String], input: &mut dyn BufRead) -> i32 {
    let (mut yes, mut also_env, mut data_dir_too) = (false, false, false);
    for arg in args {
        match arg.as_str() {
            "--yes" => yes = true,
            "--also-env" => also_env = true,
            "--data-dir-too" => data_dir_too = true,
            _ => {
                eprintln!("{UNINSTALL_USAGE}");
                return 2;
            }
        }
    }
    for name in PROFILE_VARS {
        let Some(raw) = absolute_env(name) else {
            return refuse(&format!(
                "{} must be set to an absolute folder ({name}={:?}); memb will not guess which folder to delete",
                PROFILE_VARS.join(" and "),
                env::var(name).unwrap_or_default()
            ));
        };
        if raw
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
            || lexnorm(&raw).is_none()
        {
            return refuse(&format!("{name}={} contains `..` or cannot be normalised; memb will not guess which folder to delete", raw.display()));
        }
    }
    let Some(profile) = profile_folder().and_then(|p| lexnorm(&p)) else {
        return refuse(&format!("{PROFILE_VAR} cannot be normalised"));
    };
    let Some(cwd) = env::current_dir().ok().and_then(|c| lexnorm(&c)) else {
        return refuse("the current folder cannot be determined");
    };
    let plan = plan_uninstall(resolved, also_env);
    let mut targets: Vec<&Path> = plan
        .home
        .iter()
        .chain(plan.legacy.iter())
        .map(PathBuf::as_path)
        .collect();
    targets.extend(plan.secrets.iter().map(PathBuf::as_path));
    if data_dir_too {
        if let Some((folder, _)) = &plan.custom {
            targets.push(folder);
        }
    }
    for target in targets {
        if let Err(e) = check_target(target, &profile, &cwd) {
            return refuse(&e);
        }
    }
    let mut emptied: Vec<PathBuf> = plan.home.iter().chain(&plan.legacy).cloned().collect();
    if let (true, Some((folder, true))) = (data_dir_too, &plan.custom) {
        emptied.extend(OWN_ENTRIES.iter().map(|name| folder.join(name)));
    }
    for folder in &emptied {
        if let Err(e) = check_no_mount(folder) {
            return refuse(&e);
        }
    }
    let removes_custom = data_dir_too && matches!(plan.custom, Some((_, true)));
    if data_dir_too && !removes_custom {
        return refuse(&match &plan.custom_node {
            Some(why) => format!("--data-dir-too: the data folder{} {why}; nothing in it is removed", plan.custom_label),
            None => "--data-dir-too only applies to a data folder outside memb's folders that holds memb's own files (memory.redb or config.toml); there is none here".into(),
        });
    }
    if !yes {
        print_plan(
            &plan,
            "memb uninstall (dry run: nothing was removed). It would remove:",
            data_dir_too,
        );
        println!("To remove it for real: memb uninstall --yes (you will be asked to type DELETE).");
        println!("Hosts keep their own copy of the plugin: remove memb from Claude, Codex and Antigravity there.");
        return 0;
    }
    print_plan(&plan, "memb uninstall will remove:", data_dir_too);
    print!("Type DELETE to remove all of the above permanently: ");
    let _ = io::stdout().flush();
    if read_answer(input) != "DELETE" {
        println!("Cancelled; nothing was removed.");
        return 1;
    }
    let mut delete_secrets = false;
    if !plan.secrets.is_empty() {
        print!("Also delete the secrets folder(s) listed above? Type DELETE-SECRETS to delete them, anything else keeps them: ");
        let _ = io::stdout().flush();
        delete_secrets = read_answer(input) == "DELETE-SECRETS";
    }
    let keep: Vec<PathBuf> = if delete_secrets {
        Vec::new()
    } else {
        plan.secrets.clone()
    };
    let mut problems: Vec<String> = Vec::new();

    if let Some(task) = &plan.task {
        let removed = if cfg!(windows) {
            task_ps(
                "Stop-ScheduledTask -TaskName $env:MEMB_PS_TASK -ErrorAction SilentlyContinue; Unregister-ScheduledTask -TaskName $env:MEMB_PS_TASK -Confirm:$false",
                task,
            )
            .and_then(|(ok, text)| if ok { Ok(()) } else { Err(first_line(&text)) })
        } else {
            crate::systemd::remove(task)
        };
        match removed {
            Ok(()) => println!("removed the scheduled task {task}"),
            Err(e) => problems.push(format!("scheduled task {task}: {e}")),
        }
    }
    // Stop the daemon and embedding service that run from inside the folders being removed.
    // Processes started from anywhere else (a host's plugin copy) are left alone.
    for folder in [plan.home.as_ref(), plan.legacy.as_ref()]
        .into_iter()
        .flatten()
    {
        if !cfg!(windows) && !scheduler_off() && !is_link(folder) {
            problems.extend(stop_programs_in(folder));
        }
        if cfg!(windows) && !scheduler_off() && !is_link(folder) {
            let pid = std::process::id().to_string();
            let _ = ps(
                "Get-CimInstance Win32_Process -Filter \"Name='memb.exe'\" | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($env:MEMB_PS_PATH, [StringComparison]::OrdinalIgnoreCase) -and $_.ProcessId -ne [int]$env:MEMB_PS_PID } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }",
                // With a trailing separator, so a sibling such as `.memberBerries-old` never matches.
                &[("MEMB_PS_PATH", &format!("{}\\", folder.display().to_string().trim_end_matches('\\'))), ("MEMB_PS_PID", &pid)],
            );
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(
        if plan.home.is_some() || plan.legacy.is_some() {
            800
        } else {
            0
        },
    ));
    for (name, _) in &plan.vars {
        match user_env_remove(name) {
            Ok(()) => println!("removed the user environment variable {name}"),
            Err(e) => problems.push(format!("variable {name}: {e}")),
        }
    }
    let exe = env::current_exe().ok();
    let mut deferred: Option<PathBuf> = None;
    for folder in [plan.home.as_ref(), plan.legacy.as_ref()]
        .into_iter()
        .flatten()
    {
        if is_link(folder) {
            match safe_remove(folder, folder, &[]) {
                Ok(()) => println!(
                    "removed the link {} (what it points to is untouched)",
                    folder.display()
                ),
                Err(e) => problems.push(e),
            }
            continue;
        }
        let running_inside = cfg!(windows) && exe.as_ref().is_some_and(|e| inside_any(e, folder));
        if running_inside {
            // This program lives in the folder: remove everything else now, the rest after exit.
            if let Err(e) = guard(folder, folder) {
                problems.push(e);
                continue;
            }
            deferred = Some(folder.clone());
            if let Ok(entries) = std::fs::read_dir(folder) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    let holds_exe = exe.as_ref().is_some_and(|e| inside_lex(e, &p)) && !is_link(&p);
                    let r = if holds_exe {
                        // The folder holding this program: everything in it except the program.
                        safe_remove_all_but(folder, &p, exe.as_deref(), &keep)
                    } else {
                        safe_remove(folder, &p, &keep)
                    };
                    if let Err(e) = r {
                        problems.push(e);
                    }
                }
            }
            continue;
        }
        match safe_remove(folder, folder, &keep) {
            Ok(()) => {
                if std::fs::symlink_metadata(folder).is_ok() {
                    println!(
                        "kept parts of {} (the secrets folder you chose to keep)",
                        folder.display()
                    );
                } else {
                    println!("removed {}", folder.display());
                }
            }
            Err(e) => problems.push(e),
        }
    }
    if removes_custom {
        if let Some((folder, _)) = &plan.custom {
            // Re-check right before touching it: still a plain folder, still holding memb's files.
            match custom_refusal(folder) {
                Some(why) => problems.push(format!(
                    "{} {why}; nothing in it was removed",
                    folder.display()
                )),
                None => {
                    for name in OWN_ENTRIES {
                        if let Err(e) = safe_remove(folder, &folder.join(name), &[]) {
                            problems.push(e);
                        }
                    }
                    safe_remove_empty_dir(folder);
                    if std::fs::symlink_metadata(folder).is_ok() {
                        println!(
                            "removed memb's own files from {}; other files in it were left",
                            folder.display()
                        );
                    } else {
                        println!(
                            "removed memb's own files and the then-empty folder {}",
                            folder.display()
                        );
                    }
                }
            }
        }
    }
    if let Some(folder) = deferred {
        if keep.is_empty() {
            // Same check as for every other delete: still a plain folder inside itself, no link.
            if guard(&folder, &folder).is_ok() && !is_link(&folder) {
                match spawn_deferred_removal(&folder) {
                    Ok(()) => println!(
                        "{} holds this program and is removed a few seconds after it exits",
                        folder.display()
                    ),
                    Err(e) => problems.push(format!(
                        "{}: cannot start the removal after exit ({e}); delete it by hand",
                        folder.display()
                    )),
                }
            }
        } else {
            println!("{} holds this program and the secrets folder you kept; delete it by hand when you are done", folder.display());
        }
    }
    if problems.is_empty() {
        println!("Done. Remove memb from Claude, Codex and Antigravity in those apps.");
        0
    } else {
        eprintln!("memb: uninstall left some things in place (close the hosts that use memb, then run `memb uninstall --yes` again):");
        for p in problems {
            eprintln!("  {p}");
        }
        1
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_exact_daemon_command_line_is_chosen_for_a_restart() {
        let exe = r"C:\Users\me\.memberBerries\bin\memb.exe";
        let listing = [
            format!("101|{exe}|\"{exe}\" daemon"),
            format!("102|{exe}|{exe} daemon"),
            format!("103|{exe}|\"{exe}\" search daemon"),
            format!("104|{exe}|\"{exe}\" forget daemon"),
            format!("105|{exe}|\"{exe}\" daemon --mirror-out x"),
            format!("106|{exe}|\"{exe}\" mcp"),
            format!("107|{exe}|\"{exe}\" web daemon"),
            "108|C:\\Other\\memb.exe|\"C:\\Other\\memb.exe\" daemon".to_string(),
            format!("109|{exe}|"),
            "not a line".to_string(),
            format!("x|{exe}|\"{exe}\" daemon"),
        ]
        .join("\n");
        assert_eq!(super::daemon_pids(&listing, exe), vec![101, 102]);
        // A pid a signed 32-bit cast cannot hold, or zero, is not a process id.
        let big = format!("4294967295|{exe}|\"{exe}\" daemon\n0|{exe}|\"{exe}\" daemon\n2147483648|{exe}|\"{exe}\" daemon\n2147483647|{exe}|\"{exe}\" daemon");
        assert_eq!(super::daemon_pids(&big, exe), vec![2147483647]);
        assert!(super::daemon_pids("", exe).is_empty());
    }

    use super::*;

    #[test]
    fn the_message_about_an_older_memb_names_the_table_that_was_written() {
        for (key, table, since) in [
            ("web.enabled", "[web]", "0.52.0"),
            ("backup.keep", "[backup]", "0.62.0"),
            ("attention.enabled", "[attention]", "0.64.0"),
        ] {
            let said = older_memb(key);
            assert!(said.contains(table) && said.contains(since), "{said}");
        }
        assert!(older_memb("attention.compact").contains("0.71.0"));
        assert_eq!(older_memb("pockets.enabled"), OLDER_MEMB_CONFIG);
        assert!(newer_table("curator.auto_apply").is_none());
    }

    fn p(s: &str) -> Option<PathBuf> {
        Some(PathBuf::from(s))
    }

    #[test]
    fn data_folder_order_is_env_then_user_folder_then_old_store() {
        let tmp = std::env::temp_dir().join(format!("memb_resolve_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (profile, local) = (tmp.join("profile"), tmp.join("local"));
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::create_dir_all(local.join("memberBerries")).unwrap();
        let env_dir = p("D:\\fixed");
        let r = resolve(env_dir, Some(profile.clone()), Some(local.clone())).unwrap();
        assert_eq!(
            (r.root.as_path(), r.source),
            (Path::new("D:\\fixed"), Source::Env)
        );
        // No database in the old folder: the per-user folder is chosen (and created on first run).
        let r = resolve(None, Some(profile.clone()), Some(local.clone())).unwrap();
        assert_eq!(r.source, Source::UserDefault);
        assert_eq!(r.root, profile.join(".memberBerries").join("data"));
        // A database in the old folder and no per-user folder yet: keep using the old one.
        std::fs::write(local.join("memberBerries").join("memory.redb"), b"x").unwrap();
        let r = resolve(None, Some(profile.clone()), Some(local.clone())).unwrap();
        assert_eq!(
            (r.root.clone(), r.source),
            (local.join("memberBerries"), Source::Legacy)
        );
        // Once the per-user folder exists it wins, so a migration is never undone by the old store.
        std::fs::create_dir_all(profile.join(".memberBerries").join("data")).unwrap();
        let r = resolve(None, Some(profile.clone()), Some(local.clone())).unwrap();
        assert_eq!(r.source, Source::UserDefault);
        // With neither folder known it is an error.
        assert!(resolve(None, None, None).is_err());
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn editing_keeps_comments_and_replaces_inserts_and_removes() {
        let text = "# top\n[scroll]   # chat\ncapture = true   # on by default\nmax_messages = 90\n\n[curator]\ndaemon_enabled = true # keep this comment\n";
        let off = set_key(text, "scroll.capture", "false").unwrap();
        assert!(off.contains("capture = false # on by default\n"), "{off}");
        assert!(
            off.contains("# top\n[scroll]   # chat\n"),
            "comments and headers survive: {off}"
        );
        // A key that is not there yet goes right under its table; a table that is not there is appended.
        let added = set_key(text, "scroll.min_prompt_chars", "50").unwrap();
        assert!(
            added.contains("[scroll]   # chat\nmin_prompt_chars = 50\ncapture = true"),
            "{added}"
        );
        let table = set_key(text, "embeddings.auto_download", "true").unwrap();
        assert!(
            table.ends_with("\n[embeddings]\nauto_download = true\n"),
            "{table}"
        );
        // Unsetting removes only that line; unsetting a missing key changes nothing.
        let gone = unset_key(text, "scroll.max_messages").unwrap();
        assert!(!gone.contains("max_messages") && gone.contains("capture = true"));
        assert_eq!(unset_key(text, "scroll.retain_tail").unwrap(), text);
        // CRLF files stay CRLF.
        let crlf = "[scroll]\r\ncapture = true\r\n";
        assert_eq!(
            set_key(crlf, "scroll.capture", "false").unwrap(),
            "[scroll]\r\ncapture = false\r\n"
        );
        // A '#' inside a quoted value is not a comment; a value that spans lines is refused.
        let quoted = "[curator]\ncli_command = \"a # b\"  # node\n";
        assert_eq!(
            set_key(quoted, "curator.cli_command", "\"x\"").unwrap(),
            "[curator]\ncli_command = \"x\" # node\n"
        );
        assert!(set_key(
            "[scroll]\nignore_dirs = [\n  \"a\",\n]\n",
            "scroll.ignore_dirs",
            "[]"
        )
        .is_err());
        assert!(
            set_key("[scroll]\n", "curator.cli_command", "\"x\"\n[evil]\ny = 1").is_err(),
            "a line break in a value is refused"
        );
        assert!(set_key("[scroll]\n", "curator.cli_command", "\"x\"\r[evil]").is_err());
        // Typed text becomes the right TOML value.
        assert_eq!(to_literal("true"), "true");
        assert_eq!(to_literal("42"), "42");
        assert_eq!(to_literal("0.5"), "0.5");
        assert_eq!(to_literal("a b"), "\"a b\"");
        assert_eq!(to_literal("C:\\x"), "\"C:\\\\x\"");
        assert_eq!(to_literal("[\"a\"]"), "[\"a\"]");
    }

    #[test]
    fn the_generated_config_is_the_example_with_the_model_download_on() {
        let generated = generated_config();
        let cfg = Config::parse(&generated).unwrap();
        let mut expected = Config::default();
        expected.embeddings.auto_download = true;
        assert_eq!(cfg, expected);
        assert!(cfg.scroll.capture && cfg.curator.daemon_enabled && !cfg.curator.auto_apply);
        assert!(
            generated.contains("# memb config.toml"),
            "the comments stay"
        );
    }

    #[test]
    fn the_generated_config_and_the_example_have_no_active_pockets_table() {
        assert!(
            !has_table(EXAMPLE, "pockets"),
            "an older memb refuses a [pockets] table"
        );
        assert!(!has_table(&generated_config(), "pockets"));
        assert!(
            EXAMPLE.contains("# [pockets]") && EXAMPLE.contains("# trash_days = 30"),
            "documented, commented out"
        );
        // Writing a key adds the table; removing the last key removes it again, back to the same text.
        let with = set_key(&generated_config(), "pockets.trash_days", "7").unwrap();
        assert!(has_table(&with, "pockets"));
        let back = drop_empty_table(&unset_key(&with, "pockets.trash_days").unwrap(), "pockets");
        assert_eq!(back, generated_config());
    }

    #[test]
    fn the_generated_config_names_no_key_an_older_memb_refuses() {
        // storage.max_nodes (0.24.0) and retrieval.edge_* (0.26.0) are unknown to older programs, which reject the file.
        for text in [EXAMPLE.to_owned(), generated_config()] {
            for key in ["max_nodes", "edge_boost", "edge_fill", "edge_text"] {
                assert!(
                    !text.lines().any(|l| assignment_of(l, key).is_some()),
                    "{key} must stay commented out in the generated config and the example"
                );
                assert!(
                    text.contains(&format!("# {key} = ")),
                    "{key} stays documented"
                );
            }
        }
        // Commented out, the defaults still apply; an owner command that sets one writes it as an active key and unset removes it.
        let cfg = Config::parse(&generated_config()).unwrap();
        assert_eq!(
            (
                cfg.storage.max_nodes,
                cfg.retrieval.edge_boost,
                cfg.retrieval.edge_fill,
                cfg.retrieval.edge_text
            ),
            (50_000, 0.3, 0.5, true)
        );
        let with = set_key(&generated_config(), "retrieval.edge_boost", "0.1").unwrap();
        assert!(with
            .lines()
            .any(|l| assignment_of(l, "edge_boost").is_some()));
        assert_eq!(Config::parse(&with).unwrap().retrieval.edge_boost, 0.1);
        assert_eq!(
            unset_key(&with, "retrieval.edge_boost").unwrap(),
            generated_config()
        );
    }

    #[test]
    fn an_empty_table_is_dropped_and_one_with_a_setting_or_none_is_left_alone() {
        // Only blank and comment lines under the header: dropped, with the blank line before a last table.
        assert_eq!(
            drop_empty_table(
                "[storage]
max_nodes = 5

[pockets]
# nothing
",
                "pockets"
            ),
            "[storage]
max_nodes = 5
# nothing
"
        );
        // A table in the middle keeps the separators around it.
        assert_eq!(
            drop_empty_table(
                "[a]
x = 1

[pockets]

[b]
y = 2
",
                "pockets"
            ),
            "[a]
x = 1


[b]
y = 2
"
        );
        // A setting under it: untouched. No such table: untouched.
        let kept = "[pockets]
off = [\"lab\"]
";
        assert_eq!(drop_empty_table(kept, "pockets"), kept);
        assert_eq!(
            drop_empty_table(
                "[storage]
max_nodes = 5
",
                "pockets"
            ),
            "[storage]
max_nodes = 5
"
        );
        // A commented header is not a table, and a dotted sub-table is another table.
        assert!(
            !has_table(
                "# [pockets]
",
                "pockets"
            ) && has_table(
                "[pockets]
",
                "pockets"
            ) && !has_table(
                "[pockets.lab]
",
                "pockets"
            )
        );
        // CRLF files keep their line endings.
        assert_eq!(
            drop_empty_table(
                "[a]
x = 1
[pockets]
",
                "pockets"
            ),
            "[a]
x = 1
"
        );
    }

    #[test]
    fn config_set_refuses_what_the_validation_refuses() {
        let tmp = std::env::temp_dir().join(format!("memb_config_cmd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let run = |args: &[&str]| {
            run_config(
                &tmp,
                &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(run(&["set", "scroll.capture", "false"]), 0);
        let text = std::fs::read_to_string(tmp.join("config.toml")).unwrap();
        assert!(
            text.contains("capture = false") && text.contains("# memb config.toml"),
            "first write starts from the commented file"
        );
        // Out of range, wrong type and unknown settings are refused and the file is untouched.
        assert_eq!(run(&["set", "scroll.max_messages", "5"]), 1);
        assert_eq!(run(&["set", "scroll.capture", "maybe"]), 1);
        assert_eq!(run(&["set", "scroll.captrue", "true"]), 1);
        assert_eq!(
            std::fs::read_to_string(tmp.join("config.toml")).unwrap(),
            text
        );
        assert_eq!(run(&["set", "scroll.max_messages", "120"]), 0);
        assert_eq!(run(&["unset", "scroll.max_messages"]), 0);
        assert!(!std::fs::read_to_string(tmp.join("config.toml"))
            .unwrap()
            .contains("max_messages = 120"));
        assert_eq!(run(&["get", "scroll.capture"]), 0);
        assert_eq!(run(&["list"]), 0);
        assert_eq!(run(&["bogus"]), 2);
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn a_typed_answer_ignores_a_byte_order_mark_and_line_ending() {
        for input in [
            "DELETE\n",
            "DELETE\r\n",
            "\u{feff}DELETE\r\n",
            "  DELETE  \n",
        ] {
            assert_eq!(read_answer(&mut input.as_bytes()), "DELETE", "{input:?}");
        }
        assert_eq!(read_answer(&mut "".as_bytes()), "");
        assert_ne!(
            read_answer(&mut "delete\n".as_bytes()),
            "DELETE",
            "the word is case-sensitive"
        );
    }

    #[test]
    #[cfg(windows)]
    fn normalising_resolves_dots_separators_prefixes_and_case_and_rejects_what_it_cannot() {
        let n = |t: &str| lexnorm(Path::new(t)).map(|p| p.display().to_string());
        assert_eq!(n(r"C:\a\.\b\..\c\").as_deref(), Some(r"C:\a\c"));
        assert_eq!(n(r"c:/a//b/").as_deref(), Some(r"c:\a\b"));
        assert_eq!(n(r"\\?\C:\a\b").as_deref(), Some(r"C:\a\b"));
        assert_eq!(n(r"\\?\UNC\srv\share\x").as_deref(), Some(r"\\srv\share\x"));
        assert_eq!(n(r"C:\a\..\..\b"), None, "a `..` above the drive root");
        assert_eq!(n(r"C:\..\b"), None);
        assert_eq!(n(r"a\b"), None, "relative");
        assert_eq!(n(r"C:\a\..").as_deref(), Some(r"C:\"));
        assert_eq!(
            lexkey(Path::new(r"C:\Users\U\.memberBerries\..\Documents\Work")),
            lexkey(Path::new(r"c:/users/u/documents/work/"))
        );
        let home = Path::new(r"C:\Users\u\.memberBerries");
        assert!(
            !inside_all(
                Path::new(r"C:\Users\u\.memberBerries\..\Documents\Work"),
                home
            ),
            "a `..` that leaves the folder"
        );
        assert!(inside_all(
            Path::new(r"C:\USERS\U\.MemberBerries\data\"),
            home
        ));
        assert!(
            !inside_all(Path::new(r"C:\Users\u\.memberBerriesX"), home),
            "a sibling with the same prefix"
        );
        assert!(!inside_all(Path::new("data"), home), "relative");
    }

    #[test]
    fn the_user_environment_stand_in_is_compiled_out_of_release_builds() {
        // (Never call user_env_remove here: without the seam it would touch the real variables.)
        let tmp = std::env::temp_dir().join(format!("memb_seam_{}.txt", std::process::id()));
        std::env::set_var("MEMB_FAKE_USER_ENV", &tmp);
        assert_eq!(
            fake_user_env().is_some(),
            cfg!(debug_assertions),
            "only debug builds have the seam"
        );
        std::env::remove_var("MEMB_FAKE_USER_ENV");
    }

    #[test]
    fn task_names_are_exactly_memberberriesdaemon_or_that_with_a_short_safe_suffix() {
        for good in [
            "MemberBerriesDaemon",
            "MemberBerriesDaemon-test-x",
            "MemberBerriesDaemon-A_b-9",
        ] {
            assert!(valid_task_name(good).is_ok(), "{good}");
        }
        let long = format!("MemberBerriesDaemon-{}", "a".repeat(41));
        let ok40 = format!("MemberBerriesDaemon-{}", "a".repeat(40));
        assert!(valid_task_name(&long).is_err() && valid_task_name(&ok40).is_ok());
        for bad in [
            "",
            "Memb",
            "MembershipQA_T056",
            "MemberBerriesDaemonX",
            "MemberBerriesDaemon-",
            "memberberriesdaemon",
            "MemberBerriesDaemon-a b",
            "MemberBerriesDaemon-*",
            "MemberBerries*",
            "MemberBerriesDaemon-..",
            "MemberBerriesDaemon-a/b",
            "MemberBerriesDaemon-a\\b",
            "MemberBerriesDaemon-a\"b",
            "MemberBerriesDaemon-a'b",
            "MemberBerriesDaemon-a;b",
            "MemberBerriesDaemon-a$b",
            "MemberBerriesDaemon-a`b",
            "MemberBerriesDaemon-\u{212a}",
            "MemberBerriesDaemon-\u{13a0}",
            "MemberBerriesDaemon\n",
            "MemberBerriesDaemon-a\n",
            " MemberBerriesDaemon",
            "MemberBerriesDaemon ",
            "\u{ff2d}emberBerriesDaemon",
            "MemberBerriesDaemon-\u{e9}",
        ] {
            assert!(valid_task_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn the_deferred_removal_helper_refuses_a_folder_name_cmd_would_interpret() {
        for name in [
            "C:\\x\\%TEMP%",
            "C:\\x\\a&b",
            "C:\\x\\a^b",
            "C:\\x\\a|b",
            "C:\\x\\a!b",
        ] {
            let e = spawn_deferred_removal(Path::new(name)).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{name}");
        }
    }

    #[test]
    fn the_guard_accepts_only_paths_inside_the_boundary_with_no_link_on_the_way() {
        let tmp = std::env::temp_dir().join(format!("memb_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let boundary = tmp.join("home");
        std::fs::create_dir_all(boundary.join("data")).unwrap();
        std::fs::create_dir_all(tmp.join("outside")).unwrap();
        assert!(guard(&boundary, &boundary).is_ok());
        assert!(guard(&boundary, &boundary.join("data").join("memory.redb")).is_ok());
        assert!(guard(&boundary, &tmp.join("outside"))
            .unwrap_err()
            .contains("outside"));
        assert!(
            guard(&boundary, &boundary.join("..").join("outside"))
                .unwrap_err()
                .contains("outside"),
            "`..` is resolved before the comparison"
        );
        assert!(guard(&boundary, Path::new("relative"))
            .unwrap_err()
            .contains("cannot be normalised"));
        assert!(guard(Path::new("relative"), &boundary).is_err());
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn a_delete_target_must_be_an_ordinary_absolute_folder_away_from_the_profile_and_cwd() {
        let native = |t: &str| {
            PathBuf::from(if cfg!(windows) {
                t.to_owned()
            } else {
                t.trim_start_matches("C:").replace('\\', "/")
            })
        };
        let (profile, cwd) = (native(r"C:\Users\u"), native(r"C:\work\here"));
        let check = |t: &str| check_target(&native(t), &profile, &cwd);
        assert!(check(r"C:\Users\u\.memberBerries").is_ok());
        assert!(check(r"C:\Users\u\AppData\Local\memberBerries").is_ok());
        assert!(check("memberBerries")
            .unwrap_err()
            .contains("not an absolute path"));
        assert!(check(r"C:\").unwrap_err().contains("drive root"));
        assert!(check(r"C:\Users\u").unwrap_err().contains("profile folder"));
        if cfg!(windows) {
            assert!(
                check(r"c:/users/U/")
                    .unwrap_err()
                    .contains("profile folder"),
                "case and slashes do not matter"
            );
        } else {
            assert!(check("/Users/U").is_ok(), "another folder");
            assert!(check("/Users/./u/").unwrap_err().contains("profile folder"));
        }
        assert!(check(r"C:\Users")
            .unwrap_err()
            .contains("contains your profile folder"));
        assert!(check(r"C:\work\here")
            .unwrap_err()
            .contains("current folder"));
        assert!(
            check(r"C:\work").unwrap_err().contains("current folder"),
            "an ancestor of the current folder"
        );
        assert!(check(r"C:\work\other").is_ok());
        // Absolute environment values only; an empty or relative one counts as unset.
        std::env::set_var("MEMB_TEST_ABS", "");
        assert!(absolute_env("MEMB_TEST_ABS").is_none());
        std::env::set_var("MEMB_TEST_ABS", "relative");
        assert!(absolute_env("MEMB_TEST_ABS").is_none());
        std::env::set_var("MEMB_TEST_ABS", if cfg!(windows) { r"C:\x" } else { "/x" });
        assert!(absolute_env("MEMB_TEST_ABS").is_some());
        std::env::remove_var("MEMB_TEST_ABS");
        // An ordinary folder and a missing path are not links.
        assert!(!is_link(&std::env::temp_dir()) && !is_link(Path::new("no-such-path-xyz")));
    }

    #[test]
    fn a_folder_that_already_holds_memb_data_is_never_bootstrapped() {
        let tmp = std::env::temp_dir().join(format!("memb_first_existing_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        for (file, bytes) in [
            ("memory.redb", b"not a real database".as_slice()),
            (
                "config.toml",
                b"[curator]\ndaemon_enabled = false\n".as_slice(),
            ),
        ] {
            let root = tmp.join(file).join("data");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join(file), bytes).unwrap();
            let before = std::fs::read(root.join(file)).unwrap();
            let r = Resolved {
                root: root.clone(),
                source: Source::UserDefault,
            };
            let notice =
                first_run_if_needed(&r).expect("an existing install gets one short notice");
            assert!(
                notice.contains("already holds memb data")
                    && notice.contains("Nothing was changed there except a marker file"),
                "{notice}"
            );
            assert!(
                !notice.contains("daemon task:") && !notice.contains("first run: set up"),
                "{notice}"
            );
            assert_eq!(
                std::fs::read(root.join(file)).unwrap(),
                before,
                "the existing file is untouched"
            );
            assert!(root.join(MARKER).is_file(), "the marker makes it run once");
            assert!(first_run_if_needed(&r).is_none(), "once only");
            // Nothing else appeared in the folder: no generated config over a hand-made one.
            let names: Vec<String> = std::fs::read_dir(&root)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                names.len(),
                2,
                "only the existing file and the marker: {names:?}"
            );
        }
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn the_notice_is_printed_once_and_only_for_the_per_user_folder() {
        let tmp = std::env::temp_dir().join(format!("memb_first_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("data");
        let r = Resolved {
            root: root.clone(),
            source: Source::UserDefault,
        };
        // The scheduler is off for tests (no real task is ever touched from a unit test).
        std::env::set_var("MEMB_NO_TASK_SETUP", "1");
        let notice = first_run_if_needed(&r).expect("first run prints a notice");
        assert!(
            notice.contains("session capture is ON")
                && notice.contains("curation is ON")
                && notice.contains("memb uninstall"),
            "{notice}"
        );
        assert!(
            notice.contains("memb config set scroll.capture false"),
            "{notice}"
        );
        assert!(root.join("config.toml").is_file() && root.join(MARKER).is_file());
        let nodes = memb_store::Store::open(&root)
            .unwrap()
            .load_all_nodes()
            .unwrap();
        let titles: Vec<&str> = nodes.values().map(|n| n.title.as_str()).collect();
        assert_eq!(titles, [memb_store::owner::TITLE]);
        assert!(first_run_if_needed(&r).is_none(), "once only");
        // A folder the user chose (MEMB_DATA_DIR) or the old store is left exactly as it is.
        let env = Resolved {
            root: tmp.join("env"),
            source: Source::Env,
        };
        assert!(first_run_if_needed(&env).is_none() && !tmp.join("env").exists());
        let legacy = Resolved {
            root: tmp.join("legacy"),
            source: Source::Legacy,
        };
        assert!(first_run_if_needed(&legacy).is_none() && !tmp.join("legacy").exists());
        // (MEMB_NO_TASK_SETUP stays set for the rest of this test process: another unit test must
        // never be able to reach the real Task Scheduler through a bootstrap while it is unset.)
        let _ = std::fs::remove_dir_all(tmp);
    }

    // The lock tests below use a folder that already holds a database, so a run that gets the
    // lock takes the existing-install branch and never reaches the program copy or the task.

    fn populated(name: &str) -> (PathBuf, Resolved) {
        let tmp = std::env::temp_dir().join(format!("memb_lock_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("data");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("memory.redb"), b"stand-in database").unwrap();
        (
            tmp,
            Resolved {
                root,
                source: Source::UserDefault,
            },
        )
    }

    #[test]
    fn a_lock_left_by_a_dead_run_is_taken_over() {
        let (tmp, r) = populated("stale");
        std::fs::write(r.root.join(LOCK), "999999 1").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let timing = LockTiming {
            stale: Duration::from_millis(5),
            wait: Duration::from_secs(5),
        };
        let notice =
            first_run_with(&r, &timing).expect("the stale lock is taken over and the run proceeds");
        assert!(notice.contains("already holds memb data"), "{notice}");
        assert!(r.root.join(MARKER).is_file());
        assert!(!r.root.join(LOCK).exists(), "the lock is released");
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn a_live_lock_makes_a_second_starter_wait_and_change_nothing() {
        let (tmp, r) = populated("live");
        std::fs::write(r.root.join(LOCK), "1 1").unwrap();
        let timing = LockTiming {
            stale: Duration::from_secs(3600),
            wait: Duration::from_millis(300),
        };
        let began = Instant::now();
        let notice = first_run_with(&r, &timing)
            .expect("a starter that gave up waiting says so; it is never silent");
        assert!(
            notice.contains("another memb process has been setting up")
                && !notice.contains("first run: set up"),
            "{notice}"
        );
        assert!(
            began.elapsed() >= Duration::from_millis(300),
            "it waited for the other process first"
        );
        assert!(
            !r.root.join(MARKER).exists() && !r.root.join(STARTED).exists(),
            "and changed nothing"
        );
        assert_eq!(
            std::fs::read_to_string(r.root.join(LOCK)).unwrap(),
            "1 1",
            "the other process's lock is left alone"
        );
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn a_lock_dated_in_the_future_counts_as_left_behind() {
        let (tmp, r) = populated("future");
        let lock = std::fs::File::create(r.root.join(LOCK)).unwrap();
        lock.set_modified(SystemTime::now() + Duration::from_secs(86_400))
            .unwrap();
        drop(lock);
        // Long limits on purpose: only the future date can make this lock stale.
        let timing = LockTiming {
            stale: Duration::from_secs(3600),
            wait: Duration::from_secs(5),
        };
        let began = Instant::now();
        let notice = first_run_with(&r, &timing)
            .expect("the future-dated lock is taken over and the run proceeds");
        assert!(notice.contains("already holds memb data"), "{notice}");
        assert!(
            began.elapsed() < Duration::from_secs(4),
            "taken over at once, not waited out: {:?}",
            began.elapsed()
        );
        assert!(r.root.join(MARKER).is_file() && !r.root.join(LOCK).exists());
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn a_lock_that_is_a_folder_is_a_loud_error_and_nothing_is_changed() {
        let (tmp, r) = populated("folderlock");
        std::fs::create_dir_all(r.root.join(LOCK).join("inner")).unwrap();
        let timing = LockTiming {
            stale: Duration::from_millis(1),
            wait: Duration::from_secs(2),
        };
        let notice = first_run_with(&r, &timing).expect("a folder in the lock's place is reported");
        assert!(
            notice.contains("is a folder or a link, not a lock file"),
            "{notice}"
        );
        assert!(
            r.root.join(LOCK).join("inner").is_dir(),
            "the folder is neither removed nor walked into"
        );
        assert!(!r.root.join(MARKER).exists());
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[cfg(unix)]
    #[test]
    fn two_names_that_are_not_valid_text_are_two_paths() {
        use std::os::unix::ffi::OsStrExt;
        let path = |b: &'static [u8]| Path::new(std::ffi::OsStr::from_bytes(b));
        let (a, b) = (path(b"/x/\xff"), path(b"/x/\xfe"));
        assert_eq!(a.display().to_string(), b.display().to_string());
        assert!(!same_lex(a, b) && same_lex(a, a));
        assert!(!inside_any(path(b"/x/\xff/y"), b) && inside_lex(path(b"/x/\xff/y"), a));
        assert!(!same_lex(a, Path::new("/x/\u{fffd}")));
        assert_eq!(shown(&lexkey(a).unwrap()), "/x/\\xff");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mount_points_are_read_with_their_escaped_letters() {
        let text = b"22 1 8:1 / / rw - ext4 /dev/a rw\n\
            90 22 8:1 /srv/x /home/a\\040b/\\134040/\xff rw,relatime shared:1 - ext4 /dev/a rw\n\
            91 22 0:5 / /odd\\9 rw - tmpfs t rw\n";
        use std::os::unix::ffi::OsStrExt;
        let expected: Vec<&[u8]> = vec![b"/", b"/home/a b/\\040/\xff", b"/odd\\9"];
        let found = mount_points(text);
        let found: Vec<&[u8]> = found.iter().map(|p| p.as_os_str().as_bytes()).collect();
        assert_eq!(found, expected);
        assert!(check_no_mount(Path::new("/")).is_err());
    }

    #[test]
    fn only_programs_named_memb_are_stopped() {
        for yes in [
            "memb",
            "memb (deleted)",
            "memb.old.12",
            "memb.old.12 (deleted)",
        ] {
            assert!(is_memb_program(yes), "{yes}");
        }
        for no in [
            "sh",
            "memb2",
            "memb.sh",
            "memb.old.",
            "memb.new.12",
            "(deleted)",
        ] {
            assert!(!is_memb_program(no), "{no}");
        }
    }

    #[test]
    fn leftover_names_are_matched_exactly() {
        assert_eq!(exe_leftover("memb.exe", "memb.exe.old.123"), Some(false));
        assert_eq!(exe_leftover("memb.exe", "memb.exe.new.9"), Some(true));
        for no in [
            "memb.exe",
            "memb.exe.old",
            "memb.exe.old.",
            "memb.exe.old.abc",
            "memb.exe.old.12x",
            "memb.exe.older.1",
            "memb.exe.new.1.bak",
            "xmemb.exe.old.1",
            "memb.exe.old.-1",
            "memb.exe.old.1 ",
        ] {
            assert_eq!(exe_leftover("memb.exe", no), None, "{no}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_program_copy_refuses_a_link_or_folder_in_the_way_and_touches_nothing_outside() {
        use std::process::Stdio;
        // The temp folder is spelled in its real long form: on a CI runner it is an 8.3 short
        // path (`RUNNER~1`), which memb rightly refuses as an alias, and that is not what is tested.
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let base = PathBuf::from(base.to_string_lossy().trim_start_matches(r"\\?\"));
        let tmp = base.join(format!("memb_bin_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let victim = tmp.join("victim");
        std::fs::create_dir_all(victim.join("sub")).unwrap();
        std::fs::write(victim.join("keep.txt"), "must survive").unwrap();
        let junction = |link: &Path, target: &Path| {
            let ok = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok, "mklink");
        };
        let name = "memb.exe";
        let pid = std::process::id();
        // (1) our own staged name is a junction to the victim: the copy must not be written through it.
        let bin = tmp.join("bin1");
        std::fs::create_dir_all(&bin).unwrap();
        junction(&bin.join(format!("{name}.new.{pid}")), &victim);
        let err = crate::install_stable_exe(&bin).expect_err("a link in the way is refused");
        assert!(err.contains("not an ordinary file"), "{err}");
        // (2) our own aside name is a folder with content: neither removed nor walked into.
        let bin2 = tmp.join("bin2");
        std::fs::create_dir_all(bin2.join(format!("{name}.old.{pid}")).join("inner")).unwrap();
        std::fs::write(
            bin2.join(format!("{name}.old.{pid}"))
                .join("inner")
                .join("x.txt"),
            "keep",
        )
        .unwrap();
        assert!(crate::install_stable_exe(&bin2).is_err());
        assert!(bin2
            .join(format!("{name}.old.{pid}"))
            .join("inner")
            .join("x.txt")
            .is_file());
        // (3) the bin folder itself is a junction.
        let bin3 = tmp.join("bin3");
        junction(&bin3, &victim);
        assert!(crate::install_stable_exe(&bin3)
            .unwrap_err()
            .contains("is a link"));
        // (4) the bin folder lies behind a junction: not even created.
        let behind = tmp.join("behind");
        junction(&behind, &victim);
        assert!(crate::install_stable_exe(&behind.join("bin")).is_err());
        assert!(
            !victim.join("bin").exists(),
            "nothing was created through the link"
        );
        // The victim is untouched through all of it.
        assert_eq!(
            std::fs::read_to_string(victim.join("keep.txt")).unwrap(),
            "must survive"
        );
        assert!(victim.join("sub").is_dir());
        let mut names: Vec<String> = std::fs::read_dir(&victim)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["keep.txt".to_string(), "sub".to_string()],
            "{names:?}"
        );
        for l in [bin.join(format!("{name}.new.{pid}")), bin3, behind] {
            let _ = std::fs::remove_dir(l); // a junction goes as a link; the target is not touched
        }
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn a_starter_that_waited_prints_nothing_once_the_winner_has_finished() {
        let (tmp, r) = populated("winner");
        std::fs::write(r.root.join(LOCK), "1 1").unwrap();
        let root = r.root.clone();
        let winner = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            std::fs::write(root.join(MARKER), "1").unwrap();
            std::fs::remove_file(root.join(LOCK)).unwrap();
        });
        let timing = LockTiming {
            stale: Duration::from_secs(3600),
            wait: Duration::from_secs(10),
        };
        assert!(
            first_run_with(&r, &timing).is_none(),
            "the winner prints the notice, not the waiting starter"
        );
        winner.join().unwrap();
        assert!(!r.root.join(STARTED).exists());
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn the_lock_is_released_when_the_bootstrap_cannot_go_on_and_only_its_owner_removes_it() {
        // A fresh-looking folder where the started marker cannot be written (a folder is in its way).
        let tmp = std::env::temp_dir().join(format!("memb_lock_fail_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("data");
        std::fs::create_dir_all(root.join(STARTED)).unwrap();
        let r = Resolved {
            root: root.clone(),
            source: Source::UserDefault,
        };
        let notice = first_run_with(&r, &LOCK_TIMING).expect("the failure is reported");
        assert!(notice.contains("could not write its marker"), "{notice}");
        assert!(!root.join(LOCK).exists(), "the lock is released on failure");
        assert!(!root.join(MARKER).exists());
        // A lock that was taken over belongs to its new owner: the old guard must not remove it.
        let LockResult::Held(guard) = take_lock(&root, &LOCK_TIMING) else {
            panic!("the lock is free")
        };
        std::fs::write(root.join(LOCK), "someone else").unwrap();
        drop(guard);
        assert_eq!(
            std::fs::read_to_string(root.join(LOCK)).unwrap(),
            "someone else"
        );
        let _ = std::fs::remove_dir_all(tmp);
    }
}
