//! T067 (P1): only the long-lived MCP server builds the vector index in the background. A hook
//! and a plain `memb search` answer from what is cached and never embed documents, even on a
//! store whose nodes declare edges (the edge recipe needs new vectors for them).
//!
//! A counting loopback embedding server stands in for the model: every POST /embedding counts.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use memb_core::{edges_to, Draft, Form};
use memb_store::Store;
use serde_json::{json, Value};

const NODES: usize = 24;

struct Fake {
    port: u16,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Fake {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (c, s) = (count.clone(), stop.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let c = c.clone();
                        std::thread::spawn(move || {
                            stream.set_nonblocking(false).unwrap();
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut reader = BufReader::new(stream.try_clone().unwrap());
                            let mut length = 0usize;
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                                    break;
                                }
                                if let Some(v) =
                                    line.to_ascii_lowercase().strip_prefix("content-length:")
                                {
                                    length = v.trim().parse().unwrap_or(0);
                                }
                            }
                            let mut body = vec![0u8; length];
                            let _ = reader.read_exact(&mut body);
                            c.fetch_add(1, Ordering::SeqCst);
                            let reply = r#"{"embedding":[1.0,0.0]}"#;
                            let _ = write!(
                                stream,
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                reply.len(),
                                reply
                            );
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
        });
        Self { port, count, stop }
    }
    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Env {
    root: PathBuf,
    data: PathBuf,
}

impl Env {
    /// A temp profile and a store whose facts each declare an edge to the topic.
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("memb-bgbuild-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let store = Store::open(&data).unwrap();
        let topic = store
            .remember(Draft {
                title: "Billing service".into(),
                desc: "handles invoices".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        for i in 0..NODES - 1 {
            store
                .remember(Draft {
                    title: format!("billing rule {i}"),
                    desc: format!("rule number {i} about invoices"),
                    form: Form::Fact,
                    edges: edges_to(&[topic.id]),
                    properties: BTreeMap::new(),
                })
                .unwrap();
        }
        assert_eq!(store.load_all_nodes().unwrap().len(), NODES);
        drop(store);
        Self { root, data }
    }
    fn command(&self, fake: &Fake) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
        c.env_clear()
            .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
            .env("USERPROFILE", &self.root)
            .env("HOME", &self.root)
            .env("LOCALAPPDATA", self.root.join("local"))
            .env("MEMB_DATA_DIR", &self.data)
            .env(
                "MEMB_DAEMON_TASK_NAME",
                format!("MemberBerriesDaemon-test-{}", std::process::id()),
            )
            .env("MEMB_EMBED_PORT", fake.port.to_string())
            .env("MEMB_EMBED_MODEL_ID", "bg-test-v1")
            .env("MEMB_RETRIEVAL_EDGE_TEXT", "1")
            .env("MEMB_SCROLL_CAPTURE", "0");
        c
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn search_cli(e: &Env, fake: &Fake) -> Value {
    let out = e
        .command(fake)
        .args([
            "search",
            "--json",
            "billing rule 3 rule number 3 about invoices",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn a_hook_and_a_plain_cli_search_never_embed_documents() {
    let e = Env::new("short");
    let fake = Fake::start();
    // Hooks do not search at all: nothing reaches the embedding server.
    let mut hook = e
        .command(&fake)
        .args(["hook", "prompt-submit", "--cli", "cc"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    hook.stdin
        .take()
        .unwrap()
        .write_all(
            json!({"session_id":"s1","prompt":"billing","cwd": e.root.to_str().unwrap()})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    assert!(hook.wait().unwrap().success());
    assert_eq!(fake.count(), 0, "a hook embedded something");
    // A CLI search embeds the query only (one request), however many nodes lack vectors, and
    // finds nodes by keywords meanwhile. Run it twice: the second must not have been helped by
    // a build the first started.
    for run in 1..=2 {
        let found = search_cli(&e, &fake);
        assert!(
            !found["hits"].as_array().unwrap().is_empty(),
            "keyword search still answers: {found}"
        );
        assert!(
            fake.count() <= run,
            "run {run}: {} embedding requests, more than one per query",
            fake.count()
        );
    }
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        fake.count() <= 2,
        "a build started in the background after the CLI exited: {}",
        fake.count()
    );
}

#[test]
fn the_mcp_server_builds_the_index_in_the_background() {
    let e = Env::new("mcp");
    let fake = Fake::start();
    let mut child = e
        .command(&fake)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut rpc = |id: u64, method: &str, params: Value| -> Value {
        if id == 0 {
            writeln!(input, "{}", json!({"jsonrpc":"2.0","method":method})).unwrap();
            return Value::Null;
        }
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    rpc(
        1,
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
    );
    rpc(0, "notifications/initialized", Value::Null);
    let reply = rpc(
        2,
        "tools/call",
        json!({"name":"search","arguments":{"query":"billing"}}),
    );
    assert_eq!(reply["result"]["isError"], json!(false), "{reply}");
    let deadline = Instant::now() + Duration::from_secs(30);
    while fake.count() < NODES && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let embedded = fake.count();
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        embedded >= NODES,
        "the server embedded {embedded} requests, expected the {NODES} nodes (plus the query)"
    );
}
