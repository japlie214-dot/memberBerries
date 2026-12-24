//! Custom pockets through the MCP server (T062 phase P2): the `pocket` argument on the node tools,
//! the silo between pockets, the fixed sentences of a refused pocket, and the best-effort embedding
//! of a node right after it is written (every pocket, the Memory Pocket included).
//!
//! No tool creates a pocket yet (that is phase P3), so the tests create them with the store's
//! internal `Store::create_pocket`. Everything runs against a temporary data folder on the real
//! binary; nothing here touches a real store, task or daemon.
use memb_store::{PocketMode, Store};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

const ALL: [&str; 3] = ["topic", "fact", "claim"];

fn base_command(root: &Path, embeddings_off: bool, extra: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
    for name in [
        "MEMB_NO_MEMORY",
        "MEMB_INTERNAL",
        "MEMB_IGNORE_DIRS",
        "MEMB_EMBED_PORT",
        "MEMB_EMBED_MODEL_ID",
        "MEMB_GEMMA_MODEL_DIR",
        "MEMB_EMBED_MRL_DIM",
        "MEMB_RETRIEVAL_EDGE_BOOST",
        "MEMB_RETRIEVAL_EDGE_FILL",
        "MEMB_RETRIEVAL_EDGE_TEXT",
        "MEMB_RETRIEVAL_TOP_K",
    ] {
        command.env_remove(name);
    }
    for (key, value) in extra {
        command.env(key, value);
    }
    if embeddings_off {
        command.env("MEMB_EMBED_DISABLE", "1");
    } else {
        command.env_remove("MEMB_EMBED_DISABLE");
    }
    command
        .env("MEMB_DATA_DIR", root)
        .env("MEMB_SCROLL_CAPTURE", "0")
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .env("MEMB_DAEMON_TASK_NAME", "MemberBerriesDaemon-test-pockets");
    command
}

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn start(root: &Path) -> Self {
        Self::start_with(root, true, &[])
    }

    fn start_with(root: &Path, embeddings_off: bool, extra: &[(&str, &str)]) -> Self {
        let mut child = base_command(root, embeddings_off, extra)
            .arg("mcp")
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

    /// Saves a node in `pocket` (None: the Memory Pocket, argument left out) and returns the reply.
    fn remember(
        &mut self,
        pocket: Option<&str>,
        form: &str,
        title: &str,
        desc: &str,
        targets: &[u64],
    ) -> (bool, String) {
        let edges: Vec<Value> = targets.iter().map(|t| json!({"to": t})).collect();
        let mut args =
            json!({"title":title,"desc":desc,"form":form,"edges":edges,"confirmed":true});
        if let Some(p) = pocket {
            args["pocket"] = json!(p);
        }
        self.tool("remember", args)
    }

    fn remember_ok(
        &mut self,
        pocket: Option<&str>,
        form: &str,
        title: &str,
        desc: &str,
        targets: &[u64],
    ) -> Value {
        let (is_error, text) = self.remember(pocket, form, title, desc, targets);
        assert!(!is_error, "remember failed: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn search(&mut self, pocket: Option<&str>, query: &str) -> (bool, String) {
        let mut args = json!({"query":query});
        if let Some(p) = pocket {
            args["pocket"] = json!(p);
        }
        self.tool("search", args)
    }

    fn inspect(&mut self, pocket: Option<&str>, id: u64) -> (bool, String) {
        let mut args = json!({"id":id});
        if let Some(p) = pocket {
            args["pocket"] = json!(p);
        }
        self.tool("inspect", args)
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
        "memb-pockets-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

/// The ids an outline lists (direct hits and related nodes).
fn ids_of(text: &str) -> Vec<u64> {
    text.lines()
        .filter_map(|l| l.strip_prefix('#'))
        .filter_map(|l| l.split(' ').next()?.parse().ok())
        .collect()
}

/// A loopback stand-in for an embedding server (`POST /embedding`), as in tests/search_flags.rs.
fn fake_embedding_server() -> (u16, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        while !flag.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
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
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if request.len() >= split + 4 + length {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&request).into_owned();
            let body: Value = text
                .split("\r\n\r\n")
                .nth(1)
                .and_then(|b| serde_json::from_str(b).ok())
                .unwrap_or_default();
            let content = body["content"].as_str().unwrap_or("").to_lowercase();
            let mut v = vec![0f32; 64];
            for word in content
                .split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
            {
                let bucket = word
                    .bytes()
                    .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
                    % 64;
                v[bucket as usize] += 1.0;
            }
            if v.iter().all(|x| *x == 0.0) {
                v[0] = 1.0;
            }
            let reply = json!({"embedding": v}).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
        }
    });
    (port, stop)
}

/// A port nothing listens on.
fn closed_port() -> u16 {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn a_custom_pocket_is_siloed_and_numbers_and_names_its_own_nodes() {
    let root = temp_root("silo");
    Store::create_pocket(&root, "lab", "Lab", "scratch", &ALL).unwrap();
    let mut c = Client::start(&root);
    let m = c.remember_ok(
        None,
        "topic",
        "Shared words",
        "marsupials of australia",
        &[],
    );
    assert_eq!(
        (m["node"]["id"].as_u64(), m["node"]["pocket"].as_str()),
        (Some(1), Some("memory"))
    );
    let l = c.remember_ok(Some("lab"), "topic", "Lab only topic", "quokka notes", &[]);
    assert_eq!(
        (l["node"]["id"].as_u64(), l["node"]["pocket"].as_str()),
        (Some(1), Some("lab")),
        "ids are per pocket and replies name the pocket"
    );
    // search: each pocket sees only its own nodes, and the outline names the pocket searched
    let (err, in_lab) = c.search(Some("lab"), "quokka");
    assert!(
        !err && in_lab.contains("pocket lab") && ids_of(&in_lab) == vec![1],
        "{in_lab}"
    );
    let (err, none) = c.search(Some("lab"), "marsupials");
    assert!(!err && ids_of(&none).is_empty(), "{none}");
    assert_eq!(
        none,
        "0 nodes match in pocket lab. The pocket holds 1 active node."
    );
    let (err, none) = c.search(None, "quokka");
    assert!(
        !err && ids_of(&none).is_empty() && none.contains("pocket memory"),
        "{none}"
    );
    let (err, same) = c.search(Some("memory"), "marsupials");
    assert!(
        !err && ids_of(&same) == vec![1] && same.contains("pocket memory"),
        "{same}"
    );
    // inspect: the same id is a different node in each pocket
    let (_, a) = c.inspect(Some("lab"), 1);
    let (_, b) = c.inspect(None, 1);
    assert!(
        a.contains("Lab only topic") && b.contains("Shared words"),
        "{a} {b}"
    );
    // an edge never crosses pockets: memory has ids 1..3, lab only has 1
    c.remember_ok(None, "topic", "Second memory topic", "x", &[]);
    c.remember_ok(None, "topic", "Third memory topic", "y", &[]);
    let (err, refused) = c.remember(Some("lab"), "fact", "A lab fact", "about something", &[3]);
    assert!(
        err && refused.contains("edge target does not refer to an existing node"),
        "{refused}"
    );
    // update, supersede-shaped and retract work inside the pocket
    let (err, updated) = c.tool(
        "update",
        json!({"id":1,"title":"Lab topic renamed","pocket":"lab","confirmed":true}),
    );
    assert!(
        !err && updated.contains("Lab topic renamed") && updated.contains("\"pocket\":\"lab\""),
        "{updated}"
    );
    let (err, _) = c.tool("retract", json!({"id":1,"pocket":"lab","confirmed":true}));
    assert!(!err);
    let (_, still) = c.inspect(None, 1);
    assert!(
        still.contains("Shared words") && still.contains("\"status\":\"active\""),
        "the memory node was untouched: {still}"
    );
    drop(c);
    // the pocket's node is in its own file and never in memory.redb
    assert!(Store::open(&root)
        .unwrap()
        .load_all_nodes()
        .unwrap()
        .values()
        .all(|n| n.pocket == "memory"));
    assert_eq!(
        Store::open_pocket(&root, "lab")
            .unwrap()
            .0
            .load_all_nodes()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_refused_pocket_gets_a_fixed_sentence_creates_nothing_and_names_no_path() {
    let root = temp_root("refused");
    let mut c = Client::start(&root);
    let root_text = root.to_string_lossy().to_string();
    let cases: [(Value, &str); 4] = [
        (json!("projct-x"), "no such pocket: use \"memory\", \"Handbook\" (with a capital) or the id of an existing pocket"),
        (json!("default"), "no such pocket: use \"memory\", \"Handbook\" (with a capital) or the id of an existing pocket"),
        (json!("Bad Id"), "pocket must be \"memory\" or the id of a pocket (a to z, 0 to 9 and -, starting with a letter, 32 characters at most)"),
        (json!("../x"), "pocket must be \"memory\" or the id of a pocket (a to z, 0 to 9 and -, starting with a letter, 32 characters at most)"),
    ];
    for (pocket, sentence) in cases {
        for (tool, args) in [
            ("search", json!({"query":"x","pocket":pocket})),
            ("inspect", json!({"id":1,"pocket":pocket})),
            (
                "remember",
                json!({"title":"t","desc":"d","form":"topic","edges":[],"pocket":pocket,"confirmed":true}),
            ),
        ] {
            let (is_error, text) = c.tool(tool, args);
            assert!(is_error && text == sentence, "{tool} {pocket}: {text}");
            assert!(
                !text.contains(&root_text) && !text.contains("AppData"),
                "{text}"
            );
        }
    }
    assert!(
        !root.join("pockets").exists(),
        "a refused pocket must not create anything"
    );
    // a pocket that is not a string is an argument error that says what the tool needs
    let (is_error, text) = c.tool("search", json!({"query":"x","pocket":7}));
    assert!(is_error && text.contains("\"pocket\""), "{text}");
    // the curator and scroll tools have no pocket argument
    let (is_error, text) = c.tool("scroll_chunk_read", json!({"chunk_id":"a","pocket":"lab"}));
    assert!(is_error, "{text}");
}

#[test]
fn attached_forms_the_mode_and_the_switch_are_enforced_through_the_tools() {
    let root = temp_root("rules");
    Store::create_pocket(&root, "lab", "Lab", "", &["topic"]).unwrap();
    let mut c = Client::start(&root);
    let t = c.remember_ok(Some("lab"), "topic", "A topic", "text", &[]);
    let id = t["node"]["id"].as_u64().unwrap();
    let (err, text) = c.remember(Some("lab"), "fact", "A fact", "text", &[id]);
    assert!(
        err && text == "that form is not attached to this pocket",
        "{text}"
    );
    Store::update_pocket_meta(&root, "lab", |m| m.mode = PocketMode::ReadOnly).unwrap();
    let (err, text) = c.remember(Some("lab"), "topic", "Another", "text", &[]);
    assert!(err && text == "that pocket is read-only", "{text}");
    let (err, text) = c.tool(
        "update",
        json!({"id":id,"title":"New","pocket":"lab","confirmed":true}),
    );
    assert!(err && text == "that pocket is read-only", "{text}");
    let (err, text) = c.search(Some("lab"), "topic");
    assert!(
        !err && ids_of(&text) == vec![id],
        "a read-only pocket still reads: {text}"
    );
    Store::update_pocket_meta(&root, "lab", |m| m.enabled = false).unwrap();
    for (tool, args) in [
        ("search", json!({"query":"topic","pocket":"lab"})),
        ("inspect", json!({"id":id,"pocket":"lab"})),
        (
            "remember",
            json!({"title":"t","desc":"d","form":"topic","edges":[],"pocket":"lab","confirmed":true}),
        ),
    ] {
        let (err, text) = c.tool(tool, args);
        assert!(
            err && text == "that pocket is switched off",
            "{tool}: {text}"
        );
    }
    // the Memory Pocket is unaffected by any of it
    let (err, _) = c.remember(None, "topic", "Memory topic", "text", &[]);
    assert!(!err);
}

#[test]
fn tools_list_offers_an_optional_pocket_on_the_node_tools_only() {
    let root = temp_root("schema");
    let mut c = Client::start(&root);
    let list = c.rpc("tools/list", json!({}));
    for tool in list["result"]["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        let has = tool["inputSchema"]["properties"].get("pocket").is_some();
        let node_tool = [
            "remember",
            "search",
            "inspect",
            "update",
            "supersede",
            "retract",
        ]
        .contains(&name);
        assert_eq!(has, node_tool, "{name}");
        if has {
            assert!(
                !tool["inputSchema"]["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r == "pocket"),
                "{name}: pocket is optional"
            );
        }
    }
}

/// How many document vectors a store has cached, and whether one given text has its vector.
fn cached_vectors(store: &Store, tag: &str, title: &str, desc: &str) -> (usize, bool) {
    let key = memb_embed::document_key(tag, title, desc);
    store
        .with_db(|db| {
            let count = memb_embed::index_status(db)?.cached_vectors;
            let has = memb_embed::get_document_vectors(db, &[key])?.contains_key(&key);
            Ok((count, has))
        })
        .unwrap()
}

#[test]
fn a_written_node_is_embedded_right_away_in_every_pocket_when_the_backend_answers() {
    let root = temp_root("embed-up");
    Store::create_pocket(&root, "lab", "Lab", "", &ALL).unwrap();
    let (port, stop) = fake_embedding_server();
    let port_text = port.to_string();
    let extra = [
        ("MEMB_EMBED_PORT", port_text.as_str()),
        ("MEMB_EMBED_MODEL_ID", "fake-model"),
    ];
    let mut c = Client::start_with(&root, false, &extra);
    let tag = memb_rag::server_tag("fake-model", None);
    let started = Instant::now();
    let m = c.remember_ok(None, "topic", "Marsupial anatomy", "pouches and joeys", &[]);
    let l = c.remember_ok(
        Some("lab"),
        "topic",
        "Quokka anatomy",
        "small smiling marsupial",
        &[],
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "writes waited too long"
    );
    for reply in [&m, &l] {
        assert!(
            reply.get("notice").is_none(),
            "an embedded write carries no notice: {reply}"
        );
        assert_eq!(
            reply.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["node"],
            "{reply}"
        );
    }
    // a fact is embedded under its indexed text (description plus the words of its own edges)
    let topic = l["node"]["id"].as_u64().unwrap();
    let f = c.remember_ok(
        Some("lab"),
        "fact",
        "Quokkas smile",
        "they look happy",
        &[topic],
    );
    assert!(f.get("notice").is_none(), "{f}");
    drop(c);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let memory = Store::open(&root).unwrap();
    let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
    assert_eq!(
        cached_vectors(&memory, &tag, "Marsupial anatomy", "pouches and joeys"),
        (1, true),
        "memory vector"
    );
    let (count, has) = cached_vectors(&lab, &tag, "Quokka anatomy", "small smiling marsupial");
    assert!(
        has && count == 2,
        "the lab topic and fact have their own vectors in the lab file: {count} {has}"
    );
    let all = lab.load_all_nodes().unwrap();
    let fact = &all[&f["node"]["id"].as_u64().unwrap()];
    let indexed = memb_rag::edges::indexed_desc(&all, fact);
    assert_ne!(
        indexed, fact.desc,
        "the fact has edge words in its indexed text"
    );
    assert!(
        cached_vectors(&lab, &tag, &fact.title, &indexed).1,
        "the fact is cached under its indexed text"
    );
}

#[test]
fn a_write_still_succeeds_when_the_backend_is_down_and_says_the_node_is_pending() {
    let root = temp_root("embed-down");
    Store::create_pocket(&root, "lab", "Lab", "", &ALL).unwrap();
    let port_text = closed_port().to_string();
    let extra = [
        ("MEMB_EMBED_PORT", port_text.as_str()),
        ("MEMB_EMBED_MODEL_ID", "fake-model"),
    ];
    let mut c = Client::start_with(&root, false, &extra);
    let notice = "saved; it will be searchable by meaning once the embedding backend answers";
    let started = Instant::now();
    let m = c.remember_ok(None, "topic", "Offline memory node", "kept anyway", &[]);
    let l = c.remember_ok(Some("lab"), "topic", "Offline lab node", "kept anyway", &[]);
    assert!(
        started.elapsed() < Duration::from_secs(25),
        "a down backend must not hold a write: {:?}",
        started.elapsed()
    );
    assert_eq!(m["notice"], notice, "{m}");
    assert_eq!(l["notice"], notice, "{l}");
    let id = l["node"]["id"].as_u64().unwrap();
    let (err, text) = c.inspect(Some("lab"), id);
    assert!(!err && text.contains("Offline lab node"), "{text}");
    // update and supersede carry the same notice
    let (err, text) = c.tool(
        "update",
        json!({"id":id,"desc":"changed","pocket":"lab","confirmed":true}),
    );
    assert!(!err && text.contains(notice), "{text}");
    let (err, text) = c.search(Some("lab"), "offline");
    assert!(
        !err && ids_of(&text) == vec![id],
        "keyword search still finds a pending node: {text}"
    );
}

#[test]
fn with_no_backend_configured_a_write_reply_is_exactly_what_it_was() {
    let root = temp_root("embed-none");
    Store::create_pocket(&root, "lab", "Lab", "", &ALL).unwrap();
    let mut c = Client::start(&root); // MEMB_EMBED_DISABLE=1: nothing is pending, nothing will fill
    for pocket in [None, Some("lab")] {
        let reply = c.remember_ok(pocket, "topic", "No backend", "plain write", &[]);
        assert_eq!(
            reply.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["node"],
            "{reply}"
        );
    }
}
