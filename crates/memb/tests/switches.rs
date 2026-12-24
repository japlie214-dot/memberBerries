//! The kill switches on the real binary (T062 phase P4): `MEMB_OFF`, `MEMB_POCKETS`,
//! `MEMB_POCKET_OFF`, the owner's layer in config.toml (read again on every call), the pocket's own
//! setting, and what `MEMB_NO_MEMORY` still does and does not do.
//!
//! Each test is also a negative control: the switch must silence exactly its scope, and the Memory
//! Pocket and the other pockets must go on working. Everything runs against a temporary data
//! folder with embeddings off; nothing here touches a real store, task or daemon.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

const ALL_OFF: &str = "memb is switched off by the environment (MEMB_OFF=1)";
const POCKETS_ENV: &str = "custom pockets are switched off by the environment (MEMB_POCKETS=0)";
const POCKETS_CONFIG: &str =
    "custom pockets are switched off by the owner (config pockets.enabled)";
const POCKET_ENV: &str = "that pocket is switched off by the environment (MEMB_POCKET_OFF)";
const POCKET_CONFIG: &str = "that pocket is switched off by the owner (config pockets.off)";
const READ_ONLY: &str = "that pocket is read-only by the owner (config pockets.read_only)";

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn start(root: &Path, env: &[(&str, &str)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
        for name in [
            "MEMB_OFF",
            "MEMB_POCKETS",
            "MEMB_POCKET_OFF",
            "MEMB_NO_MEMORY",
            "MEMB_INTERNAL",
            "MEMB_IGNORE_DIRS",
            "MEMB_EMBED_PORT",
            "MEMB_EMBED_MODEL_ID",
            "MEMB_GEMMA_MODEL_DIR",
            "MEMB_EMBED_MRL_DIM",
        ] {
            command.env_remove(name);
        }
        for (k, v) in env {
            command.env(k, v);
        }
        let mut child = command
            .arg("mcp")
            .env("MEMB_EMBED_DISABLE", "1")
            .env("MEMB_DATA_DIR", root)
            .env("MEMB_SCROLL_CAPTURE", "0")
            .env("MEMB_NO_FIRST_RUN", "1")
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_NO_TASK_START", "1")
            .env("MEMB_DAEMON_TASK_NAME", "MemberBerriesDaemon-test-switches")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut c = Self {
            child,
            input,
            output,
        };
        let init = c.rpc("initialize", json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}));
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        writeln!(
            c.input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        c
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc":"2.0","id":10,"method":method,"params":params})
        )
        .unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let result: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(result["id"], 10);
        result
    }

    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let result = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        let r = &result["result"];
        (
            r["isError"].as_bool().unwrap(),
            r["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let (is_error, text) = self.tool(name, args);
        assert!(!is_error, "{name} failed: {text}");
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    fn refused(&mut self, name: &str, args: Value) -> String {
        let (is_error, text) = self.tool(name, args);
        assert!(is_error, "{name} should have been refused, got: {text}");
        text
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "memb-switches-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

/// Two custom pockets `lab` and `kit`, each with the built-in `topic` form, one node in `lab`.
fn two_pockets(root: &Path) {
    let mut c = Client::start(root, &[]);
    for id in ["lab", "kit"] {
        c.ok(
            "create_pocket",
            json!({"id": id, "attach": ["topic"], "confirmed": true}),
        );
    }
    c.ok("remember", json!({"pocket": "lab", "title": "Lab anchor", "desc": "an anchor in the lab", "form": "topic", "confirmed": true}));
    c.ok("remember", json!({"title": "Memory anchor", "desc": "an anchor in memory", "form": "topic", "confirmed": true}));
}

fn node_args(pocket: Option<&str>, title: &str) -> Value {
    let mut v = json!({"title": title, "desc": format!("{title} in detail"), "form": "topic", "confirmed": true});
    if let Some(p) = pocket {
        v["pocket"] = json!(p);
    }
    v
}

#[test]
fn memb_off_answers_every_tool_with_one_sentence_and_the_server_keeps_speaking() {
    let root = temp_root("all-off");
    two_pockets(&root);
    let mut c = Client::start(&root, &[("MEMB_OFF", "1")]);
    // the protocol still works: a host must not see a crash
    let tools = c.rpc("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 18);
    for (tool, args) in [
        ("search", json!({"query": "anchor"})),
        ("search", json!({"query": "anchor", "pocket": "lab"})),
        ("remember", node_args(None, "blocked")),
        ("inspect", json!({"id": 1})),
        ("update", json!({"id": 1, "title": "x", "confirmed": true})),
        ("retract", json!({"id": 1, "confirmed": true})),
        ("scroll_chunk_read", json!({"id": "cc_x_1"})),
        ("curator_preview", json!({"action": {}})),
        ("list_pockets", json!({})),
        ("describe_form", json!({})),
        ("create_pocket", json!({"id": "blocked", "confirmed": true})),
        (
            "delete_pocket",
            json!({"id": "lab", "confirm_id": "lab", "node_count": 1, "confirmed": true}),
        ),
        ("define_form", json!({"definition": {}, "confirmed": true})),
    ] {
        assert_eq!(c.refused(tool, args), ALL_OFF, "{tool}");
    }
    drop(c);
    // nothing was written while it was off: the same server without the switch finds one node
    // in each pocket, no `blocked` pocket exists, and the memory pocket has only its anchor
    let mut c = Client::start(&root, &[]);
    let listed = c.ok("list_pockets", json!({}));
    let ids: Vec<&str> = listed["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(ids, ["memory", "kit", "lab", "Handbook"], "{listed}");
    assert_eq!(listed["pockets"][0]["nodes"], 1);
    assert_eq!(listed["pockets"][2]["nodes"], 1);
    // MEMB_OFF is exactly "1": other values change nothing
    drop(c);
    for not in ["0", "true", ""] {
        let mut c = Client::start(&root, &[("MEMB_OFF", not)]);
        c.ok("search", json!({"query": "anchor"}));
    }
}

#[test]
fn memb_pockets_zero_turns_off_every_custom_pocket_and_only_those() {
    let root = temp_root("pockets-env");
    two_pockets(&root);
    let mut c = Client::start(&root, &[("MEMB_POCKETS", "0")]);
    // the Memory Pocket is untouched
    c.ok("remember", node_args(None, "Memory still works"));
    let found = c.ok("search", json!({"query": "anchor"}));
    assert!(found.as_str().unwrap().contains("Memory anchor"), "{found}");
    // every call that names a custom pocket is refused with the sentence that names the switch
    for pocket in ["lab", "kit"] {
        assert_eq!(
            c.refused("search", json!({"query": "anchor", "pocket": pocket})),
            POCKETS_ENV
        );
        assert_eq!(
            c.refused("remember", node_args(Some(pocket), "blocked")),
            POCKETS_ENV
        );
        assert_eq!(
            c.refused("inspect", json!({"id": 1, "pocket": pocket})),
            POCKETS_ENV
        );
    }
    // the tools that change pockets and forms are refused, the two that only read still answer
    assert_eq!(
        c.refused("create_pocket", json!({"id": "third", "confirmed": true})),
        POCKETS_ENV
    );
    assert_eq!(
        c.refused(
            "update_pocket",
            json!({"id": "lab", "title": "x", "confirmed": true})
        ),
        POCKETS_ENV
    );
    assert_eq!(
        c.refused(
            "delete_pocket",
            json!({"id": "lab", "confirm_id": "lab", "node_count": 1, "confirmed": true})
        ),
        POCKETS_ENV
    );
    assert_eq!(
        c.refused(
            "define_form",
            json!({"definition": {"schema": 1, "name": "x"}, "confirmed": true})
        ),
        POCKETS_ENV
    );
    assert_eq!(
        c.refused(
            "update_form",
            json!({"name": "x", "retired": true, "confirmed": true})
        ),
        POCKETS_ENV
    );
    assert_eq!(
        c.refused("delete_form", json!({"name": "x", "confirmed": true})),
        POCKETS_ENV
    );
    let listed = c.ok("list_pockets", json!({}));
    assert_eq!(listed["custom_pockets_off"], POCKETS_ENV);
    let custom = |p: &&Value| p["built_in"] != true;
    for p in listed["pockets"].as_array().unwrap().iter().filter(custom) {
        assert_eq!(p["state"], "off", "{p}");
        assert_eq!(p["off_reason"], POCKETS_ENV);
        assert!(
            p.get("nodes").is_none(),
            "a pocket that is off is not counted: {p}"
        );
    }
    c.ok("describe_form", json!({}));
    drop(c);
    // negative control: the same data without the switch is untouched
    let mut c = Client::start(&root, &[]);
    let found = c.ok("search", json!({"query": "anchor", "pocket": "lab"}));
    assert!(found.as_str().unwrap().contains("Lab anchor"), "{found}");
    assert_eq!(
        c.ok("list_pockets", json!({}))["pockets"][2]["nodes"],
        1,
        "nothing was written to a pocket while it was off"
    );
}

#[test]
fn memb_pocket_off_names_the_pockets_and_the_rest_keep_working() {
    let root = temp_root("pocket-env");
    two_pockets(&root);
    let mut c = Client::start(&root, &[("MEMB_POCKET_OFF", "lab, nope ,Bad Id")]);
    assert_eq!(
        c.refused("search", json!({"query": "anchor", "pocket": "lab"})),
        POCKET_ENV
    );
    assert_eq!(
        c.refused("remember", node_args(Some("lab"), "blocked")),
        POCKET_ENV
    );
    assert_eq!(
        c.refused(
            "update_pocket",
            json!({"id": "lab", "enabled": true, "confirmed": true})
        ),
        POCKET_ENV,
        "an agent cannot undo the owner's layer"
    );
    assert_eq!(
        c.refused(
            "delete_pocket",
            json!({"id": "lab", "confirm_id": "lab", "node_count": 1, "confirmed": true})
        ),
        POCKET_ENV,
        "a delete is not a way around a switch"
    );
    // the other pocket and the Memory Pocket work
    c.ok("remember", node_args(Some("kit"), "Kit works"));
    c.ok("remember", node_args(None, "Memory works"));
    // the listing still shows the pocket, off, with the reason and without a count
    let listed = c.ok("list_pockets", json!({}));
    let lab = listed["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "lab")
        .unwrap()
        .clone();
    assert_eq!(
        (lab["state"].as_str(), lab["off_reason"].as_str()),
        (Some("off"), Some(POCKET_ENV))
    );
    assert!(lab.get("nodes").is_none());
    let kit = listed["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "kit")
        .unwrap()
        .clone();
    assert_eq!(
        (kit["state"].as_str(), kit["nodes"].as_u64()),
        (Some("on"), Some(1))
    );
    // a form cannot be deleted while a switched-off pocket might hold nodes of it
    c.ok("define_form", json!({"definition": {"schema": 1, "name": "essay", "title": {"max_bytes": 80}, "desc": {"mode": "optional", "max_bytes": 100}}, "confirmed": true}));
    let blocked = c.refused("delete_form", json!({"name": "essay", "confirmed": true}));
    assert!(blocked.contains("is switched off"), "{blocked}");
    drop(c);
    // without the switch the same delete goes through: only the switch stood in the way
    let mut c = Client::start(&root, &[]);
    c.ok("delete_form", json!({"name": "essay", "confirmed": true}));
}

#[test]
fn the_owners_config_layer_is_read_again_on_every_call() {
    let root = temp_root("config-layer");
    two_pockets(&root);
    let mut c = Client::start(&root, &[]);
    c.ok("search", json!({"query": "anchor", "pocket": "lab"}));
    // off in config.toml while the server runs: the very next call is refused, naming the key
    fs::write(root.join("config.toml"), "[pockets]\noff = [\"lab\"]\n").unwrap();
    assert_eq!(
        c.refused("search", json!({"query": "anchor", "pocket": "lab"})),
        POCKET_CONFIG
    );
    assert_eq!(
        c.refused("remember", node_args(Some("lab"), "blocked")),
        POCKET_CONFIG
    );
    c.ok("search", json!({"query": "anchor", "pocket": "kit"}));
    // read-only: reads work, writes name the key
    fs::write(
        root.join("config.toml"),
        "[pockets]\nread_only = [\"lab\"]\n",
    )
    .unwrap();
    c.ok("search", json!({"query": "anchor", "pocket": "lab"}));
    c.ok("inspect", json!({"id": 1, "pocket": "lab"}));
    assert_eq!(
        c.refused("remember", node_args(Some("lab"), "blocked")),
        READ_ONLY
    );
    assert_eq!(
        c.refused(
            "update",
            json!({"pocket": "lab", "id": 1, "title": "x", "confirmed": true})
        ),
        READ_ONLY
    );
    assert_eq!(
        c.refused(
            "retract",
            json!({"pocket": "lab", "id": 1, "confirmed": true})
        ),
        READ_ONLY
    );
    let listed = c.ok("list_pockets", json!({}));
    let lab = listed["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "lab")
        .unwrap()
        .clone();
    assert_eq!(
        (lab["mode"].as_str(), lab["mode_reason"].as_str()),
        (Some("read-only"), Some(READ_ONLY))
    );
    // the feature off as a whole
    fs::write(root.join("config.toml"), "[pockets]\nenabled = false\n").unwrap();
    assert_eq!(
        c.refused("search", json!({"query": "anchor", "pocket": "kit"})),
        POCKETS_CONFIG
    );
    assert_eq!(
        c.refused("create_pocket", json!({"id": "third", "confirmed": true})),
        POCKETS_CONFIG
    );
    c.ok("search", json!({"query": "anchor"}));
    // an agent's own allow_agent_* is read again as well
    fs::write(
        root.join("config.toml"),
        "[pockets]\nallow_agent_create = false\n",
    )
    .unwrap();
    let r = c.refused("create_pocket", json!({"id": "third", "confirmed": true}));
    assert!(r.contains("allow_agent_create"), "{r}");
    // a config that cannot be read keeps the last switches: breaking the file by hand does not turn a pocket back on
    fs::write(root.join("config.toml"), "[pockets]\noff = [\"lab\"]\n").unwrap();
    assert_eq!(
        c.refused("search", json!({"query": "anchor", "pocket": "lab"})),
        POCKET_CONFIG
    );
    fs::write(root.join("config.toml"), "[pockets\noff = broken").unwrap();
    assert_eq!(
        c.refused("search", json!({"query": "anchor", "pocket": "lab"})),
        POCKET_CONFIG
    );
    // back to nothing: everything works again
    fs::write(root.join("config.toml"), "").unwrap();
    c.ok("search", json!({"query": "anchor", "pocket": "lab"}));
    c.ok("remember", node_args(Some("lab"), "Works again"));
}

#[test]
fn a_pockets_own_switch_still_works_and_the_owner_layer_is_stronger() {
    let root = temp_root("own-layer");
    two_pockets(&root);
    let mut c = Client::start(&root, &[]);
    // the pocket's own `enabled` (what update_pocket writes) refuses with its own sentence
    c.ok(
        "update_pocket",
        json!({"id": "lab", "enabled": false, "confirmed": true}),
    );
    let own = c.refused("search", json!({"query": "anchor", "pocket": "lab"}));
    assert!(
        own.contains("switched off") && !own.contains("MEMB_") && !own.contains("config pockets"),
        "{own}"
    );
    // the owner's layer names itself even when the pocket's own switch is off too
    fs::write(root.join("config.toml"), "[pockets]\noff = [\"lab\"]\n").unwrap();
    assert_eq!(
        c.refused("search", json!({"query": "anchor", "pocket": "lab"})),
        POCKET_CONFIG
    );
    // the pocket's own layer can be turned back on by an agent, the owner's cannot
    fs::write(root.join("config.toml"), "").unwrap();
    c.ok(
        "update_pocket",
        json!({"id": "lab", "enabled": true, "confirmed": true}),
    );
    c.ok("search", json!({"query": "anchor", "pocket": "lab"}));
}

#[test]
fn memb_no_memory_keeps_its_narrow_meaning() {
    let root = temp_root("no-memory");
    two_pockets(&root);
    let mut c = Client::start(&root, &[("MEMB_NO_MEMORY", "1")]);
    // it never blocked the tools, and still does not: the Memory Pocket and custom pockets answer
    let found = c.ok("search", json!({"query": "anchor"}));
    assert!(found.as_str().unwrap().contains("Memory anchor"));
    c.ok(
        "remember",
        node_args(None, "Written with the capture switch set"),
    );
    c.ok("remember", node_args(Some("lab"), "Custom pocket too"));
    assert!(c
        .ok("list_pockets", json!({}))
        .get("custom_pockets_off")
        .is_none());
}

fn hook_run(root: &Path, env: &[(&str, &str)], payload: &Value) -> (String, bool) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
    command
        .args(["hook", "prompt-submit", "--cli", "cc"])
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
        .env("MEMB_DATA_DIR", root)
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_SCROLL_CAPTURE", "1")
        .env("MEMB_EMBED_DISABLE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, v) in env {
        command.env(k, v);
    }
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (String::from_utf8(out.stdout).unwrap(), out.status.success())
}

#[test]
fn memb_off_silences_the_hook_and_opens_no_store() {
    let root = temp_root("hook");
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    let payload = json!({"session_id": "s1", "cwd": root.to_str().unwrap(), "prompt": "a question that is long enough to be captured and to ask for recall"});
    // the same hook with the switch off prints nothing, exits cleanly and never creates the database
    assert_eq!(
        hook_run(&data, &[("MEMB_OFF", "1")], &payload),
        (String::new(), true)
    );
    assert!(
        !data.join("memory.redb").exists(),
        "a switched-off hook must not open the store"
    );
    // negative control: without the switch the same hook captures (creates the database)
    let _ = hook_run(&data, &[], &payload);
    assert!(
        data.join("memory.redb").exists(),
        "the control hook should have captured"
    );
}

#[test]
fn memb_off_stops_the_cli_readers_and_the_curator_commands() {
    let root = temp_root("cli");
    for args in [
        vec!["search", "anything"],
        vec!["search", "--json", "anything"],
        vec!["curate"],
        vec!["curate", "--dry-run"],
        vec!["routine", "run-now"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_memb"))
            .args(&args)
            .env_clear()
            .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
            .env("MEMB_DATA_DIR", &root)
            .env("MEMB_NO_FIRST_RUN", "1")
            .env("MEMB_EMBED_DISABLE", "1")
            .env("MEMB_OFF", "1")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(ALL_OFF), "{args:?}: {err}");
    }
    assert!(
        !root.join("memory.redb").exists(),
        "a switched-off command must not open the store"
    );
}

#[test]
fn memb_off_makes_the_daemon_do_nothing_and_say_so_once() {
    let root = temp_root("daemon");
    let mut child = Command::new(env!("CARGO_BIN_EXE_memb"))
        .arg("daemon")
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
        .env("MEMB_DATA_DIR", &root)
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_WEB", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .env("MEMB_EMBED_DISABLE", "1")
        .env("MEMB_OFF", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    // the daemon waits 30 s before its first look; the switch is checked on every pass
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let mut lines = Vec::new();
    let mut said = false;
    while std::time::Instant::now() < deadline && !said {
        if let Ok(line) = rx.recv_timeout(std::time::Duration::from_millis(500)) {
            said = line.contains("switched off by the environment (MEMB_OFF=1)");
            lines.push(line);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(said, "the daemon never said it is off: {lines:?}");
    // the start-up banner and the switch's own line mention curation; nothing else may
    let work: Vec<&String> = lines
        .iter()
        .filter(|l| {
            !l.contains("started; data dir") && !l.contains("switched off by the environment")
        })
        .collect();
    assert!(
        !work.iter().any(|l| l.contains("routine")
            || l.contains("curat")
            || l.contains("pruned")
            || l.contains("staged")),
        "a switched-off daemon must not run the routine or curation: {work:?}"
    );
}

#[test]
fn no_refusal_echoes_a_path_node_text_a_query_or_a_credential() {
    let root = temp_root("privacy");
    two_pockets(&root);
    let root_text = root.to_string_lossy().to_string();
    let secret = "AKIAIOSFODNN7EXAMPLE";
    let node_text = "ZEBRA-PRIVATE-NODE-TEXT-4711";
    let query_text = "QUOKKA-PRIVATE-QUERY-9182";
    let mut texts: Vec<(String, String)> = Vec::new();
    let mut probe = |env: &[(&str, &str)], config: &str| {
        fs::write(root.join("config.toml"), config).unwrap();
        let mut c = Client::start(&root, env);
        for (label, tool, args) in [
            (
                "search",
                "search",
                json!({"query": query_text, "pocket": "lab", "x": secret}),
            ),
            (
                "remember",
                "remember",
                json!({"pocket": "lab", "title": node_text, "desc": node_text, "form": "topic", "confirmed": true}),
            ),
            (
                "remember secret",
                "remember",
                json!({"pocket": "lab", "title": "t", "desc": format!("{secret} {node_text}"), "form": "topic", "confirmed": true}),
            ),
            (
                "memory remember",
                "remember",
                json!({"title": node_text, "desc": node_text, "form": "topic", "confirmed": true}),
            ),
            (
                "update_pocket",
                "update_pocket",
                json!({"id": "lab", "title": "plain", "confirmed": true, "extra": node_text}),
            ),
            (
                "delete_pocket",
                "delete_pocket",
                json!({"id": "lab", "confirm_id": "lab", "node_count": 1, "confirmed": true}),
            ),
            (
                "create_pocket",
                "create_pocket",
                json!({"id": "third", "title": "plain", "confirmed": true, "extra": node_text}),
            ),
            (
                "define_form",
                "define_form",
                json!({"definition": {"schema": 1, "name": "x", "instruction": node_text}, "confirmed": true}),
            ),
            (
                "delete_form",
                "delete_form",
                json!({"name": "essay", "confirmed": true}),
            ),
        ] {
            // a refusal is checked; a call that goes through (the Memory Pocket is not touched by the
            // pocket switches) legitimately returns what was written
            let (is_error, text) = c.tool(tool, args);
            if is_error {
                texts.push((label.to_owned(), text));
            }
        }
        let (_, listed) = c.tool("list_pockets", json!({}));
        texts.push(("list_pockets".to_owned(), listed));
    };
    probe(&[("MEMB_OFF", "1")], "");
    probe(&[("MEMB_POCKETS", "0")], "");
    probe(&[("MEMB_POCKET_OFF", "lab")], "");
    probe(&[], "[pockets]\nenabled = false\n");
    probe(
        &[],
        "[pockets]\noff = [\"lab\"]\nallow_agent_create = false\nallow_agent_delete = false\n",
    );
    probe(&[], "[pockets]\nread_only = [\"lab\"]\n");
    let user = std::env::var("USERNAME").unwrap_or_default();
    for (label, text) in &texts {
        for private in [
            secret,
            node_text,
            query_text,
            root_text.as_str(),
            "memb-switches-privacy",
            "AppData",
            "C:\\",
            "C:/",
            "memory.redb",
        ] {
            assert!(
                !text.contains(private),
                "{label} echoes {private:?}: {text}"
            );
        }
        assert!(
            user.len() < 3 || !text.contains(&user),
            "{label} carries the user name: {text}"
        );
    }
    assert!(
        texts.len() >= 40,
        "the refusals were collected: {}",
        texts.len()
    );
}

#[test]
fn a_write_of_a_custom_form_obeys_the_same_switches() {
    let root = temp_root("custom-write");
    let mut c = Client::start(&root, &[]);
    c.ok("define_form", json!({"definition": {"schema": 1, "name": "essay", "title": {"max_bytes": 80}, "desc": {"mode": "optional", "max_bytes": 200}}, "confirmed": true}));
    c.ok(
        "create_pocket",
        json!({"id": "lab", "attach": ["essay"], "confirmed": true}),
    );
    let essay = |title: &str| json!({"pocket": "lab", "form": "essay", "title": title, "desc": "an essay", "confirmed": true});
    let first = c.ok("remember", essay("First"));
    let id = first["node"]["id"].as_u64().unwrap();
    // off by the owner: remember, update and supersede of a custom form are refused with the owner's sentence
    fs::write(root.join("config.toml"), "[pockets]\noff = [\"lab\"]\n").unwrap();
    assert_eq!(c.refused("remember", essay("Second")), POCKET_CONFIG);
    assert_eq!(
        c.refused(
            "update",
            json!({"pocket": "lab", "id": id, "title": "Changed", "confirmed": true})
        ),
        POCKET_CONFIG
    );
    // read-only by the owner: the same writes are refused, a read goes through
    fs::write(
        root.join("config.toml"),
        "[pockets]\nread_only = [\"lab\"]\n",
    )
    .unwrap();
    assert_eq!(c.refused("remember", essay("Second")), READ_ONLY);
    assert_eq!(
        c.refused(
            "update",
            json!({"pocket": "lab", "id": id, "title": "Changed", "confirmed": true})
        ),
        READ_ONLY
    );
    c.ok("inspect", json!({"pocket": "lab", "id": id}));
    // the environment layer reaches custom-form writes too
    drop(c);
    let mut c = Client::start(&root, &[("MEMB_POCKETS", "0")]);
    fs::write(root.join("config.toml"), "").unwrap();
    assert_eq!(c.refused("remember", essay("Second")), POCKETS_ENV);
    drop(c);
    // nothing was written while it was refused; with the switches gone the same write works
    let mut c = Client::start(&root, &[]);
    assert_eq!(c.ok("list_pockets", json!({}))["pockets"][1]["nodes"], 1);
    c.ok("remember", essay("Second"));
}
