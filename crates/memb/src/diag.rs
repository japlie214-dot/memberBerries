//! Read-only diagnostics: `memb doctor` and `memb inspect session`.
//!
//! Nothing here prints node text or conversation text (only `memb chunk read`, which is
//! gated like the `scroll_chunk_read` tool, does), and nothing is sent to any model: the
//! health check only looks at files, ports and the process table.
use crate::config::Config;
use memb_store::Store;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Session keys are stored as `<cli>_<id>`; accept either form.
pub fn inspect_session(store: &Store, cfg: &Config, wanted: &str) -> Result<Vec<Value>, String> {
    let keys = session_keys(wanted)?;
    let reset = cfg.scroll.dedup_reset_every_n_chunks;
    let mut found = Vec::new();
    for key in keys {
        if let Some(s) = store.with_db(|db| memb_scroll::session_state(db, &key, reset))? {
            let recalls: Vec<Value> = store
                .with_db(|db| memb_scroll::recalls(db, &key))?
                .into_iter()
                .map(|(at, ids)| json!({"message_at_ms": at, "node_ids": ids}))
                .collect();
            found.push(json!({
                "session_key": key,
                "cli": s.cli,
                "messages": s.messages,
                "max_messages": cfg.scroll.max_messages,
                "total_chunks": s.total_chunks,
                "dedup_epoch": s.dedup_epoch,
                "dedup_reset_every_n_chunks": reset,
                "injected_node_ids": s.injected_node_ids,
                "recalls": recalls,
                "last_active_ms": s.last_active_ms,
                "memb_process_private_mib": memb_win::process_private_mib(),
            }));
        }
    }
    Ok(found)
}

/// The memories a session used, with their text: those recall showed it (how often, and when last),
/// those whose title it was shown in the list about its project, and the ones asked for in `also`.
pub fn session_memories(store: &Store, wanted: &str, also: &[u64]) -> Result<Value, String> {
    let mut used: BTreeMap<u64, (u64, u64, bool)> =
        also.iter().map(|id| (*id, (0, 0, false))).collect();
    for key in session_keys(wanted)? {
        for (at, ids) in store.with_db(|db| memb_scroll::recalls(db, &key))? {
            for id in ids {
                let entry = used.entry(id).or_default();
                (entry.0, entry.1) = (entry.0 + 1, at);
            }
        }
        for id in store.with_db(|db| memb_scroll::listed(db, &key))? {
            used.entry(id).or_default().2 = true;
        }
    }
    let mut nodes = store.load_all_nodes()?;
    nodes.extend(memb_core::handbook::nodes(true));
    let memories: Vec<Value> = used
        .iter()
        .filter_map(|(id, (recalled, last_ms, listed))| {
            let n = nodes.get(id)?;
            Some(json!({
                "id": id, "form": n.form.name(), "title": n.title, "desc": n.desc,
                "active": n.status == memb_core::NodeStatus::Active,
                "recalled": recalled, "last_ms": last_ms, "listed": listed,
            }))
        })
        .collect();
    Ok(json!({ "memories": memories }))
}

/// The names a session may be stored under.
fn session_keys(wanted: &str) -> Result<Vec<String>, String> {
    if wanted.is_empty()
        || wanted.len() > 160
        || !wanted
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err("invalid session id".into());
    }
    Ok(
        if ["cc_", "codex_", "agy_"]
            .iter()
            .any(|p| wanted.starts_with(p))
        {
            vec![wanted.to_owned()]
        } else {
            ["cc", "codex", "agy"]
                .iter()
                .map(|cli| format!("{cli}_{wanted}"))
                .collect()
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Info,
    Warn,
    Fail,
}

pub struct Check {
    pub name: std::borrow::Cow<'static, str>,
    pub status: Status,
    pub detail: String,
}

impl Check {
    fn new(name: &'static str, status: Status, detail: impl Into<String>) -> Self {
        Self {
            name: std::borrow::Cow::Borrowed(name),
            status,
            detail: detail.into(),
        }
    }
    /// A check whose name carries an id (one line per pocket).
    fn named(name: String, status: Status, detail: impl Into<String>) -> Self {
        Self {
            name: std::borrow::Cow::Owned(name),
            status,
            detail: detail.into(),
        }
    }
    pub fn line(&self) -> String {
        let tag = match self.status {
            Status::Ok => "ok  ",
            Status::Info => "info",
            Status::Warn => "warn",
            Status::Fail => "FAIL",
        };
        format!("{tag} {}: {}", self.name, self.detail)
    }
}

/// Finds a program the way a command line would: an explicit path, or each `PATH`
/// directory with each `PATHEXT` extension. Nothing is run.
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_lowercase)
        .collect();
    let try_in = |dir: &Path| -> Option<PathBuf> {
        let base = dir.join(program);
        if base.is_file() {
            return Some(base);
        }
        exts.iter()
            .map(|e| dir.join(format!("{program}{e}")))
            .find(|p| p.is_file())
    };
    if program.contains(['\\', '/']) {
        return try_in(Path::new(""));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| try_in(&dir))
}

fn command_check(name: &'static str, command: &str, what: &str) -> Check {
    let program = command.split_whitespace().next().unwrap_or("");
    // `cmd /C ...` runs through cmd.exe: the real program is not looked up here.
    match resolve_program(program) {
        Some(path) => {
            let shim = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
            if shim {
                Check::new(name, Status::Warn, format!("{what} `{program}` resolves to a .cmd/.bat shim ({}); memb starts commands without a shell, so give it as `cmd /C ...`", path.display()))
            } else {
                Check::new(
                    name,
                    Status::Ok,
                    format!("{what} `{program}` found at {}", path.display()),
                )
            }
        }
        None => Check::new(
            name,
            Status::Warn,
            format!("{what} `{program}` was not found on PATH; curation with it would fail"),
        ),
    }
}

/// Where the technical detail of a failed tool call went, and what the last few failures were.
/// Informational: a tool reply carries only a fixed sentence (see `errlog`).
fn error_log_check(root: &Path) -> Check {
    match crate::errlog::summary(root) {
        None => Check::new("error log", Status::Info, format!("no internal failures recorded ({} is created on the first one)", crate::errlog::LOG_NAME)),
        Some((count, kinds)) => Check::new(
            "error log",
            Status::Info,
            format!(
                "{} holds {count} line(s); the last kinds were: {}. Each line is: time, tool, kind, technical text (never node text or queries)",
                root.join(crate::errlog::LOG_NAME).display(),
                if kinds.is_empty() { "none".to_string() } else { kinds.join(", ") }
            ),
        ),
    }
}

fn scheduled_task_check() -> Check {
    const DEFAULT_NAME: &str = "MemberBerriesDaemon";
    // The override exists so tests can use a throwaway task instead of the real one.
    let name_owned =
        std::env::var("MEMB_DAEMON_TASK_NAME").unwrap_or_else(|_| DEFAULT_NAME.to_owned());
    let name: &str = &name_owned;
    // Only memb's own task names are looked up; any other value is reported, not queried.
    if let Err(e) = crate::setup::valid_task_name(name) {
        return Check::new("scheduled task", Status::Info, format!("not queried: {e}"));
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("schtasks")
            .args(["/Query", "/TN", name, "/V", "/FO", "LIST"])
            .stdin(std::process::Stdio::null())
            .output();
        let Ok(out) = out else {
            return Check::new(
                "scheduled task",
                Status::Info,
                "could not query the Task Scheduler",
            );
        };
        if !out.status.success() {
            return Check::new(
                "scheduled task",
                Status::Info,
                format!("{name} is not installed (optional; see scripts/install-daemon-task.ps1)"),
            );
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let field = |label: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(label))
                .map(|v| v.trim().to_owned())
                .unwrap_or_default()
        };
        let state = field("Status:");
        let target = field("Task To Run:");
        let exe = target
            .trim_matches('"')
            .split("\" ")
            .next()
            .unwrap_or("")
            .trim_matches('"')
            .to_owned();
        let exe = exe
            .split(" daemon")
            .next()
            .unwrap_or("")
            .trim_matches('"')
            .to_owned();
        if !exe.is_empty() && !Path::new(&exe).is_file() {
            return Check::new("scheduled task", Status::Warn, format!("{name} ({state}) points at a program that does not exist: {exe}; run `memb daemon install-exe`, then scripts/install-daemon-task.ps1 -Repoint"));
        }
        Check::new(
            "scheduled task",
            Status::Ok,
            format!("{name}: {state}; runs {exe}"),
        )
    }
    #[cfg(not(windows))]
    {
        const KIND: &str = "scheduled task";
        if !crate::setup::task_exists(name) {
            return Check::new(
                KIND,
                Status::Info,
                format!("{name} is not installed (optional; `memb setup task` installs it)"),
            );
        }
        match crate::systemd::state(name) {
            Err(e) => Check::new(KIND, Status::Info, format!("could not ask systemd: {e}")),
            Ok((state, exe)) if !exe.is_file() => Check::new(KIND, Status::Warn, format!("{name} ({state}) points at a program that does not exist; run `memb setup task`: {}", exe.display())),
            Ok((state, _)) if state == "failed" => Check::new(KIND, Status::Warn, format!("{name} failed; `journalctl --user -u {name}` says why, `memb setup task` starts it again")),
            Ok((state, exe)) => Check::new(KIND, Status::Ok, format!("{name}: {state}; runs {}{}", exe.display(), crate::setup::daemon_folder(name).map_or(String::new(), |f| format!(" on the data folder {}", f.display())))),
        }
    }
}

fn hook_files_check(capture_cfg: bool) -> Check {
    let Ok(exe) = std::env::current_exe() else {
        return Check::new("hook files", Status::Info, "cannot locate this program");
    };
    let in_plugin = exe
        .parent()
        .is_some_and(|p| p.file_name().is_some_and(|n| n == "server"));
    let capture = if crate::capture_enabled_for(capture_cfg) {
        "capture is ON"
    } else {
        "capture is off (scroll.capture is false or MEMB_SCROLL_CAPTURE=0)"
    };
    let kill = if std::env::var("MEMB_NO_MEMORY").ok().as_deref() == Some("1") {
        "; kill switch MEMB_NO_MEMORY is set"
    } else {
        ""
    };
    if !in_plugin {
        return Check::new(
            "hook files",
            Status::Info,
            format!("not running from a plugin package's server folder; {capture}{kill}"),
        );
    }
    let root = exe.parent().and_then(Path::parent).unwrap_or(Path::new(""));
    let found: Vec<&str> = [
        ("hooks/hooks.json", "Claude/Codex"),
        ("hooks.json", "Antigravity"),
    ]
    .iter()
    .filter(|(rel, _)| root.join(rel).is_file())
    .map(|(_, host)| *host)
    .collect();
    if found.is_empty() {
        Check::new(
            "hook files",
            Status::Warn,
            format!("this package has no hooks file; {capture}{kill}"),
        )
    } else {
        Check::new(
            "hook files",
            Status::Ok,
            format!("hooks file present ({}); {capture}{kill}", found.join(", ")),
        )
    }
}

/// The hint when no backend is configured: which build fits this machine, or that none does.
fn memb_embed_hint() -> String {
    let hw = memb_win::probe_hardware();
    match crate::models::recommend(&hw) {
        Ok(v) => format!(
            "no embedding backend: lexical-only search. `memb models install` downloads the EmbeddingGemma 2 {} build ({:.0} MB, verified, {}-wide vectors) that fits this machine, and memb then uses it automatically",
            v.name(),
            v.manifest().total_bytes() as f64 / 1e6,
            v.mrl_dim()
        ),
        Err(reason) => format!(
            "no embedding backend: lexical-only search, and this machine is below the floor for a local model ({reason})"
        ),
    }
}

/// Whether the vector index is built for the current nodes, and how much of an unfinished
/// build is already saved (a search never waits for it; the MCP server builds it in the
/// background and resumes from what is saved).
fn vector_index_check(store: &Store) -> Check {
    match memb_rag::index_health(store) {
        Ok(h) => {
            let (status, detail) = index_state(&h, MEMORY_INDEX_FIX);
            Check::new("vector index", status, detail)
        }
        Err(_) => Check::new("vector index", Status::Info, "could not be read"),
    }
}

/// What to do about a saved index that disagrees with its store: the Memory Pocket cannot be
/// reindexed by any command (like everything else about it), so its index is built again by the
/// next change; a custom pocket has `memb pocket reindex`.
const MEMORY_INDEX_FIX: &str = "the index is built again at the next change to the Memory Pocket";
const POCKET_INDEX_FIX: &str =
    "memb pocket reindex <id> drops the saved index so the next search builds it again";

/// One fixed sentence for the state of a vector index against its store (T070): not built, in
/// sync, behind (older than the store, which is what every write causes until the next build), or
/// disagreeing (a set built for the current store that holds a vector for a node that is not
/// active, or lacks one for an active node). Only a disagreement is a warning.
fn index_state(h: &memb_rag::IndexHealth, fix: &str) -> (Status, String) {
    if h.rows.is_empty() && h.cached_vectors == 0 {
        return (Status::Info, format!("not built yet ({} active nodes); searches use lexical search until a running memb mcp has built it in the background", h.active));
    }
    if h.disagrees() {
        let (orphans, missing) = h
            .rows
            .iter()
            .filter(|r| r.current)
            .fold((0, 0), |a, r| (a.0 + r.orphans, a.1 + r.missing));
        return (
            Status::Warn,
            format!("the saved index and the store disagree: {orphans} saved vector(s) belong to no active node and {missing} active node(s) have none; {fix}"),
        );
    }
    if h.rows.iter().any(|r| r.current) {
        (
            Status::Ok,
            format!(
                "in sync with the store: {} active nodes, {} saved document vectors",
                h.active, h.cached_vectors
            ),
        )
    } else {
        (
            Status::Info,
            format!(
                "behind the store (built at an older version): {} of {} active nodes have no saved vector yet; a running memb mcp builds them in the background, searches meanwhile use the saved vectors plus lexical search",
                h.pending(),
                h.active
            ),
        )
    }
}

fn embedding_check(root: &Path, snowflake: Option<&crate::config::Snowflake>) -> Check {
    if std::env::var("MEMB_EMBED_DISABLE").ok().as_deref() == Some("1") {
        return Check::new("embeddings", Status::Info, "disabled: lexical-only search");
    }
    if let Some(dir) = std::env::var_os("MEMB_GEMMA_MODEL_DIR").filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        let ready = dir.join("tokenizer.json").is_file()
            && dir.join("onnx").join("model_q4.onnx").is_file()
            && dir.join("onnx").join("model_q4.onnx_data").is_file();
        return if ready {
            Check::new(
                "embeddings",
                Status::Ok,
                format!(
                    "in-process EmbeddingGemma 2 model files present in {}",
                    dir.display()
                ),
            )
        } else {
            Check::new("embeddings", Status::Warn, format!("MEMB_GEMMA_MODEL_DIR={} lacks tokenizer.json, onnx/model_q4.onnx or onnx/model_q4.onnx_data (run `memb models install` to fetch the verified model); search falls back to lexical", dir.display()))
        };
    }
    let port = std::env::var("MEMB_EMBED_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0);
    // No backend was chosen: a model installed by `memb models install` is used automatically
    // (the doctor does not load the environment the way the server does, so look for it here).
    if port.is_none() && crate::models::is_disabled(root) {
        let installed =
            crate::models::installed_variant(root, &memb_win::probe_hardware()).is_some();
        return Check::new(
            "embeddings",
            Status::Info,
            format!("automatic local model disabled by `memb models disable` ({}); lexical-only search; `memb models enable` turns it back on", if installed { "a model is installed" } else { "none installed" }),
        );
    }
    if port.is_none() {
        if let Some((variant, dir)) =
            crate::models::installed_variant(root, &memb_win::probe_hardware())
        {
            let spare = if snowflake.is_some() {
                "; Snowflake is configured but stays unused while the local model is"
            } else {
                ""
            };
            return Check::new(
                "embeddings",
                Status::Ok,
                format!("EmbeddingGemma 2 {} build installed in {}; memb uses it automatically with {}-wide vectors{spare}", variant.name(), dir.display(), variant.mrl_dim()),
            );
        }
    }
    if let (None, Some(sf)) = (port, snowflake) {
        let model = sf
            .model
            .clone()
            .unwrap_or_else(|| memb_embed::snowflake::DEFAULT_MODEL.to_string());
        return match crate::config::expand_path(&sf.key_file, "embeddings.snowflake.key_file").and_then(|p| memb_embed::snowflake::load_key(&p).map(|_| p)) {
            Ok(_) => Check::new(
                "embeddings",
                Status::Ok,
                format!("Snowflake AI_EMBED ({model}, account {}) is the embedding backend: node titles, descriptions and search queries are sent to Snowflake; the key file is readable (no request was made)", sf.account),
            ),
            Err(reason) => Check::new("embeddings", Status::Warn, format!("Snowflake is configured but unusable ({reason}); search falls back to lexical")),
        };
    }
    match port {
        Some(port) => {
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
            // Only a connection attempt: nothing is sent to the listener.
            match std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500))
            {
                Ok(_) => Check::new(
                    "embeddings",
                    Status::Ok,
                    format!("something is listening on 127.0.0.1:{port} (nothing was sent to it)"),
                ),
                Err(_) => Check::new(
                    "embeddings",
                    Status::Warn,
                    format!(
                        "nothing is listening on 127.0.0.1:{port}; search falls back to lexical"
                    ),
                ),
            }
        }
        None => Check::new("embeddings", Status::Info, memb_embed_hint()),
    }
}

fn resource_check() -> Check {
    let hw = memb_win::probe_hardware();
    let tier = memb_win::choose_tier(&hw);
    let job = {
        #[cfg(windows)]
        {
            if memb_win::KillOnCloseJob::new().is_ok() {
                "job objects available (the daemon and MCP server apply a 2 GiB cap)"
            } else {
                "job objects NOT available"
            }
        }
        #[cfg(not(windows))]
        {
            "the daemon service has a 2 GiB cap, the MCP server only its own memory governor"
        }
    };
    let private = memb_win::process_private_mib().map_or("?".to_owned(), |m| m.to_string());
    let status = if job.contains("NOT") {
        Status::Warn
    } else {
        Status::Ok
    };
    Check::new(
        "resources",
        status,
        format!(
            "{job}; {} physical cores, {} MiB RAM, AVX-512 {}, AVX2+FMA {} -> tier {tier:?}; this process uses {private} MiB",
            hw.physical_cores,
            hw.total_ram_mib,
            hw.avx512,
            hw.avx2_fma
        ),
    )
}

/// Advice about where the data folder lives, or `None` when it is fine. A packaged app (the Claude
/// desktop app is one) has its writes under `%LOCALAPPDATA%` redirected into its package folder,
/// so a memb started by the app and a memb started by anything else (the scheduled task, Codex,
/// Antigravity, a terminal) can silently use two different folders. memb's own per-user folder
/// (`%USERPROFILE%\.memberBerries\data`, the default) or a `MEMB_DATA_DIR` outside AppData is the
/// same folder for everyone. `source` says which rule picked the folder.
pub fn data_dir_advice(root: &Path, source: crate::setup::Source) -> Option<String> {
    use crate::setup::Source;
    let lower = root.display().to_string().replace('/', "\\").to_lowercase();
    if lower.contains("\\packages\\") && lower.contains("\\localcache\\") {
        let fix = match source {
            Source::Env => "Fix: point MEMB_DATA_DIR at a folder outside AppData (or unset it so memb uses %USERPROFILE%\\.memberBerries\\data), copy memory.redb, config.toml and the models folder there, then restart every host and the daemon.",
            _ => "Fix: run `memb setup migrate` (copies the store to %USERPROFILE%\\.memberBerries\\data, which memb then uses), then restart every host (the Claude app, Codex, Antigravity) and the daemon.",
        };
        return Some(format!("{} is inside an app package: this process sees a redirected %LOCALAPPDATA%, so programs outside the app see a different folder and a different store. {fix}", root.display()));
    }
    if source == Source::Legacy {
        return Some("memb is using the old %LOCALAPPDATA%\\memberBerries folder. A packaged app such as the Claude desktop app redirects that folder, so hosts can end up with separate stores. Fix: run `memb setup migrate` (copies it to %USERPROFILE%\\.memberBerries\\data, which memb then uses), then restart every host and the daemon.".to_string());
    }
    None
}

/// What in the data folder other users of this computer can read, or `None`. A file is theirs only
/// when every folder on the way to it lets them through.
#[cfg(unix)]
fn readable_by_others(root: &Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let real = root.canonicalize().ok()?;
    let allowed = |p: &Path, bits: u32| {
        std::fs::metadata(p).map_or(0, |m| m.permissions().mode()) & bits == bits
    };
    // First everyone, then the members of the group.
    let (who, bit) = [("every user", 0o001), ("its group", 0o010)]
        .into_iter()
        .find(|(_, x)| {
            real.ancestors().skip(1).all(|a| allowed(a, *x))
                && (allowed(&real, x * 4)
                    || (allowed(&real, *x) && allowed(&real.join("memory.redb"), x * 4)))
        })?;
    let what = if allowed(&real, bit) && allowed(&real.join("memory.redb"), bit * 4) {
        "memory.redb"
    } else {
        "the list of files in the data folder"
    };
    Some(format!(
        "{what} can be read by {who} of this computer; `chmod 700 {}` keeps it to you",
        root.display()
    ))
}

/// How long doctor keeps trying a store that another memb process is using.
const STORE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);
/// How long the per-pocket doctor lines wait for a busy pocket (up to 16 of them).
const POCKET_PATIENCE: std::time::Duration = std::time::Duration::from_secs(3);

const BUSY_SENTENCE: &str = "memory.redb is busy: another memb process kept it for over 30 s; nothing was found wrong with it. Run `memb doctor` again when that process is done";

fn is_busy(error: &str) -> bool {
    memb_store::classify(error) == memb_store::ErrorKind::Busy
}

/// Runs `f` again while it fails only because the store is busy, until `patience` has passed.
fn while_busy<T>(
    patience: std::time::Duration,
    mut f: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    let deadline = std::time::Instant::now() + patience;
    loop {
        match f() {
            Err(e) if is_busy(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// The whole health check. `store` is `None` when it could not be opened.
pub fn doctor(
    root: &Path,
    config: &Result<Config, String>,
    store: Option<&Store>,
    now_ms: u64,
) -> Vec<Check> {
    let mut checks = vec![Check::new(
        "version",
        Status::Ok,
        format!("memb {}", env!("CARGO_PKG_VERSION")),
    )];
    checks.push(if root.is_dir() {
        Check::new("data dir", Status::Ok, root.display().to_string())
    } else {
        Check::new(
            "data dir",
            Status::Fail,
            format!("{} does not exist", root.display()),
        )
    });
    if cfg!(windows) {
        let source =
            crate::setup::resolve_from_env().map_or(crate::setup::Source::Env, |r| r.source);
        if let Some(advice) = data_dir_advice(root, source) {
            checks.push(Check::new("data dir location", Status::Warn, advice));
        }
    }
    #[cfg(unix)]
    if let Some(advice) = readable_by_others(root) {
        checks.push(Check::new("data dir access", Status::Warn, advice));
    }
    // A store another memb process is using is not a broken store: doctor waits for it (each
    // attempt already waits up to 3 s for the lock) and, if it stays busy, says so as a warning
    // instead of reporting a failure it did not find (T063).
    let opened;
    let store = match store {
        Some(store) => Ok(store),
        None => match while_busy(STORE_PATIENCE, || Store::open(root)) {
            Ok(s) => {
                opened = s;
                Ok(&opened)
            }
            Err(e) => Err(e),
        },
    };
    match &store {
        Ok(store) => {
            let size = std::fs::metadata(root.join("memory.redb")).map(|m| m.len()).unwrap_or(0);
            let nodes = while_busy(STORE_PATIENCE, || store.load_all_nodes().map(|n| n.len()));
            checks.push(match nodes {
                Ok(n) => Check::new("database", Status::Ok, format!("memory.redb opens (lock acquired), {n} nodes, {} KiB", size / 1024)),
                Err(e) if is_busy(&e) => Check::new("database", Status::Warn, BUSY_SENTENCE),
                Err(_) => Check::new("database", Status::Fail, "memory.redb opened but its nodes could not be read"),
            });
        }
        Err(e) if is_busy(e) => checks.push(Check::new("database", Status::Warn, BUSY_SENTENCE)),
        Err(_) => checks.push(Check::new("database", Status::Fail, "memory.redb could not be opened (is another memb holding it, or is the data dir read-only?)")),
    }
    let store = store.ok();
    match config {
        Ok(cfg) => {
            checks.push(Check::new(
                "config",
                Status::Ok,
                "config.toml is valid (or absent: defaults)",
            ));
            checks.push(embedding_check(root, cfg.embeddings.snowflake.as_ref()));
            if let Some(store) = store {
                checks.push(vector_index_check(store));
            }
            checks.push(command_check(
                "curation model",
                &cfg.curator.cli_command,
                "main model",
            ));
            for (i, fallback) in cfg.curator.fallbacks().into_iter().enumerate() {
                checks.push(command_check(
                    if i == 0 {
                        "curation fallback"
                    } else {
                        "curation fallback (next)"
                    },
                    fallback,
                    "fallback model",
                ));
            }
            let mut curation = format!(
                "daemon curation {}, auto-apply {} ({})",
                if cfg.curator.daemon_enabled {
                    "ON"
                } else {
                    "off"
                },
                if cfg.curator.auto_apply { "ON" } else { "off" },
                if cfg.curator.max_auto_edits == 0 {
                    "no limit per run".to_string()
                } else {
                    format!("max {} per run", cfg.curator.max_auto_edits)
                }
            );
            if let Some(store) = store {
                let slots = 1 + cfg.curator.fallbacks().len();
                for slot in 0..slots {
                    if let Ok((until, strikes)) =
                        store.with_db(|db| memb_curator::links::quota_backoff(db, slot))
                    {
                        if until > now_ms {
                            let mins = (until - now_ms).div_ceil(60_000);
                            curation.push_str(&format!(
                                "; model {} waits for its quota ~{mins} min (hit {strikes}x)",
                                slot + 1
                            ));
                        }
                    }
                }
                if store
                    .with_db(memb_curator::links::auto_apply_paused)
                    .unwrap_or(false)
                {
                    curation.push_str("; auto-apply is PAUSED (memb proposals resume)");
                }
            }
            checks.push(Check::new("curation", Status::Info, curation));
            if cfg.curator.daemon_enabled && !crate::curation_program_found(cfg) {
                checks.push(Check::new("curation program", Status::Warn, "daemon curation is on but neither the main nor the fallback curation program was found on PATH, so the daemon skips curation; install agy or codex, or set curator.cli_command"));
            }
        }
        Err(_) => checks.push(Check::new(
            "config",
            Status::Fail,
            "config.toml is not valid (run any memb command to see which setting)",
        )),
    }
    if let Ok(cfg) = config {
        checks.extend(pocket_checks(root, cfg, now_ms));
        let (late, line) = crate::backup::state(root, cfg, now_ms);
        let status = if late { Status::Warn } else { Status::Info };
        checks.push(Check::new("backups", status, line));
        if let Some((late, line)) = crate::cloud::state(root, cfg, now_ms) {
            let status = if late { Status::Warn } else { Status::Info };
            checks.push(Check::new("backups on GitHub", status, line));
        }
    }
    checks.push(resource_check());
    checks.push(hook_files_check(
        config.as_ref().map_or(true, |c| c.scroll.capture),
    ));
    checks.push(scheduled_task_check());
    checks.push(error_log_check(root));
    checks
}

/// The size in bytes of a folder tree, without following links (a link counts as itself).
fn tree_size(path: &Path, depth: u32) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() || meta.file_type().is_symlink() || depth == 0 {
        return if meta.is_file() { meta.len() } else { 0 };
    }
    std::fs::read_dir(path).map_or(0, |entries| {
        entries
            .flatten()
            .map(|e| tree_size(&e.path(), depth - 1))
            .sum()
    })
}

/// The switches, the custom pockets and forms, and the trash (T062 P4), and one line per custom
/// pocket with its state, mode, node counts, forms, size and index (P5). A pocket the owner or
/// its own record switched off is not read or counted. The counts above the lines come from
/// folder names and the form registry, so they cost nothing.
pub fn pocket_checks(root: &Path, cfg: &Config, now_ms: u64) -> Vec<Check> {
    let sw = crate::switches::Switches::from_config(cfg);
    let mut out = Vec::new();
    let off = sw.is_all_off() || sw.pockets_off_reason().is_some();
    out.push(Check::new(
        "switches",
        if off { Status::Warn } else { Status::Info },
        sw.lines().join("; "),
    ));
    let pockets = memb_store::pocket_ids(root);
    let forms = memb_forms::Registry::at(root).and_then(|r| r.list());
    let trash = memb_store::trash_entries(root);
    let (Ok(pockets), Ok(forms), Ok(trash)) = (&pockets, &forms, &trash) else {
        out.push(Check::new("pockets", Status::Fail, "the pockets folder, the form registry or the trash cannot be read (memb.log may say more)"));
        return out;
    };
    let custom_forms = forms.iter().filter(|f| !f.builtin).count();
    out.push(Check::new(
        "pockets",
        Status::Info,
        format!(
            "{} custom pocket(s) of {} allowed, {custom_forms} custom form(s) of {} allowed",
            pockets.len(),
            memb_store::MAX_POCKETS,
            memb_forms::MAX_CUSTOM_FORMS
        ),
    ));
    for id in pockets {
        out.push(pocket_line(root, &sw, id));
    }
    if trash.is_empty() {
        out.push(Check::new("pocket trash", Status::Info, "empty"));
    } else {
        let keep_ms = u64::from(cfg.pockets.trash_days) * 86_400_000;
        let expired = trash
            .iter()
            .filter(|e| {
                e.deleted_ms()
                    .is_some_and(|t| now_ms.saturating_sub(t) >= keep_ms)
            })
            .count();
        let size: u64 = tree_size(&root.join("pockets").join(".trash"), 8);
        let mut line = format!("{} entr{}, {} KiB; `memb pocket trash` lists them, `memb pocket restore` brings one back", trash.len(), if trash.len() == 1 { "y" } else { "ies" }, size / 1024);
        if expired > 0 {
            line.push_str(&format!("; {expired} past the {}-day retention: `memb pocket purge --expired` removes them for good (memb never does by itself)", cfg.pockets.trash_days));
        }
        out.push(Check::new(
            "pocket trash",
            if expired > 0 {
                Status::Warn
            } else {
                Status::Info
            },
            line,
        ));
    }
    out
}

/// The `pocket <id>` line: state, mode, nodes, forms, size on disk and the index state.
fn pocket_line(root: &Path, sw: &crate::switches::Switches, id: &str) -> Check {
    let name = format!("pocket {id}");
    if let Some(why) = sw.pocket_off_reason(id) {
        return Check::named(name, Status::Info, format!("off: {why}; not opened"));
    }
    let (store, meta) = match Store::open_pocket(root, id) {
        Ok(opened) => opened,
        Err(e) if is_busy(&e) => {
            return Check::named(
                name,
                Status::Warn,
                "busy: another memb has it open right now",
            )
        }
        Err(_) => {
            return Check::named(
                name,
                Status::Fail,
                "cannot be opened (damaged or not a pocket); memb.log may say more",
            )
        }
    };
    if !meta.enabled {
        return Check::named(
            name,
            Status::Info,
            "off: the pocket's own setting (enabled is false); not read",
        );
    }
    let mode = if sw.pocket_read_only_reason(id).is_some() {
        "read-only (owner)"
    } else if meta.mode == memb_store::PocketMode::ReadOnly {
        "read-only"
    } else {
        "read-write"
    };
    let size = std::fs::metadata(root.join("pockets").join(id).join("memory.redb"))
        .map(|m| m.len())
        .unwrap_or(0);
    let usage = match while_busy(POCKET_PATIENCE, || store.usage()) {
        Ok(u) => u,
        Err(e) if is_busy(&e) => {
            return Check::named(
                name,
                Status::Warn,
                "busy: another memb has it open right now",
            )
        }
        Err(_) => {
            return Check::named(
                name,
                Status::Fail,
                "its nodes cannot be read (damaged); memb.log may say more",
            )
        }
    };
    let forms = if meta.attached.is_empty() {
        "none".to_owned()
    } else {
        meta.attached.join(", ")
    };
    let (status, index) = match memb_rag::index_health(&store) {
        Ok(h) => index_state(&h, POCKET_INDEX_FIX),
        Err(_) => (Status::Info, "the index could not be read".to_owned()),
    };
    Check::named(
        name,
        status,
        format!(
            "{mode}, {} active of {} nodes, forms: {forms}, {} KiB; index {index}",
            usage.active,
            usage.total,
            size / 1024
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T063: a busy store is waited for; any other error, and a store that stays busy past the
    /// patience, come back as they are.
    #[test]
    fn a_busy_store_is_retried_and_other_errors_are_not() {
        let busy = "timed out waiting for OS lock on C:\\x\\store.lock";
        let mut tries = 0;
        assert_eq!(
            while_busy(std::time::Duration::from_secs(5), || {
                tries += 1;
                if tries < 3 {
                    Err(busy.to_string())
                } else {
                    Ok(7)
                }
            }),
            Ok(7)
        );
        assert_eq!(tries, 3, "retried while busy");
        let mut tries = 0;
        let damaged = while_busy(
            std::time::Duration::from_secs(5),
            || -> Result<(), String> {
                tries += 1;
                Err("open redb: invalid database header".into())
            },
        );
        assert!(
            damaged.is_err() && tries == 1,
            "a non-busy error is not retried"
        );
        let started = std::time::Instant::now();
        let r = while_busy(
            std::time::Duration::from_millis(200),
            || -> Result<(), String> { Err(busy.to_string()) },
        );
        assert!(
            r.is_err_and(|e| is_busy(&e)) && started.elapsed() < std::time::Duration::from_secs(2),
            "gives up after the patience"
        );
    }

    /// T063: while another holder keeps the store lock for a while, doctor waits and reports the
    /// database as fine (before: "FAIL database: … nodes could not be read").
    #[test]
    fn doctor_waits_for_a_store_another_process_holds_briefly() {
        let root = std::env::temp_dir().join(format!(
            "memb-diag-busy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join("store.lock"))
            .unwrap();
        holder.lock().unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(4500)); // longer than one 3 s lock wait
            holder.unlock().unwrap();
        });
        let checks = doctor(&root, &Ok(Config::default()), Some(&store), 0);
        release.join().unwrap();
        let db = checks
            .iter()
            .find(|c| c.line().contains("database"))
            .unwrap();
        assert_eq!(db.status, Status::Ok, "{}", db.line());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn data_dir_advice_flags_a_package_folder_and_the_old_store() {
        use crate::setup::Source;
        let packaged =
            Path::new(r"C:\Users\u\AppData\Local\Packages\Claude_x\LocalCache\Local\memberBerries");
        // Inside an app package: warned whichever rule picked it (a variable may point into the package).
        assert!(data_dir_advice(packaged, Source::Env)
            .unwrap()
            .contains("inside an app package"));
        assert!(data_dir_advice(packaged, Source::Legacy)
            .unwrap()
            .contains("memb setup migrate"));
        // Forward slashes and a different case are the same folder.
        assert!(data_dir_advice(
            Path::new("c:/users/u/appdata/local/PACKAGES/Claude_x/localcache/local/memberBerries"),
            Source::Env
        )
        .is_some());
        // memb's own per-user folder, and a fixed folder from the variable, are fine.
        assert!(data_dir_advice(
            Path::new(r"C:\Users\u\.memberBerries\data"),
            Source::UserDefault
        )
        .is_none());
        assert!(
            data_dir_advice(Path::new(r"C:\Users\u\.memberBerries\data"), Source::Env).is_none()
        );
        // The old store is offered for migration, with the exact command.
        let legacy = data_dir_advice(
            Path::new(r"C:\Users\u\AppData\Local\memberBerries"),
            Source::Legacy,
        )
        .unwrap();
        assert!(
            legacy.contains("old %LOCALAPPDATA%") && legacy.contains("`memb setup migrate`"),
            "{legacy}"
        );
        // A folder merely named Packages is not an app package.
        assert!(data_dir_advice(Path::new(r"D:\work\Packages\data"), Source::Env).is_none());
    }

    #[test]
    fn a_program_is_found_by_path_and_extension_and_a_missing_one_is_not() {
        // cmd.exe is on every Windows PATH; a made-up name is nowhere.
        #[cfg(windows)]
        assert!(resolve_program("cmd").is_some());
        assert!(resolve_program("memb-no-such-program-xyz").is_none());
        assert!(resolve_program("C:/no/such/dir/prog").is_none());
    }

    #[test]
    fn check_lines_carry_their_status() {
        assert!(Check::new("x", Status::Ok, "fine")
            .line()
            .starts_with("ok   x: fine"));
        assert!(Check::new("x", Status::Fail, "bad")
            .line()
            .starts_with("FAIL x: bad"));
    }

    #[test]
    fn the_error_log_line_says_where_the_log_is_and_what_the_last_failures_were() {
        let dir = std::env::temp_dir().join(format!("memb-diag-errlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let none = error_log_check(&dir);
        assert_eq!(none.status, Status::Info);
        assert!(
            none.line().contains("no internal failures recorded"),
            "{}",
            none.line()
        );
        crate::errlog::record(&dir, "search", "busy", "timed out");
        crate::errlog::record(
            &dir,
            "remember",
            "damaged",
            "open redb: I/O error: invalid data",
        );
        let some = error_log_check(&dir);
        assert_eq!(some.status, Status::Info);
        let line = some.line();
        assert!(
            line.contains("memb.log")
                && line.contains("2 line(s)")
                && line.contains("busy, damaged"),
            "{line}"
        );
        assert!(
            !line.contains("timed out") && !line.contains("invalid data"),
            "the technical text stays in the log: {line}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
