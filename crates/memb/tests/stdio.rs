use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// The server's answer to `initialize` (protocol version, instructions).
    init: Value,
}
impl Client {
    fn start(path: &Path) -> Self {
        Self::start_with_capture(path, false)
    }
    fn start_with_capture(path: &Path, capture: bool) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
        if capture {
            command.env("MEMB_SCROLL_CAPTURE", "1");
        } else {
            // Capture is on by default; a client "without capture" switches it off explicitly.
            command.env("MEMB_SCROLL_CAPTURE", "0");
        }
        let mut child = command
            .arg("mcp")
            .env("MEMB_DATA_DIR", path)
            .env_remove("MEMB_NO_MEMORY")
            .env_remove("MEMB_INTERNAL")
            .env_remove("MEMB_IGNORE_DIRS")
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
            init: Value::Null,
        };
        let init = c.rpc("initialize", json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}));
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        c.init = init;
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
    fn tool(&mut self, name: &str, args: Value) -> (bool, Value) {
        let result = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        let r = &result["result"];
        let text = r["content"][0]["text"].as_str().unwrap();
        let error = r["isError"].as_bool().unwrap();
        (
            error,
            // search answers with a text outline (T071), every other tool with JSON
            if error {
                json!(text)
            } else {
                serde_json::from_str(text).unwrap_or_else(|_| json!(text))
            },
        )
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn cli_search_falls_back_when_embedding_server_is_absent() {
    let root = std::env::temp_dir().join(format!(
        "memb-cli-search-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);
    let (error, _) = client.tool(
        "remember",
        json!({"title":"Synthetic apple", "desc":"red fruit", "form":"topic", "confirmed":true}),
    );
    assert!(!error);
    drop(client);
    let output = Command::new(env!("CARGO_BIN_EXE_memb"))
        .args(["search", "--json", "apple"])
        .env("MEMB_DATA_DIR", &root)
        .env("MEMB_EMBED_PORT", "0")
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["hits"][0]["title"], "Synthetic apple");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn supervisor_configuration_does_not_contact_unrelated_listener() {
    let root = std::env::temp_dir().join(format!(
        "memb-supervisor-negative-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);
    let (error, _) = client.tool("remember", json!({"title":"Synthetic apple", "desc":"private synthetic text", "form":"topic", "confirmed":true}));
    assert!(!error);
    drop(client);
    // An unrelated service is already listening. Executable/model paths alone
    // must not start supervision or send it the query or document text.
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_memb"))
        .args(["search", "--json", "apple"])
        .env("MEMB_DATA_DIR", &root)
        .env_remove("MEMB_EMBED_PORT")
        .env("MEMB_EMBED_SERVER", env!("CARGO_BIN_EXE_memb"))
        .env("MEMB_EMBED_MODEL", env!("CARGO_BIN_EXE_memb"))
        .env("MEMB_EMBED_MODEL_ID", "synthetic-v1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["hits"][0]["title"], "Synthetic apple");
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn unified_graph_requires_consent_for_mutations() {
    let root = std::env::temp_dir().join(format!(
        "memb-integration-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut a = Client::start(&root);
    let mut b = Client::start(&root);
    let tools = a.rpc("tools/list", json!({}));
    let names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "remember",
            "search",
            "inspect",
            "update",
            "supersede",
            "curator_evidence",
            "curator_preview",
            "curator_apply",
            "scroll_chunk_read",
            "retract",
            "create_pocket",
            "list_pockets",
            "update_pocket",
            "delete_pocket",
            "define_form",
            "describe_form",
            "update_form",
            "delete_form"
        ]
    );
    assert_eq!(
        a.rpc("resources/list", json!({}))["result"]["resources"],
        json!([])
    );
    let draft = json!({"title":"Orchard","desc":"Synthetic example","form":"topic","parents":[],"properties":{"source":"test"}});
    assert!(a.tool("remember", draft.clone()).0);
    assert!(a.tool("remember", json!({"title":"secret","desc":"sk-1234567890abcdefghijkl","form":"topic","confirmed":true})).0);
    let mut approved = draft.clone();
    approved["confirmed"] = json!(true);
    let id = a.tool("remember", approved).1["node"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        b.tool("inspect", json!({"id":id})).1["node"]["properties"]["source"],
        "test"
    );
    assert!(a.tool("inspect", json!({"id":id,"project":"alpha"})).0);
    assert!(a.tool("update", json!({"id":id,"title":"Changed"})).0);
    assert_eq!(
        a.tool(
            "update",
            json!({"id":id,"title":"Changed","confirmed":true})
        )
        .1["node"]["title"],
        "Changed"
    );
    assert!(b
        .tool("search", json!({"query":"Changed"}))
        .1
        .as_str()
        .unwrap()
        .lines()
        .any(|l| l.starts_with('#')));
    let knowledge = a.tool("remember", json!({"title":"Care","desc":"Synthetic","form":"knowledge","parents":[id],"confirmed":true})).1["node"]["id"].as_u64().unwrap();
    let denied = a.tool("retract", json!({"id":id,"confirmed":true}));
    assert!(denied.0);
    let message = denied.1.as_str().unwrap();
    assert!(message.contains("migrate_to_topic_id"));
    assert!(message.contains("force_cascade"));
    assert!(!message.contains("Orchard"));
    let claim = a.tool("remember", json!({"title":"Water","desc":"Synthetic","form":"claim","parents":[knowledge],"confirmed":true})).1["node"]["id"].as_u64().unwrap();
    assert!(a.tool("supersede", json!({"id":claim,"title":"Replacement","desc":"Synthetic","form":"claim","parents":[knowledge]})).0);
    let replacement = a.tool("supersede", json!({"id":claim,"title":"Replacement","desc":"Synthetic","form":"claim","parents":[knowledge],"confirmed":true}));
    assert!(!replacement.0);
    let replacement_id = replacement.1["node"]["id"].as_u64().unwrap();
    assert!(a.tool("retract", json!({"id":replacement_id})).0);
    assert!(
        !a.tool("retract", json!({"id":replacement_id,"confirmed":true}))
            .0
    );
    assert_eq!(
        a.tool("inspect", json!({"id":replacement_id})).1["node"]["status"],
        "retracted"
    );
    drop(a);
    drop(b);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn hooks_honor_the_capture_switch_exclusions_and_deduplicate() {
    let root = std::env::temp_dir().join(format!(
        "memb-hook-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cwd = std::env::current_dir().unwrap();
    let prompt = format!("orchard {}", "synthetic ".repeat(12));
    let invoke = |enabled: bool, disabled: bool, excluded: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_memb"));
        cmd.args(["hook", "prompt-submit", "--cli", "cc"])
            .env("MEMB_DATA_DIR", &root)
            .env_remove("MEMB_NO_MEMORY")
            .env_remove("MEMB_INTERNAL")
            .env_remove("MEMB_IGNORE_DIRS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Capture is on by default; `enabled = false` switches it off explicitly.
        cmd.env("MEMB_SCROLL_CAPTURE", if enabled { "1" } else { "0" });
        if disabled {
            cmd.env("MEMB_NO_MEMORY", "1");
        }
        if excluded {
            cmd.env("MEMB_IGNORE_DIRS", &cwd);
        }
        let mut child = cmd.spawn().unwrap();
        write!(
            child.stdin.take().unwrap(),
            "{}",
            json!({"cwd":cwd,"session_id":"session1","prompt":prompt})
        )
        .unwrap();
        child.wait_with_output().unwrap()
    };
    assert!(invoke(false, false, false).stdout.is_empty());
    assert!(!root.exists());
    assert!(invoke(true, true, false).stdout.is_empty());
    assert!(invoke(true, false, true).stdout.is_empty());
    assert!(!root.exists());
    let mut client = Client::start(&root);
    assert!(
        !client
            .tool(
                "remember",
                json!({"title":"Orchard","desc":"Synthetic node","form":"topic","confirmed":true})
            )
            .0
    );
    let first = invoke(true, false, false);
    assert!(first.status.success());
    assert!(String::from_utf8(first.stdout)
        .unwrap()
        .contains("Synthetic node"));
    let second = invoke(true, false, false);
    assert!(second.stdout.is_empty());
    assert!(
        client
            .tool(
                "scroll_chunk_read",
                json!({"chunk_id":"chk_cc_session1_0000"})
            )
            .0
    );
    drop(client);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn curator_proposals_require_preview_and_single_use_consent() {
    let root = std::env::temp_dir().join(format!(
        "memb-curator-runtime-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let store = memb_store::Store::open(&root).unwrap();
    store
        .with_db(|db| {
            for _ in 0..90 {
                memb_scroll::append_message(
                    db,
                    "synthetic",
                    "cc",
                    memb_scroll::Role::User,
                    "Synthetic evidence".into(),
                    true,
                )?;
            }
            Ok(())
        })
        .unwrap();
    drop(store);
    let mut c = Client::start_with_capture(&root, true);
    let evidence = c.tool("curator_evidence", json!({"chunks":[{"chunk_id":"a","session_id":"s1","summary":"synthetic","vec":{"scale":1.0,"data":[1,0]}},{"chunk_id":"b","session_id":"s2","summary":"synthetic","vec":{"scale":1.0,"data":[1,0]}}]}));
    assert!(!evidence.0);
    assert_eq!(evidence.1["packets"][0]["distinct_sessions"], 2);
    let topic = c
        .tool(
            "remember",
            json!({"title":"Topic","desc":"Synthetic","form":"topic","confirmed":true}),
        )
        .1["node"]["id"]
        .as_u64()
        .unwrap();
    let action = json!({"action":"KNOWLEDGE_UPSERT","title":"Proposed","desc":"Synthetic","parents":[topic]});
    assert!(
        c.tool("curator_apply", json!({"proposal_id":1,"confirmed":true}))
            .0
    );
    assert!(
        c.tool(
            "curator_preview",
            json!({"action":action,"source_chunks":[["wrong","chk_synthetic_0000"]]})
        )
        .0
    );
    let preview = c.tool(
        "curator_preview",
        json!({"action":action,"source_chunks":[["synthetic","chk_synthetic_0000"]]}),
    );
    assert!(!preview.0);
    assert_eq!(preview.1["action"], action);
    let id = preview.1["proposal_id"].as_u64().unwrap();
    assert!(c.tool("curator_apply", json!({"proposal_id":id})).0);
    assert_eq!(
        c.tool("search", json!({"query":"Proposed"}))
            .1
            .as_str()
            .unwrap()
            .lines()
            .filter(|l| l.starts_with('#'))
            .count(),
        0
    );
    let applied = c.tool("curator_apply", json!({"proposal_id":id,"confirmed":true}));
    assert!(!applied.0);
    let node = c.tool("inspect", json!({"id":applied.1["node_id"]}));
    assert_eq!(
        node.1["node"]["properties"]["source_chunks"][0]["chunk_id"],
        "chk_synthetic_0000"
    );
    assert!(
        c.tool("curator_apply", json!({"proposal_id":id,"confirmed":true}))
            .0
    );
    // Update and retract proposals are previewable now; a model may not ask for a cascade
    // or set provenance itself.
    assert!(!c.tool("curator_preview", json!({"action":{"action":"RETRACT","id":topic},"source_chunks":[["synthetic","chk_synthetic_0000"]]})).0);
    assert!(!c.tool("curator_preview", json!({"action":{"action":"UPDATE","id":topic,"patch":{"desc":"A revised description"}},"source_chunks":[["synthetic","chk_synthetic_0000"]]})).0);
    assert!(c.tool("curator_preview", json!({"action":{"action":"RETRACT","id":topic,"force_cascade":true},"source_chunks":[["synthetic","chk_synthetic_0000"]]})).0);
    assert!(c.tool("curator_preview", json!({"action":{"action":"UPDATE","id":topic,"patch":{"properties":{"source_chunks":[]}}},"source_chunks":[["synthetic","chk_synthetic_0000"]]})).0);
    drop(c);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn mirror_is_create_only() {
    let base = std::env::temp_dir().join(format!(
        "memb-ops-cli-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let root = base.join("store");
    let out = base.join("out");
    std::fs::create_dir(&out).unwrap();
    let mut c = Client::start(&root);
    assert!(
        !c.tool(
            "remember",
            json!({"title":"Synthetic","desc":"Example","form":"topic","confirmed":true})
        )
        .0
    );
    drop(c);
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_memb"))
            .arg("mirror")
            .arg("--out")
            .arg(&out)
            .env("MEMB_DATA_DIR", &root)
            .output()
            .unwrap()
    };
    assert!(run().status.success());
    let file = out.join("topic-1.md");
    let mirrored = std::fs::read_to_string(&file).unwrap();
    assert!(mirrored.contains("Synthetic"));
    // The front matter names the node's type `form`, not the old `kind`.
    assert!(
        mirrored.contains(
            "
form: topic
"
        ) && !mirrored.contains(
            "
kind:"
        ),
        "{mirrored}"
    );
    std::fs::write(&file, "User-owned content").unwrap();
    assert!(!run().status.success());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "User-owned content"
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn rollback_previews_requires_confirmation_and_rejects_conflicts() {
    let root = std::env::temp_dir().join(format!(
        "memb-rollback-cli-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);
    assert!(
        !client
            .tool(
                "remember",
                json!({"title":"Original","desc":"Synthetic","form":"topic","confirmed":true})
            )
            .0
    );
    assert!(
        !client
            .tool("update", json!({"id":1,"title":"Changed","confirmed":true}))
            .0
    );
    let start = |rev: &str| {
        Command::new(env!("CARGO_BIN_EXE_memb"))
            .args(["rollback", "--rev", rev])
            .env("MEMB_DATA_DIR", &root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut cancel = start("2");
    writeln!(cancel.stdin.take().unwrap(), "no").unwrap();
    let cancelled = cancel.wait_with_output().unwrap();
    assert!(!cancelled.status.success());
    let text = String::from_utf8(cancelled.stdout).unwrap();
    assert!(text.contains("Original") && text.contains("Changed"));
    assert_eq!(
        client.tool("inspect", json!({"id":1})).1["node"]["title"],
        "Changed"
    );
    let mut stale = start("2");
    let mut stdout = BufReader::new(stale.stdout.take().unwrap());
    let mut preview = String::new();
    stdout.read_line(&mut preview).unwrap();
    assert!(preview.contains("Original"));
    assert!(
        !client
            .tool("update", json!({"id":1,"title":"Later","confirmed":true}))
            .0
    );
    writeln!(stale.stdin.take().unwrap(), "ROLLBACK 2").unwrap();
    assert!(!stale.wait().unwrap().success());
    assert_eq!(
        client.tool("inspect", json!({"id":1})).1["node"]["title"],
        "Later"
    );
    let mut success = start("3");
    writeln!(success.stdin.take().unwrap(), "ROLLBACK 3").unwrap();
    let result = success.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(
        client.tool("inspect", json!({"id":1})).1["node"]["title"],
        "Changed"
    );
    let unsupported = start("1").wait_with_output().unwrap();
    assert!(!unsupported.status.success());
    drop(client);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn hygiene_warnings_never_block_or_change_what_is_stored() {
    let root = std::env::temp_dir().join(format!(
        "memb-hygiene-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);

    // The tool description carries the what-not-to-save guidance.
    let tools = client.rpc("tools/list", json!({}));
    let remember = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "remember")
        .unwrap();
    let description = remember["description"].as_str().unwrap();
    assert!(description.contains("raw dumps") && description.contains("task progress"));

    // A normal node: saved, no warnings key.
    let (error, normal) = client.tool(
        "remember",
        json!({"title":"Pump change","desc":"Water the orchard on Mondays after the pump change.","form":"topic","confirmed":true}),
    );
    assert!(!error);
    assert!(normal.get("warnings").is_none());

    // A log dump: saved exactly as given, with a warning.
    let dump = (0..12)
        .map(|i| format!("2026-12-01 10:00:{i:02} INFO worker {i} finished"))
        .collect::<Vec<_>>()
        .join("\n");
    let (error, saved) = client.tool(
        "remember",
        json!({"title":"Worker log","desc":dump.clone(),"form":"topic","confirmed":true}),
    );
    assert!(!error, "a dump must still be saved");
    assert!(saved["warnings"][0]
        .as_str()
        .unwrap()
        .starts_with("looks like a raw dump"));
    assert_eq!(saved["node"]["desc"].as_str().unwrap(), dump);
    let id = saved["node"]["id"].as_u64().unwrap();
    let (_, read_back) = client.tool("inspect", json!({"id":id}));
    assert_eq!(read_back["node"]["desc"].as_str().unwrap(), dump);

    // An oversized body: saved, with a large-node warning.
    let long = "A durable sentence about the orchard. ".repeat(60);
    let (error, big) = client.tool(
        "remember",
        json!({"title":"Long node","desc":long.clone(),"form":"topic","confirmed":true}),
    );
    assert!(!error);
    assert!(big["warnings"][0]
        .as_str()
        .unwrap()
        .starts_with("large node"));
    assert_eq!(big["node"]["desc"].as_str().unwrap(), long.trim());

    // Update with a dump body warns too; a normal update does not.
    let (error, updated) = client.tool(
        "update",
        json!({"id":1,"desc":dump.clone(),"confirmed":true}),
    );
    assert!(!error);
    assert!(updated["warnings"].is_array());
    let (error, plain) = client.tool(
        "update",
        json!({"id":1,"title":"Pump change v2","confirmed":true}),
    );
    assert!(!error);
    assert!(plain.get("warnings").is_none());

    // The secret check is unchanged: still rejected, nothing stored.
    let (error, _) = client.tool(
        "remember",
        json!({"title":"Key","desc":"sk-1234567890abcdefghijkl","form":"topic","confirmed":true}),
    );
    assert!(error);

    drop(client);
    std::fs::remove_dir_all(root).unwrap();
}

/// Every key and string in a JSON value, to prove a word is nowhere in an advertised schema.
fn json_words(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                out.push(k.clone());
                json_words(x, out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| json_words(x, out)),
        Value::String(t) => out.extend(
            t.split(|c: char| !c.is_alphanumeric() && c != '_')
                .map(str::to_owned),
        ),
        _ => {}
    }
}

#[test]
fn form_is_the_only_name_advertised_and_written_and_the_old_kind_name_is_still_accepted() {
    let root = std::env::temp_dir().join(format!(
        "memb-form-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);

    // Nothing the server advertises uses the old name: no schema key, required entry or description word.
    let tools = client.rpc("tools/list", json!({}));
    let mut words = vec![];
    json_words(&tools["result"], &mut words);
    assert!(
        !words.iter().any(|w| w == "kind"),
        "tools/list still advertises `kind`"
    );
    assert!(words.iter().any(|w| w == "form"));

    // The new name works everywhere a draft is taken, and replies say `form`.
    let (error, topic) = client.tool(
        "remember",
        json!({"title":"Orchard","desc":"Synthetic","form":"topic","confirmed":true}),
    );
    assert!(!error);
    assert_eq!(topic["node"]["form"], "topic");
    assert!(topic["node"].get("kind").is_none(), "{topic}");
    assert_eq!(topic["node"]["pocket"], "memory");
    assert_eq!(topic["node"]["form_version"], 1);
    let topic = topic["node"]["id"].as_u64().unwrap();

    // The old name is accepted as input by remember and by supersede, and nothing echoes it back.
    let (error, fact) = client.tool(
        "remember",
        json!({"title":"Care","desc":"Synthetic","kind":"fact","parents":[topic],"confirmed":true}),
    );
    assert!(!error, "{fact}");
    assert_eq!(fact["node"]["form"], "fact");
    assert!(fact["node"].get("kind").is_none(), "{fact}");
    let fact = fact["node"]["id"].as_u64().unwrap();
    let (error, claim) = client.tool("remember", json!({"title":"Water","desc":"Synthetic","kind":"claim","parents":[fact],"confirmed":true}));
    assert!(!error, "{claim}");
    let claim = claim["node"]["id"].as_u64().unwrap();
    let (error, replaced) = client.tool("supersede", json!({"id":claim,"title":"Water v2","desc":"Synthetic","kind":"claim","parents":[fact],"confirmed":true}));
    assert!(!error, "{replaced}");
    assert!(!replaced.to_string().contains("\"kind\""), "{replaced}");

    // Both names together is a clear mistake, refused with the rule, not a crash or a guess.
    let (error, both) = client.tool(
        "remember",
        json!({"title":"Both","desc":"Synthetic","form":"topic","kind":"topic","confirmed":true}),
    );
    assert!(error, "{both}");
    assert!(both.as_str().unwrap().contains("\"form\""), "{both}");

    // Inspect and search show `form`, and so does the graph view.
    let (error, inspected) = client.tool("inspect", json!({"id": fact}));
    assert!(!error);
    assert_eq!(inspected["node"]["form"], "fact");
    assert!(!inspected.to_string().contains("\"kind\""), "{inspected}");
    let (error, found) = client.tool("search", json!({"query":"Synthetic"}));
    assert!(!error);
    // the search outline names each node's form after its id (T071)
    let found = found.as_str().unwrap();
    assert!(!found.contains("kind"), "{found}");
    assert!(
        found
            .lines()
            .any(|l| l.starts_with(&format!("#{fact} fact · "))),
        "{found}"
    );
    std::fs::remove_dir_all(&root).ok();
}

/// True when `text` uses the old word as a word (so `note`, `notes` and `note_id`, not `notice`).
fn says_note(text: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("note") || w.eq_ignore_ascii_case("notes"))
}

#[test]
fn node_is_the_only_word_advertised_replied_and_used_in_errors_and_the_old_cli_flag_still_works() {
    let root = std::env::temp_dir().join(format!(
        "memb-node-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);

    // Every schema key, enum value and description the server advertises says node, never note.
    let tools = client.rpc("tools/list", json!({}));
    assert!(
        !says_note(&tools["result"].to_string()),
        "tools/list still says note: {}",
        tools["result"]
    );
    let mut words = vec![];
    json_words(&tools["result"], &mut words);
    assert!(
        words.iter().any(|w| w == "node" || w == "nodes"),
        "tools/list never says node"
    );
    assert!(
        !says_note(&client.init["result"].to_string()),
        "the server instructions still say note: {}",
        client.init["result"]
    );

    // Every tool's successful reply says node/nodes.
    let mut replies = vec![];
    let (error, topic) = client.tool(
        "remember",
        json!({"title":"Orchard","desc":"Synthetic","form":"topic","confirmed":true}),
    );
    assert!(!error, "{topic}");
    assert!(
        topic["node"]["id"].is_u64() && topic.get("note").is_none(),
        "{topic}"
    );
    let topic_id = topic["node"]["id"].as_u64().unwrap();
    replies.push(topic);
    let (error, fact) = client.tool("remember", json!({"title":"Care","desc":"Synthetic","form":"fact","parents":[topic_id],"confirmed":true}));
    assert!(!error, "{fact}");
    let fact_id = fact["node"]["id"].as_u64().unwrap();
    replies.push(fact);
    let (error, claim) = client.tool("remember", json!({"title":"Water","desc":"Synthetic","form":"claim","parents":[fact_id],"confirmed":true}));
    assert!(!error, "{claim}");
    let claim_id = claim["node"]["id"].as_u64().unwrap();
    replies.push(claim);
    let (error, updated) = client.tool(
        "update",
        json!({"id":fact_id,"desc":"Synthetic again","confirmed":true}),
    );
    assert!(!error, "{updated}");
    assert!(updated["node"]["id"].is_u64(), "{updated}");
    replies.push(updated);
    let (error, replaced) = client.tool("supersede", json!({"id":claim_id,"title":"Water v2","desc":"Synthetic","form":"claim","parents":[fact_id],"confirmed":true}));
    assert!(!error, "{replaced}");
    assert!(replaced["node"]["id"].is_u64(), "{replaced}");
    let replaced_id = replaced["node"]["id"].as_u64().unwrap();
    replies.push(replaced);
    let (error, inspected) = client.tool("inspect", json!({"id":fact_id}));
    assert!(!error && inspected["node"]["id"].is_u64(), "{inspected}");
    replies.push(inspected);
    let (error, found) = client.tool("search", json!({"query":"Synthetic"}));
    assert!(
        !error
            && found
                .as_str()
                .is_some_and(|t| t.lines().any(|l| l.starts_with('#'))),
        "{found}"
    );
    replies.push(found);
    // A topic with dependents is refused (and the refusal says node); a leaf claim is retracted.
    let (error, refused) = client.tool("retract", json!({"id":topic_id,"confirmed":true}));
    assert!(error && !says_note(&refused.to_string()), "{refused}");
    let new_claim = replaced_id;
    let (error, retracted) = client.tool("retract", json!({"id":new_claim,"confirmed":true}));
    assert!(!error, "{retracted}");
    assert!(retracted.get("affected_nodes").is_some(), "{retracted}");
    replies.push(retracted);
    for reply in &replies {
        assert!(
            !says_note(&reply.to_string()),
            "a reply still says note: {reply}"
        );
    }

    // Every error sentence says node too: not found, a limit, a missing parent, and a bad argument.
    let (error, missing) = client.tool("update", json!({"id":9999,"desc":"x","confirmed":true}));
    assert!(error && !says_note(&missing.to_string()), "{missing}");
    let (error, missing_parent) = client.tool(
        "remember",
        json!({"title":"Orphan","desc":"x","form":"fact","parents":[],"confirmed":true}),
    );
    assert!(
        error && !says_note(&missing_parent.to_string()),
        "{missing_parent}"
    );
    let (error, absent_parent) = client.tool(
        "remember",
        json!({"title":"Orphan","desc":"x","form":"fact","parents":[9999],"confirmed":true}),
    );
    assert!(
        error && !says_note(&absent_parent.to_string()),
        "{absent_parent}"
    );
    let (error, bad) = client.tool("inspect", json!({}));
    assert!(error && !says_note(&bad.to_string()), "{bad}");
    drop(client);

    // `memb history --node` and the old spelling `--note` both work.
    for flag in ["--node", "--note"] {
        let run = Command::new(env!("CARGO_BIN_EXE_memb"))
            .args(["history", flag, &fact_id.to_string()])
            .env("MEMB_DATA_DIR", &root)
            .env("MEMB_NO_FIRST_RUN", "1")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{flag}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let text = String::from_utf8_lossy(&run.stdout).to_string();
        assert!(text.contains("\"node\""), "{flag}: {text}");
        assert!(!says_note(&text), "{flag}: {text}");
    }
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn fact_is_a_node_form_the_old_name_still_works_and_validation_errors_say_what_is_wrong() {
    let root = std::env::temp_dir().join(format!(
        "memb-fact-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);

    // The schema offers fact and still lists the old name; the description states the parent rules.
    let tools = client.rpc("tools/list", json!({}));
    let remember = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "remember")
        .unwrap();
    let form_schema = &remember["inputSchema"]["properties"]["form"];
    assert_eq!(
        form_schema["type"], "string",
        "the form is any form attached to the pocket"
    );
    let form_text = form_schema["description"].as_str().unwrap();
    assert!(form_text.contains("fact") && form_text.contains("knowledge"));
    let description = remember["description"].as_str().unwrap();
    assert!(description.contains("`fact`") && description.contains("edges to topic nodes"));

    let (error, topic) = client.tool(
        "remember",
        json!({"title":"Orchard","desc":"Synthetic","form":"topic","confirmed":true}),
    );
    assert!(!error);
    let topic = topic["node"]["id"].as_u64().unwrap();

    // A fact is stored and read back as `fact`.
    let (error, fact) = client.tool(
        "remember",
        json!({"title":"Care","desc":"Synthetic","form":"fact","parents":[topic],"confirmed":true}),
    );
    assert!(!error);
    assert_eq!(fact["node"]["form"], "fact");
    let fact = fact["node"]["id"].as_u64().unwrap();

    // The old name is accepted as input, and what is stored and returned is `fact`.
    let (error, old) = client.tool("remember", json!({"title":"Old name","desc":"Synthetic","form":"knowledge","parents":[topic],"confirmed":true}));
    assert!(!error);
    assert_eq!(old["node"]["form"], "fact");
    let inspected = client.tool("inspect", json!({"id":old["node"]["id"]}));
    assert_eq!(inspected.1["node"]["form"], "fact");

    // A claim under a fact works; the mistakes a model makes get the real reason, not the catch-all.
    let (error, _) = client.tool("remember", json!({"title":"Water","desc":"Synthetic","form":"claim","parents":[fact],"confirmed":true}));
    assert!(!error);
    let cases = [
        (
            json!({"title":"No edge","desc":"Synthetic","form":"fact","confirmed":true}),
            "a fact node needs 1 to 8 edges",
        ),
        (
            json!({"title":"No edge","desc":"Synthetic","form":"claim","confirmed":true}),
            "a claim node needs 1 to 8 edges",
        ),
        (
            json!({"title":"Wrong target","desc":"Synthetic","form":"fact","parents":[fact],"confirmed":true}),
            "a fact's edges must point at active topic nodes",
        ),
        (
            json!({"title":"Wrong target","desc":"Synthetic","form":"claim","parents":[topic],"confirmed":true}),
            "a claim's edges must point at active fact nodes",
        ),
        (
            json!({"title":"Wrong target","desc":"Synthetic","form":"fact","edges":[{"to":fact}],"confirmed":true}),
            "a fact's edges must point at active topic nodes",
        ),
        (
            json!({"title":"Missing target","desc":"Synthetic","form":"fact","parents":[9999],"confirmed":true}),
            "an edge target does not refer to an existing node",
        ),
        (
            json!({"title":"Topic with edge","desc":"Synthetic","form":"topic","parents":[topic],"confirmed":true}),
            "a topic node must not have edges",
        ),
        (
            json!({"title":"Long label","desc":"Synthetic","form":"fact","edges":[{"to":topic,"label":"far too long a label"}],"confirmed":true}),
            "an edge label must be 1 to 10 characters",
        ),
        (
            json!({"title":"Empty label","desc":"Synthetic","form":"fact","edges":[{"to":topic,"label":""}],"confirmed":true}),
            "an edge label must be 1 to 10 characters",
        ),
        (
            json!({"title":"Line break","desc":"Synthetic","form":"fact","edges":[{"to":topic,"label":"a
b"}],"confirmed":true}),
            "an edge label must not contain control characters",
        ),
        (
            json!({"title":"Twice","desc":"Synthetic","form":"fact","edges":[{"to":topic},{"to":topic,"label":"again"}],"confirmed":true}),
            "an edge target is listed twice",
        ),
        (
            json!({"title":"Inward","desc":"Synthetic","form":"fact","edges":[{"to":topic,"dir":"in"}],"confirmed":true}),
            "the edges of a fact or claim must point out of it",
        ),
    ];
    for (args, expected) in cases {
        let (error, message) = client.tool("remember", args);
        assert!(error, "{expected}");
        let message = message.as_str().unwrap();
        assert!(message.contains(expected), "{message}");
        assert!(
            !message.contains("local memory operation failed"),
            "{message}"
        );
    }

    // A message never echoes what the caller sent: an oversized title is reported without the text.
    let long_title = "X".repeat(400);
    let (error, message) = client.tool(
        "remember",
        json!({"title":long_title,"desc":"Synthetic","form":"topic","confirmed":true}),
    );
    assert!(error);
    let message = message.as_str().unwrap();
    assert!(
        message.contains("title is too long") && !message.contains("XXXX"),
        "{message}"
    );

    let long_desc = "Y".repeat(5000);
    let (error, message) = client.tool(
        "remember",
        json!({"title":"Long","desc":long_desc,"form":"topic","confirmed":true}),
    );
    assert!(error);
    let message = message.as_str().unwrap();
    assert!(
        message.contains("desc is too long") && !message.contains("YYYY"),
        "{message}"
    );

    // Oversized properties get their own message; the properties parser's errors can quote input, so they keep the catch-all.
    let (error, message) = client.tool("remember", json!({"title":"Props","desc":"Synthetic","form":"topic","properties":{"k":"v".repeat(5000)},"confirmed":true}));
    assert!(error);
    assert!(message
        .as_str()
        .unwrap()
        .contains("properties are too large"));

    drop(client);
    std::fs::remove_dir_all(root).unwrap();
}

/// Every object key in a JSON value, at any depth.
fn all_keys(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                out.push(key.clone());
                all_keys(inner, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|i| all_keys(i, out)),
        _ => {}
    }
}

#[test]
fn edges_carry_a_label_replies_show_edges_never_parents_and_parents_is_only_a_shorthand() {
    let root = std::env::temp_dir().join(format!(
        "memb-edges-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut client = Client::start(&root);

    // The schemas of the tools that write edges advertise `edges` and not `parents`.
    let tools = client.rpc("tools/list", json!({}));
    for name in ["remember", "supersede", "update"] {
        let tool = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap();
        let mut keys = Vec::new();
        all_keys(&tool["inputSchema"], &mut keys);
        assert!(keys.iter().any(|k| k == "edges"), "{name} offers edges");
        assert!(
            !keys.iter().any(|k| k == "parents"),
            "{name} does not advertise the old name"
        );
    }
    let remember = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "remember")
        .unwrap();
    let label = &remember["inputSchema"]["properties"]["edges"]["items"]["properties"]["label"];
    assert_eq!(
        (label["minLength"].as_u64(), label["maxLength"].as_u64()),
        (Some(1), Some(10))
    );

    let (error, topic) = client.tool(
        "remember",
        json!({"title":"Orchard","desc":"Synthetic","form":"topic","confirmed":true}),
    );
    assert!(!error);
    assert_eq!(topic["node"]["edges"], json!([]));
    let topic = topic["node"]["id"].as_u64().unwrap();

    // A labelled edge, and a node without the stored copy of parents in the reply.
    let (error, fact) = client.tool("remember", json!({"title":"Care","desc":"Synthetic","form":"fact","edges":[{"to":topic,"label":"in"}],"confirmed":true}));
    assert!(!error);
    assert_eq!(fact["node"]["edges"], json!([{"to":topic,"label":"in"}]));
    assert!(fact["node"].get("parents").is_none(), "{fact}");
    let fact = fact["node"]["id"].as_u64().unwrap();

    // The label is optional: the form's default fills in (`about` for a fact, `cites` for a claim).
    let (error, plain) = client.tool("remember", json!({"title":"Plain","desc":"Synthetic","form":"fact","edges":[{"to":topic}],"confirmed":true}));
    assert!(!error);
    assert_eq!(
        plain["node"]["edges"],
        json!([{"to":topic,"label":"about"}])
    );
    let (error, claim) = client.tool("remember", json!({"title":"Water","desc":"Synthetic","form":"claim","edges":[{"to":fact}],"confirmed":true}));
    assert!(!error);
    assert_eq!(claim["node"]["edges"], json!([{"to":fact,"label":"cites"}]));
    let claim = claim["node"]["id"].as_u64().unwrap();

    // `parents` is still accepted as the short form: out-edges with the default label.
    let (error, short) = client.tool("remember", json!({"title":"Short form","desc":"Synthetic","form":"fact","parents":[topic],"confirmed":true}));
    assert!(!error);
    assert_eq!(
        short["node"]["edges"],
        json!([{"to":topic,"label":"about"}])
    );
    assert!(short["node"].get("parents").is_none());
    // Both at once is refused with the tool's rule.
    let (error, both) = client.tool("remember", json!({"title":"Both","desc":"Synthetic","form":"fact","parents":[topic],"edges":[{"to":topic}],"confirmed":true}));
    assert!(error);
    assert!(both.as_str().unwrap().contains("remember needs"), "{both}");

    // inspect and search show edges, never parents.
    let (_, inspected) = client.tool("inspect", json!({"id":fact}));
    assert_eq!(
        inspected["node"]["edges"],
        json!([{"to":topic,"label":"in"}])
    );
    let mut keys = Vec::new();
    all_keys(&inspected, &mut keys);
    assert!(
        !keys.iter().any(|k| k == "parents"),
        "inspect shows no parents"
    );
    // the search outline shows labelled arrows (T071), never parents
    let (_, found) = client.tool("search", json!({"query":"Synthetic"}));
    let found = found.as_str().unwrap();
    assert!(
        found.contains(&format!("→ in #{topic} ")) && !found.contains("parents"),
        "{found}"
    );

    // update replaces the edges (labels kept as given); a rename alone leaves them.
    let (error, updated) = client.tool(
        "update",
        json!({"id":claim,"edges":[{"to":fact,"label":"refutes"}],"confirmed":true}),
    );
    assert!(!error);
    assert_eq!(
        updated["node"]["edges"],
        json!([{"to":fact,"label":"refutes"}])
    );
    let (error, renamed) = client.tool(
        "update",
        json!({"id":claim,"title":"Water v2","confirmed":true}),
    );
    assert!(!error);
    assert_eq!(
        renamed["node"]["edges"],
        json!([{"to":fact,"label":"refutes"}])
    );
    let (error, bad) = client.tool(
        "update",
        json!({"id":claim,"edges":[{"to":topic}],"confirmed":true}),
    );
    assert!(error);
    assert!(
        bad.as_str()
            .unwrap()
            .contains("a claim's edges must point at active fact nodes"),
        "{bad}"
    );

    // supersede takes edges too and the old name.
    let (error, replaced) = client.tool("supersede", json!({"id":claim,"title":"Water v3","desc":"Synthetic","form":"claim","edges":[{"to":fact,"label":"rests on"}],"confirmed":true}));
    assert!(!error);
    assert_eq!(
        replaced["node"]["edges"],
        json!([{"to":fact,"label":"rests on"}])
    );

    // Retracting the fact removes the edge from the claim that pointed at it.
    let (error, _) = client.tool("retract", json!({"id":fact,"confirmed":true}));
    assert!(!error);
    let (_, after) = client.tool("inspect", json!({"id":replaced["node"]["id"]}));
    assert_eq!(after["node"]["edges"], json!([]));
    assert_eq!(after["node"]["status"], "retracted");
    std::fs::remove_dir_all(&root).ok();
}
