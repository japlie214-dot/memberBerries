//! `memb curate` and `memb proposals` through the real binary, with a stand-in for Claude Code
//! (`examples/stand_in_agent.rs`) that works by calling memb's curator tools.
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use memb_core::{Draft, Form};
use memb_scroll::{Role, ScrollLimits};
use memb_store::Store;
use serde_json::{json, Value};

const CHUNK: &str = "chk_sess1_0000";

struct Dir(PathBuf);

/// The stand-in under the name of the program it stands in for: memb knows an agent by its name.
fn stand_in(root: &std::path::Path) -> PathBuf {
    let built = PathBuf::from(env!("CARGO_BIN_EXE_memb"))
        .with_file_name("examples")
        .join(format!("stand_in_agent{}", std::env::consts::EXE_SUFFIX));
    let path = root.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(&built, &path).unwrap_or_else(|_| {
        panic!(
            "{} is missing: `cargo build -p memb --examples`",
            built.display()
        )
    });
    path
}

impl Dir {
    fn new(name: &str, extra_config: &str) -> Self {
        let root = std::env::temp_dir().join(format!("memb-curate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        stand_in(&root);
        let dir = Self(root);
        dir.config(&format!(
            "cli_command = '{}'\n{extra_config}",
            dir.agent("")
        ));
        dir
    }
    /// The command of the stand-in; `model` chooses its reply.
    fn agent(&self, model: &str) -> String {
        let program = self
            .0
            .join(format!("claude{}", std::env::consts::EXE_SUFFIX));
        match model {
            "" => program.display().to_string(),
            _ => format!("{} --model {model}", program.display()),
        }
    }
    /// Writes the configuration: chunks of ten messages, and these lines of `[curator]`.
    fn config(&self, curator: &str) {
        let text = format!("[scroll]\nmax_messages = 10\nretain_tail = 2\n[curator]\n{curator}");
        std::fs::write(self.0.join("config.toml"), text).unwrap();
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
        c.args(args)
            .current_dir(&self.0)
            .env_clear()
            .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
            .env("MEMB_DATA_DIR", &self.0);
        c
    }
    fn run(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        child.wait_with_output().unwrap()
    }
    /// What the stand-in does. An array is taken as its proposals; it also saves a summary.
    fn reply(&self, value: &Value) {
        self.reply_of("", value);
    }
    fn reply_of(&self, model: &str, value: &Value) {
        let body = match value {
            Value::Array(_) => {
                json!({"summary": ["A synthetic summary bullet"], "explicit_signal": false, "proposals": value})
            }
            other => other.clone(),
        };
        let sandbox = self.0.join("curator-sandbox");
        std::fs::create_dir_all(&sandbox).unwrap();
        let name = match model {
            "" => "reply.json".to_string(),
            _ => format!("reply-{model}.json"),
        };
        std::fs::write(sandbox.join(name), body.to_string()).unwrap();
    }
    /// The runs the stand-in was given that were about proposals.
    fn given(&self) -> Vec<Value> {
        std::fs::read_to_string(self.0.join("given.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|run| run["summarize"] != json!(true))
            .collect()
    }
    fn store(&self) -> Store {
        Store::open(&self.0).unwrap()
    }
    /// A topic node plus one finished chunk (`chk_sess1_0000`) of 10 messages.
    fn seed(&self) -> u64 {
        let store = self.store();
        let topic = store
            .remember(Draft {
                title: "Release process".into(),
                desc: "How releases are cut".into(),
                form: Form::Topic,
                edges: vec![],
                properties: Default::default(),
            })
            .unwrap();
        let limits = ScrollLimits {
            max_messages: 10,
            retain_tail: 2,
            ..ScrollLimits::default()
        };
        let mut chunks = 0;
        for i in 0..10 {
            let role = if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            let made = store
                .with_db(|db| {
                    memb_scroll::append_message_with(
                        db,
                        "sess1",
                        "cc",
                        role,
                        if i == 0 {
                            "From now on, always run the gate before tagging".to_string()
                        } else {
                            format!("synthetic message {i} about releases")
                        },
                        true,
                        &limits,
                    )
                })
                .unwrap();
            chunks += usize::from(made.is_some());
        }
        assert_eq!(chunks, 1);
        topic.id
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn json_line(bytes: &[u8]) -> Value {
    serde_json::from_str(text(bytes).trim()).unwrap()
}

#[test]
fn curation_end_to_end_makes_pending_proposals_and_applies_only_on_confirmation() {
    let dir = Dir::new("e2e", "");
    let topic = dir.seed();
    dir.reply(&json!([
        {"action":"KNOWLEDGE_UPSERT","title":"Release checklist","desc":"Run the gate before tagging","parents":[topic],"source_chunks":[CHUNK]},
        {"action":"UPDATE","id":topic,"patch":{"desc":"How releases are cut and verified"},"source_chunks":[CHUNK]},
        {"action":"KNOWLEDGE_UPSERT","title":"Unwanted","desc":"Will be rejected","parents":[topic],"source_chunks":[CHUNK]},
        {"action":"KNOWLEDGE_UPSERT","title":"Invented source","desc":"Cites a chunk that was never sent","parents":[topic],"source_chunks":["chk_other_0000"]},
        {"action":"DEFER","source_chunks":[CHUNK]}
    ]));

    // A dry run shows the size, sends nothing and leaves the chunk staged.
    let out = dir.run(&["curate", "--dry-run"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(
        (
            summary["dry_run"].clone(),
            summary["chunks_sent"].clone(),
            summary["proposals"].clone()
        ),
        (json!(true), json!(1), json!([]))
    );
    assert_eq!(
        summary["packets"], 1,
        "the chunk holds a standing directive, so it forms a packet on its own"
    );
    assert!(
        !text(&out.stderr).contains("giving agents"),
        "a dry run must not send anything"
    );
    assert_eq!(
        summary["summarized"], 1,
        "a dry run reports how many summaries it would ask for"
    );
    assert!(dir.run(&["proposals"], "").stdout.is_empty());
    let unsummarized = || {
        dir.store()
            .with_db(|db| memb_scroll::list_unsummarized_chunks(db, 10))
            .unwrap()
            .len()
    };
    assert_eq!(unsummarized(), 1, "a dry run summarizes nothing");

    // The real run sends the chunk to the configured command and records proposals only.
    let out = dir.run(&["curate"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(summary["proposals"], json!([1, 2, 3]));
    assert_eq!(summary["summarized"], 1);
    // Layer 1: the chunk now carries the model's summary and directive flag.
    let chunk = dir
        .store()
        .with_db(|db| memb_scroll::list_unembedded_chunks(db, 10))
        .unwrap();
    assert_eq!(
        chunk.len(),
        1,
        "summarized, and with no embedding backend configured it has no vector"
    );
    assert_eq!(
        chunk[0].summary.as_deref(),
        Some("- A synthetic summary bullet")
    );
    assert_eq!(chunk[0].explicit_signal, Some(false));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("giving agents 1 chunk(s)") && stderr.contains("claude"),
        "{stderr}"
    );
    assert_eq!(
        dir.store().load_all_nodes().unwrap().len(),
        2,
        "only the topic of the test and About Owner"
    );

    // The chunk was handled: another run has nothing to send.
    let again = json_line(&dir.run(&["curate"], "").stdout);
    assert_eq!(again["chunks_sent"], 0);

    let listed = text(&dir.run(&["proposals", "--status", "pending"], "").stdout);
    assert_eq!(listed.lines().count(), 3);
    let shown = json_line(&dir.run(&["proposals", "show", "1"], "").stdout);
    assert_eq!(shown["action"]["title"], "Release checklist");
    assert_eq!(shown["sources"][0]["chunk_id"], CHUNK);
    assert!(shown["action"].get("source_chunks").is_none());

    // A wrong confirmation changes nothing.
    let out = dir.run(&["proposals", "apply", "1"], "yes\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(dir.store().load_all_nodes().unwrap().len(), 2);
    assert_eq!(
        text(&dir.run(&["proposals", "--status", "pending"], "").stdout)
            .lines()
            .count(),
        3
    );

    // The typed confirmation creates the node with its sources, once.
    let out = dir.run(&["proposals", "apply", "1"], "APPLY 1\n");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let nodes = dir.store().load_all_nodes().unwrap();
    assert_eq!(nodes.len(), 3);
    let created = nodes
        .values()
        .find(|n| n.title == "Release checklist")
        .unwrap();
    assert_eq!(created.properties["source_chunks"][0]["chunk_id"], CHUNK);
    assert_eq!(
        created.properties["source_chunks"][0]["session_id"],
        "sess1"
    );
    let again = dir.run(&["proposals", "apply", "1"], "APPLY 1\n");
    assert_eq!(again.status.code(), Some(1));
    assert!(
        text(&again.stderr).contains("not pending"),
        "{}",
        text(&again.stderr)
    );
    assert_eq!(dir.store().load_all_nodes().unwrap().len(), 3);

    // An update is applied in place and stamped with the same provenance.
    assert!(dir
        .run(&["proposals", "apply", "2"], "APPLY 2\n")
        .status
        .success());
    let topic_node = dir.store().inspect(topic).unwrap().unwrap();
    assert_eq!(topic_node.desc, "How releases are cut and verified");
    assert_eq!(topic_node.properties["source_chunks"][0]["chunk_id"], CHUNK);

    // A rejected proposal can no longer be applied.
    assert!(dir.run(&["proposals", "reject", "3"], "").status.success());
    assert_eq!(
        dir.run(&["proposals", "apply", "3"], "APPLY 3\n")
            .status
            .code(),
        Some(1)
    );
    assert!(dir
        .store()
        .load_all_nodes()
        .unwrap()
        .values()
        .all(|n| n.title != "Unwanted"));
    let statuses: Vec<String> = text(&dir.run(&["proposals"], "").stdout)
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["status"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(statuses, ["rejected", "applied", "applied"]);
}

#[test]
fn a_failing_or_unusable_command_changes_nothing_and_keeps_the_evidence() {
    let dir = Dir::new("fail", "");
    dir.seed();
    // An agent that only talks: also a perfect answer in words is no work.
    dir.reply(&json!(
        "plain text {\"summary\": [\"a\"], \"explicit_signal\": false, \"proposals\": []}"
    ));
    let out = dir.run(&["curate"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("curate failed"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !text(&out.stderr).contains("plain text"),
        "model output is never echoed"
    );
    // Still staged: a later run with a good answer sees the same chunk.
    dir.reply(&json!([]));
    let second = dir.run(&["curate"], "");
    assert!(second.status.success(), "{}", text(&second.stderr));
    let summary = json_line(&second.stdout);
    assert_eq!(
        (summary["chunks_sent"].clone(), summary["proposals"].clone()),
        (json!(1), json!([]))
    );
    assert_eq!(
        json_line(&dir.run(&["curate"], "").stdout)["chunks_sent"],
        0
    );

    // A command that fails, and a program that does not exist.
    let dir = Dir::new("exit", "");
    dir.seed();
    dir.config(&format!("cli_command = '{}'\n", dir.agent("fail")));
    let out = dir.run(&["curate"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("exit 3"),
        "{}",
        text(&out.stderr)
    );
    // One that memb cannot give its tools to is not even started.
    dir.config("cli_command = \"memb-no-such-program-xyz -p\"\n");
    let out = dir.run(&["curate"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("can work as an agent"),
        "{}",
        text(&out.stderr)
    );
    dir.config("cli_command = \"/no/such/folder/claude -p\"\n");
    let out = dir.run(&["curate"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("could not start"),
        "{}",
        text(&out.stderr)
    );
    // The evidence is still there for the next attempt.
    dir.config(&format!("cli_command = '{}'\n", dir.agent("")));
    dir.reply(&json!([]));
    assert_eq!(
        json_line(&dir.run(&["curate"], "").stdout)["chunks_sent"],
        1
    );
}

#[test]
fn curation_refuses_to_run_inside_a_curation_session_and_rejects_bad_arguments() {
    let dir = Dir::new("guard", "");
    dir.seed();
    dir.reply(&json!([]));
    let mut child = dir
        .command(&["curate"])
        .env("MEMB_INTERNAL", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = {
        let _ = child.stdin.take();
        child.wait_with_output().unwrap()
    };
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("inside a curation session"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(
        json_line(&dir.run(&["curate", "--dry-run"], "").stdout)["chunks_sent"],
        1,
        "the guarded run staged nothing away"
    );
    for args in [
        &["curate", "--now"][..],
        &["proposals", "apply"],
        &["proposals", "apply", "0"],
        &["proposals", "--limit", "500"],
        &["proposals", "--status", "open"],
    ] {
        assert_eq!(dir.run(args, "").status.code(), Some(2), "{args:?}");
    }
    assert_eq!(
        dir.run(&["proposals", "show", "9"], "").status.code(),
        Some(1)
    );

    // The model command (MEMB_INTERNAL=1) cannot approve or reject proposals.
    let topic = dir
        .store()
        .remember(Draft {
            title: "T".into(),
            desc: "d".into(),
            form: Form::Topic,
            edges: vec![],
            properties: Default::default(),
        })
        .unwrap()
        .id;
    dir.reply(&json!([{"action":"KNOWLEDGE_UPSERT","title":"Guarded","desc":"Needs a human","parents":[topic],"source_chunks":[CHUNK]}]));
    assert_eq!(
        json_line(&dir.run(&["curate"], "").stdout)["proposals"],
        json!([1])
    );
    for verb in ["apply", "reject"] {
        let mut child = dir
            .command(&["proposals", verb, "1"])
            .env("MEMB_INTERNAL", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(b"APPLY 1\n");
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{verb}");
        assert!(
            text(&out.stderr).contains("inside a curation session"),
            "{}",
            text(&out.stderr)
        );
    }
    assert_eq!(
        json_line(
            text(&dir.run(&["proposals"], "").stdout)
                .lines()
                .next()
                .unwrap()
                .as_bytes()
        )["status"],
        "pending"
    );
    assert!(dir
        .store()
        .load_all_nodes()
        .unwrap()
        .values()
        .all(|n| n.title != "Guarded"));

    // A full pending list stops a run before anything is sent, and the chunk stays staged.
    let store = dir.store();
    let limits = ScrollLimits {
        max_messages: 10,
        retain_tail: 2,
        ..ScrollLimits::default()
    };
    for i in 0..10 {
        store
            .with_db(|db| {
                memb_scroll::append_message_with(
                    db,
                    "sess2",
                    "cc",
                    Role::User,
                    if i == 0 {
                        "Remember that the gate must pass".to_string()
                    } else {
                        format!("another synthetic message {i}")
                    },
                    true,
                    &limits,
                )
            })
            .unwrap();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    for _ in 0..memb_curator::ledger::MAX_PENDING - 1 {
        store
            .with_db(|db| memb_curator::ledger::add(db, now, json!({"action":"DEFER"}), vec![]))
            .unwrap();
    }
    drop(store);
    let out = dir.run(&["curate"], "");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{} / {}",
        text(&out.stdout),
        text(&out.stderr)
    );
    assert!(
        text(&out.stderr).contains("too many pending proposals"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !text(&out.stderr).contains("giving agents"),
        "nothing may be sent"
    );
    assert_eq!(
        json_line(&dir.run(&["curate", "--dry-run"], "").stdout)["chunks_sent"],
        1,
        "a dry run still reports, it sends nothing"
    );
}

/// With an embedding backend configured, each summary also gets a vector tagged with the
/// model identity (Layer 1); the chunk text itself is never sent to the embedding service,
/// only the model-written summary.
#[test]
fn summaries_get_an_embedding_tagged_with_the_model_identity() {
    use std::io::{Read, Write as _};
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::{Arc, Mutex};

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = bodies.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // The client writes the request in several pieces: read the whole of it.
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some(split) = text.find("\r\n\r\n") {
                    let length = text[..split]
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= split + 4 + length {
                        break;
                    }
                }
            }
            seen.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&request).into_owned());
            let body = r#"{"embedding":[0.5,-0.25,0.125,1.0]}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let dir = Dir::new(
        "embed",
        &format!("\n[embeddings]\nport = {port}\nmodel_id = \"synthetic-v1\"\n"),
    );
    dir.seed();
    dir.reply(&json!([]));
    let out = dir.run(&["curate"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(
        (summary["summarized"].clone(), summary["embedded"].clone()),
        (json!(1), json!(1))
    );
    let chunk = dir
        .store()
        .with_db(|db| memb_scroll::read_chunk(db, CHUNK, 0, 1))
        .unwrap()
        .unwrap();
    assert_eq!(chunk["session_id"], "sess1");
    let stored = dir
        .store()
        .with_db(|db| {
            let r = db.begin_read().map_err(|e| e.to_string())?;
            let t = r
                .open_table(memb_scroll::CHUNKS_TABLE)
                .map_err(|e| e.to_string())?;
            let raw = t
                .get(CHUNK)
                .map_err(|e| e.to_string())?
                .ok_or("missing")?
                .value()
                .to_vec();
            serde_json::from_slice::<memb_scroll::ScrollChunk>(&raw).map_err(|e| e.to_string())
        })
        .unwrap();
    let vector = stored.summary_vec.expect("the summary has a vector");
    assert_eq!(
        (vector.model.as_str(), vector.data.len()),
        ("synthetic-v1|prompt:gemma-v1", 4)
    );
    // Only the summary was sent for embedding, not the conversation text.
    let sent = bodies.lock().unwrap().join("\n");
    assert!(sent.contains("A synthetic summary bullet"), "{sent}");
    assert!(
        !sent.contains("synthetic message"),
        "chunk text must not reach the embedding service: {sent}"
    );
    // Nothing is left to embed: a second run asks the service only for the tiny probe that
    // names the model identity, never for the summary or the conversation again.
    let before = bodies.lock().unwrap().len();
    dir.run(&["curate"], "");
    let later = bodies.lock().unwrap()[before..].join("\n");
    assert!(
        !later.contains("A synthetic summary bullet") && !later.contains("synthetic message"),
        "{later}"
    );
}

/// Layer 2 end to end with no model for the linking: two sessions' chunks get the same
/// vector, so they link to each other and to an existing knowledge node, one packet with
/// two sessions is built and sent once, and an unchanged packet is never sent again.
#[test]
fn linked_chunks_form_one_packet_that_is_judged_only_once() {
    use std::io::{Read, Write as _};
    use std::net::{Ipv4Addr, TcpListener};

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some(split) = text.find("\r\n\r\n") {
                    let length = text[..split]
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= split + 4 + length {
                        break;
                    }
                }
            }
            // Every text gets the same direction, so everything is close to everything.
            let body = r#"{"embedding":[0.5,-0.25,0.125,1.0]}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let dir = Dir::new(
        "link",
        &format!("\n[embeddings]\nport = {port}\nmodel_id = \"synthetic-v1\"\n"),
    );
    let topic = dir.seed();
    // An existing knowledge node, and a second session's chunk (no directive in it).
    let store = dir.store();
    store
        .remember(Draft {
            title: "Release gate".into(),
            desc: "The gate runs before tagging".into(),
            form: Form::Fact,
            edges: memb_core::edges_to(&[topic]),
            properties: Default::default(),
        })
        .unwrap();
    let limits = ScrollLimits {
        max_messages: 10,
        retain_tail: 2,
        ..ScrollLimits::default()
    };
    for i in 0..10 {
        store
            .with_db(|db| {
                memb_scroll::append_message_with(
                    db,
                    "sess2",
                    "cc",
                    Role::User,
                    format!("plain chatter {i}"),
                    true,
                    &limits,
                )
            })
            .unwrap();
    }
    drop(store);
    // The model defers: no proposals (the reply also answers the summary requests).
    dir.reply(&json!([]));

    let first = dir.run(&["curate"], "");
    assert!(first.status.success(), "{}", text(&first.stderr));
    let summary = json_line(&first.stdout);
    assert_eq!(
        (summary["summarized"].clone(), summary["embedded"].clone()),
        (json!(2), json!(2))
    );
    assert_eq!(
        (
            summary["chunk_links"].clone(),
            summary["node_links"].clone()
        ),
        (json!(1), json!(2)),
        "one chunk-chunk link, each chunk linked to the knowledge node"
    );
    assert_eq!(
        (summary["packets"].clone(), summary["chunks_sent"].clone()),
        (json!(1), json!(2)),
        "both sessions in one packet"
    );
    assert!(
        text(&first.stderr).contains("giving agents 1 evidence packet(s) with 2 chunk(s)"),
        "{}",
        text(&first.stderr)
    );
    assert_eq!(summary["proposals"], json!([]));
    // Deferred, not curated: both chunks stay staged until the staging limit.
    let staged = || {
        dir.store()
            .with_db(|db| memb_scroll::list_staged_chunks(db, 10))
            .unwrap()
            .len()
    };
    assert_eq!(staged(), 2);

    // The same packet is not sent again: no model call, nothing new.
    let second = dir.run(&["curate"], "");
    assert!(second.status.success(), "{}", text(&second.stderr));
    let again = json_line(&second.stdout);
    assert_eq!(
        (
            again["packets"].clone(),
            again["packets_already_judged"].clone(),
            again["chunks_sent"].clone()
        ),
        (json!(0), json!(1), json!(0))
    );
    assert!(
        !text(&second.stderr).contains("giving agents"),
        "{}",
        text(&second.stderr)
    );
    assert_eq!(staged(), 2, "deferred chunks stay staged");
}

#[test]
fn a_lesson_is_applied_like_a_fact_unless_the_owner_wants_to_see_it_first() {
    for (name, config, applied) in [
        ("lesson_default", "auto_apply = true\n", true),
        (
            "lesson_held",
            "auto_apply = true\nauto_apply_lessons = false\n",
            false,
        ),
        ("lesson_manual", "", false),
    ] {
        let dir = Dir::new(name, config);
        let topic = dir.seed();
        dir.reply(&json!([
            {"action":"LESSON_ADD","title":"Test before saying it works","desc":"Run it once for real and show the output","parents":[topic],
             "properties":{"when":"About to say that something works","aim":"Nothing broken is called done"},"source_chunks":[CHUNK]}
        ]));
        let out = dir.run(&["curate"], "");
        assert!(out.status.success(), "{}", text(&out.stderr));
        let summary = json_line(&out.stdout);
        assert_eq!(summary["proposals"], json!([1]));
        let lessons = |dir: &Dir| {
            let nodes = dir.store().load_all_nodes().unwrap();
            nodes.values().filter(|n| n.form.name() == "lesson").count()
        };
        assert_eq!(lessons(&dir) == 1, applied);
        if !applied {
            let held = u64::from(!config.is_empty());
            assert_eq!(summary["held_for_review"], held, "{summary}");
            let out = dir.run(&["proposals", "apply", "1"], "APPLY 1\n");
            assert!(out.status.success(), "{}", text(&out.stderr));
            assert_eq!(lessons(&dir), 1, "{}", text(&out.stdout));
        }
    }
}

#[test]
fn auto_apply_applies_within_limits_and_every_edit_can_be_rolled_back_by_proposal() {
    let dir = Dir::new("auto", "auto_apply = true\nmax_auto_edits = 2\n");
    let topic = dir.seed();
    dir.reply(&json!([
        {"action":"KNOWLEDGE_UPSERT","title":"Release checklist","desc":"Run the gate before tagging","parents":[topic],"source_chunks":[CHUNK]},
        {"action":"UPDATE","id":topic,"patch":{"desc":"How releases are cut and verified"},"source_chunks":[CHUNK]},
        {"action":"KNOWLEDGE_UPSERT","title":"Third edit","desc":"Over the per-run limit","parents":[topic],"source_chunks":[CHUNK]}
    ]));
    let out = dir.run(&["curate"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(summary["proposals"], json!([1, 2, 3]));
    assert_eq!(summary["auto_applied"], json!([1, 2]));
    assert_eq!(
        summary["held_for_review"], 1,
        "the third edit is over curator.max_auto_edits"
    );
    assert!(
        text(&out.stderr).contains("auto-applied 2"),
        "{}",
        text(&out.stderr)
    );
    let nodes = dir.store().load_all_nodes().unwrap();
    assert_eq!(nodes.len(), 3, "with About Owner");
    let created = nodes
        .values()
        .find(|n| n.title == "Release checklist")
        .unwrap();
    assert_eq!(
        created.properties["source_chunks"][0]["chunk_id"], CHUNK,
        "provenance is stamped on automatic edits too"
    );
    assert_eq!(nodes[&topic].desc, "How releases are cut and verified");
    let statuses: Vec<String> = text(&dir.run(&["proposals"], "").stdout)
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["status"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(statuses, ["pending", "applied", "applied"]);

    // The audit list shows what memb did by itself, with the revisions written.
    let audit: Vec<Value> = text(&dir.run(&["proposals", "audit"], "").stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        audit
            .iter()
            .map(|r| r["id"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [2, 1]
    );
    assert!(audit
        .iter()
        .all(|r| !r["revisions"].as_array().unwrap().is_empty()));

    // Rollback needs the typed confirmation, then reverses the edit.
    let out = dir.run(&["proposals", "rollback", "1"], "yes\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(dir.store().load_all_nodes().unwrap().len(), 3);
    let out = dir.run(&["proposals", "rollback", "1"], "ROLLBACK 1\n");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let after = dir.store().load_all_nodes().unwrap();
    assert_eq!(
        after
            .values()
            .find(|n| n.title == "Release checklist")
            .unwrap()
            .status,
        memb_core::NodeStatus::Retracted
    );
    assert!(
        dir.run(&["proposals", "rollback", "1"], "ROLLBACK 1\n")
            .status
            .code()
            == Some(1),
        "only once"
    );
    // Undoing the update restores the earlier text.
    assert!(dir
        .run(&["proposals", "rollback", "2"], "ROLLBACK 2\n")
        .status
        .success());
    assert_eq!(
        dir.store().inspect(topic).unwrap().unwrap().desc,
        "How releases are cut"
    );
    let statuses: Vec<String> = text(&dir.run(&["proposals", "--status", "rolledback"], "").stdout)
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["id"].to_string())
        .collect();
    assert_eq!(statuses, ["2", "1"]);
    // The held proposal still follows the manual path.
    assert!(dir
        .run(&["proposals", "apply", "3"], "APPLY 3\n")
        .status
        .success());
}

/// A proposal saved while auto-apply was off waited for `proposals apply` forever; a later run
/// with auto-apply on now decides it too (found with the real store, 0.38.0).
#[test]
fn a_run_with_auto_apply_on_also_decides_proposals_saved_while_it_was_off() {
    let dir = Dir::new("sweep", "");
    let topic = dir.seed();
    dir.reply(&json!([
        {"action":"KNOWLEDGE_UPSERT","title":"Saved while off","desc":"Waits for a person","parents":[topic],"source_chunks":[CHUNK]}
    ]));
    let out = dir.run(&["curate"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(json_line(&out.stdout)["proposals"], json!([1]));
    let status = |dir: &Dir| -> Vec<String> {
        text(&dir.run(&["proposals"], "").stdout)
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["status"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    assert_eq!(status(&dir), ["pending"], "auto-apply is off by default");

    // The owner turns auto-apply on; the next run brings new evidence and one new proposal.
    let config = dir.0.join("config.toml");
    let mut text_now = std::fs::read_to_string(&config).unwrap();
    text_now.push_str("auto_apply = true\n");
    std::fs::write(&config, text_now).unwrap();
    let store = dir.store();
    let limits = ScrollLimits {
        max_messages: 10,
        retain_tail: 2,
        ..ScrollLimits::default()
    };
    for i in 0..10 {
        let first = if i == 0 {
            "Remember that releases need a second reviewer".to_string()
        } else {
            format!("another message {i}")
        };
        store
            .with_db(|db| {
                memb_scroll::append_message_with(
                    db,
                    "sess2",
                    "cc",
                    Role::User,
                    first,
                    true,
                    &limits,
                )
            })
            .unwrap();
    }
    drop(store);
    dir.reply(&json!([
        {"action":"KNOWLEDGE_UPSERT","title":"Second reviewer","desc":"Releases need one","parents":[topic],"source_chunks":["chk_sess2_0000"]}
    ]));
    let summary = json_line(&dir.run(&["curate"], "").stdout);
    assert_eq!(summary["proposals"], json!([2]));
    assert_eq!(
        summary["auto_applied"],
        json!([1, 2]),
        "the old pending proposal is decided with the new one: {summary}"
    );
    assert_eq!(status(&dir), ["applied", "applied"]);
}

#[test]
fn the_kill_switch_and_cascade_rule_hold_back_automatic_edits() {
    let dir = Dir::new("rails", "auto_apply = true\n");
    let topic = dir.seed();
    let store = dir.store();
    let know = store
        .remember(Draft {
            title: "Gate".into(),
            desc: "The gate".into(),
            form: Form::Fact,
            edges: memb_core::edges_to(&[topic]),
            properties: Default::default(),
        })
        .unwrap();
    let claim = store
        .remember(Draft {
            title: "Gate is strict".into(),
            desc: "It fails on warnings".into(),
            form: Form::Claim,
            edges: memb_core::edges_to(&[know.id]),
            properties: Default::default(),
        })
        .unwrap();
    drop(store);
    dir.reply(&json!([
        {"action":"RETRACT","id":know.id,"source_chunks":[CHUNK]},
        {"action":"RETRACT","id":claim.id,"source_chunks":[CHUNK]}
    ]));
    // Paused: nothing is applied, both stay pending.
    assert!(dir.run(&["proposals", "pause"], "").status.success());
    let summary = json_line(&dir.run(&["curate"], "").stdout);
    assert_eq!(
        (
            summary["auto_applied"].clone(),
            summary["held_for_review"].clone()
        ),
        (json!([]), json!(2))
    );
    assert_eq!(
        dir.store()
            .load_all_nodes()
            .unwrap()
            .values()
            .filter(|n| n.status == memb_core::NodeStatus::Active)
            .count(),
        4
    );
    assert!(dir.run(&["proposals", "resume"], "").status.success());
    // The model cannot flip the switch from inside a curation session.
    let inside = dir
        .command(&["proposals", "pause"])
        .env("MEMB_INTERNAL", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(inside.status.code(), Some(1));
    // Resumed, a second run (new evidence) applies the claim retraction but holds the cascade.
    let store = dir.store();
    let limits = ScrollLimits {
        max_messages: 10,
        retain_tail: 2,
        ..ScrollLimits::default()
    };
    for i in 0..10 {
        let first = if i == 0 {
            "Remember that the gate must stay strict".to_string()
        } else {
            format!("another message {i}")
        };
        store
            .with_db(|db| {
                memb_scroll::append_message_with(
                    db,
                    "sess2",
                    "cc",
                    Role::User,
                    first,
                    true,
                    &limits,
                )
            })
            .unwrap();
    }
    drop(store);
    dir.reply(&json!([
        {"action":"RETRACT","id":know.id,"source_chunks":["chk_sess2_0000"]},
        {"action":"RETRACT","id":claim.id,"source_chunks":["chk_sess2_0000"]}
    ]));
    let summary = json_line(&dir.run(&["curate"], "").stdout);
    // The run also decides the four proposals left pending: in id order the first run's claim
    // retraction (2) applies, which makes the second run's retraction of the fact (3) a plain
    // one; the first run's retraction of the fact (1), still a cascade when it was looked at,
    // stays held, and the second claim retraction (4) finds the claim already retracted.
    assert_eq!(
        summary["held_for_review"], 1,
        "retracting a node that has active claims is a cascade: {summary}"
    );
    assert_eq!(summary["auto_applied"], json!([2, 3]), "{summary}");
    let nodes = dir.store().load_all_nodes().unwrap();
    assert_eq!(nodes[&claim.id].status, memb_core::NodeStatus::Retracted);
    assert_eq!(nodes[&know.id].status, memb_core::NodeStatus::Retracted);
}

/// Real `codex exec` on synthetic chunks (no project data). Opt-in: it uses the logged-in
/// Codex and costs tokens. Run with:
/// `cargo test -p memb --test curate real_codex -- --ignored --nocapture`
#[test]
#[ignore]
fn real_codex_summarizes_and_proposes_through_memb_curate() {
    let dir = Dir::new("realcodex", "");
    let topic = dir.seed();
    // The shipped Codex command (the default fallback), used alone.
    dir.config("cli_command = \"codex exec -m gpt-6-luna -c model_reasoning_effort=high -s read-only --skip-git-repo-check --ephemeral --ignore-user-config --ignore-rules\"\nfallback_command = \"\"\n");
    let started = std::time::Instant::now();
    let out = dir.run(&["curate"], "");
    println!(
        "elapsed: {:?}\nstderr: {}\nstdout: {}",
        started.elapsed(),
        text(&out.stderr),
        text(&out.stdout)
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(summary["summarized"], 1, "{summary}");
    assert_eq!(summary["packets"], 1);
    let chunk = dir
        .store()
        .with_db(|db| memb_scroll::list_unembedded_chunks(db, 10))
        .unwrap();
    println!(
        "summary: {:?} explicit_signal: {:?}",
        chunk[0].summary, chunk[0].explicit_signal
    );
    assert_eq!(
        chunk[0].explicit_signal,
        Some(true),
        "the chunk starts with 'From now on, always ...'"
    );
    for row in text(&dir.run(&["proposals"], "").stdout).lines() {
        println!("proposal: {row}");
    }
    assert_eq!(
        dir.store().load_all_nodes().unwrap().len(),
        2,
        "only the topic of the test and About Owner"
    );
    let _ = topic;
}

#[test]
fn a_new_model_does_not_inherit_the_wait_of_the_one_before() {
    let dir = Dir::new("newmodel", "");
    let waits = |set: Option<u64>| {
        let store = dir.store();
        if let Some(until) = set {
            store
                .with_db(|db| memb_curator::links::set_quota_backoff(db, 0, until, 3))
                .unwrap();
        }
        store
            .with_db(|db| memb_curator::links::quota_backoff(db, 0))
            .unwrap()
    };
    assert_eq!(waits(Some(u64::MAX)).1, 3);
    let out = dir.run(&["config", "set", "scroll.capture", "true"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(waits(None).1, 3, "another setting leaves it");
    let out = dir.run(
        &[
            "config",
            "set",
            "curator.cli_command",
            "claude -p --model claude-haiku-5-5",
        ],
        "",
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(waits(None), (0, 0));
}

/// Real `opencode run` (sterilized by memb) on synthetic chunks. Opt-in: it uses the signed-in
/// opencode and costs tokens.
/// `cargo test -p memb --test curate real_opencode -- --ignored --nocapture --test-threads=1`
fn real_opencode(tag: &str, model: &str, variant: &str) {
    let dir = Dir::new(tag, "");
    let _ = dir.seed();
    std::fs::write(
        dir.0.join("config.toml"),
        format!(
            "[scroll]\nmax_messages = 10\nretain_tail = 2\n[curator]\ncli_command = \"opencode run --standalone --print-logs --format json -m {model}{variant}\"\nfallback_command = \"\"\n"
        ),
    )
    .unwrap();
    let started = std::time::Instant::now();
    let out = dir.run(&["curate"], "");
    println!(
        "elapsed: {:?}\nstderr: {}\nstdout: {}",
        started.elapsed(),
        text(&out.stderr),
        text(&out.stdout)
    );
    let err = text(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(
        err.contains("agent call [summary]") && err.contains("opencode"),
        "{err}"
    );
    assert!(
        err.contains(model) && err.contains(&format!("effort {variant}")) && err.contains("ses_"),
        "{err}"
    );
    let summary = json_line(&out.stdout);
    assert_eq!(summary["summarized"], 1, "{summary}");
    assert_eq!(
        dir.store().load_all_nodes().unwrap().len(),
        2,
        "only the topic of the test and About Owner"
    );
}

#[test]
#[ignore]
fn real_opencode_azure_gpt_6_luna_summarizes_through_memb_curate() {
    real_opencode("realocluna", "azure/gpt-6-luna", "#high");
}

#[test]
#[ignore]
fn real_opencode_curates_with_a_free_model() {
    real_opencode("realocds", "opencode/deepseek-v4.1-flash-free", "");
}

/// The durability gate on a real model: two sessions that both open with a standing-sounding
/// directive, one about a durable release policy and one about a throwaway scratch value.
/// The durable one must produce a proposal that cites its chunk; the throwaway one must not.
/// `cargo test -p memb --test curate real_agy_defers -- --ignored --nocapture`
#[test]
#[ignore]
fn real_agy_defers_a_throwaway_fact_and_proposes_a_durable_one() {
    let dir = Dir::new("realdefer", "");
    let store = dir.store();
    store
        .remember(Draft {
            title: "Release process".into(),
            desc: "How releases are cut".into(),
            form: Form::Topic,
            edges: vec![],
            properties: Default::default(),
        })
        .unwrap();
    dir.config("cli_command = \"agy --model gemini-4-hydrogen-medium\"\nfallback_command = \"\"\n");
    let limits = ScrollLimits {
        max_messages: 10,
        retain_tail: 2,
        ..ScrollLimits::default()
    };
    let fill = |session: &str, first: &str, rest: &[&str]| {
        for i in 0..10 {
            let role = if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            let content = if i == 0 {
                first.to_string()
            } else {
                rest[(i - 1) % rest.len()].to_string()
            };
            store
                .with_db(|db| {
                    memb_scroll::append_message_with(
                        db, session, "cc", role, content, true, &limits,
                    )
                })
                .unwrap();
        }
    };
    fill(
        "durable",
        "From now on, always run the release gate before tagging any release; this is our standing release policy.",
        &[
            "Understood: the gate runs the unit tests, the package build and the changelog check before every tag.",
            "Good. A release that skipped the gate must be treated as not released, and this applies to every future release.",
            "Noted: I will document the gate in the release process and refuse to tag without it.",
        ],
    );
    fill(
        "scratch",
        "From now on until I say stop, use 7 as the thread count for this throwaway experiment; it is only a test value.",
        &[
            "Set the scratch thread count to 7 in the temp file C:\\tmp\\scratch.txt for this one experiment.",
            "Run it once and print the number. I will delete the scratch file after lunch.",
            "Done, the experiment finished and there is nothing to keep from it.",
        ],
    );
    let started = std::time::Instant::now();
    let out = dir.run(&["curate"], "");
    println!(
        "elapsed: {:?}\nstderr: {}\nstdout: {}",
        started.elapsed(),
        text(&out.stderr),
        text(&out.stdout)
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(
        summary["packets"], 2,
        "both chunks must reach the model, or the gate is not exercised: {summary}"
    );
    let pending = dir
        .store()
        .with_db(|db| {
            memb_curator::ledger::list(db, Some(&memb_curator::ledger::Status::Pending), 50)
        })
        .unwrap();
    let cites = |session: &str| {
        pending
            .iter()
            .filter(|p| p.sources.iter().any(|(s, _)| s == session))
            .count()
    };
    println!(
        "proposals citing the durable chunk: {}, the scratch chunk: {}",
        cites("durable"),
        cites("scratch")
    );
    assert!(
        cites("durable") >= 1,
        "a durable release policy should be proposed: {pending:?}"
    );
    assert_eq!(
        cites("scratch"),
        0,
        "a throwaway test value must be deferred: {pending:?}"
    );
}

/// The same with agy (gemini-4-hydrogen-medium). `cargo test -p memb --test curate real_agy -- --ignored --nocapture`
#[test]
#[ignore]
fn real_agy_summarizes_and_proposes_through_memb_curate() {
    let dir = Dir::new("realagy", "");
    let topic = dir.seed();
    dir.config("cli_command = \"agy --model gemini-4-hydrogen-medium\"\nfallback_command = \"\"\n");
    let started = std::time::Instant::now();
    let out = dir.run(&["curate"], "");
    println!(
        "elapsed: {:?}\nstderr: {}\nstdout: {}",
        started.elapsed(),
        text(&out.stderr),
        text(&out.stdout)
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(summary["summarized"], 1, "{summary}");
    assert_eq!(summary["packets"], 1);
    let chunk = dir
        .store()
        .with_db(|db| memb_scroll::list_unembedded_chunks(db, 10))
        .unwrap();
    println!(
        "summary: {:?} explicit_signal: {:?}",
        chunk[0].summary, chunk[0].explicit_signal
    );
    assert_eq!(chunk[0].explicit_signal, Some(true));
    assert_eq!(
        dir.store().load_all_nodes().unwrap().len(),
        2,
        "only the topic of the test and About Owner"
    );
    let _ = topic;
}

/// An embedding service for which every text means the same.
fn same_meaning_service() -> u16 {
    use std::io::{Read, Write as _};
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some(split) = text.find("\r\n\r\n") {
                    let length = text[..split]
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= split + 4 + length {
                        break;
                    }
                }
            }
            let body = r#"{"embedding":[0.5,-0.25,0.125,1.0]}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    port
}

/// The agent is asked about what may repeat a memory. What an older memb saved without asking waits
/// for the person, also with auto-apply on.
#[test]
fn a_possible_repeat_is_questioned_and_never_applied_by_itself() {
    let port = same_meaning_service();
    let dir = Dir::new(
        "repeat",
        &format!("auto_apply = true\n\n[embeddings]\nport = {port}\nmodel_id = \"synthetic-v1\"\n"),
    );
    let topic = dir.seed();
    let known = dir
        .store()
        .remember(Draft {
            title: "Release gate".into(),
            desc: "The gate runs before tagging".into(),
            form: Form::Fact,
            edges: memb_core::edges_to(&[topic]),
            properties: Default::default(),
        })
        .unwrap()
        .id;
    dir.reply(&json!([
        {"action":"KNOWLEDGE_UPSERT","title":"Nothing ships unchecked","desc":"Every version passes the checks","parents":[topic],"source_chunks":[CHUNK]},
        {"action":"UPDATE","id":known,"patch":{"desc":"The gate runs before every tag"},"source_chunks":[CHUNK]}
    ]));
    let out = dir.run(&["curate"], "");
    let err = text(&out.stderr);
    assert!(out.status.success(), "{err}");
    let summary = json_line(&out.stdout);
    assert!(err.contains("1 refused, 1 proposal(s) queued"), "{err}");
    assert_eq!(summary["auto_applied"], json!([1]), "{err}");
    let older = json!({"action":"KNOWLEDGE_UPSERT","title":"Nothing ships unchecked","desc":"Every version passes the checks","parents":[topic]});
    let sources = vec![("sess1".to_string(), CHUNK.to_string())];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    dir.store()
        .with_db(|db| {
            let run = Some("t1".to_string());
            memb_curator::ledger::add_run(db, now, older, sources, Vec::new(), run)
        })
        .unwrap();
    second_chat(&dir);
    let out = dir.run(&["curate"], "");
    let err = text(&out.stderr);
    let summary = json_line(&out.stdout);
    assert_eq!(summary["held_for_review"], 1, "{err}");
    assert!(err.contains("may repeat a memory"), "{err}");
}

fn curate_calls(dir: &Dir) -> Vec<u64> {
    std::fs::read_to_string(dir.0.join("logs").join("agent-calls.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["purpose"] == "curate")
        .map(|v| v["slot"].as_u64().unwrap())
        .collect()
}

/// Another finished conversation, about something else.
fn second_chat(dir: &Dir) -> &'static str {
    let limits = ScrollLimits {
        max_messages: 10,
        retain_tail: 2,
        ..ScrollLimits::default()
    };
    for i in 0..10 {
        dir.store()
            .with_db(|db| {
                memb_scroll::append_message_with(
                    db,
                    "sess2",
                    "cc",
                    Role::User,
                    format!("The bakery opens at seven, part {i}"),
                    true,
                    &limits,
                )
            })
            .unwrap();
    }
    "chk_sess2_0000"
}

/// The models take their turns in the configured order, and what one has judged does not go to the
/// next. One that memb cannot give its tools to is passed over.
#[test]
fn a_chain_is_tried_in_order_and_a_packet_is_judged_once() {
    let dir = Dir::new("mixed", "");
    let topic = dir.seed();
    let other = second_chat(&dir);
    dir.config(&format!(
        "cli_command = '{}'\nfallback_command = 'ask-my-model'\nfallback_command_2 = '{}'\nfallback_command_3 = '{}'\nsecond_look = false\n",
        dir.agent("fail"),
        dir.agent("second"),
        dir.agent("third")
    ));
    dir.reply_of(
        "second",
        &json!({"summary": ["The bakery opens at seven"], "explicit_signal": false, "finish": false,
                "proposals": [{"action": "DEFER", "source_chunks": [CHUNK]}]}),
    );
    // The last model speaks about both conversations, but it was given only the open one.
    let said = |chunk: &str, title: &str| json!({"action":"KNOWLEDGE_UPSERT","title":title,"desc":title,"parents":[topic],"source_chunks":[chunk]});
    dir.reply_of(
        "third",
        &json!([
            said(CHUNK, "Judged by the agent"),
            said(other, "Left open by the agent")
        ]),
    );
    let out = dir.run(&["curate"], "");
    let err = text(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert_eq!(json_line(&out.stdout)["proposals"], json!([1]), "{err}");
    let p = dir
        .store()
        .with_db(|db| memb_curator::ledger::get(db, 1))
        .unwrap()
        .unwrap();
    assert_eq!(p.sources[0].1, other);
    assert_eq!(curate_calls(&dir), [0, 2, 3], "{err}");
    let again = dir.run(&["curate"], "");
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert_eq!(
        curate_calls(&dir),
        [0, 2, 3],
        "a judged packet is not sent again"
    );
}

/// A repeat names places in chats of other days. Of those the agent saw one answer, not the chat, so
/// they are still to be read.
#[test]
fn a_chat_named_only_as_the_place_of_a_repeat_is_still_to_be_read() {
    let dir = Dir::new("places", "second_look = false\n");
    let topic = dir.seed();
    let day = 86_400_000;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let chat = |name: &str, days_ago: u64| {
        let limits = ScrollLimits {
            max_messages: 10,
            retain_tail: 2,
            ..ScrollLimits::default()
        };
        for i in 0..10 {
            let (role, said) = match i {
                4 => (Role::Assistant, "Shall I paint the hull?".to_string()),
                5 => (Role::User, "Yes, paint the hull".to_string()),
                _ => (Role::Assistant, format!("The tide of {name}, part {i}")),
            };
            let at = now - days_ago * day + i;
            dir.store()
                .with_db(|db| {
                    memb_scroll::append_message_at(db, name, "cc", role, said, true, &limits, at)
                })
                .unwrap();
        }
        format!("chk_{name}_0000")
    };
    let old = [chat("monday", 2), chat("tuesday", 1)];
    dir.reply(&json!([
        {"action": "DEFER", "source_chunks": [CHUNK]},
        {"action": "DEFER", "source_chunks": [old[0]]},
        {"action": "DEFER", "source_chunks": [old[1]]}
    ]));
    let out = dir.run(&["curate"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let new = chat("today", 0);
    dir.reply(
        &json!([{"action": "KNOWLEDGE_UPSERT", "title": "The hull was painted on each day so far",
        "desc": "Has said yes to painting the hull each time.", "parents": [topic],
        "source_chunks": [new, old[0], old[1]]}]),
    );
    let out = dir.run(&["curate"], "");
    let err = text(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert_eq!(json_line(&out.stdout)["proposals"], json!([1]), "{err}");
    let ids = [new, old[0].clone(), old[1].clone()];
    let curated: Vec<bool> = ids
        .iter()
        .map(|id| {
            let of = |db: &_| memb_scroll::chunks_by_id(db, std::slice::from_ref(id));
            dir.store().with_db(of).unwrap()[0].curated
        })
        .collect();
    assert_eq!(curated, [true, false, false], "{err}");
}

/// A summary is saved by a call of memb's tool, from a chunk that was read to its end. What an
/// agent leaves goes to the next one.
#[test]
fn summaries_come_in_through_the_tool_and_a_model_that_only_talks_is_followed_by_the_next() {
    let dir = Dir::new("summaries", "");
    dir.seed();
    let other = second_chat(&dir);
    dir.config(&format!(
        "cli_command = '{}'\nfallback_command = '{}'\nsecond_look = false\n",
        dir.agent("talks"),
        dir.agent("works")
    ));
    dir.reply_of(
        "talks",
        &json!("{\"summary\": [\"Said, not saved\"], \"explicit_signal\": true}"),
    );
    dir.reply_of("works", &json!([]));
    let out = dir.run(&["curate"], "");
    let err = text(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert_eq!(json_line(&out.stdout)["summarized"], 2, "{err}");
    assert!(err.contains("2 of 2 summaries saved"), "{err}");
    for chunk in [CHUNK, other] {
        let read = dir
            .store()
            .with_db(|db| memb_scroll::read_chunk(db, chunk, 0, 1))
            .unwrap()
            .unwrap();
        assert_eq!(read["summary"], "- A synthetic summary bullet");
    }
}

/// A chunk that no model manages to summarize does not hold up the others.
#[test]
fn a_chunk_without_a_summary_does_not_stop_the_curation_of_the_rest() {
    let dir = Dir::new("stuck", "");
    let topic = dir.seed();
    dir.reply(&json!({"summary": ["The gate runs before a tag"], "explicit_signal": true, "proposals": [], "finish": false}));
    let first = dir.run(&["curate"], "");
    assert!(
        !first.status.success(),
        "summarized, but the packet is left open"
    );
    second_chat(&dir);
    // Refused as a summary (no bullets), but good at proposing.
    dir.reply(&json!({"summary": [], "explicit_signal": false, "proposals": [
        {"action":"KNOWLEDGE_UPSERT","title":"Release checklist","desc":"Run the gate before tagging","parents":[topic],"source_chunks":[CHUNK]}
    ]}));
    let out = dir.run(&["curate"], "");
    let err = text(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("have no summary yet"), "{err}");
    assert_eq!(json_line(&out.stdout)["proposals"], json!([1]), "{err}");
}

/// Two memories that look alike and no new conversation: when no model could judge them, that is a
/// failure and no finished run, so it is tried again soon.
#[test]
fn a_pair_that_nobody_could_judge_is_a_failed_run() {
    let port = same_meaning_service();
    let dir = Dir::new(
        "pairfail",
        &format!("\n[embeddings]\nport = {port}\nmodel_id = \"synthetic-v1\"\n"),
    );
    let topic = dir.seed();
    let store = dir.store();
    for title in ["The gate runs before a tag", "No tag without the gate"] {
        let cited = json!([{"session_id": "sess1", "chunk_id": CHUNK}]);
        store
            .remember(Draft {
                title: title.into(),
                desc: "The gate comes first".into(),
                form: Form::Fact,
                edges: memb_core::edges_to(&[topic]),
                properties: [("source_chunks".to_string(), cited)].into(),
            })
            .unwrap();
    }
    store
        .with_db(|db| memb_scroll::mark_chunks_curated(db, &[CHUNK.to_string()]))
        .unwrap();
    drop(store);
    dir.reply(&json!("only words"));
    let out = dir.run(&["curate"], "");
    let err = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("without settling 1 packet(s)"), "{err}");
    // It comes again, and a model that answers settles it for good.
    dir.reply(&json!([{"action": "DEFER", "source_chunks": [CHUNK]}]));
    let out = dir.run(&["curate"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = json_line(&out.stdout);
    assert_eq!(summary["packets"], 1, "{summary}");
    let last = dir.given().pop().unwrap();
    assert_eq!(last["packets"][0]["view"]["reason"], "memories_look_alike");
    let again = json_line(&dir.run(&["curate"], "").stdout);
    assert_eq!(again["packets"], 0, "{again}");
}

/// Nobody can curate: that is said, and nothing expires meanwhile.
#[test]
fn without_a_program_that_can_work_as_an_agent_nothing_is_curated_or_lost() {
    let dir = Dir::new("noagent", "");
    dir.seed();
    dir.config(
        "cli_command = \"python ask_model.py\"\nprotocol = \"text\"\nstaging_ttl_days = 1\n",
    );
    let out = dir.run(&["curate"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("every chat stays saved"),
        "{}",
        text(&out.stderr)
    );
    let said = text(&dir.run(&["doctor"], "").stdout);
    assert!(
        said.contains("does not curate") && said.contains("has no effect any more"),
        "{said}"
    );
    dir.config(&format!("cli_command = '{}'\n", dir.agent("")));
    dir.reply(&json!([]));
    assert_eq!(
        json_line(&dir.run(&["curate"], "").stdout)["chunks_sent"],
        1
    );
}

/// A conversation that matches nothing and orders nothing reaches the agent, and a second agent
/// then looks at the same evidence, told what the first one queued.
#[test]
fn a_plain_conversation_is_read_and_looked_at_twice() {
    let dir = Dir::new("twice", "");
    let other = second_chat(&dir);
    dir.reply(&json!([{"action": "DEFER", "source_chunks": [other]}]));
    let out = dir.run(&["curate"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let given = dir.given();
    assert_eq!(given.len(), 2, "{}", text(&out.stderr));
    assert_eq!(given[0]["packets"][0]["view"]["reason"], "said_once");
    assert!(given[0]["earlier"].is_null());
    assert_eq!(given[1]["earlier"], json!([]));
    assert_eq!(given[0]["chunks"], given[1]["chunks"]);
}

/// What the first look settled counts, also when the second one cannot be started.
#[cfg(unix)]
#[test]
fn a_second_look_that_cannot_start_loses_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("nosecond", "");
    let other = second_chat(&dir);
    dir.reply(&json!([{"action": "DEFER", "source_chunks": [other]}]));
    // The folder of the runs cannot be written to any more once the first look is over: a script
    // that calls the stand-in sees to it.
    let runs = dir.0.join("curator-run");
    let bin = dir.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let agent = bin.join("claude");
    let script = format!(
        "#!/bin/sh\n'{}' \"$@\" || exit 1\ncase \"$*\" in *mcp-config=*/r*) chmod 500 '{}';; esac\n",
        dir.0.join("claude").display(),
        runs.display()
    );
    std::fs::write(&agent, script).unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o700)).unwrap();
    dir.config(&format!(
        "cli_command = '{}'\nfallback_command = \"\"\n",
        agent.display()
    ));
    let out = dir.run(&["curate"], "");
    let unlock = || std::fs::set_permissions(&runs, std::fs::Permissions::from_mode(0o700));
    unlock().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("going on with what was settled"),
        "{}",
        text(&out.stderr)
    );
    let again = dir.run(&["curate"], "");
    let _ = unlock();
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert_eq!(curate_calls(&dir), [0], "it was judged");
}

#[test]
fn a_changed_chain_says_how_each_model_runs_and_a_try_out_leaves_nothing_behind() {
    let dir = Dir::new("chain", "");
    let set = |command: &str| {
        let out = dir.run(&["config", "set", "curator.cli_command", command], "");
        assert!(out.status.success(), "{}", text(&out.stderr));
        text(&out.stdout)
    };
    assert!(set("claude -p --model x").contains("1 claude: runs as an agent"));
    let wrapped = set("cmd /C claude -p --model x");
    assert!(
        wrapped.contains("1 CHECK cmd: does not curate") && wrapped.contains("before `claude`"),
        "{wrapped}"
    );
    // A setting of something else says nothing about models.
    let other = dir.run(&["config", "set", "curator.staging_ttl_days", "20"], "");
    assert!(!text(&other.stdout).contains("chain"));

    // The try-out runs in a folder of its own, so the reply is laid beside the program.
    dir.reply(&json!([]));
    let node = dir.seed();
    set(&dir.agent(""));
    let out = dir.run(&["curate", "--test"], "");
    let said = text(&out.stdout);
    assert!(out.status.success(), "{said}{}", text(&out.stderr));
    assert!(
        said.contains("worked as an agent") && said.contains("1 proposed"),
        "{said}"
    );
    set(&dir.agent("fail"));
    let out = dir.run(&["curate", "--test"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("DID NOT WORK"));

    let left = std::fs::read_dir(&dir.0).unwrap().flatten();
    assert!(
        !left
            .into_iter()
            .any(|e| e.file_name().to_string_lossy().starts_with("curator-try")),
        "the folder of the try-out is gone"
    );
    let store = dir.store();
    assert_eq!(store.load_all_nodes().unwrap().len(), 1, "only node {node}");
    let proposals = dir_proposals(&store);
    assert_eq!(proposals, 0, "nothing was queued for the real memories");
}

fn dir_proposals(store: &Store) -> usize {
    store
        .with_db(|db| memb_curator::ledger::list(db, None, 10))
        .unwrap()
        .len()
}

/// The daemon curates by itself, and what it proposes waits for the person.
#[test]
fn the_daemon_curates_with_an_agent_and_applies_nothing() {
    let dir = Dir::new("daemon", "");
    let topic = dir.seed();
    dir.reply(&json!([
        {"action":"KNOWLEDGE_UPSERT","title":"From the daemon","desc":"Needs review","parents":[topic],"source_chunks":[CHUNK]}
    ]));
    let out = dir.run(&["routine", "run-now"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let store = dir.store();
    assert_eq!(dir_proposals(&store), 1, "{}", text(&out.stderr));
    assert_eq!(
        store.load_all_nodes().unwrap().len(),
        2,
        "the topic and About Owner"
    );
}
