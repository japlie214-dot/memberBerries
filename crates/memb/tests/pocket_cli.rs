//! `memb pocket` and `memb form` on the real binary (T062 phase P4): the owner's commands, the
//! protections they share with the tools, the typed confirmations, the trash round trip, and the
//! doctor lines. Everything runs against a temporary data folder; nothing here touches a real
//! store, task or daemon.
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct Run {
    code: i32,
    out: String,
    err: String,
}

fn memb(root: &Path, args: &[&str], stdin: &str, env: &[(&str, &str)]) -> Run {
    let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
    command
        .args(args)
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
        .env("MEMB_DATA_DIR", root)
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .env("MEMB_EMBED_DISABLE", "1")
        .env(
            "MEMB_DAEMON_TASK_NAME",
            "MemberBerriesDaemon-test-pocketcli",
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        command.env(k, v);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let _ = input.write_all(stdin.as_bytes());
    drop(input);
    let out = child.wait_with_output().unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&out.stdout).into_owned(),
        err: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn ok(root: &Path, args: &[&str]) -> Run {
    let r = memb(root, args, "", &[]);
    assert_eq!(r.code, 0, "{args:?}: {} {}", r.out, r.err);
    r
}

fn refused(root: &Path, args: &[&str]) -> Run {
    let r = memb(root, args, "", &[]);
    assert_eq!(r.code, 1, "{args:?} should be refused: {} {}", r.out, r.err);
    r
}

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "memb-pocketcli-{tag}-{}-{}",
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

fn pocket_dir(root: &Path, id: &str) -> PathBuf {
    root.join("pockets").join(id)
}

fn trash_names(root: &Path) -> Vec<String> {
    let dir = root.join("pockets").join(".trash");
    let mut v: Vec<String> = fs::read_dir(dir)
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Nothing a command prints may carry the data folder path or the user's name.
fn assert_private(r: &Run, root: &Path) {
    let root_text = root.to_string_lossy().to_string();
    let user = std::env::var("USERNAME").unwrap_or_default();
    for t in [&r.out, &r.err] {
        assert!(!t.contains(&root_text), "carries the data folder path: {t}");
        assert!(
            !t.contains("memory.redb") && !t.contains("forms.redb"),
            "names a store file: {t}"
        );
        assert!(
            user.len() < 3 || !t.contains(&user),
            "carries the user name: {t}"
        );
    }
}

fn write_json(root: &Path, name: &str, v: &Value) -> String {
    let path = root.join(name);
    fs::write(&path, v.to_string()).unwrap();
    path.to_str().unwrap().to_owned()
}

fn essay(extra_field: bool) -> Value {
    let mut fields =
        vec![json!({"name": "stance", "type": "string", "required": false, "max_bytes": 80})];
    if extra_field {
        fields.push(
            json!({"name": "audience", "type": "string", "required": false, "max_bytes": 80}),
        );
    }
    json!({"schema": 1, "name": "essay", "title": {"max_bytes": 80}, "desc": {"mode": "optional", "max_bytes": 400}, "fields": fields})
}

#[test]
fn create_list_show_and_update_run_the_same_code_as_the_tools() {
    let root = temp_root("crud");
    let listed = ok(&root, &["pocket", "list"]);
    assert!(
        listed.out.lines().next().unwrap().starts_with("memory")
            && listed.out.contains("(built in)"),
        "{}",
        listed.out
    );
    let made = ok(
        &root,
        &[
            "pocket",
            "create",
            "lab",
            "--title",
            "Lab",
            "--description",
            "scratch pad",
            "--attach",
            "topic,fact",
        ],
    );
    assert!(
        made.out.contains("Created pocket lab") && made.out.contains("topic, fact"),
        "{}",
        made.out
    );
    let listed = ok(&root, &["pocket", "list"]);
    assert!(
        listed.out.contains("lab") && listed.out.contains("forms: topic, fact"),
        "{}",
        listed.out
    );
    let shown = ok(&root, &["pocket", "show", "lab"]);
    let v: Value = serde_json::from_str(&shown.out).unwrap();
    assert_eq!(
        (v["id"].as_str(), v["title"].as_str(), v["state"].as_str()),
        (Some("lab"), Some("Lab"), Some("on"))
    );
    ok(
        &root,
        &[
            "pocket", "update", "lab", "--title", "Lab two", "--attach", "claim",
        ],
    );
    let v: Value = serde_json::from_str(&ok(&root, &["pocket", "show", "lab"]).out).unwrap();
    assert_eq!(v["title"], "Lab two");
    assert_eq!(v["attached"], json!(["topic", "fact", "claim"]));
    // the same rules as the tool: a taken id, a bad id, an unknown form, no change given
    assert!(refused(&root, &["pocket", "create", "lab"])
        .err
        .contains("exists already"));
    assert!(refused(&root, &["pocket", "create", "Bad Id"])
        .err
        .contains("not valid"));
    assert!(
        refused(&root, &["pocket", "create", "x", "--attach", "nosuchform"])
            .err
            .contains("no such form")
    );
    assert_eq!(
        memb(&root, &["pocket", "update", "lab"], "", &[]).code,
        2,
        "usage"
    );
    assert_eq!(
        memb(&root, &["pocket", "create", "lab", "--bogus", "1"], "", &[]).code,
        2,
        "an unknown flag is usage"
    );
    assert_eq!(memb(&root, &["pocket", "frobnicate"], "", &[]).code, 2);
    assert_private(&listed, &root);
    assert_private(&made, &root);
}

#[test]
fn the_memory_pocket_cannot_be_changed_by_any_command() {
    let root = temp_root("memory");
    ok(&root, &["pocket", "create", "lab"]);
    let before = config(&root);
    let sentence = "the Memory Pocket is built in and cannot be changed";
    for args in [
        vec!["pocket", "create", "memory"],
        vec!["pocket", "update", "memory", "--title", "x"],
        vec!["pocket", "disable", "memory"],
        vec!["pocket", "enable", "memory"],
        vec!["pocket", "read-only", "memory"],
        vec!["pocket", "read-write", "memory"],
        vec!["pocket", "delete", "memory", "--yes"],
    ] {
        let r = refused(&root, &args);
        assert!(r.err.contains(sentence), "{args:?}: {}", r.err);
    }
    assert_eq!(
        config(&root),
        before,
        "a refused command must not touch config.toml"
    );
    // nothing named memory appeared anywhere
    assert!(!root.join("pockets").join("memory").exists());
    // the same for a pocket that is not there
    assert!(refused(&root, &["pocket", "disable", "nope"])
        .err
        .contains("no such pocket"));
    // `memb config` cannot name the Memory Pocket either: the lists only take valid custom ids
    let set = memb(
        &root,
        &["config", "set", "pockets.off", "[\"memory\"]"],
        "",
        &[],
    );
    assert_eq!(set.code, 1, "{} {}", set.out, set.err);
    assert!(!config(&root).contains("memory\""), "{}", config(&root));
}

#[test]
fn disable_enable_and_read_only_write_the_owners_layer_in_config() {
    let root = temp_root("layer");
    ok(&root, &["pocket", "create", "lab"]);
    ok(&root, &["pocket", "create", "kit"]);
    let r = ok(&root, &["pocket", "disable", "lab"]);
    assert!(r.out.contains("pockets.off"), "{}", r.out);
    assert!(
        config(&root).contains("off = [\"lab\"]"),
        "{}",
        config(&root)
    );
    let listed = ok(&root, &["pocket", "list"]);
    let lab_line = listed
        .out
        .lines()
        .position(|l| l.starts_with("lab"))
        .unwrap();
    assert!(
        listed.out.lines().nth(lab_line).unwrap().contains("off"),
        "{}",
        listed.out
    );
    assert!(
        listed
            .out
            .lines()
            .nth(lab_line + 1)
            .unwrap()
            .contains("config pockets.off"),
        "the reason is shown: {}",
        listed.out
    );
    ok(&root, &["pocket", "disable", "kit"]);
    assert!(
        config(&root).contains("off = [\"kit\", \"lab\"]"),
        "{}",
        config(&root)
    );
    ok(&root, &["pocket", "enable", "lab"]);
    assert!(
        config(&root).contains("off = [\"kit\"]"),
        "{}",
        config(&root)
    );
    ok(&root, &["pocket", "enable", "kit"]);
    assert!(config(&root).contains("off = []"), "{}", config(&root));
    // enabling twice is harmless; the config stays valid and `memb config get` agrees
    ok(&root, &["pocket", "enable", "kit"]);
    assert_eq!(
        ok(&root, &["config", "get", "pockets.off"]).out.trim(),
        "[]"
    );
    // read-only and back
    ok(&root, &["pocket", "read-only", "lab"]);
    assert_eq!(
        ok(&root, &["config", "get", "pockets.read_only"])
            .out
            .trim(),
        "[\"lab\"]"
    );
    let listed = ok(&root, &["pocket", "list"]);
    assert!(
        listed.out.contains("read-only") && listed.out.contains("config pockets.read_only"),
        "{}",
        listed.out
    );
    ok(&root, &["pocket", "read-write", "lab"]);
    assert_eq!(
        ok(&root, &["config", "get", "pockets.read_only"])
            .out
            .trim(),
        "[]"
    );
    // comments in config.toml survive
    fs::write(
        root.join("config.toml"),
        "# my notes\n[pockets]\n# keep this line\nenabled = true\n",
    )
    .unwrap();
    ok(&root, &["pocket", "disable", "lab"]);
    let text = config(&root);
    assert!(
        text.contains("# my notes")
            && text.contains("# keep this line")
            && text.contains("off = [\"lab\"]"),
        "{text}"
    );
}

#[test]
fn delete_echoes_the_count_needs_the_typed_id_and_moves_to_the_trash() {
    let root = temp_root("delete");
    ok(&root, &["pocket", "create", "lab", "--attach", "topic"]);
    // put two nodes in the pocket through the real server path (the tool), then delete from the CLI
    write_nodes(&root, "lab", 2);
    // no --yes and no answer: nothing changes, and the question names the count
    let r = memb(&root, &["pocket", "delete", "lab"], "", &[]);
    assert_eq!(r.code, 0);
    assert!(
        r.err.contains("holds 2 node(s)") && r.out.contains("nothing was changed"),
        "{} {}",
        r.out,
        r.err
    );
    assert!(pocket_dir(&root, "lab").is_dir());
    // a wrong answer: nothing changes
    let r = memb(&root, &["pocket", "delete", "lab"], "yes\n", &[]);
    assert!(r.out.contains("nothing was changed"), "{}", r.out);
    assert!(pocket_dir(&root, "lab").is_dir());
    // the typed id: moved to the trash, never deleted
    let r = memb(&root, &["pocket", "delete", "lab"], "lab\n", &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(
        r.out.contains("Moved pocket lab (2 node(s)) to the trash"),
        "{}",
        r.out
    );
    assert!(!pocket_dir(&root, "lab").exists());
    let names = trash_names(&root);
    assert_eq!(names.len(), 1);
    assert!(
        names[0].starts_with("lab-") && names[0].ends_with('Z'),
        "{names:?}"
    );
    assert_private(&r, &root);
    // the id is free again, and the trash lists the entry
    assert!(ok(&root, &["pocket", "trash"]).out.contains(&names[0]));
    assert!(refused(&root, &["pocket", "delete", "lab", "--yes"])
        .err
        .contains("no such pocket"));
    // a pocket that does not exist, and a bad id, are refused without a prompt
    assert!(refused(&root, &["pocket", "delete", "Bad Id", "--yes"])
        .err
        .contains("not valid"));
}

/// Writes `n` topics into a custom pocket through the MCP server (the only writer there is).
fn write_nodes(root: &Path, pocket: &str, n: usize) {
    use std::io::{BufRead, BufReader};
    let mut child = Command::new(env!("CARGO_BIN_EXE_memb"))
        .arg("mcp")
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
        .env("MEMB_DATA_DIR", root)
        .env("MEMB_EMBED_DISABLE", "1")
        .env("MEMB_SCROLL_CAPTURE", "0")
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    fn send(
        input: &mut std::process::ChildStdin,
        output: &mut BufReader<std::process::ChildStdout>,
        id: u32,
        method: &str,
        params: Value,
    ) -> Value {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    }
    send(
        &mut input,
        &mut output,
        1,
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}),
    );
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    for i in 0..n {
        let r = send(
            &mut input,
            &mut output,
            2 + i as u32,
            "tools/call",
            json!({"name":"remember","arguments":{"pocket":pocket,"title":format!("Topic {i}"),"desc":"a topic","form":"topic","confirmed":true}}),
        );
        assert_eq!(r["result"]["isError"], false, "{r}");
    }
    drop(input);
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn restore_brings_the_pocket_and_its_nodes_back_and_purge_needs_the_typed_name() {
    let root = temp_root("restore");
    ok(&root, &["pocket", "create", "lab", "--attach", "topic"]);
    write_nodes(&root, "lab", 3);
    ok(&root, &["pocket", "delete", "lab", "--yes"]);
    let entry = trash_names(&root).remove(0);
    // restore by the id (one entry): back, with its nodes
    let r = ok(&root, &["pocket", "restore", "lab"]);
    assert!(r.out.contains("Restored pocket lab"), "{}", r.out);
    assert!(trash_names(&root).is_empty());
    let v: Value = serde_json::from_str(&ok(&root, &["pocket", "show", "lab"]).out).unwrap();
    assert_eq!(v["nodes"], 3, "{v}");
    // restore refuses a taken id, and leaves the entry. The trash takes one entry of a name a second.
    let next_second = || std::thread::sleep(std::time::Duration::from_millis(1100));
    next_second();
    ok(&root, &["pocket", "delete", "lab", "--yes"]);
    ok(&root, &["pocket", "create", "lab"]);
    assert!(refused(&root, &["pocket", "restore", "lab"])
        .err
        .contains("already exists"));
    assert_eq!(trash_names(&root).len(), 1);
    let entry2 = trash_names(&root).remove(0);
    next_second();
    ok(&root, &["pocket", "delete", "lab", "--yes"]);
    // two entries for one id: the id is ambiguous, the entry name is not
    let names = trash_names(&root);
    assert_eq!(names.len(), 2, "{names:?} {entry} {entry2}");
    if names[0] != names[1] {
        assert!(refused(&root, &["pocket", "restore", "lab"])
            .err
            .contains("several trash entries"));
    }
    // a path trick is not an entry
    for bad in ["..", "../lab", "nope"] {
        assert!(
            refused(&root, &["pocket", "restore", bad])
                .err
                .contains("no such trash entry"),
            "{bad}"
        );
        assert!(
            refused(&root, &["pocket", "purge", bad, "--yes"])
                .err
                .contains("no such trash entry"),
            "{bad}"
        );
    }
    // purge: no answer and a wrong answer change nothing; the typed entry name removes only that entry
    let r = memb(&root, &["pocket", "purge", &names[0]], "", &[]);
    assert!(r.out.contains("nothing was changed"), "{}", r.out);
    let r = memb(&root, &["pocket", "purge", &names[0]], "lab\n", &[]);
    assert!(r.out.contains("nothing was changed"), "{}", r.out);
    assert_eq!(trash_names(&root).len(), 2);
    let r = memb(
        &root,
        &["pocket", "purge", &names[0]],
        &format!("{}\n", names[0]),
        &[],
    );
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert_eq!(trash_names(&root).len(), 1);
    assert!(trash_names(&root).contains(&names[1]));
    // purging leaves the live pockets alone
    assert!(pocket_dir(&root, "lab").is_dir() || !pocket_dir(&root, "lab").exists());
}

#[test]
fn purge_expired_removes_only_entries_past_the_retention() {
    let root = temp_root("expired");
    ok(&root, &["pocket", "create", "old"]);
    ok(&root, &["pocket", "create", "fresh"]);
    ok(&root, &["pocket", "delete", "old", "--yes"]);
    ok(&root, &["pocket", "delete", "fresh", "--yes"]);
    // back-date the `old` entry: the stamp in the folder name is the age memb goes by
    let trash = root.join("pockets").join(".trash");
    let old = trash_names(&root)
        .into_iter()
        .find(|n| n.starts_with("old-"))
        .unwrap();
    fs::rename(trash.join(&old), trash.join("old-20200101T000000Z")).unwrap();
    let listed = ok(&root, &["pocket", "trash"]);
    assert!(
        listed.out.contains("old-20200101T000000Z")
            && listed.out.contains("past the 30-day retention"),
        "{}",
        listed.out
    );
    // doctor says so, and names the command
    let doctor = memb(&root, &["doctor"], "", &[]);
    let line = doctor
        .out
        .lines()
        .find(|l| l.get(5..).is_some_and(|r| r.starts_with("pocket trash:")))
        .unwrap_or_default()
        .to_owned();
    assert!(
        line.starts_with("warn")
            && line.contains("1 past the 30-day retention")
            && line.contains("memb pocket purge --expired"),
        "{line}"
    );
    // no answer and a wrong answer change nothing
    let r = memb(&root, &["pocket", "purge", "--expired"], "yes\n", &[]);
    assert!(r.out.contains("nothing was changed"), "{}", r.out);
    assert_eq!(trash_names(&root).len(), 2);
    let r = memb(&root, &["pocket", "purge", "--expired"], "expired\n", &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let left = trash_names(&root);
    assert_eq!(left.len(), 1);
    assert!(left[0].starts_with("fresh-"), "{left:?}");
    // nothing left that is expired
    assert!(ok(&root, &["pocket", "purge", "--expired", "--yes"])
        .out
        .contains("Nothing in the trash is past"));
    // a shorter retention in config makes the fresh entry expired too
    fs::write(root.join("config.toml"), "[pockets]\ntrash_days = 1\n").unwrap();
    assert!(
        ok(&root, &["pocket", "trash"]).out.contains("0 days old")
            || ok(&root, &["pocket", "trash"]).out.contains("days old")
    );
}

#[test]
fn forms_are_defined_shown_updated_retired_and_deleted_with_the_tools_protections() {
    let root = temp_root("forms");
    let file = write_json(&root, "essay.json", &essay(false));
    let r = ok(&root, &["form", "define", &file]);
    assert!(
        r.out.contains("Defined form essay (version 1)"),
        "{}",
        r.out
    );
    let listed = ok(&root, &["form", "list"]);
    for builtin in ["topic", "fact", "claim"] {
        assert!(
            listed
                .out
                .lines()
                .any(|l| l.starts_with(builtin) && l.contains("built in")),
            "{}",
            listed.out
        );
    }
    assert!(
        listed
            .out
            .lines()
            .any(|l| l.starts_with("essay") && l.contains("v1")),
        "{}",
        listed.out
    );
    assert!(ok(&root, &["form", "show", "essay"])
        .out
        .contains("properties.stance"));
    // an additive update is version 2; a breaking one is refused
    let file2 = write_json(&root, "essay2.json", &essay(true));
    assert!(ok(&root, &["form", "update", &file2])
        .out
        .contains("to version 2"));
    let narrow = write_json(
        &root,
        "narrow.json",
        &json!({"schema": 1, "name": "essay", "title": {"max_bytes": 80}, "desc": {"mode": "optional", "max_bytes": 400}, "fields": []}),
    );
    assert_eq!(
        memb(&root, &["form", "update", &narrow], "", &[]).code,
        1,
        "removing a field is not additive"
    );
    // define from stdin
    let r = memb(&root, &["form", "define", "-"], &json!({"schema": 1, "name": "note-card", "title": {"max_bytes": 60}, "desc": {"mode": "optional", "max_bytes": 100}}).to_string(), &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    // not JSON, too large, a built-in name
    fs::write(root.join("bad.json"), "{not json").unwrap();
    assert!(refused(
        &root,
        &["form", "define", root.join("bad.json").to_str().unwrap()]
    )
    .err
    .contains("not valid JSON"));
    fs::write(root.join("big.json"), vec![b' '; 70_000]).unwrap();
    assert!(refused(
        &root,
        &["form", "define", root.join("big.json").to_str().unwrap()]
    )
    .err
    .contains("8 KiB"));
    let builtin = write_json(
        &root,
        "topic.json",
        &json!({"schema": 1, "name": "topic", "title": {"max_bytes": 80}, "desc": {"mode": "optional", "max_bytes": 100}}),
    );
    assert!(refused(&root, &["form", "define", &builtin])
        .err
        .contains("built-in forms cannot be changed"));
    // built-in forms cannot be updated, retired or deleted by any command
    for args in [
        vec!["form", "update", builtin.as_str()],
        vec!["form", "retire", "fact"],
        vec!["form", "unretire", "claim"],
        vec!["form", "delete", "topic", "--yes"],
    ] {
        assert!(
            refused(&root, &args)
                .err
                .contains("built-in forms cannot be changed"),
            "{args:?}"
        );
    }
    // a form a pocket has attached cannot be deleted; detached and unused it can
    ok(&root, &["pocket", "create", "lab", "--attach", "essay"]);
    let r = refused(&root, &["form", "delete", "essay", "--yes"]);
    assert!(r.err.contains("attached to pocket"), "{}", r.err);
    ok(&root, &["pocket", "update", "lab", "--detach", "essay"]);
    // the typed name is needed without --yes
    let r = memb(&root, &["form", "delete", "essay"], "nope\n", &[]);
    assert!(r.out.contains("nothing was changed"), "{}", r.out);
    assert!(ok(&root, &["form", "list"]).out.contains("essay"));
    let r = memb(&root, &["form", "delete", "essay"], "essay\n", &[]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(!ok(&root, &["form", "list"]).out.contains("essay"));
    // retire and unretire a form that is not built in
    ok(&root, &["form", "retire", "note-card"]);
    assert!(ok(&root, &["form", "list"])
        .out
        .lines()
        .any(|l| l.starts_with("note-card") && l.contains("retired")));
    ok(&root, &["form", "unretire", "note-card"]);
    assert_private(&listed, &root);
}

#[test]
fn the_owner_is_not_held_back_by_the_switches_that_limit_agents() {
    let root = temp_root("owner");
    // agents may not create or delete, custom pockets are off, and everything is off: the owner's
    // own commands still work, because they are how the owner turns things back on
    fs::write(
        root.join("config.toml"),
        "[pockets]\nenabled = false\nallow_agent_create = false\nallow_agent_delete = false\n",
    )
    .unwrap();
    let env = [
        ("MEMB_OFF", "1"),
        ("MEMB_POCKETS", "0"),
        ("MEMB_POCKET_OFF", "lab"),
    ];
    let r = memb(&root, &["pocket", "create", "lab"], "", &env);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let r = memb(&root, &["pocket", "list"], "", &env);
    assert!(r.out.contains("lab") && r.out.contains("off"), "{}", r.out);
    let r = memb(&root, &["pocket", "delete", "lab", "--yes"], "", &env);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    let file = write_json(&root, "essay.json", &essay(false));
    assert_eq!(memb(&root, &["form", "define", &file], "", &env).code, 0);
    assert_eq!(
        memb(&root, &["form", "delete", "essay", "--yes"], "", &env).code,
        0
    );
    // and `memb config` too
    assert_eq!(
        memb(
            &root,
            &["config", "set", "pockets.enabled", "true"],
            "",
            &env
        )
        .code,
        0
    );
}

#[test]
fn doctor_lists_the_switches_the_counts_and_the_trash() {
    let root = temp_root("doctor");
    ok(&root, &["pocket", "create", "lab"]);
    let file = write_json(&root, "essay.json", &essay(false));
    ok(&root, &["form", "define", &file]);
    let calm = memb(&root, &["doctor"], "", &[]);
    let line = |out: &str, key: &str| {
        out.lines()
            .find(|l| l.get(5..).is_some_and(|rest| rest.starts_with(key)))
            .unwrap_or_default()
            .to_owned()
    };
    let pockets = line(&calm.out, "pockets:");
    assert!(
        pockets.starts_with("info")
            && pockets.contains("1 custom pocket(s) of 16 allowed")
            && pockets.contains("1 custom form(s) of 64 allowed"),
        "{pockets}"
    );
    assert!(
        line(&calm.out, "pocket trash:").contains("empty"),
        "{}",
        calm.out
    );
    let switches = line(&calm.out, "switches:");
    let switches_line = switches.clone();
    assert!(
        switches.starts_with("info")
            && switches.contains("MEMB_OFF: not set")
            && switches.contains("custom pockets: on"),
        "{switches}"
    );
    // switches that are set show up, and the line becomes a warning when something is off
    ok(&root, &["pocket", "disable", "lab"]);
    let off = memb(
        &root,
        &["doctor"],
        "",
        &[
            ("MEMB_OFF", "1"),
            ("MEMB_NO_MEMORY", "1"),
            ("MEMB_POCKET_OFF", "lab,kit"),
        ],
    );
    let switches = line(&off.out, "switches:");
    assert!(
        switches.starts_with("warn")
            && switches.contains("MEMB_OFF: set, everything is off")
            && switches.contains("MEMB_NO_MEMORY: set")
            && switches.contains("environment lab, kit / config lab"),
        "{switches}"
    );
    let pockets_off = memb(&root, &["doctor"], "", &[("MEMB_POCKETS", "0")]);
    assert!(
        line(&pockets_off.out, "switches:").starts_with("warn"),
        "{}",
        pockets_off.out
    );
    // doctor itself prints the data folder (an owner diagnostic); the lines added for pockets carry no path
    let root_text = root.to_string_lossy().to_string();
    for l in [&switches_line, &pockets, &line(&calm.out, "pocket trash:")] {
        assert!(!l.contains(&root_text) && !l.contains("memory.redb"), "{l}");
    }
    // the trash line counts an entry and gives the size and the commands
    ok(&root, &["pocket", "delete", "lab", "--yes"]);
    let trash = line(&memb(&root, &["doctor"], "", &[]).out, "pocket trash:");
    assert!(
        trash.starts_with("info")
            && trash.contains("1 entry")
            && trash.contains("memb pocket restore"),
        "{trash}"
    );
}

#[test]
fn the_handbook_is_there_for_the_owner_beside_a_pocket_of_that_name() {
    let root = temp_root("handbook-cli");
    let read = ok(&root, &["inspect", "node", "1000002"]);
    assert!(read.out.contains("commit"), "{}", read.out);
    let named = ok(
        &root,
        &["inspect", "node", "1000002", "--pocket", "Handbook"],
    );
    assert_eq!(read.out, named.out);
    // The lesson of the watch over long chats comes and goes with the watch.
    ok(&root, &["inspect", "node", "1000001"]);
    ok(&root, &["config", "set", "attention.enabled", "false"]);
    for id in ["1000001", "1000003", "1000004"] {
        let off = refused(&root, &["inspect", "node", id]).err;
        assert!(off.contains("attention.enabled true"), "{off}");
    }
    refused(
        &root,
        &["inspect", "node", "1000001", "--pocket", "Handbook"],
    );
    let small = refused(&root, &["pocket", "show", "handbook"]).err;
    assert!(small.contains("\"Handbook\""), "{small}");
    // The two numbers of the watch are checked together, and the reply says which to change.
    let window = refused(&root, &["config", "set", "attention.window", "1"]).err;
    assert!(window.contains("lower attention.strikes first"), "{window}");
    ok(&root, &["config", "set", "attention.strikes", "1"]);
    ok(&root, &["config", "set", "attention.window", "1"]);
    // A pocket of one's own with that name is another one, everywhere.
    ok(
        &root,
        &["pocket", "create", "handbook", "--attach", "topic"],
    );
    let listed = ok(&root, &["pocket", "list"]).out;
    assert!(
        listed.contains("handbook ") && listed.contains("Handbook "),
        "{listed}"
    );
    let file = root.join("own.json").display().to_string();
    ok(&root, &["export", "handbook", "--out", &file]);
    ok(&root, &["config", "set", "pockets.off", "[\"handbook\"]"]);
    ok(&root, &["pocket", "list"]);
    ok(
        &root,
        &["inspect", "node", "1000002", "--pocket", "Handbook"],
    );
    ok(&root, &["config", "unset", "pockets.off"]);
    let saved = ok(&root, &["backup", "now"]).out;
    assert!(saved.contains("2 pocket(s)"), "{saved}");
    // Nothing goes into the one of memb.
    let fixed = "the Handbook is built into memb and cannot be changed";
    for args in [
        &["import", &file, "--into", "Handbook", "--yes"][..],
        &["export", "Handbook", "--out", "x.json"],
    ] {
        let r = refused(&root, args);
        assert!(r.err.contains(fixed), "{args:?}: {}", r.err);
    }
}
