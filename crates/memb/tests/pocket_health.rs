//! T062 phase P5 on the real binary: the config file an older memb can still read, one doctor
//! line per pocket with the index/store sync check, `memb pocket reindex`, the introspection
//! sections of `list_pockets`, and `memb inspect node`. Everything runs against a temporary data
//! folder with embeddings off; nothing here touches a real store, task or daemon.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

struct Run {
    code: i32,
    out: String,
    err: String,
}

fn command(program: &str, root: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut c = Command::new(program);
    c.args(args)
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
        .env("MEMB_DATA_DIR", root)
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .env("MEMB_EMBED_DISABLE", "1")
        .env(
            "MEMB_DAEMON_TASK_NAME",
            "MemberBerriesDaemon-test-pockethealth",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    c
}

fn finish(mut c: Command) -> Run {
    let mut child = c.spawn().unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&out.stdout).into_owned(),
        err: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn memb(root: &Path, args: &[&str]) -> Run {
    finish(command(env!("CARGO_BIN_EXE_memb"), root, args, &[]))
}

fn ok(root: &Path, args: &[&str]) -> Run {
    let r = memb(root, args);
    assert_eq!(r.code, 0, "{args:?}: {} {}", r.out, r.err);
    r
}

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "memb-pockethealth-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

fn config(root: &Path) -> String {
    fs::read_to_string(root.join("config.toml")).unwrap_or_default()
}

fn has_pockets_table(config: &str) -> bool {
    config
        .lines()
        .any(|l| l.trim_start().starts_with("[pockets]"))
}

const OLDER_SENTENCE: &str =
    "A memb from before pockets refuses a config.toml that has a [pockets] table";

// ---- the MCP client ---------------------------------------------------------------------------

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn start(root: &Path) -> Self {
        let mut child = command(
            env!("CARGO_BIN_EXE_memb"),
            root,
            &["mcp"],
            &[("MEMB_SCROLL_CAPTURE", "0")],
        )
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
        serde_json::from_str(&line).unwrap()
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
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn decision() -> Value {
    json!({
      "schema": 1, "name": "decision",
      "title": {"max_bytes": 120},
      "desc": {"mode": "optional", "max_bytes": 2000},
      "fields": [
        {"name": "rationale", "type": "text", "required": true, "max_bytes": 1000},
        {"name": "status", "type": "enum", "values": ["proposed", "accepted"], "default": "proposed"}
      ],
      "extra_properties": "allow",
      "edges": [{"name": "basis", "label": {"mode": "free", "default": "follows"}, "direction": "out", "targets": ["decision"], "min": 0, "max": 4}],
      "supersedable": false
    })
}

/// A pocket `lab` with three decisions, the second and third pointing at the first, then the
/// server is stopped so the test can open the files itself.
fn lab(root: &Path) {
    let mut c = Client::start(root);
    c.ok(
        "define_form",
        json!({"definition": decision(), "confirmed": true}),
    );
    c.ok(
        "create_pocket",
        json!({"id": "lab", "attach": ["decision"], "confirmed": true}),
    );
    for (title, rationale, edges) in [
        ("Use redb", "Embedded and ACID", json!([])),
        ("Compact weekly", "Keeps the file small", json!([{"to": 1}])),
        (
            "Overturn weekly",
            "Costs too much",
            json!([{"to": 1, "label": "refutes"}]),
        ),
    ] {
        c.ok("remember", json!({"pocket": "lab", "form": "decision", "title": title, "desc": "d", "properties": {"rationale": rationale, "weight": 3}, "edges": edges, "confirmed": true}));
    }
}

// ---- the config an older memb can read --------------------------------------------------------

#[test]
fn owner_commands_write_the_pockets_table_only_when_a_value_needs_it_say_so_and_take_it_out_again()
{
    let root = temp_root("cfg");
    ok(&root, &["pocket", "create", "lab"]);
    ok(&root, &["pocket", "create", "kit"]);
    assert!(
        !has_pockets_table(&config(&root)),
        "creating a pocket writes no config"
    );

    // disable writes the table and says what it costs on a downgrade
    let r = ok(&root, &["pocket", "disable", "lab"]);
    assert!(
        r.out.contains("Pocket lab is switched off") && r.out.contains(OLDER_SENTENCE),
        "{}",
        r.out
    );
    assert!(
        has_pockets_table(&config(&root)) && config(&root).contains("off = [\"lab\"]"),
        "{}",
        config(&root)
    );

    // a second list keeps the table: the sentence is said again
    let r = ok(&root, &["pocket", "read-only", "kit"]);
    assert!(r.out.contains(OLDER_SENTENCE), "{}", r.out);

    // enabling the only switched-off pocket drops `off`, but read_only still needs the table
    let r = ok(&root, &["pocket", "enable", "lab"]);
    assert!(
        r.out.contains(OLDER_SENTENCE) && has_pockets_table(&config(&root)),
        "{}\n{}",
        r.out,
        config(&root)
    );
    assert!(
        !config(&root).lines().any(|l| l.starts_with("off = [")),
        "an empty list is removed, not written: {}",
        config(&root)
    );

    // the last switch undone takes the whole table with it: the file is the generated one again
    let r = ok(&root, &["pocket", "read-write", "kit"]);
    assert!(
        !r.out.contains(OLDER_SENTENCE),
        "nothing is left that an older memb would refuse: {}",
        r.out
    );
    assert!(!has_pockets_table(&config(&root)), "{}", config(&root));
    assert!(
        config(&root).contains("# [pockets]"),
        "the commented documentation stays: {}",
        config(&root)
    );
    assert_eq!(
        ok(&root, &["config", "get", "pockets.off"]).out.trim(),
        "[]"
    );

    // memb config set / unset behave the same way
    let r = ok(&root, &["config", "set", "pockets.trash_days", "7"]);
    assert!(
        r.out.contains("pockets.trash_days = 7") && r.out.contains(OLDER_SENTENCE),
        "{}",
        r.out
    );
    assert!(has_pockets_table(&config(&root)));
    let r = ok(&root, &["config", "unset", "pockets.trash_days"]);
    assert!(
        r.out.contains("back to the default") && !r.out.contains(OLDER_SENTENCE),
        "{}",
        r.out
    );
    assert!(!has_pockets_table(&config(&root)), "{}", config(&root));
    // a key outside [pockets] never says it
    let r = ok(&root, &["config", "set", "retrieval.top_k", "5"]);
    assert!(!r.out.contains(OLDER_SENTENCE), "{}", r.out);
    // a user's own comments and other tables survive the round trip
    fs::write(
        root.join("config.toml"),
        "# mine\n[storage]\nmax_nodes = 100\n",
    )
    .unwrap();
    ok(&root, &["config", "set", "pockets.enabled", "true"]);
    ok(&root, &["config", "unset", "pockets.enabled"]);
    assert_eq!(
        config(&root),
        "# mine\n[storage]\nmax_nodes = 100\n",
        "back to exactly what it was"
    );
}

#[test]
fn the_shipped_example_has_no_pockets_table_and_documents_every_key_commented_out() {
    let example = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config.example.toml"
    ))
    .unwrap();
    assert!(!has_pockets_table(&example));
    for key in [
        "enabled",
        "allow_agent_create",
        "allow_agent_delete",
        "off",
        "read_only",
        "trash_days",
    ] {
        assert!(
            example
                .lines()
                .any(|l| l.starts_with(&format!("# {key} = "))),
            "{key} is documented, commented out"
        );
    }
}

/// A real older memb (set `MEMB_OLD_MEMB` to a 0.29.0 or older memb.exe) reads the file a fresh
/// first run writes and the one an owner command leaves when nothing needs the table, and refuses
/// the one with a `[pockets]` table: the reason for the rule.
#[test]
#[ignore = "needs MEMB_OLD_MEMB: the path of a memb.exe from before pockets"]
fn a_real_older_memb_reads_what_the_new_one_writes_unless_the_pockets_table_is_there() {
    let old = std::env::var("MEMB_OLD_MEMB").expect("set MEMB_OLD_MEMB to an older memb.exe");
    let root = temp_root("old");
    let older = |args: &[&str]| finish(command(&old, &root, args, &[]));
    // the generated first-run config (the example with the model download on)
    let example = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config.example.toml"
    ))
    .unwrap();
    fs::write(
        root.join("config.toml"),
        example.replace("auto_download = false", "auto_download = true"),
    )
    .unwrap();
    let r = older(&["config", "list"]);
    assert_eq!(
        r.code, 0,
        "an older memb reads the shipped example: {} {}",
        r.out, r.err
    );
    // the file after a switch was set and undone
    ok(&root, &["pocket", "create", "lab"]);
    ok(&root, &["pocket", "disable", "lab"]);
    let r = older(&["config", "list"]);
    assert_ne!(r.code, 0, "an older memb refuses the [pockets] table (this is why the table is written only when needed): {} {}", r.out, r.err);
    ok(&root, &["pocket", "enable", "lab"]);
    let r = older(&["config", "list"]);
    assert_eq!(
        r.code, 0,
        "the table went away with the last switch: {} {}",
        r.out, r.err
    );
    // and the Memory Pocket is still readable by the older program next to pockets/
    assert_eq!(older(&["doctor"]).code, 0, "{}", older(&["doctor"]).out);
}

// ---- doctor: one line per pocket, the index/store sync check, reindex --------------------------

fn pocket_line(doctor: &str, id: &str) -> String {
    doctor
        .lines()
        .find(|l| l.contains(&format!("pocket {id}:")))
        .unwrap_or_else(|| panic!("no `pocket {id}` line in:\n{doctor}"))
        .to_owned()
}

/// Saves a vector set for the pocket that does not match its nodes: it lists node `ghost` (not a
/// node) and leaves node 3 out, built at the store's current version.
fn forge_disagreeing_index(store: &memb_store::Store) {
    let version = store.kb_version().unwrap();
    let v = memb_embed::QuantizedVec::from_f32(&[1.0, 0.0]);
    let entries = vec![(1u64, v.clone()), (2u64, v.clone()), (999u64, v)];
    store
        .with_db(|db| memb_embed::write_hot_set(db, "forged-model", version, &entries))
        .unwrap();
}

#[test]
fn doctor_has_one_line_per_pocket_and_warns_when_the_saved_index_and_the_store_disagree_and_reindex_clears_it(
) {
    let root = temp_root("doctor");
    lab(&root);
    let doctor = ok(&root, &["doctor"]).out;
    let line = pocket_line(&doctor, "lab");
    assert!(line.starts_with("info") || line.starts_with("ok"), "{line}");
    assert!(
        line.contains("read-write")
            && line.contains("3 active of 3 nodes")
            && line.contains("forms: decision")
            && line.contains("KiB"),
        "{line}"
    );
    assert!(
        line.contains("index not built yet"),
        "no embeddings in this test, so no index yet: {line}"
    );
    assert!(
        !line.contains(&root.to_string_lossy().to_string()),
        "no path in a pocket line: {line}"
    );
    assert!(
        !doctor.contains("Use redb")
            && !doctor.contains("Compact weekly")
            && !doctor.contains("Embedded and ACID"),
        "doctor carries no node text: {doctor}"
    );

    // an index that is only behind the store (any write causes it) is information, not a warning
    {
        let (store, _) = memb_store::Store::open_pocket(&root, "lab").unwrap();
        let v = memb_embed::QuantizedVec::from_f32(&[1.0, 0.0]);
        store
            .with_db(|db| memb_embed::write_hot_set(db, "forged-model", 1, &[(1, v)]))
            .unwrap();
    }
    let line = pocket_line(&ok(&root, &["doctor"]).out, "lab");
    assert!(
        line.starts_with("info") && line.contains("behind the store (built at an older version)"),
        "{line}"
    );

    // a set built for the current store that disagrees with it: a warning with the fix
    {
        let (store, _) = memb_store::Store::open_pocket(&root, "lab").unwrap();
        forge_disagreeing_index(&store);
    }
    let line = pocket_line(&ok(&root, &["doctor"]).out, "lab");
    assert!(line.starts_with("warn"), "{line}");
    assert!(line.contains("the saved index and the store disagree: 1 saved vector(s) belong to no active node and 1 active node(s) have none"), "{line}");
    assert!(
        line.contains("memb pocket reindex <id> drops the saved index"),
        "{line}"
    );

    // reindex drops the saved sets (derived data) and nothing else
    let r = ok(&root, &["pocket", "reindex", "lab"]);
    assert!(
        r.out.contains("Pocket lab: dropped 1 saved index set(s)"),
        "{}",
        r.out
    );
    let line = pocket_line(&ok(&root, &["doctor"]).out, "lab");
    assert!(
        line.contains("3 active of 3 nodes") && !line.contains("disagree"),
        "{line}"
    );
    // the nodes are all still there
    let listed = ok(&root, &["pocket", "list"]).out;
    assert!(listed.contains("3 nodes"), "{listed}");
    // the Memory Pocket is refused like every owner command, and an unknown pocket is "no such pocket"
    let r = memb(&root, &["pocket", "reindex", "memory"]);
    assert_eq!(r.code, 1);
    assert!(
        r.err
            .contains("the Memory Pocket is built in and cannot be changed"),
        "{}",
        r.err
    );
    let r = memb(&root, &["pocket", "reindex", "nope"]);
    assert_eq!(r.code, 1);
    assert!(r.err.contains("no such pocket"), "{}", r.err);
}

#[test]
fn the_memory_pocket_index_line_warns_on_a_disagreement_and_says_how_it_is_built_again() {
    let root = temp_root("memdoctor");
    {
        let mut c = Client::start(&root);
        c.ok(
            "remember",
            json!({"form": "topic", "title": "Windows paths", "desc": "d", "confirmed": true}),
        );
        c.ok("remember", json!({"form": "fact", "title": "Task failed", "desc": "d", "edges": [{"to": 1}], "confirmed": true}));
    }
    let line = ok(&root, &["doctor"])
        .out
        .lines()
        .find(|l| l.contains("vector index:"))
        .unwrap()
        .to_owned();
    assert!(line.contains("not built yet (2 active nodes)"), "{line}");
    {
        let store = memb_store::Store::open(&root).unwrap();
        forge_disagreeing_index(&store);
    }
    let line = ok(&root, &["doctor"])
        .out
        .lines()
        .find(|l| l.contains("vector index:"))
        .unwrap()
        .to_owned();
    assert!(line.starts_with("warn"), "{line}");
    assert!(
        line.contains(
            "disagree: 1 saved vector(s) belong to no active node and 0 active node(s) have none"
        ),
        "{line}"
    );
    assert!(
        line.contains("the index is built again at the next change to the Memory Pocket"),
        "{line}"
    );
    // no command can reindex the Memory Pocket
    assert_eq!(memb(&root, &["pocket", "reindex", "memory"]).code, 1);
}

#[test]
fn a_pocket_the_owner_switched_off_is_not_opened_by_doctor_and_a_busy_one_is_a_warning() {
    let root = temp_root("offbusy");
    lab(&root);
    ok(&root, &["pocket", "disable", "lab"]);
    let line = pocket_line(&ok(&root, &["doctor"]).out, "lab");
    assert!(
        line.starts_with("info") && line.contains("off:") && line.contains("not opened"),
        "{line}"
    );
    ok(&root, &["pocket", "enable", "lab"]);
    // another process holds the pocket
    let (held, _) = memb_store::Store::open_pocket(&root, "lab").unwrap();
    let holder = std::thread::spawn(move || {
        let _ = held.with_db(|_| {
            std::thread::sleep(std::time::Duration::from_secs(20));
            Ok(())
        });
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let line = pocket_line(&ok(&root, &["doctor"]).out, "lab");
    assert!(line.starts_with("warn") && line.contains("busy"), "{line}");
    holder.join().unwrap();
}

// ---- list_pockets: the overview rows and the detail sections -----------------------------------

#[test]
fn list_pockets_rows_count_by_status_and_form_and_the_detail_view_adds_the_shape_and_the_index() {
    let root = temp_root("list");
    lab(&root);
    let mut c = Client::start(&root);
    c.ok(
        "remember",
        json!({"form": "topic", "title": "Windows paths", "desc": "d", "confirmed": true}),
    );
    // retract node 3 of the pocket so the status counts differ
    c.ok(
        "retract",
        json!({"pocket": "lab", "id": 3, "confirmed": true}),
    );

    let all = c.ok("list_pockets", json!({}));
    let lab_row = all["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "lab")
        .unwrap()
        .clone();
    assert_eq!(
        (lab_row["nodes"].as_u64(), lab_row["active"].as_u64()),
        (Some(3), Some(2))
    );
    assert_eq!(
        lab_row["by_status"],
        json!({"active": 2, "superseded": 0, "retracted": 1})
    );
    assert_eq!(lab_row["by_form"], json!({"decision": 3}));
    assert_eq!(
        lab_row["edges"], 1,
        "only the active nodes' edges count: node 2 declares one, node 3 was retracted"
    );
    assert!(lab_row["last_write_ms"].as_u64().unwrap() > 0);
    assert!(
        ["under 1 MiB", "1 to 10 MiB"].contains(&lab_row["size"].as_str().unwrap()),
        "a size class, never a number or a path: {lab_row}"
    );
    assert!(
        lab_row.get("shape").is_none(),
        "the overview carries counts, the detail view carries the shape"
    );
    let memory_row = &all["pockets"][0];
    assert_eq!(memory_row["id"], "memory");
    assert_eq!(memory_row["by_form"], json!({"topic": 1}));
    assert_eq!(memory_row["by_status"]["active"], 1);

    let detail = c.ok("list_pockets", json!({"id": "lab"}));
    let p = &detail["pocket"];
    assert_eq!(
        p["shape"]["labels"],
        json!([{"label": "follows", "count": 1}])
    );
    assert_eq!(
        p["shape"]["arrows"],
        json!([{"from": "decision", "label": "follows", "to": "decision", "count": 1}])
    );
    let weight = p["shape"]["properties"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["key"] == "weight")
        .unwrap();
    assert_eq!(
        (weight["nodes"].as_u64(), weight["types"]["number"].as_u64()),
        (Some(2), Some(2))
    );
    assert_eq!(
        p["shape"]["roots"][0]["id"], 1,
        "node 1 is where node 2's arrow ends"
    );
    assert_eq!(p["shape"]["roots"][0]["title"], "Use redb");
    assert_eq!(p["shape"]["hubs"][0]["id"], 1);
    assert_eq!(p["vectors"]["index"], "not built yet");
    assert_eq!(p["vectors"]["active"], 2);

    // the memory pocket's detail view has the same sections
    let mem = c.ok("list_pockets", json!({"id": "memory"}));
    assert!(
        mem["pocket"]["shape"].is_object() && mem["pocket"]["vectors"].is_object(),
        "{mem}"
    );

    // no reply names a path or a store file
    for reply in [&all, &detail, &mem] {
        let text = reply.to_string();
        assert!(
            !text.contains(&root.to_string_lossy().to_string())
                && !text.contains("memory.redb")
                && !text.contains(".redb"),
            "{text}"
        );
    }
}

#[test]
fn a_pocket_the_owner_switched_off_shows_no_counts_and_no_shape() {
    let root = temp_root("listoff");
    lab(&root);
    ok(&root, &["pocket", "disable", "lab"]);
    let mut c = Client::start(&root);
    let all = c.ok("list_pockets", json!({}));
    let row = all["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "lab")
        .unwrap();
    assert_eq!(row["state"], "off");
    for key in [
        "nodes",
        "active",
        "by_status",
        "by_form",
        "edges",
        "size",
        "last_write_ms",
    ] {
        assert!(
            row.get(key).is_none(),
            "{key} must not be read from a switched-off pocket: {row}"
        );
    }
    let detail = c.ok("list_pockets", json!({"id": "lab"}));
    assert!(
        detail["pocket"].get("shape").is_none() && detail["pocket"].get("vectors").is_none(),
        "{detail}"
    );
    // no title of a node of the switched-off pocket is in either reply
    for reply in [&all, &detail] {
        let text = reply.to_string();
        assert!(
            !text.contains("Use redb")
                && !text.contains("Compact weekly")
                && !text.contains("Overturn weekly")
                && !text.contains("\"roots\"")
                && !text.contains("\"hubs\""),
            "{text}"
        );
    }
}

/// Root and hub titles are node text: the detail view cuts each at 60 characters (a word boundary,
/// then `…`) and carries at most 5 roots and 5 hubs, however many the pocket has.
#[test]
fn root_and_hub_titles_are_cut_at_sixty_characters_and_at_most_five_of_each_are_listed() {
    let root = temp_root("anchors");
    let mut c = Client::start(&root);
    c.ok(
        "define_form",
        json!({"definition": decision(), "confirmed": true}),
    );
    c.ok(
        "create_pocket",
        json!({"id": "lab", "attach": ["decision"], "confirmed": true}),
    );
    let long = |i: u32| format!("Root {i} {}", "wordy ".repeat(15).trim_end());
    assert!(long(1).chars().count() > 60);
    // eight nodes that arrows end at, then two nodes whose arrows point at four of them each
    for i in 1..=8u32 {
        c.ok("remember", json!({"pocket": "lab", "form": "decision", "title": long(i), "desc": "d", "properties": {"rationale": "r"}, "confirmed": true}));
    }
    for targets in [[1, 2, 3, 4], [5, 6, 7, 8]] {
        let edges: Vec<Value> = targets.iter().map(|t| json!({"to": t})).collect();
        c.ok("remember", json!({"pocket": "lab", "form": "decision", "title": "Pointer", "desc": "d", "properties": {"rationale": "r"}, "edges": edges, "confirmed": true}));
    }
    let detail = c.ok("list_pockets", json!({"id": "lab"}));
    let shape = &detail["pocket"]["shape"];
    for list in ["roots", "hubs"] {
        let items = shape[list].as_array().unwrap();
        assert!(
            !items.is_empty() && items.len() <= 5,
            "{list}: {} listed, at most 5: {detail}",
            items.len()
        );
        for a in items {
            let t = a["title"].as_str().unwrap();
            assert!(
                t.chars().count() <= 61,
                "{list}: a title is at most 60 characters and the mark: {t}"
            );
        }
    }
    assert_eq!(
        shape["roots"].as_array().unwrap().len(),
        5,
        "eight roots exist, five are listed: {detail}"
    );
    let cut = shape["roots"][0]["title"].as_str().unwrap();
    assert!(
        cut.starts_with("Root ") && cut.ends_with('…'),
        "a title over 60 characters ends with the mark: {cut}"
    );
    assert!(!cut.contains('\n'), "{cut}");
}

// ---- node-level inspect for custom forms and pockets -------------------------------------------

#[test]
fn inspect_shows_the_form_and_the_edges_of_a_custom_node_and_the_memory_reply_is_unchanged() {
    let root = temp_root("inspect");
    lab(&root);
    let mut c = Client::start(&root);
    let (is_error, text) = c.tool("inspect", json!({"pocket": "lab", "id": 3}));
    assert!(!is_error, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["node"]["form"], "decision");
    assert_eq!(v["node"]["pocket"], "lab");
    assert_eq!(v["node"]["edges"], json!([{"to": 1, "label": "refutes"}]));
    assert_eq!(v["node"]["properties"]["rationale"], "Costs too much");
    assert!(
        v["node"].get("parents").is_none() && v["node"].get("kind").is_none(),
        "{text}"
    );
    // a memory node: the same keys it always had
    c.ok(
        "remember",
        json!({"form": "topic", "title": "Windows paths", "desc": "d", "confirmed": true}),
    );
    let (_, text) = c.tool("inspect", json!({"id": 1}));
    let v: Value = serde_json::from_str(&text).unwrap();
    let mut keys: Vec<&str> = v["node"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "created_at_ms",
            "desc",
            "edges",
            "form",
            "form_version",
            "id",
            "pocket",
            "properties",
            "status",
            "title",
            "updated_at_ms"
        ],
        "{text}"
    );
    drop(c);

    // the owner's command prints the same reply
    let r = ok(&root, &["inspect", "node", "3", "--pocket", "lab"]);
    let v: Value = serde_json::from_str(&r.out).unwrap();
    assert_eq!(v["node"]["form"], "decision");
    assert_eq!(v["node"]["edges"], json!([{"to": 1, "label": "refutes"}]));
    let r = ok(&root, &["inspect", "node", "1"]);
    assert_eq!(
        serde_json::from_str::<Value>(&r.out).unwrap()["node"]["pocket"],
        "memory"
    );
    // a pocket the owner switched off stays readable by the owner
    ok(&root, &["pocket", "disable", "lab"]);
    assert_eq!(
        ok(&root, &["inspect", "node", "2", "--pocket", "lab"]).code,
        0
    );
    // fixed sentences, no path
    for (args, code, needle) in [
        (
            vec!["inspect", "node", "99", "--pocket", "lab"],
            1,
            "no such node in this pocket",
        ),
        (
            vec!["inspect", "node", "1", "--pocket", "nope"],
            1,
            "no such pocket",
        ),
        (
            vec!["inspect", "node", "0"],
            2,
            "Usage: memb inspect session",
        ),
        (
            vec!["inspect", "node", "x"],
            2,
            "Usage: memb inspect session",
        ),
        (vec!["inspect", "node"], 2, "Usage: memb inspect session"),
    ] {
        let r = memb(&root, &args);
        assert_eq!(r.code, code, "{args:?}: {} {}", r.out, r.err);
        assert!(
            r.err.contains(needle) && !r.err.contains(&root.to_string_lossy().to_string()),
            "{args:?}: {}",
            r.err
        );
    }
}
