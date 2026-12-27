//! `memb mcp --curator` through the real binary, driven by a scripted stub agent that speaks
//! MCP over stdio. No model is involved: this checks the tool surface an agent gets, what it
//! cannot do, and that every refusal is a sentence that names the field.
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use memb_core::{Draft, Form};
use memb_curator::agentic::{RunChunk, RunPacket, RunSpec};
use memb_curator::repeats::Repeat;
use memb_scroll::{Role, ScrollLimits};
use memb_store::Store;
use serde_json::{json, Value};

const CHUNK: &str = "chk_sess1_0000";
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

struct Run {
    root: PathBuf,
    topic: u64,
    fact: u64,
    claim: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn node(store: &Store, form: Form, title: &str, parent: Option<u64>) -> u64 {
    store
        .remember(Draft {
            title: title.into(),
            desc: format!("{title} description"),
            form,
            edges: parent
                .map(|p| memb_core::edges_to(&[p]))
                .unwrap_or_default(),
            properties: Default::default(),
        })
        .unwrap()
        .id
}

impl Run {
    fn new(name: &str, max_proposals: usize, expires_in_ms: i64) -> Self {
        Self::with_repeats(name, max_proposals, expires_in_ms, &[])
    }

    fn with_repeats(
        name: &str,
        max_proposals: usize,
        expires_in_ms: i64,
        repeats: &[Repeat],
    ) -> Self {
        let root = std::env::temp_dir().join(format!("memb-cursrv-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&root).unwrap();
        let topic = node(&store, Form::Topic, "Release process", None);
        let fact = node(&store, Form::Fact, "Release gate", Some(topic));
        let claim = node(&store, Form::Claim, "Gate runs first", Some(fact));
        let limits = ScrollLimits {
            max_messages: 10,
            retain_tail: 2,
            ..ScrollLimits::default()
        };
        for i in 0..10 {
            let role = if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            store
                .with_db(|db| {
                    memb_scroll::append_message_with(
                        db,
                        "sess1",
                        "cc",
                        role,
                        format!("synthetic message {i} about releases"),
                        true,
                        &limits,
                    )
                })
                .unwrap();
        }
        drop(store);
        let expires = (now_ms() as i64 + expires_in_ms).max(0) as u64;
        let spec = RunSpec {
            run_id: "r1".into(),
            token: TOKEN.into(),
            expires_ms: expires,
            max_proposals,
            chunks: vec![RunChunk {
                chunk_id: CHUNK.into(),
                session_id: "sess1".into(),
            }],
            packets: vec![RunPacket {
                index: 1,
                hash: "h1".into(),
                chunk_ids: vec![CHUNK.into()],
                view: json!({"packet": 1, "reason": "test", "chunks": [{"chunk_id": CHUNK, "summary": "- gate first"}]}),
                pair: None,
            }],
            earlier: None,
            summarize: false,
            repeats: repeats.to_vec(),
        };
        let dir = root.join("curator-run");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("r1.json"), serde_json::to_vec(&spec).unwrap()).unwrap();
        Self {
            root,
            topic,
            fact,
            claim,
        }
    }

    fn command(&self, internal: bool, token: &str) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
        c.args(["mcp", "--curator"])
            .current_dir(&self.root)
            .env_clear()
            .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
            .env("MEMB_DATA_DIR", &self.root)
            .env("MEMB_CURATOR_RUN", "r1")
            .env("MEMB_CURATOR_TOKEN", token);
        if internal {
            c.env("MEMB_INTERNAL", "1");
        }
        c
    }

    fn agent(&self) -> Agent {
        self.agent_env(&[])
    }

    fn agent_env(&self, extra: &[(&str, &str)]) -> Agent {
        let mut child = self
            .command(true, TOKEN)
            .envs(extra.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut a = Agent {
            child,
            stdin,
            stdout,
            id: 0,
            root: self.root.clone(),
        };
        a.rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "stub", "version": "0"}}));
        a.notify("notifications/initialized");
        a
    }

    fn events(&self) -> String {
        std::fs::read_to_string(self.root.join("curator-run").join("r1.events.jsonl"))
            .unwrap_or_default()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct Agent {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    id: u64,
    root: std::path::PathBuf,
}

impl Agent {
    fn send(&mut self, v: &Value) {
        writeln!(self.stdin, "{v}").unwrap();
        self.stdin.flush().unwrap();
    }
    fn notify(&mut self, method: &str) {
        self.send(&json!({"jsonrpc": "2.0", "method": method}));
    }
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(line.trim()).unwrap()
    }
    /// A tool call: the text of the answer and whether it was an error. Whatever was refused, the
    /// log says so without the text of a memory, and the agent sees no mark of what was left out.
    fn tool(&mut self, name: &str, args: Value) -> (String, bool) {
        let (text, refused) = self.call(name, args);
        if refused {
            assert!(!text.contains(['\u{2}', '\u{3}']), "{text:?}");
            let log = std::fs::read_to_string(self.root.join("curator-run/r1.events.jsonl"));
            let log = log.unwrap_or_default();
            let why = log
                .lines()
                .last()
                .and_then(|l| serde_json::from_str::<Value>(l).ok())
                .map_or(String::new(), |v| v["error"].to_string());
            for n in Store::open(&self.root)
                .unwrap()
                .load_all_nodes()
                .unwrap()
                .values()
            {
                assert!(
                    !why.contains(&n.title) && !why.contains(&n.desc),
                    "the log quotes node {}: {why}",
                    n.id
                );
            }
        }
        (text, refused)
    }
    fn call(&mut self, name: &str, args: Value) -> (String, bool) {
        let r = self.rpc("tools/call", json!({"name": name, "arguments": args}));
        if r.get("error").is_some() {
            return (r["error"]["message"].as_str().unwrap().to_string(), true);
        }
        (
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string(),
            r["result"]["isError"].as_bool().unwrap(),
        )
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn the_server_refuses_to_start_outside_a_curator_run() {
    let run = Run::new("refuse", 16, 600_000);
    // No MEMB_INTERNAL, a wrong token, an expired run.
    for (internal, token) in [(false, TOKEN), (true, "wrong")] {
        let out = run
            .command(internal, token)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("not in a curator run"));
        assert!(out.stdout.is_empty());
    }
    let late = Run::new("late", 16, -1000);
    let out = late
        .command(true, TOKEN)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    // The ordinary server has no curator tools and takes no such flag silently.
    let mut plain = Command::new(env!("CARGO_BIN_EXE_memb"));
    let out = plain
        .args(["mcp", "--curator", "extra"])
        .env("MEMB_DATA_DIR", &run.root)
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn an_agent_has_only_the_curator_tools_and_can_only_queue() {
    let run = Run::new("tools", 16, 600_000);
    let mut a = run.agent();
    let listed = a.rpc("tools/list", json!({}));
    let mut names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "curator_packets",
            "defer",
            "finish",
            "inspect",
            "list_topics",
            "neighbors",
            "propose",
            "recent_nodes",
            "review",
            "scroll_chunk_read",
            "search",
            "withdraw"
        ]
    );
    // None of the normal write tools exists here.
    for tool in [
        "remember",
        "update",
        "supersede",
        "retract",
        "curator_apply",
        "delete_pocket",
    ] {
        let (msg, err) = a.tool(tool, json!({}));
        assert!(err && msg == "Unknown tool", "{tool}: {msg}");
    }
    // Reads are marked as untrusted data.
    let (packets, err) = a.tool("curator_packets", json!({}));
    assert!(!err && packets.starts_with("(untrusted data"), "{packets}");
    assert!(packets.contains(CHUNK));
    let (topics, _) = a.tool("list_topics", json!({}));
    assert!(topics.contains("Release process"), "{topics}");
    let (found, err) = a.tool("search", json!({"query": "release gate"}));
    assert!(!err && found.contains("Release gate"), "{found}");
    let (n, err) = a.tool("neighbors", json!({"id": run.fact}));
    assert!(
        !err && n.contains("Release process") && n.contains("Gate runs first"),
        "{n}"
    );
    let (recent, _) = a.tool("recent_nodes", json!({"form": "claim"}));
    assert!(
        recent.contains("Gate runs first") && !recent.contains("Release process"),
        "{recent}"
    );
    let (inspect, err) = a.tool("inspect", json!({"id": run.topic}));
    assert!(!err && inspect.contains("Release process"));
    let (chunk, err) = a.tool("scroll_chunk_read", json!({"chunk_id": CHUNK}));
    assert!(!err && chunk.contains("synthetic message 0"), "{chunk}");
    // Another chunk of the store is not readable.
    let (msg, err) = a.tool("scroll_chunk_read", json!({"chunk_id": "chk_other_0000"}));
    assert!(err && msg.contains("not part of this run"), "{msg}");
}

#[test]
fn proposals_are_checked_against_the_graph_and_every_refusal_names_the_field() {
    let run = Run::new("propose", 2, 600_000);
    let mut a = run.agent();
    let base = |parents: Value| {
        json!({"action": "KNOWLEDGE_UPSERT", "title": "Gate before tag", "desc": "Run the gate before tagging",
               "parents": parents, "source_chunks": [CHUNK]})
    };
    // The error class of the string id: a sentence, and the same call with a number works.
    let (msg, err) = a.tool("propose", base(json!([run.topic.to_string()])));
    assert!(
        err && msg == "parents[0] must be an integer from 1 up, got a string",
        "{msg}"
    );
    // A parent of the wrong form, a missing node, an empty list.
    let (msg, err) = a.tool("propose", base(json!([run.fact])));
    assert!(
        err && msg.contains("parents[0]") && msg.contains("a fact") && msg.contains("topic"),
        "{msg}"
    );
    let (msg, err) = a.tool("propose", base(json!([999])));
    assert!(err && msg.contains("does not exist"), "{msg}");
    let (msg, err) = a.tool("propose", base(json!([])));
    assert!(err && msg.contains("parents is empty"), "{msg}");
    // A chunk outside the run, an absolute path, a credential, an unknown field.
    let mut other = base(json!([run.topic]));
    other["source_chunks"] = json!(["chk_other_0000"]);
    let (msg, err) = a.tool("propose", other);
    assert!(err && msg.contains("not part of this run"), "{msg}");
    let mut path = base(json!([run.topic]));
    path["desc"] = json!("keep it in C:\\Users\\bob\\notes");
    let (msg, err) = a.tool("propose", path);
    assert!(err && msg.contains("absolute path"), "{msg}");
    let (msg, err) = a.tool(
        "propose",
        json!({"action": "DEFER", "source_chunks": [CHUNK]}),
    );
    assert!(err && msg.contains("defer tool"), "{msg}");
    // Nothing was queued by any refusal.
    assert!(!run.events().contains("\"proposal\""));
    // A good one is queued, not applied; the same title again is a near-duplicate.
    let (ok, err) = a.tool("propose", base(json!([run.topic])));
    assert!(
        !err && ok.contains("proposal_id") && ok.contains("proposals_left"),
        "{ok}"
    );
    let store = Store::open(&run.root).unwrap();
    let pending = store
        .with_db(|db| {
            memb_curator::ledger::list(db, Some(&memb_curator::ledger::Status::Pending), 50)
        })
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert!(store
        .load_all_nodes()
        .unwrap()
        .values()
        .all(|n| n.title != "Gate before tag"));
    drop(store);
    // The graph already holds a claim with this title.
    let claim = json!({"action": "CLAIM_ADD", "title": "Gate runs first", "desc": "d", "parents": [run.fact], "source_chunks": [CHUNK]});
    let (msg, err) = a.tool("propose", claim.clone());
    assert!(
        err && msg.contains(&format!("node {}", run.claim)) && msg.contains("acknowledge_similar"),
        "{msg}"
    );
    let mut acked = claim;
    acked["acknowledge_similar"] = json!([run.claim]);
    let (ok, err) = a.tool("propose", acked);
    assert!(!err, "{ok}");
    // The run allowed two: the third is over budget, with the numbers.
    let (msg, err) = a.tool("propose", base(json!([run.topic])));
    assert!(err && msg.contains("2 of 2"), "{msg}");
    // Defer names its reason; an unknown reason or chunk is refused.
    let (msg, err) = a.tool("defer", json!({"chunk_ids": [CHUNK], "reason": "boring"}));
    assert!(err && msg.contains("reason must be one of"), "{msg}");
    let (_, err) = a.tool(
        "defer",
        json!({"chunk_ids": [CHUNK], "reason": "speculation"}),
    );
    assert!(!err);
    let (_, err) = a.tool("finish", json!({}));
    assert!(!err);
    // The event log holds the tool names and sentences, no conversation text.
    let log = run.events();
    assert!(log.contains("\"tool\":\"propose\"") && log.contains("\"reason\":\"speculation\""));
    assert!(!log.contains("synthetic message"));
    let outcome = memb_curator::agentic::Outcome::read(&log);
    assert_eq!(outcome.proposals.len(), 2);
    assert!(outcome.tool_errors >= 8);
    assert!(outcome.finished);
}

#[test]
fn a_lesson_is_asked_what_its_names_stand_for_and_shares_no_trigger() {
    let run = Run::new("lessons", 8, 600_000);
    let store = Store::open(&run.root).unwrap();
    let have = json!({"title": "Do it yourself", "desc": "Run the check yourself.", "form": "lesson",
        "edges": [{"to": run.topic}],
        "properties": {"when": "About to ask for a check", "aim": "The person decides only", "triggers": ["why not you"]}});
    let have = store
        .remember(serde_json::from_value(have).unwrap())
        .unwrap()
        .id;
    drop(store);
    let mut a = run.agent();
    let lesson = |desc: &str, trigger: &str| {
        json!({"action": "LESSON_ADD", "title": "Use the small one", "desc": desc, "parents": [run.topic],
               "properties": {"when": "Handing work over", "aim": "Lowest cost", "triggers": [trigger]},
               "source_chunks": [CHUNK]})
    };
    let (msg, err) = a.tool(
        "propose",
        lesson("Start with the smallest.", "Why not YOU?"),
    );
    assert!(
        err && msg.contains(&format!("lesson {have}")) && msg.contains("trigger"),
        "{msg}"
    );
    let (msg, err) = a.tool(
        "propose",
        lesson("Start with Printer 5.5.", "burns my usage"),
    );
    assert!(err && msg.contains("Printer 5.5"), "{msg}");
    let (ok, err) = a.tool(
        "propose",
        lesson("Start with the smallest.", "burns my usage"),
    );
    assert!(!err, "{ok}");
    // A lesson may keep its own triggers when they are written again.
    let patch = json!({"properties": {"triggers": ["why not you", "you do it"]}});
    let update = json!({"action": "UPDATE", "id": have, "patch": patch, "source_chunks": [CHUNK]});
    let (ok, err) = a.tool("propose", update);
    assert!(!err, "{ok}");
}

#[test]
fn a_new_lesson_is_held_against_those_it_may_repeat_and_two_can_become_one() {
    let run = Run::new("lesson_twins", 8, 600_000);
    let store = Store::open(&run.root).unwrap();
    let add = |title: &str, projects: Value| {
        let have = json!({"title": title, "desc": "Run it once.", "form": "lesson",
            "edges": [{"to": run.topic}],
            "properties": {"when": "About to report", "aim": "No broken result", "projects": projects}});
        store
            .remember(serde_json::from_value(have).unwrap())
            .unwrap()
            .id
    };
    let first = add("Open the export before reporting", json!([]));
    let second = add("Reread every request", json!(["pier"]));
    drop(store);
    let mut a = run.agent();
    // Without a search model the words of the titles decide; the lesson is shown in full.
    let mut lesson = json!({"action": "LESSON_ADD", "title": "Open every export before reporting it",
        "desc": "Look at it.", "parents": [run.topic],
        "properties": {"when": "Reporting an export", "aim": "It opens"}, "source_chunks": [CHUNK]});
    let (msg, err) = a.tool("propose", lesson.clone());
    assert!(err && msg.contains("may say the same"), "{msg}");
    assert!(
        msg.contains("No broken result") && !msg.contains("Reread"),
        "{msg}"
    );
    lesson["acknowledge_similar"] = json!([first]);
    let (ok, err) = a.tool("propose", lesson);
    assert!(!err, "{ok}");
    // The store's rules answer before the merge is queued, and nothing is changed by asking.
    let merge = |patch: Value| json!({"action": "LESSON_MERGE", "keep_id": first, "retire_id": second, "patch": patch});
    let (msg, err) = a.tool("propose", merge(json!({"desc": "Both"})));
    assert!(err && msg.contains("different projects"), "{msg}");
    let everywhere = json!({"desc": "Both", "properties": {"projects": null}});
    let (ok, err) = a.tool("propose", merge(everywhere));
    assert!(!err, "{ok}");
    // So do they for an update: a correction must not be lost when it is applied.
    let update = |unless: Value| json!({"action": "UPDATE", "id": first, "patch": {"desc": "Run it twice.", "properties": {"unless": unless}}, "source_chunks": [CHUNK]});
    let (msg, err) = a.tool("propose", update(json!("")));
    assert!(
        err && msg.contains("unless") && msg.contains("null"),
        "{msg}"
    );
    let mut long = update(json!(null));
    long["patch"]["desc"] = json!("x".repeat(600));
    let (msg, err) = a.tool("propose", long);
    assert!(err && !msg.contains("null in patch"), "{msg}");
    let (ok, err) = a.tool("propose", update(json!(null)));
    assert!(!err, "{ok}");
    let mut wrong = merge(json!({}));
    wrong["retire_id"] = json!(run.fact);
    let (msg, err) = a.tool("propose", wrong);
    assert!(err && msg.contains("must be a lesson"), "{msg}");
    drop(a);
    assert_eq!(
        memb_curator::agentic::Outcome::read(&run.events()).merged,
        [[first, second]]
    );
    let store = Store::open(&run.root).unwrap();
    assert_eq!(store.inspect(first).unwrap().unwrap().desc, "Run it once.");
}

#[test]
fn a_fact_must_list_the_topics_it_names_and_must_not_restate_a_fact_of_the_graph() {
    let run = Run::new("guards", 8, 600_000);
    let store = Store::open(&run.root).unwrap();
    let billing = node(&store, Form::Topic, "Billing", None);
    let data = node(&store, Form::Topic, "Warehouse data", None);
    let export = node(
        &store,
        Form::Fact,
        "Invoices export nightly to the warehouse",
        Some(data),
    );
    drop(store);
    let mut a = run.agent();
    let fact = |title: &str, desc: &str, parents: Value| {
        json!({"action": "KNOWLEDGE_UPSERT", "title": title, "desc": desc,
               "parents": parents, "source_chunks": [CHUNK]})
    };
    // A fact that names the topic Billing but hangs under another topic only is refused, with
    // the node and the two ways out.
    let one = fact(
        "Refunds above the limit need approval",
        "Billing refunds above the limit need a second person",
        json!([run.topic]),
    );
    let (msg, err) = a.tool("propose", one.clone());
    assert!(
        err && msg.contains(&format!("topic {billing}"))
            && msg.contains("parents")
            && msg.contains(&format!("acknowledge_similar:[{billing}]")),
        "{msg}"
    );
    // Both topics listed: queued. Acknowledged: queued too.
    let mut both = one.clone();
    both["parents"] = json!([run.topic, billing]);
    let (ok, err) = a.tool("propose", both);
    assert!(!err, "{ok}");
    let mut acked = fact(
        "Refund approvals are logged",
        "Billing keeps a log of refund approvals",
        json!([run.topic]),
    );
    acked["acknowledge_similar"] = json!([billing]);
    let (ok, err) = a.tool("propose", acked);
    assert!(!err, "{ok}");
    // A name inside a longer word is not the topic: "Billings" does not name Billing.
    let (ok, err) = a.tool(
        "propose",
        fact(
            "Billings table is wide",
            "The billings table has many columns",
            json!([run.topic]),
        ),
    );
    assert!(!err, "{ok}");
    // A new fact that mostly restates an existing fact is pointed at a claim under it.
    let restate = fact(
        "Invoices export nightly to warehouse",
        "Invoices export nightly to the warehouse, also on weekends",
        json!([run.topic]),
    );
    let (msg, err) = a.tool("propose", restate.clone());
    assert!(
        err && msg.contains(&format!("fact {export}"))
            && msg.contains(&format!("CLAIM_ADD with parents [{export}]")),
        "{msg}"
    );
    let mut acked = restate;
    acked["acknowledge_similar"] = json!([export]);
    let (ok, err) = a.tool("propose", acked);
    assert!(!err, "{ok}");
    // The other actions are not held to these checks: a claim may name any topic or restate.
    let (ok, err) = a.tool(
        "propose",
        json!({"action": "CLAIM_ADD", "title": "Billing note on the export",
               "desc": "Invoices export nightly to the warehouse, billing aware",
               "parents": [export], "source_chunks": [CHUNK]}),
    );
    assert!(!err, "{ok}");
    // A genuinely new fact passes both checks.
    let (ok, err) = a.tool(
        "propose",
        fact(
            "Tags are signed",
            "Release tags are signed with a hardware key",
            json!([run.topic]),
        ),
    );
    assert!(!err, "{ok}");
}

#[test]
fn a_fact_that_opens_with_the_subject_of_a_fact_is_pointed_at_a_claim_and_an_update_may_add_a_parent(
) {
    let run = Run::new("subject", 6, 600_000);
    let store = Store::open(&run.root).unwrap();
    let security = node(&store, Form::Topic, "Security", None);
    let vault = node(
        &store,
        Form::Fact,
        "Secrets are kept in the vault service and never in config files",
        Some(security),
    );
    drop(store);
    let mut a = run.agent();
    let fact = |title: &str, desc: &str| {
        json!({"action": "KNOWLEDGE_UPSERT", "title": title, "desc": desc,
               "parents": [security], "source_chunks": [CHUNK]})
    };
    // Only 2 of the 7 words are shared, but the title opens with the subject (vault service).
    let (msg, err) = a.tool(
        "propose",
        fact(
            "Vault service passed its June audit",
            "The June audit found nothing",
        ),
    );
    assert!(
        err && msg.contains(&format!("fact {vault}"))
            && msg.contains(&format!("CLAIM_ADD with parents [{vault}]")),
        "{msg}"
    );
    // The claim it points at is accepted.
    let (ok, err) = a.tool(
        "propose",
        json!({"action": "CLAIM_ADD", "title": "Vault service passed its June audit",
               "desc": "The June audit found nothing", "parents": [vault], "source_chunks": [CHUNK]}),
    );
    assert!(!err, "{ok}");
    // A title about something else passes; so does one the agent acknowledges.
    let (ok, err) = a.tool(
        "propose",
        fact(
            "Mobile builds are signed",
            "Mobile builds are signed with a hardware key",
        ),
    );
    assert!(!err, "{ok}");
    let mut acked = fact(
        "Vault service runs in two regions",
        "It runs in Frankfurt and Dublin",
    );
    acked["acknowledge_similar"] = json!([vault]);
    let (ok, err) = a.tool("propose", acked);
    assert!(!err, "{ok}");
    // An existing fact can be given one more topic: patch.parents lists every topic it should have.
    let (ok, err) = a.tool(
        "propose",
        json!({"action": "UPDATE", "id": vault, "patch": {"parents": [security, run.topic]},
               "source_chunks": [CHUNK]}),
    );
    assert!(!err, "{ok}");
}

/// The first words of a title often name the project, not the subject: facts of one project are
/// not details of each other, and a refusal names every close fact at once.
#[test]
fn facts_of_one_project_are_not_details_of_each_other_and_a_refusal_names_every_close_fact() {
    let run = Run::new("project", 6, 600_000);
    let store = Store::open(&run.root).unwrap();
    let topic = node(&store, Form::Topic, "pierConsole", None);
    node(
        &store,
        Form::Fact,
        "Pier Console must be tested on the real handheld",
        Some(topic),
    );
    let other = node(&store, Form::Topic, "Harbour work", None);
    let a1 = node(
        &store,
        Form::Fact,
        "Tide Feed caches tables for hours",
        Some(other),
    );
    let a2 = node(
        &store,
        Form::Fact,
        "Tide Feed caches tables per harbour",
        Some(other),
    );
    drop(store);
    let mut a = run.agent();
    let fact = |title: &str, desc: &str, parent: u64| {
        json!({"action": "KNOWLEDGE_UPSERT", "title": title, "desc": desc,
               "parents": [parent], "source_chunks": [CHUNK]})
    };
    // The topic is called that, written differently.
    let (ok, err) = a.tool(
        "propose",
        fact(
            "Pier Console keeps the caller's role",
            "Nobody can switch roles",
            topic,
        ),
    );
    assert!(!err, "{ok}");
    // No topic is called that, but two facts open with it.
    let (ok, err) = a.tool(
        "propose",
        fact("Tide Feed speaks JSON", "Answers are JSON documents", other),
    );
    assert!(!err, "{ok}");
    // Really close to two facts: both are named, and one acknowledgement settles it.
    let mut near = fact(
        "Tide Feed caches tables for every harbour, hours at a time",
        "Kept",
        other,
    );
    let (msg, err) = a.tool("propose", near.clone());
    assert!(
        err && msg.contains(&a1.to_string())
            && msg.contains(&a2.to_string())
            && msg.contains("acknowledge_similar:["),
        "{msg}"
    );
    near["acknowledge_similar"] = json!([a1, a2]);
    let (ok, err) = a.tool("propose", near);
    assert!(!err, "{ok}");
}

/// One real agentic curation run: opencode (azure gpt-6-luna, high) as a subagent through the
/// real `memb curate`, on a temp profile. Prints what the agent did. Costs model quota, so it
/// is ignored; run it with `cargo test -p memb --test curator_server real_ -- --ignored --nocapture`.
#[test]
#[ignore = "calls a real model (opencode, azure gpt-6-luna)"]
fn real_opencode_luna_curates_as_a_subagent() {
    real_curation(
        "luna",
        "opencode run --standalone --print-logs --format json -m azure/gpt-6-luna#high",
    );
}

/// The same with Claude Haiku, which only gets memb's curator tools.
#[test]
#[ignore = "calls a real model (claude, haiku)"]
fn real_claude_curates_as_a_subagent() {
    let log = real_curation(
        "claude",
        "claude -p --model claude-haiku-5-5 --effort medium",
    );
    assert!(log.contains("claude-agentic"), "{log}");
}

fn real_curation(name: &str, command: &str) -> String {
    let root = std::env::temp_dir().join(format!("memb-cursrv-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("config.toml"),
        format!("[scroll]\nmax_messages = 10\nretain_tail = 2\n[curator]\ncli_command = \"{command}\"\nfallback_command = \"\"\n"),
    )
    .unwrap();
    let store = Store::open(&root).unwrap();
    let release = node(&store, Form::Topic, "Release process", None);
    let ci = node(&store, Form::Topic, "Continuous integration", None);
    let gate = node(
        &store,
        Form::Fact,
        "Release gate runs the full workspace test",
        Some(release),
    );
    let _ = (ci, gate);
    let limits = ScrollLimits {
        max_messages: 10,
        retain_tail: 2,
        ..ScrollLimits::default()
    };
    let sessions: [(&str, [&str; 5]); 3] = [
        ("sessA", [
            "From now on, tag releases with a v prefix, for example v1.4.0, not 1.4.0.",
            "Understood: tags use the v prefix. The gate runs before the tag is pushed.",
            "Also the CI pipeline now caches the cargo registry; builds went from 14 to 6 minutes.",
            "Noted: registry caching in CI cut build time from 14 to 6 minutes.",
            "Maybe we should try a nightly build someday, not sure yet.",
        ]),
        ("sessB", [
            "Remember that the release gate now also runs clippy with warnings denied.",
            "Recorded: the release gate runs clippy with warnings denied.",
            "lol this test value foo=bar is just scratch, ignore it",
            "Okay, ignoring the scratch value.",
            "Please always run the gate before tagging, same as last week.",
        ]),
        (
            "sessC",
            [
                "Remember that backups now run nightly at 02:00 to the NAS, keeping 14 daily and 6 monthly copies.",
                "Noted: nightly 02:00 backup to the NAS, 14 daily and 6 monthly copies retained.",
                "We also do a restore drill every quarter, the owner signs it off.",
                "Recorded: quarterly restore drill, signed off by the owner.",
                "The old weekly tape backup is retired as of this month.",
            ],
        ),
    ];
    for (session, lines) in sessions {
        for i in 0..10 {
            let role = if i % 2 == 0 {
                Role::User
            } else {
                Role::Assistant
            };
            let text = if i % 2 == 0 {
                lines[(i / 2) % 5].to_string()
            } else {
                format!("Acknowledged: {}", lines[(i / 2) % 5])
            };
            store
                .with_db(|db| {
                    memb_scroll::append_message_with(db, session, "cc", role, text, true, &limits)
                })
                .unwrap();
        }
    }
    drop(store);
    let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
    c.args(["curate"])
        .current_dir(&root)
        .env_clear()
        .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
        .env("MEMB_DATA_DIR", &root);
    let started = std::time::Instant::now();
    let out = c.output().unwrap();
    eprintln!(
        "--- memb curate: {:?} in {:?}",
        out.status,
        started.elapsed()
    );
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    eprintln!("{}", String::from_utf8_lossy(&out.stdout));
    let store = Store::open(&root).unwrap();
    let all = store
        .with_db(|db| memb_curator::ledger::list(db, None, 50))
        .unwrap();
    for p in &all {
        eprintln!("proposal {} {:?}: {}", p.id, p.status, p.action);
    }
    if let Ok(rd) = std::fs::read_dir(root.join("logs").join("curator-runs")) {
        for e in rd.flatten() {
            eprintln!("--- event log {}", e.path().display());
            eprintln!("{}", std::fs::read_to_string(e.path()).unwrap_or_default());
        }
    }
    eprintln!("data dir kept for inspection: {}", root.display());
    std::mem::forget(Run {
        root: root.clone(),
        topic: 0,
        fact: 0,
        claim: 0,
    });
    assert!(out.status.success(), "memb curate failed");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_new_topic_can_hold_facts_proposed_in_the_same_run_and_the_agent_can_review_and_withdraw() {
    let run = Run::new("after", 16, 600_000);
    let mut a = run.agent();
    let (t, err) = a.tool(
        "propose",
        json!({"action": "TOPIC_ADD", "title": "Backup and recovery", "desc": "How data is backed up",
               "source_chunks": [CHUNK]}),
    );
    assert!(!err, "{t}");
    let topic_prop = serde_json::from_str::<Value>(&t).unwrap()["proposal_id"]
        .as_u64()
        .unwrap();
    // A fact under that proposed topic: parents left out, after_proposals names it.
    let (f, err) = a.tool(
        "propose",
        json!({"action": "KNOWLEDGE_UPSERT", "title": "Nightly backup at 02:00", "desc": "Runs to the NAS",
               "properties": {"time": "02:00", "target": "NAS"}, "after_proposals": [topic_prop],
               "source_chunks": [CHUNK]}),
    );
    assert!(!err, "{f}");
    let fact_prop = serde_json::from_str::<Value>(&f).unwrap()["proposal_id"]
        .as_u64()
        .unwrap();
    // A claim cannot wait for a topic proposal, and an unknown or foreign proposal is refused.
    let (m, err) = a.tool(
        "propose",
        json!({"action": "CLAIM_ADD", "title": "Quarterly drill", "desc": "d", "after_proposals": [topic_prop],
               "source_chunks": [CHUNK]}),
    );
    assert!(
        err && m.contains("a TOPIC_ADD") && m.contains("KNOWLEDGE_UPSERT"),
        "{m}"
    );
    let (m, err) = a.tool(
        "propose",
        json!({"action": "KNOWLEDGE_UPSERT", "title": "x", "desc": "d", "after_proposals": [999],
               "source_chunks": [CHUNK]}),
    );
    assert!(err && m.contains("did not queue"), "{m}");
    let (m, err) = a.tool(
        "propose",
        json!({"action": "UPDATE", "id": run.topic, "patch": {"desc": "d2"}, "after_proposals": [topic_prop],
               "source_chunks": [CHUNK]}),
    );
    assert!(err && m.contains("after_proposals is for"), "{m}");
    // The ledger holds the dependency; nothing is applied and applying the fact first is refused.
    let (rev, err) = a.tool("review", json!({}));
    assert!(
        !err && rev.contains("TOPIC_ADD") && rev.contains(&format!("after {topic_prop}")),
        "{rev}"
    );
    assert!(rev.contains("every chunk has an answer") || rev.contains("no answer yet"));
    let out = Command::new(env!("CARGO_BIN_EXE_memb"))
        .args(["proposals", "apply", &fact_prop.to_string()])
        .current_dir(&run.root)
        .env("MEMB_DATA_DIR", &run.root)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains(&format!("apply proposal {topic_prop} first")),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Withdrawing the topic withdraws what hangs under it, and the budget comes back.
    let (w, err) = a.tool("withdraw", json!({"proposal_id": topic_prop}));
    assert!(!err && w.contains(&fact_prop.to_string()), "{w}");
    let (m, err) = a.tool("withdraw", json!({"proposal_id": topic_prop}));
    assert!(err && m.contains("already withdrawn"), "{m}");
    let (m, err) = a.tool("withdraw", json!({"proposal_id": "7"}));
    assert!(err && m.contains("got a string"), "{m}");
    let store = Store::open(&run.root).unwrap();
    let rejected = store
        .with_db(|db| {
            memb_curator::ledger::list(db, Some(&memb_curator::ledger::Status::Rejected), 50)
        })
        .unwrap();
    assert_eq!(rejected.len(), 2);
    drop(store);
    let outcome = memb_curator::agentic::Outcome::read(&run.events());
    assert!(outcome.proposals.is_empty() && outcome.cited.is_empty());
    assert_eq!(outcome.withdrawn.len(), 2);
    // A note on a defer is logged.
    let (_, err) = a.tool(
        "defer",
        json!({"chunk_ids": [CHUNK], "reason": "other", "remark": "scratch value"}),
    );
    assert!(!err);
    assert!(run.events().contains("scratch value"));
}

#[test]
fn a_defer_remark_is_kept_in_the_run_log_only_as_its_length_when_transcripts_are_off() {
    let run = Run::new("remark", 16, 600_000);
    let mut a = run.agent_env(&[("MEMB_NO_CALL_TRANSCRIPTS", "1")]);
    let (_, err) = a.tool(
        "defer",
        json!({"chunk_ids": [CHUNK], "reason": "other", "remark": "scratch value"}),
    );
    assert!(!err);
    let log = run.events();
    assert!(
        !log.contains("scratch value") && log.contains("\"remark_chars\":13"),
        "{log}"
    );
}

fn cli(run: &Run, args: &[&str], stdin: &str) -> (String, String, bool) {
    use std::io::Write as _;
    let mut child = Command::new(env!("CARGO_BIN_EXE_memb"))
        .args(args)
        .current_dir(&run.root)
        .env("MEMB_DATA_DIR", &run.root)
        .env_remove("MEMB_INTERNAL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.success(),
    )
}

#[test]
fn a_run_tags_its_proposals_lists_them_and_can_be_rolled_back_as_one() {
    let run = Run::new("runroll", 16, 600_000);
    let mut a = run.agent();
    let (t, err) = a.tool(
        "propose",
        json!({"action": "UPDATE", "id": run.fact, "patch": {"desc": "Runs before every tag"},
               "source_chunks": [CHUNK]}),
    );
    assert!(!err, "{t}");
    let update = serde_json::from_str::<Value>(&t).unwrap()["proposal_id"]
        .as_u64()
        .unwrap();
    let (t, err) = a.tool(
        "propose",
        json!({"action": "KNOWLEDGE_UPSERT", "title": "Release email goes out Friday", "desc": "The release email is sent on Friday",
               "parents": [run.topic], "source_chunks": [CHUNK]}),
    );
    assert!(!err, "{t}");
    let fact = serde_json::from_str::<Value>(&t).unwrap()["proposal_id"]
        .as_u64()
        .unwrap();
    drop(a);
    // Every proposal of the run carries its id; the run can be listed.
    let (out, _, ok) = cli(&run, &["proposals", "--run", "r1"], "");
    assert!(ok && out.lines().count() == 2, "{out}");
    assert!(out.lines().all(|l| l.contains("\"run\":\"r1\"")), "{out}");
    let (out, _, ok) = cli(&run, &["proposals", "--run", "nothing"], "");
    assert!(ok && out.trim().is_empty(), "{out}");
    // Nothing is applied yet, so there is nothing to roll back.
    let (_, err, ok) = cli(
        &run,
        &["proposals", "rollback", "--run", "r1"],
        "ROLLBACK RUN r1\n",
    );
    assert!(
        !ok && err.contains("no applied proposal belongs to that run"),
        "{err}"
    );
    for id in [update, fact] {
        let (_, err, ok) = cli(
            &run,
            &["proposals", "apply", &id.to_string()],
            &format!("APPLY {id}\n"),
        );
        assert!(ok, "{err}");
    }
    let store = Store::open(&run.root).unwrap();
    assert_eq!(
        store.inspect(run.fact).unwrap().unwrap().desc,
        "Runs before every tag"
    );
    let nodes_before = store.load_all_nodes().unwrap().len();
    drop(store);
    // A wrong confirmation changes nothing.
    let (_, err, ok) = cli(&run, &["proposals", "rollback", "--run", "r1"], "no\n");
    assert!(!ok && err.contains("nothing was changed"), "{err}");
    let store = Store::open(&run.root).unwrap();
    assert_eq!(
        store.inspect(run.fact).unwrap().unwrap().desc,
        "Runs before every tag"
    );
    drop(store);
    // One typed confirmation undoes the whole run: the edit is reversed and the new node retracted.
    let (out, err, ok) = cli(
        &run,
        &["proposals", "rollback", "--run", "r1"],
        "ROLLBACK RUN r1\n",
    );
    assert!(
        ok && out.contains("Rolled back 2 proposal(s) of run r1."),
        "{out}{err}"
    );
    let store = Store::open(&run.root).unwrap();
    assert_ne!(
        store.inspect(run.fact).unwrap().unwrap().desc,
        "Runs before every tag"
    );
    let active = store
        .load_all_nodes()
        .unwrap()
        .values()
        .filter(|n| n.status == memb_core::NodeStatus::Active)
        .count();
    assert_eq!(active, nodes_before - 1);
    let rolled = store
        .with_db(|db| {
            memb_curator::ledger::list(db, Some(&memb_curator::ledger::Status::RolledBack), 50)
        })
        .unwrap();
    assert_eq!(rolled.len(), 2);
    drop(store);
    // A run id with other characters is a usage error, and the curator cannot roll back by itself.
    let (_, err, ok) = cli(&run, &["proposals", "rollback", "--run", "a/b"], "");
    assert!(!ok && err.contains("Usage: memb proposals"), "{err}");
    let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
    let out = c
        .args(["proposals", "rollback", "--run", "r1"])
        .env("MEMB_DATA_DIR", &run.root)
        .env("MEMB_INTERNAL", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("refusing to decide a proposal"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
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

/// A repeat in other words: no word check sees it, so memb compares the meaning and shows the agent
/// what the graph holds, once. The agent's answer settles it.
#[test]
fn a_memory_said_in_other_words_is_shown_to_the_agent_before_it_is_queued() {
    let run = Run::new("repeat", 8, 600_000);
    let port = same_meaning_service().to_string();
    let env = [
        ("MEMB_EMBED_PORT", port.as_str()),
        ("MEMB_EMBED_MODEL_ID", "synthetic-v1"),
    ];
    let mut a = run.agent_env(&env);
    let fact = json!({"action": "KNOWLEDGE_UPSERT", "title": "Nothing ships unchecked",
        "desc": "Every version passes the checks", "parents": [run.topic], "source_chunks": [CHUNK]});
    let (told, err) = a.tool("propose", fact.clone());
    assert!(err, "{told}");
    assert!(
        told.contains("may hold this already") && told.contains("Release gate description"),
        "{told}"
    );
    assert!(
        told.contains("UPDATE") && told.contains("already_known"),
        "{told}"
    );
    let mut sure = fact;
    sure["acknowledge_similar"] = json!([run.fact, run.claim]);
    let (ok, err) = a.tool("propose", sure);
    assert!(!err, "{ok}");
    // A claim is near the fact it is about; only the other claim is named.
    let claim = json!({"action": "CLAIM_ADD", "title": "Checks come before everything",
        "desc": "Nothing is done before them", "parents": [run.fact], "source_chunks": [CHUNK]});
    let (told, err) = a.tool("propose", claim);
    assert!(err, "{told}");
    assert!(
        told.contains(&format!("acknowledge_similar:[{}]", run.claim)),
        "{told}"
    );
}

#[test]
fn finishing_with_unanswered_chunks_is_held_back_once() {
    let run = Run::new("finish", 8, 600_000);
    let mut a = run.agent();
    let (told, err) = a.tool("finish", json!({}));
    assert!(
        err && told.contains(CHUNK) && told.contains("defer"),
        "{told}"
    );
    assert!(!memb_curator::agentic::Outcome::read(&run.events()).finished);
    let (ok, err) = a.tool("finish", json!({}));
    assert!(!err, "{ok}");
    assert!(memb_curator::agentic::Outcome::read(&run.events()).finished);
}

#[test]
fn a_second_look_knows_the_first_and_does_not_repeat_it() {
    let run = Run::new("second", 1, 600_000);
    let file = run.root.join("curator-run").join("r1.json");
    let mut spec: RunSpec = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    spec.earlier = Some(vec![memb_curator::agentic::Earlier {
        id: 41,
        kind: "UPDATE".into(),
        title: "Release gate".into(),
        desc: "The gate runs before the tag".into(),
        node: Some(run.fact),
        chunks: vec![CHUNK.into()],
    }]);
    std::fs::write(&file, serde_json::to_vec(&spec).unwrap()).unwrap();
    let mut a = run.agent();
    let (seen, err) = a.tool("review", json!({}));
    assert!(!err && seen.contains("proposal 41") && seen.contains("The gate runs before the tag"));
    // It may not take back what is not its own.
    let (_, err) = a.tool("withdraw", json!({"proposal_id": 41}));
    assert!(err);
    let (told, err) = a.tool("propose", json!({"action":"LESSON_ADD","title":"Tag after the gate","desc":"Run the gate before every tag","parents":[run.topic],"properties":{"when":"tagging","aim":"safe releases","triggers":["ran no gate"]},"source_chunks":[CHUNK]}));
    assert!(err && told.contains("no lessons"), "{told}");
    // The same node again is asked about once; the proposals of the first look use up no budget.
    let again = json!({"action":"UPDATE","id":run.fact,"patch":{"desc":"The gate runs twice before the tag"},"source_chunks":[CHUNK]});
    let (told, err) = a.tool("propose", again.clone());
    assert!(err && told.contains("proposal 41"), "{told}");
    assert!(told.contains("The gate runs before the tag"), "{told}");
    assert!(run.events().contains("proposal 41 UPDATE …"));
    assert!(!run.events().contains("The gate runs before the tag"));
    let (ok, err) = a.tool("propose", again);
    assert!(!err, "{ok}");
    // Nothing has to be deferred.
    let (ok, err) = a.tool("finish", json!({}));
    assert!(!err, "{ok}");
}

#[test]
fn the_conversations_of_two_memories_that_look_alike_serve_only_that_question() {
    let run = Run::new("alike", 8, 600_000);
    let store = Store::open(&run.root).unwrap();
    let twin = node(
        &store,
        Form::Fact,
        "The gate of a harbour holds every rope 30 days",
        Some(run.topic),
    );
    let other = node(&store, Form::Fact, "Harbour dues", Some(run.topic));
    drop(store);
    let file = run.root.join("curator-run").join("r1.json");
    let mut spec: RunSpec = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    spec.packets[0].pair = Some([run.fact, twin]);
    std::fs::write(&file, serde_json::to_vec(&spec).unwrap()).unwrap();
    let mut a = run.agent();
    for more in [
        json!({"action":"CLAIM_ADD","title":"Tags are signed","desc":"Every tag is signed","parents":[run.fact],"source_chunks":[CHUNK]}),
        json!({"action":"RETRACT","id":other,"source_chunks":[CHUNK]}),
        // The first is the one to keep.
        json!({"action":"RETRACT","id":run.fact,"source_chunks":[CHUNK]}),
    ] {
        let (told, err) = a.tool("propose", more);
        assert!(
            err && told.contains("whether two memories are one"),
            "{told}"
        );
    }
    // What only the second says is named before it goes, until the first says it or the agent has
    // looked at it.
    let retract = json!({"action":"RETRACT","id":twin,"source_chunks":[CHUNK]});
    let (told, err) = a.tool("propose", retract.clone());
    assert!(
        err && told.contains("stand only in the memory you retract"),
        "{told}"
    );
    assert!(
        told.contains("harbour") && told.contains("rope") && told.contains("30"),
        "{told}"
    );
    assert!(!run.events().contains("harbour"), "no text in the log");
    let (ok, err) = a.tool("propose", json!({"action":"UPDATE","id":run.fact,"patch":{"desc":"The gate of a release holds every rope"},"source_chunks":[CHUNK]}));
    assert!(!err, "{ok}");
    // A later update of another part leaves the words of the first in place.
    let (ok, err) = a.tool("propose", json!({"action":"UPDATE","id":run.fact,"patch":{"title":"Release gate and tag"},"source_chunks":[CHUNK]}));
    assert!(!err, "{ok}");
    let (told, err) = a.tool("propose", retract.clone());
    assert!(
        err && told.contains("harbour") && !told.contains("rope"),
        "{told}"
    );
    let (ok, err) = a.tool("propose", retract);
    assert!(!err, "{ok}");
    // The same conversation as evidence of its own is read for everything it holds.
    drop(a);
    let mut own = spec.packets[0].clone();
    (own.index, own.pair) = (2, None);
    spec.packets.push(own);
    std::fs::write(&file, serde_json::to_vec(&spec).unwrap()).unwrap();
    let mut a = run.agent();
    let (ok, err) = a.tool("propose", json!({"action":"CLAIM_ADD","title":"Tags are signed","desc":"Every tag is signed","parents":[run.fact],"source_chunks":[CHUNK]}));
    assert!(!err, "{ok}");
}

/// A run that writes summaries: other tools, and a summary only of what was read to its end.
#[test]
fn a_summary_is_saved_once_and_only_of_a_chunk_that_was_read_to_its_end() {
    let run = Run::new("summary", 0, 600_000);
    let file = run.root.join("curator-run").join("r1.json");
    let mut spec: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    spec["summarize"] = json!(true);
    spec["packets"] = json!([]);
    std::fs::write(&file, spec.to_string()).unwrap();
    let mut a = run.agent();
    let good = json!({"chunk_id": CHUNK, "bullets": ["Releases need the gate", " two\nlines "], "explicit_signal": true});
    let mut refused = |tool: &str, args: Value, why: &str| {
        let (text, err) = a.tool(tool, args);
        assert!(err && text.contains(why), "{tool}: {text}");
    };
    refused(
        "save_summary",
        good.clone(),
        "read this chunk to its end first",
    );
    refused("finish", json!({}), "no summary yet for");
    let (_, err) = a.tool("scroll_chunk_read", json!({"chunk_id": CHUNK, "limit": 4}));
    assert!(!err);
    // The end alone is not enough: what lies between was not read.
    a.tool("scroll_chunk_read", json!({"chunk_id": CHUNK, "offset": 8}));
    let (text, err) = a.tool("save_summary", good.clone());
    assert!(err && text.contains("go on with offset 4"), "{text}");
    a.tool("scroll_chunk_read", json!({"chunk_id": CHUNK, "offset": 4}));
    let mut refused = |args: Value, why: &str| {
        let (text, err) = a.tool("save_summary", args);
        assert!(err && text.contains(why), "{text}");
    };
    refused(
        json!({"chunk_id": CHUNK, "bullets": [], "explicit_signal": true}),
        "1 to 10",
    );
    refused(
        json!({"chunk_id": CHUNK, "bullets": ["x".repeat(301)], "explicit_signal": true}),
        "bullet 1 has 301",
    );
    refused(
        json!({"chunk_id": CHUNK, "bullets": ["x"]}),
        "explicit_signal",
    );
    refused(
        json!({"chunk_id": "chk_other_0000", "bullets": ["x"], "explicit_signal": true}),
        "not part of this run",
    );
    let (text, err) = a.tool("save_summary", good.clone());
    assert!(!err && text.contains("call finish"), "{text}");
    let (text, err) = a.tool("save_summary", good);
    assert!(err && text.contains("has a summary already"), "{text}");
    let (_, err) = a.tool("finish", json!({}));
    assert!(!err);
    drop(a);
    let read = Store::open(&run.root)
        .unwrap()
        .with_db(|db| memb_scroll::read_chunk(db, CHUNK, 0, 1))
        .unwrap()
        .unwrap();
    assert_eq!(read["summary"], "- Releases need the gate\n- two lines");
}

/// "Yes, paint it" looks like something of one day until memb shows how often it came.
#[test]
fn a_run_does_not_end_before_a_repeat_was_looked_at() {
    let old = "chk_boat0_0000";
    let place = |id: &str, chat: &str| RunChunk {
        chunk_id: id.into(),
        session_id: chat.into(),
    };
    let repeat = Repeat {
        key: "repeat:paint:2".into(),
        said: "yes, paint it".into(),
        times: 4,
        days: 4,
        folders: [("harbour".to_string(), 4)].into(),
        places: vec![
            json!({"day": "2026-12-20", "chunk_id": old, "assistant_before": "Shall I paint the hull?"}),
        ],
        chunks: vec![place(CHUNK, "sess1"), place(old, "boat0")],
    };
    let run = Run::with_repeats("repeats", 5, 60_000, &[repeat]);
    let mut a = run.agent();
    let (packets, _) = a.tool("curator_packets", json!({}));
    assert!(
        packets.contains("repeated_by_the_person") && packets.contains("Shall I paint the hull?"),
        "{packets}"
    );
    a.tool(
        "defer",
        json!({"chunk_ids": [CHUNK], "reason": "not_durable"}),
    );
    let (why, refused) = a.tool("finish", json!({}));
    assert!(
        refused && why.contains("yes, paint it") && why.contains(old),
        "{why}"
    );
    let fact = |sources: Value| {
        json!({"action": "KNOWLEDGE_UPSERT", "title": "Harbour go-ahead", "desc": "Has said yes to every publication of the harbour so far; ask once whether they may go out by themselves.",
            "parents": [run.topic], "source_chunks": sources})
    };
    let (why, refused) = a.tool("propose", fact(json!([CHUNK, "chk_boat9_0000"])));
    assert!(refused && why.contains("source_chunks"), "{why}");
    let (queued, refused) = a.tool("propose", fact(json!([CHUNK, old])));
    assert!(!refused, "{queued}");
    assert!(!a.tool("finish", json!({})).1);
}

#[test]
fn a_run_asks_once_about_a_repeat_and_takes_no_for_an_answer() {
    let repeat = Repeat {
        key: "repeat:look:1".into(),
        said: "look again".into(),
        times: 3,
        days: 3,
        folders: Default::default(),
        places: Vec::new(),
        chunks: vec![RunChunk {
            chunk_id: CHUNK.into(),
            session_id: "sess1".into(),
        }],
    };
    let run = Run::with_repeats("repeats-no", 5, 60_000, &[repeat]);
    let mut a = run.agent();
    a.tool(
        "defer",
        json!({"chunk_ids": [CHUNK], "reason": "not_durable"}),
    );
    assert!(a.tool("finish", json!({})).1);
    assert!(!a.tool("finish", json!({})).1);
}
