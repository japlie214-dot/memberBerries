//! What a caller of the MCP server is told when a tool call fails (T060): every reply must say
//! what kind of failure it was, and none may echo a path, node text, the queried text or a
//! credential. Everything runs against a temporary data folder.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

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
        let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
        for (key, value) in extra {
            command.env(key, value);
        }
        if embeddings_off {
            command.env("MEMB_EMBED_DISABLE", "1");
        } else {
            command.env_remove("MEMB_EMBED_DISABLE");
        }
        let mut child = command
            .arg("mcp")
            .env("MEMB_DATA_DIR", root)
            .env("MEMB_SCROLL_CAPTURE", "0")
            .env("MEMB_NO_FIRST_RUN", "1")
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_NO_TASK_START", "1")
            .env("MEMB_DAEMON_TASK_NAME", "MemberBerriesDaemon-test-errors")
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

    /// A `tools/call` with exactly these params (so `arguments` can be left out entirely).
    fn call_raw(&mut self, params: Value) -> (bool, String) {
        let result = self.rpc("tools/call", params);
        let r = &result["result"];
        (
            r["isError"].as_bool().unwrap(),
            r["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    }

    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        self.call_raw(json!({"name":name,"arguments":args}))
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
        "memb-errors-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

fn log_text(root: &Path) -> String {
    fs::read_to_string(root.join("memb.log")).unwrap_or_default()
}

/// Prints every error reply for the evidence file: `cargo test -p memb --test errors -- --ignored --nocapture`.
#[test]
#[ignore = "prints the replies for the evidence; run by hand with --nocapture"]
fn probe_prints_every_reply() {
    let root = temp_root("probe");
    let mut c = Client::start(&root);
    let secret = "AKIAIOSFODNN7EXAMPLE";
    let cases: Vec<(&str, Value)> = vec![
        ("search with no arguments key", json!({"name":"search"})),
        (
            "search with null arguments",
            json!({"name":"search","arguments":null}),
        ),
        (
            "search with empty object",
            json!({"name":"search","arguments":{}}),
        ),
        (
            "search with a number as query",
            json!({"name":"search","arguments":{"query":5}}),
        ),
        (
            "search with an extra field",
            json!({"name":"search","arguments":{"query":"x","extra":1}}),
        ),
        (
            "inspect missing node",
            json!({"name":"inspect","arguments":{"id":9999}}),
        ),
        (
            "inspect without id",
            json!({"name":"inspect","arguments":{}}),
        ),
        (
            "update missing node",
            json!({"name":"update","arguments":{"id":9999,"title":"t","confirmed":true}}),
        ),
        (
            "retract missing node",
            json!({"name":"retract","arguments":{"id":9999,"confirmed":true}}),
        ),
        (
            "retract without confirmation",
            json!({"name":"retract","arguments":{"id":1}}),
        ),
        (
            "remember with a missing field",
            json!({"name":"remember","arguments":{"title":"t","confirmed":true}}),
        ),
        (
            "remember with a wrong kind",
            json!({"name":"remember","arguments":{"title":"t","desc":"d","form":"bogus","confirmed":true}}),
        ),
        (
            "search with a secret as query",
            json!({"name":"search","arguments":{"query":secret,"extra":1}}),
        ),
    ];
    for (label, params) in cases {
        let (is_error, text) = c.call_raw(params);
        println!("{label:40} isError={is_error} reply={text}");
    }
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

/// Store faults, printed for the evidence (held lock, damaged store file).
#[test]
#[ignore = "prints the replies for the evidence; run by hand with --nocapture"]
fn probe_prints_store_fault_replies() {
    let root = temp_root("probe-lock");
    let mut c = Client::start(&root);
    let (e, _) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(!e);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("store.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let started = std::time::Instant::now();
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    println!(
        "held lock, search                        isError={is_error} after {:?} reply={text}",
        started.elapsed()
    );
    println!("  memb.log: {:?}", log_text(&root));
    drop(lock);
    drop(c);
    let _ = fs::remove_dir_all(&root);

    let root = temp_root("probe-damaged");
    let mut c = Client::start(&root);
    let (e, _) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(!e);
    fs::write(root.join("memory.redb"), vec![0x5au8; 70_000]).unwrap();
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    println!("damaged store, search                    isError={is_error} reply={text}");
    println!("  memb.log: {:?}", log_text(&root));
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------------------------
// The behaviour T060 promises, as assertions.

#[test]
fn a_tool_called_without_arguments_or_with_the_wrong_shape_names_its_rule() {
    let root = temp_root("shape");
    let mut c = Client::start(&root);
    // (tool, words the rule must contain)
    let cases: &[(&str, &str)] = &[
        ("search", "\"query\""),
        ("inspect", "\"id\""),
        ("remember", "\"title\", \"desc\", \"form\""),
        ("update", "\"id\""),
        ("supersede", "\"claim\""),
        ("retract", "\"confirmed\": true"),
        ("scroll_chunk_read", "\"chunk_id\""),
    ];
    for (tool, words) in cases {
        // no `arguments` key at all, null and a wrong type
        for params in [
            json!({"name":tool}),
            json!({"name":tool,"arguments":null}),
            json!({"name":tool,"arguments":[]}),
        ] {
            let (is_error, text) = c.call_raw(params);
            assert!(is_error, "{tool}");
            assert!(text.starts_with(&format!("{tool} needs")), "{tool}: {text}");
            assert!(text.contains(words), "{tool}: {text}");
            assert!(
                !text.contains("invalid or extra arguments")
                    && !text.contains("local memory operation failed"),
                "{tool}: {text}"
            );
        }
    }
    let (is_error, text) = c.tool("search", json!({"query":5}));
    assert!(is_error && text.contains("\"query\""), "{text}");
    let (is_error, text) = c.tool("search", json!({"query":"x","extra":1}));
    assert!(is_error && text.contains("\"query\""), "{text}");
    let (is_error, text) = c.tool("remember", json!({"title":"t","confirmed":true}));
    assert!(
        is_error && text.contains("\"title\", \"desc\", \"form\""),
        "{text}"
    );
    let (is_error, text) = c.tool("retract", json!({"id":"one","confirmed":true}));
    assert!(is_error && text.starts_with("retract needs"), "{text}");
    // a caller's mistake is never a fault: nothing is logged
    assert_eq!(log_text(&root), "");
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_missing_or_inactive_node_says_so() {
    let root = temp_root("notfound");
    let mut c = Client::start(&root);
    for (tool, args) in [
        ("update", json!({"id":9999,"title":"t","confirmed":true})),
        ("retract", json!({"id":9999,"confirmed":true})),
    ] {
        let (is_error, text) = c.tool(tool, args);
        assert!(is_error, "{tool}");
        assert!(
            text.contains("was not found") && text.contains("search or inspect"),
            "{tool}: {text}"
        );
    }
    // a retracted node cannot be updated
    let (e, text) = c.tool(
        "remember",
        json!({"title":"Gone","desc":"will be retracted","form":"topic","confirmed":true}),
    );
    assert!(!e, "{text}");
    let id = serde_json::from_str::<Value>(&text).unwrap()["node"]["id"]
        .as_u64()
        .unwrap();
    let (e, _) = c.tool("retract", json!({"id":id,"confirmed":true}));
    assert!(!e);
    let (is_error, text) = c.tool("update", json!({"id":id,"title":"Back","confirmed":true}));
    assert!(
        is_error && text.contains("not active") && text.contains("retracted or superseded"),
        "{text}"
    );
    assert_eq!(log_text(&root), "", "caller mistakes are not logged");
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_store_held_by_another_process_is_reported_busy_and_logged() {
    let root = temp_root("busy");
    let mut c = Client::start(&root);
    let (e, _) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(!e);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("store.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    assert!(is_error);
    assert!(
        text.contains("busy") && text.contains("retry the same call"),
        "{text}"
    );
    assert!(!text.contains("local memory operation failed"), "{text}");
    let log = log_text(&root);
    assert!(
        log.contains(" search busy timed out waiting for OS lock"),
        "{log}"
    );
    drop(lock);
    // the same call works once the lock is released
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    assert!(!is_error, "{text}");
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_damaged_store_file_is_reported_damaged_and_logged() {
    let root = temp_root("damaged");
    let mut c = Client::start(&root);
    let (e, _) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(!e);
    fs::write(root.join("memory.redb"), vec![0x5au8; 70_000]).unwrap();
    for (tool, args) in [
        ("search", json!({"query":"alpha"})),
        (
            "remember",
            json!({"title":"Third","desc":"gamma","form":"topic","confirmed":true}),
        ),
    ] {
        let (is_error, text) = c.tool(tool, args);
        assert!(is_error, "{tool}");
        assert!(
            text.contains("damaged or inconsistent") && text.contains("memb doctor"),
            "{tool}: {text}"
        );
    }
    let log = log_text(&root);
    assert!(log.contains(" search damaged open redb"), "{log}");
    assert!(log.contains(" remember damaged open redb"), "{log}");
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_blocked_lock_path_is_reported_as_a_data_folder_problem() {
    let root = temp_root("folder");
    let mut c = Client::start(&root);
    let (e, _) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(!e);
    let _ = fs::remove_file(root.join("store.lock"));
    fs::create_dir(root.join("store.lock")).unwrap();
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    assert!(is_error);
    assert!(
        text.contains("cannot use its data folder") && text.contains("memb doctor"),
        "{text}"
    );
    assert!(
        log_text(&root).contains(" search data-folder open lock file"),
        "{}",
        log_text(&root)
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

/// Every failing call, with distinctive text in every place a caller can put text: no reply and
/// no log line may contain the temporary folder, a path from the machine, the queried text, the
/// node text or a credential-shaped string.
#[test]
fn no_error_reply_or_log_line_echoes_a_path_node_text_a_query_or_a_credential() {
    let root = temp_root("privacy");
    let root_text = root.to_string_lossy().to_string();
    let secret = "AKIAIOSFODNN7EXAMPLE";
    let node_text = "ZEBRA-PRIVATE-NODE-TEXT-4711";
    let query_text = "QUOKKA-PRIVATE-QUERY-9182";
    let mut c = Client::start(&root);
    let (e, _) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(!e);
    let mut replies: Vec<(String, String)> = Vec::new();
    let mut run = |c: &mut Client, label: &str, params: Value| {
        let (_, text) = c.call_raw(params);
        replies.push((label.to_string(), text));
    };
    // caller mistakes carrying private text
    run(
        &mut c,
        "search extra",
        json!({"name":"search","arguments":{"query":query_text,"extra":secret}}),
    );
    run(
        &mut c,
        "search number",
        json!({"name":"search","arguments":{"query":5,"node":node_text}}),
    );
    run(
        &mut c,
        "remember bad kind",
        json!({"name":"remember","arguments":{"title":node_text,"desc":node_text,"form":secret,"confirmed":true}}),
    );
    run(
        &mut c,
        "remember extra field",
        json!({"name":"remember","arguments":{"title":node_text,"desc":node_text,"form":"topic","confirmed":true,"x":query_text}}),
    );
    run(
        &mut c,
        "remember secret body",
        json!({"name":"remember","arguments":{"title":"t","desc":format!("key {secret} {node_text}"),"form":"topic","confirmed":true}}),
    );
    run(
        &mut c,
        "remember bad properties",
        json!({"name":"remember","arguments":{"title":"t","desc":node_text,"form":"topic","properties":[query_text],"confirmed":true}}),
    );
    run(
        &mut c,
        "update missing",
        json!({"name":"update","arguments":{"id":9999,"title":node_text,"desc":node_text,"confirmed":true}}),
    );
    run(
        &mut c,
        "retract text id",
        json!({"name":"retract","arguments":{"id":node_text,"confirmed":true}}),
    );
    run(
        &mut c,
        "inspect text id",
        json!({"name":"inspect","arguments":{"id":query_text}}),
    );
    // faults: held lock, damaged file (the log records their technical text, which has the path)
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("store.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    run(
        &mut c,
        "busy search",
        json!({"name":"search","arguments":{"query":query_text}}),
    );
    run(
        &mut c,
        "busy remember",
        json!({"name":"remember","arguments":{"title":node_text,"desc":node_text,"form":"topic","confirmed":true}}),
    );
    drop(lock);
    fs::write(root.join("memory.redb"), vec![0x5au8; 70_000]).unwrap();
    run(
        &mut c,
        "damaged search",
        json!({"name":"search","arguments":{"query":query_text}}),
    );
    run(
        &mut c,
        "damaged remember",
        json!({"name":"remember","arguments":{"title":node_text,"desc":node_text,"form":"topic","confirmed":true}}),
    );
    drop(c);
    let log = log_text(&root);
    assert!(!log.is_empty(), "the faults were logged");
    for (label, text) in &replies {
        for private in [
            secret,
            node_text,
            query_text,
            root_text.as_str(),
            "memb-errors-privacy",
            "AppData",
            "C:\\",
            "C:/",
        ] {
            assert!(
                !text.contains(private),
                "{label} echoes {private:?}: {text}"
            );
        }
    }
    for private in [secret, node_text, query_text] {
        assert!(!log.contains(private), "the log holds {private:?}: {log}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_search_still_answers_when_the_embedding_model_is_unavailable() {
    let root = temp_root("noembed");
    let missing = root.join("no-such-model-folder");
    let mut c = Client::start_with(
        &root,
        false,
        &[
            ("MEMB_GEMMA_MODEL_DIR", missing.to_str().unwrap()),
            ("MEMB_EMBED_PORT", "0"),
            ("MEMB_EMBED_SERVICE", "0"),
        ],
    );
    let (e, _) = c.tool(
        "remember",
        json!({"title":"Quokka facts","desc":"a small marsupial","form":"topic","confirmed":true}),
    );
    assert!(!e);
    let (is_error, text) = c.tool("search", json!({"query":"quokka"}));
    assert!(!is_error, "search failed: {text}");
    assert_eq!(
        text.lines().filter(|l| l.starts_with('#')).count(),
        1,
        "{text}"
    );
    // the answer is flagged as keyword-only, with a fixed sentence that carries no path or detail
    let notice = text
        .lines()
        .next()
        .unwrap()
        .strip_prefix("PARTIAL · ")
        .expect("a keyword-only answer opens with a PARTIAL line");
    assert!(notice.contains("keyword matching only"), "{notice}");
    assert!(
        !notice.contains(&*root.to_string_lossy())
            && !notice.contains("no-such-model-folder")
            && !notice.contains("AppData"),
        "{notice}"
    );
    assert_eq!(log_text(&root), "", "a missing model is not a fault");
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------------------------
// F1: the keyword-only notice; F4: a store that cannot be opened at launch.

/// A loopback stand-in for an embedding server (`POST /embedding`): it "embeds" a text by hashing
/// its words into 64 buckets, so related texts get similar vectors. Dropping the returned handle's
/// `stop` flag makes it refuse (the listener is closed when the thread ends).
fn fake_embedding_server() -> (u16, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::io::Read;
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
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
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

#[test]
fn a_search_has_no_keyword_only_notice_when_the_embedding_backend_answers_and_has_one_when_it_does_not(
) {
    let root = temp_root("hybrid-notice");
    let (port, stop) = fake_embedding_server();
    let port_text = port.to_string();
    let mut c = Client::start_with(
        &root,
        false,
        &[
            ("MEMB_EMBED_PORT", &port_text),
            ("MEMB_EMBED_MODEL_ID", "test-model"),
        ],
    );
    let (e, _) = c.tool(
        "remember",
        json!({"title":"Quokka facts","desc":"a small marsupial","form":"topic","confirmed":true}),
    );
    assert!(!e);
    // normal hybrid search: the backend answers, no notice
    let (is_error, text) = c.tool("search", json!({"query":"quokka marsupial"}));
    assert!(!is_error, "{text}");
    assert_eq!(
        text.lines().filter(|l| l.starts_with('#')).count(),
        1,
        "{text}"
    );
    // (embed_pending may be raised while the background build runs; that is not the keyword-only notice)
    assert!(
        !text.contains("the embedding backend did not answer"),
        "a search that used the backend must not carry the notice: {text}"
    );
    // the backend goes away: the same search is answered by keywords and says so (a new query,
    // so that no cached query vector hides the failure)
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (is_error, text) = c.tool("search", json!({"query":"small quokka"}));
    assert!(!is_error, "{text}");
    assert_eq!(
        text.lines().filter(|l| l.starts_with('#')).count(),
        1,
        "{text}"
    );
    assert!(
        text.lines()
            .next()
            .is_some_and(|n| n.starts_with("PARTIAL · keyword matching only")),
        "{text}"
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_search_with_embeddings_switched_off_on_purpose_has_no_notice() {
    let root = temp_root("disabled-notice");
    let mut c = Client::start(&root); // start() sets MEMB_EMBED_DISABLE=1
    let (e, _) = c.tool(
        "remember",
        json!({"title":"Quokka facts","desc":"a small marsupial","form":"topic","confirmed":true}),
    );
    assert!(!e);
    let (is_error, text) = c.tool("search", json!({"query":"quokka"}));
    assert!(!is_error, "{text}");
    assert!(
        !text.contains("PARTIAL") && text.lines().any(|l| l.starts_with('#')),
        "{text}"
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

/// Sentences a failed launch may answer with (the prefix of each is enough to tell them apart).
const BUSY: &str = "memb's store is busy";
const FOLDER: &str = "memb cannot use its data folder";
const DAMAGED: &str = "memb's store file looks damaged";

#[test]
fn a_store_held_at_launch_gives_the_busy_sentence_logs_it_and_recovers_when_released() {
    let root = temp_root("launch-busy");
    let root_text = root.to_string_lossy().to_string();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("store.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    // the server cannot open the store (it waits 3 s for the lock) but still starts and answers
    let mut c = Client::start(&root);
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    assert!(
        is_error && text.starts_with(BUSY) && text.contains("retry the same call"),
        "{text}"
    );
    assert!(
        !text.contains(&root_text)
            && !text.contains("AppData")
            && !text.contains("invalid startup configuration"),
        "{text}"
    );
    let (is_error, text) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(is_error && text.starts_with(BUSY), "{text}");
    // the protocol keeps working while the store is unavailable
    let listed = c.rpc("tools/list", json!({}));
    assert!(
        listed["result"]["tools"]
            .as_array()
            .is_some_and(|t| t.len() >= 8),
        "{listed}"
    );
    let log = log_text(&root);
    assert!(
        log.contains(" startup busy timed out waiting for OS lock"),
        "{log}"
    );
    assert!(
        log.contains(" search busy ") && log.contains(" remember busy "),
        "{log}"
    );
    assert!(
        !log.contains("alpha"),
        "no node text or query in the log: {log}"
    );
    // released: the next call opens the store and works, and so does everything after it
    drop(lock);
    let (is_error, text) = c.tool(
        "remember",
        json!({"title":"First","desc":"alpha","form":"topic","confirmed":true}),
    );
    assert!(!is_error, "{text}");
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    assert!(
        !is_error && text.lines().filter(|l| l.starts_with('#')).count() == 1,
        "{text}"
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_damaged_store_file_at_launch_gives_the_damaged_sentence_and_logs_it() {
    let root = temp_root("launch-damaged");
    let root_text = root.to_string_lossy().to_string();
    fs::write(root.join("memory.redb"), vec![0x5au8; 70_000]).unwrap();
    let mut c = Client::start(&root);
    for (tool, args) in [
        ("search", json!({"query":"alpha ZEBRA-PRIVATE-4711"})),
        (
            "remember",
            json!({"title":"ZEBRA-PRIVATE-4711","desc":"x","form":"topic","confirmed":true}),
        ),
    ] {
        let (is_error, text) = c.tool(tool, args);
        assert!(is_error && text.starts_with(DAMAGED), "{tool}: {text}");
        assert!(
            !text.contains(&root_text)
                && !text.contains("ZEBRA")
                && !text.contains("invalid startup configuration"),
            "{tool}: {text}"
        );
    }
    let log = log_text(&root);
    assert!(log.contains(" startup damaged open redb"), "{log}");
    assert!(
        !log.contains("ZEBRA"),
        "no query or node text in the log: {log}"
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_blocked_lock_path_at_launch_gives_the_data_folder_sentence_and_logs_it() {
    let root = temp_root("launch-folder");
    let root_text = root.to_string_lossy().to_string();
    fs::create_dir(root.join("store.lock")).unwrap();
    let mut c = Client::start(&root);
    let (is_error, text) = c.tool("search", json!({"query":"alpha"}));
    assert!(
        is_error && text.starts_with(FOLDER) && text.contains("memb doctor"),
        "{text}"
    );
    assert!(
        !text.contains(&root_text) && !text.contains("invalid startup configuration"),
        "{text}"
    );
    let log = log_text(&root);
    assert!(log.contains(" startup data-folder open lock file"), "{log}");
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_invalid_config_still_stops_the_server_with_a_message_on_stderr() {
    let root = temp_root("launch-config");
    fs::write(root.join("config.toml"), "this is = = not toml\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_memb"))
        .arg("mcp")
        .env("MEMB_DATA_DIR", &root)
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .env("MEMB_DAEMON_TASK_NAME", "MemberBerriesDaemon-test-errors")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("memb:"));
    let _ = fs::remove_dir_all(&root);
}
