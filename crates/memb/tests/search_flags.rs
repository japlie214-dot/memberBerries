//! What a search reply says about its own completeness (T069), in the v1 reply shape (T071): the
//! outline opens with one `PARTIAL ·` line per raised flag, in the fixed order; the JSON
//! (`memb search --json`) has `partial` and `degraded` always present, with fixed flag names. Each flag is driven on the real binary against a temporary data
//! folder; nothing here touches a real store, task or daemon.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

const NAMES: [&str; 4] = [
    "embed_offline",
    "embed_pending",
    "edges_capped",
    "claims_capped",
];
/// The fixed sentence of each flag, in `NAMES` order.
const SENTENCES: [&str; 4] = [
    "keyword matching only: the embedding backend did not answer; nodes related in meaning may be missing.",
    "keyword matching only for some nodes: their embeddings are still being built; nodes related in meaning may be missing.",
    "the listing is full: arrows from listed nodes lead to nodes not listed; inspect an id to follow them.",
    "the listing is full: some facts here have claims not listed; inspect the fact to see them.",
];

fn base_command(root: &Path, embeddings_off: bool, extra: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
    for name in [
        "MEMB_NO_MEMORY",
        "MEMB_INTERNAL",
        "MEMB_IGNORE_DIRS",
        "MEMB_EMBED_PORT",
        "MEMB_EMBED_MODEL_ID",
        "MEMB_GEMMA_MODEL_DIR",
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
        .env(
            "MEMB_DAEMON_TASK_NAME",
            "MemberBerriesDaemon-test-searchflags",
        );
    command
}

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    /// The server's answer to `initialize`.
    init: Value,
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
            init: Value::Null,
        };
        c.init = c.rpc("initialize", json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}));
        assert_eq!(c.init["result"]["protocolVersion"], "2025-06-18");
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

    /// Saves a node (edges to `targets` with the form's default label) and returns its id.
    fn remember(&mut self, form: &str, title: &str, desc: &str, targets: &[u64]) -> u64 {
        let edges: Vec<Value> = targets.iter().map(|t| json!({"to": t})).collect();
        let (is_error, text) = self.tool(
            "remember",
            json!({"title":title,"desc":desc,"form":form,"edges":edges,"confirmed":true}),
        );
        assert!(!is_error, "remember failed: {text}");
        serde_json::from_str::<Value>(&text).unwrap()["node"]["id"]
            .as_u64()
            .unwrap()
    }

    /// The outline the search tool answers with.
    fn search(&mut self, query: &str) -> String {
        let (is_error, text) = self.tool("search", json!({"query":query}));
        assert!(!is_error, "search failed: {text}");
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
        "memb-flags-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

/// The flags of an outline: one `PARTIAL ·` line per raised flag, all before anything else, with
/// the fixed sentence of a known flag, in the fixed order. The outline carries no path.
fn flags_of(text: &str, root: &Path) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let partial: Vec<&str> = lines
        .iter()
        .take_while(|l| l.starts_with("PARTIAL · "))
        .map(|l| &l["PARTIAL · ".len()..])
        .collect();
    assert!(
        lines
            .iter()
            .skip(partial.len())
            .all(|l| !l.starts_with("PARTIAL")),
        "PARTIAL lines come first: {text}"
    );
    let flags: Vec<String> = partial
        .iter()
        .map(|sentence| {
            let i = SENTENCES
                .iter()
                .position(|s| s == sentence)
                .unwrap_or_else(|| panic!("unknown PARTIAL sentence {sentence}"));
            NAMES[i].to_string()
        })
        .collect();
    let positions: Vec<usize> = flags
        .iter()
        .map(|f| NAMES.iter().position(|n| n == f).unwrap())
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "flags are in the fixed order: {flags:?}"
    );
    assert!(
        !text.contains(&*root.to_string_lossy()) && !text.contains("AppData"),
        "{text}"
    );
    flags
}

/// The ids an outline lists (direct hits and related nodes).
fn ids_of(text: &str) -> Vec<u64> {
    text.lines()
        .filter_map(|l| l.strip_prefix('#'))
        .filter_map(|l| l.split(' ').next()?.parse().ok())
        .collect()
}

/// The shape of the JSON reply: `partial` and `degraded` always present, `partial` true exactly
/// when `degraded` is not empty, one notice per flag, only the fixed names in the fixed order.
fn degraded_of(reply: &Value, root: &Path) -> Vec<String> {
    assert!(
        reply["hits"].is_array() && reply["related"].is_array(),
        "{reply}"
    );
    assert!(
        reply.get("nodes").is_none() && reply.get("notice").is_none(),
        "renamed outright: {reply}"
    );
    let partial = reply["partial"]
        .as_bool()
        .unwrap_or_else(|| panic!("partial must always be present: {reply}"));
    let degraded: Vec<String> = reply["degraded"]
        .as_array()
        .unwrap_or_else(|| panic!("degraded must always be present: {reply}"))
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        partial,
        !degraded.is_empty(),
        "partial is true exactly when degraded is not empty: {reply}"
    );
    let positions: Vec<usize> = degraded
        .iter()
        .map(|d| {
            NAMES
                .iter()
                .position(|n| n == d)
                .unwrap_or_else(|| panic!("unknown flag {d}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "flags are in the fixed order: {degraded:?}"
    );
    let notices: Vec<&str> = reply["notices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        notices,
        positions.iter().map(|i| SENTENCES[*i]).collect::<Vec<_>>(),
        "{reply}"
    );
    let text = reply.to_string();
    assert!(
        !text.contains(&*root.to_string_lossy()) && !text.contains("AppData"),
        "{text}"
    );
    degraded
}

/// A loopback stand-in for an embedding server (`POST /embedding`), as in tests/errors.rs.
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

/// The edge layers of T067 off: the search as it was before them (the one-hop expansion path).
const EDGE_LAYERS_OFF: [(&str, &str); 3] = [
    ("MEMB_RETRIEVAL_EDGE_BOOST", "0"),
    ("MEMB_RETRIEVAL_EDGE_FILL", "0"),
    ("MEMB_RETRIEVAL_EDGE_TEXT", "false"),
];

/// One topic, one fact about it, and `claims` claims that cite the fact.
fn fact_with_claims(c: &mut Client, claims: usize) -> u64 {
    let topic = c.remember("topic", "Marsupials", "small animals of Australia", &[]);
    let fact = c.remember(
        "fact",
        "Quokkas live on islands",
        "quokkas are found on Rottnest island",
        &[topic],
    );
    for i in 0..claims {
        c.remember(
            "claim",
            &format!("Quokka sighting number {i}"),
            &format!("a ranger saw a quokka on day {i}"),
            &[fact],
        );
    }
    fact
}

#[test]
fn a_clean_search_says_partial_false_and_an_empty_degraded_list() {
    let root = temp_root("clean");
    let mut c = Client::start(&root); // embeddings switched off on purpose: not a degradation
    fact_with_claims(&mut c, 2);
    let reply = c.search("quokkas");
    assert!(!ids_of(&reply).is_empty(), "{reply}");
    assert_eq!(flags_of(&reply, &root), Vec::<String>::new());
    assert!(!reply.contains("PARTIAL"), "{reply}");
    // a search that finds nothing is still a complete answer, and says what the pocket holds
    let none = c.search("zzzunmatchedzzz");
    assert_eq!(flags_of(&none, &root), Vec::<String>::new());
    assert_eq!(
        none,
        "0 nodes match in pocket memory. The pocket holds 4 active nodes."
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_unreachable_embedding_backend_raises_embed_offline_and_keeps_the_fixed_notice() {
    let root = temp_root("offline");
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
    fact_with_claims(&mut c, 1);
    let reply = c.search("quokkas");
    assert_eq!(flags_of(&reply, &root), vec!["embed_offline"], "{reply}");
    assert!(
        reply
            .lines()
            .next()
            .unwrap()
            .contains("keyword matching only"),
        "the reason is read first: {reply}"
    );
    // under embed_offline every direct hit matched by keyword
    assert!(
        reply
            .lines()
            .any(|l| l.starts_with('#') && l.contains(" · keyword ")),
        "{reply}"
    );
    assert!(
        !reply.contains(" · meaning ") && !reply.contains(" · both "),
        "{reply}"
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nodes_without_a_current_vector_raise_embed_pending_until_the_background_build_finishes() {
    let root = temp_root("pending");
    let (port, stop) = fake_embedding_server();
    let port_text = port.to_string();
    let env = [
        ("MEMB_EMBED_PORT", port_text.as_str()),
        ("MEMB_EMBED_MODEL_ID", "test-model"),
    ];
    {
        // fill a store that declares edges, with the embedding layer off
        let mut c = Client::start(&root);
        fact_with_claims(&mut c, 3);
    }
    // `memb search` never builds an index (hooks and the CLI never do): no node has a vector yet,
    // so the reply says some are missing, on every call
    for _ in 0..2 {
        let out = base_command(&root, false, &env)
            .args(["search", "--json", "quokkas"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(degraded_of(&reply, &root), vec!["embed_pending"], "{reply}");
    }
    // the MCP server builds the index in the background: the flag goes away once it is done
    let mut c = Client::start_with(&root, false, &env);
    let mut last = String::new();
    let mut clean = false;
    for _ in 0..200 {
        last = c.search("quokkas");
        if flags_of(&last, &root).is_empty() {
            clean = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(clean, "the flag never cleared: {last}");
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_fact_with_more_claims_than_the_listing_holds_raises_claims_capped_on_both_paths() {
    for (tag, extra) in [
        ("claims-edges", &[][..]),
        ("claims-plain", &EDGE_LAYERS_OFF[..]),
    ] {
        let root = temp_root(tag);
        let mut c = Client::start_with(&root, true, extra);
        // the limit per fact is 4, and the listing has 8 slots (the fact, its topic and 6 claims
        // fit when the edge fill brings the claims in): 9 claims do not
        fact_with_claims(&mut c, 9);
        let reply = c.search("quokkas live islands");
        let degraded = flags_of(&reply, &root);
        assert!(
            degraded.contains(&"claims_capped".to_string()),
            "{tag}: {reply}"
        );
        // a fact whose claims all fit does not raise it
        let root2 = temp_root(&format!("{tag}-fit"));
        let mut c2 = Client::start_with(&root2, true, extra);
        fact_with_claims(&mut c2, 3);
        let reply = c2.search("quokkas live islands");
        assert!(
            !flags_of(&reply, &root2).contains(&"claims_capped".to_string()),
            "{tag}: {reply}"
        );
        drop((c, c2));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&root2);
    }
}

#[test]
fn claim_seeds_whose_parent_facts_do_not_fit_raise_edges_capped_on_both_paths() {
    for (tag, extra) in [
        ("edges-edges", &[][..]),
        ("edges-plain", &EDGE_LAYERS_OFF[..]),
    ] {
        let root = temp_root(tag);
        let mut c = Client::start_with(&root, true, extra);
        let topic = c.remember("topic", "Weather", "wind and rain", &[]);
        // six facts, one claim each; the query matches the claims only, so the five best seeds
        // are claims and their five parent facts need slots the listing (8) does not have
        for i in 0..6 {
            let fact = c.remember(
                "fact",
                &format!("Front number {i}"),
                &format!("a cold front passes on day {i}"),
                &[topic],
            );
            c.remember(
                "claim",
                &format!("Zephyr gust {i}"),
                &format!("a zephyr gust was measured on day {i}"),
                &[fact],
            );
        }
        let reply = c.search("zephyr gust measured");
        let degraded = flags_of(&reply, &root);
        assert!(
            degraded.contains(&"edges_capped".to_string()),
            "{tag}: {reply}"
        );
        // a single claim: its parent fits
        let root2 = temp_root(&format!("{tag}-fit"));
        let mut c2 = Client::start_with(&root2, true, extra);
        let topic = c2.remember("topic", "Weather", "wind and rain", &[]);
        let fact = c2.remember("fact", "Front number 0", "a cold front passes", &[topic]);
        c2.remember(
            "claim",
            "Zephyr gust 0",
            "a zephyr gust was measured",
            &[fact],
        );
        let reply = c2.search("zephyr gust measured");
        assert_eq!(
            flags_of(&reply, &root2),
            Vec::<String>::new(),
            "{tag}: {reply}"
        );
        drop((c, c2));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&root2);
    }
}

#[test]
fn the_cli_prints_the_outline_and_json_from_one_model_and_the_tool_description_names_every_flag() {
    let root = temp_root("cli");
    let tool_text;
    {
        let mut c = Client::start(&root);
        fact_with_claims(&mut c, 1);
        let listed = c.rpc("tools/list", json!({}));
        let tools = listed["result"]["tools"].as_array().unwrap();
        let search = tools.iter().find(|t| t["name"] == "search").unwrap();
        let description = search["description"].as_str().unwrap();
        for name in NAMES
            .iter()
            .chain(["PARTIAL", "DIRECT", "RELATED", "inspect"].iter())
        {
            assert!(
                description.contains(name),
                "the search description must name {name}: {description}"
            );
        }
        assert!(
            c.init["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("PARTIAL"),
            "{}",
            c.init
        );
        tool_text = c.search("quokkas");
    }
    let out = base_command(&root, true, &[])
        .args(["search", "quokkas"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        text.trim_end(),
        tool_text,
        "memb search prints what the tool answers"
    );
    for args in [
        ["search", "--json", "quokkas"],
        ["search", "quokkas", "--json"],
    ] {
        let out = base_command(&root, true, &[]).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(degraded_of(&reply, &root), Vec::<String>::new(), "{reply}");
        // the JSON and the outline list the same nodes and say the same counts
        let mut json_ids: Vec<u64> = reply["hits"]
            .as_array()
            .unwrap()
            .iter()
            .chain(reply["related"].as_array().unwrap())
            .map(|n| n["id"].as_u64().unwrap())
            .collect();
        let mut text_ids = ids_of(&tool_text);
        json_ids.sort_unstable();
        text_ids.sort_unstable();
        assert_eq!(json_ids, text_ids, "{reply} / {tool_text}");
        let header = tool_text.lines().next().unwrap();
        assert_eq!(
            header.replace(" in pocket memory", ""),
            reply["summary"].as_str().unwrap(),
            "{reply}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

/// The v1 reply (T071): direct hits with match, a relative score, an excerpt and labelled edges
/// both ways with peer titles; related nodes with the edge they hang off; no record boilerplate.
#[test]
fn the_outline_shows_direct_hits_with_edges_both_ways_and_related_nodes_with_via() {
    let root = temp_root("shape");
    let mut c = Client::start(&root);
    let topic = c.remember("topic", "Marsupials", "small animals of Australia", &[]);
    let fact = c.remember(
        "fact",
        "Quokkas live on islands",
        "quokkas are found on Rottnest island",
        &[topic],
    );
    let claim = c.remember(
        "claim",
        "A ranger counted them",
        "a ranger counted twelve on one walk",
        &[fact],
    );
    // "rottnest" is in the fact's own text only (a claim's edge words carry the fact's title)
    let text = c.search("rottnest");
    assert_eq!(flags_of(&text, &root), Vec::<String>::new());
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].starts_with(&format!("{} nodes in pocket memory: ", ids_of(&text).len())),
        "{text}"
    );
    let direct = lines
        .iter()
        .position(|l| *l == "DIRECT")
        .expect("a DIRECT section");
    let hit = lines[direct + 1];
    assert!(
        hit.starts_with(&format!(
            "#{fact} fact · Quokkas live on islands · keyword 1.00"
        )),
        "{text}"
    );
    assert_eq!(
        lines[direct + 2],
        "   quokkas are found on Rottnest island",
        "{text}"
    );
    assert_eq!(
        lines[direct + 3],
        format!("   → about #{topic} Marsupials  ← cites #{claim} A ranger counted them"),
        "{text}"
    );
    let related = lines
        .iter()
        .position(|l| *l == "RELATED")
        .expect("a RELATED section");
    let rel: Vec<&str> = lines[related + 1..].to_vec();
    assert!(
        rel.contains(&format!("#{topic} topic · Marsupials · ← about #{fact}").as_str()),
        "{text}"
    );
    assert!(
        rel.contains(&format!("#{claim} claim · A ranger counted them · → cites #{fact}").as_str()),
        "{text}"
    );
    for word in [
        "created_at",
        "updated_at",
        "form_version",
        "status",
        "properties",
        "supersedes",
        "{",
    ] {
        assert!(
            !text.contains(word),
            "{word} must not be in the outline: {text}"
        );
    }
    // inspect still returns the full record
    let (is_error, full) = c.tool("inspect", json!({"id": fact}));
    assert!(
        !is_error && full.contains("created_at_ms") && full.contains("form_version"),
        "{full}"
    );
    drop(c);
    let out = base_command(&root, true, &[])
        .args(["search", "--json", "rottnest"])
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(degraded_of(&reply, &root), Vec::<String>::new());
    assert_eq!(reply["pocket"], "memory");
    let h = &reply["hits"][0];
    assert_eq!(
        (h["id"].as_u64(), h["match"].as_str(), h["score"].as_f64()),
        (Some(fact), Some("keyword"), Some(1.0)),
        "{reply}"
    );
    assert_eq!(
        h["edges"][1],
        json!({"label":"cites","dir":"in","to":claim,"title":"A ranger counted them"})
    );
    let via: Vec<Value> = reply["related"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["via"].clone())
        .collect();
    assert!(
        via.contains(&json!({"id":fact,"label":"about","dir":"in"})),
        "{reply}"
    );
    for key in [
        "created_at_ms",
        "form_version",
        "\"status\"",
        "\"properties\"",
        "supersedes",
    ] {
        assert!(!reply.to_string().contains(key), "{key}: {reply}");
    }
    let _ = fs::remove_dir_all(&root);
}

/// An empty pocket says so and names the command that fills it.
#[test]
fn an_empty_pocket_says_it_holds_no_nodes_and_names_remember() {
    let root = temp_root("emptypocket");
    let mut c = Client::start(&root);
    assert_eq!(
        c.search("anything"),
        "0 nodes match in pocket memory. The pocket holds 0 nodes. remember writes the first."
    );
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_cli_form_filter_reads_knowledge_as_fact_and_keeps_only_that_form() {
    let root = temp_root("cliform");
    let mut c = Client::start(&root);
    let topic = c.remember("topic", "Wombats", "burrowing animals", &[]);
    let fact = c.remember("fact", "Wombats dig", "wombats dig long burrows", &[topic]);
    drop(c);
    let hit_ids = |form: &str| -> Vec<u64> {
        let out = base_command(&root, true, &[])
            .args(["search", "--json", "--form", form, "wombats"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        reply["hits"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|h| h["id"].as_u64())
            .collect()
    };
    assert_eq!(hit_ids("knowledge"), vec![fact]);
    assert_eq!(hit_ids("fact"), vec![fact]);
    assert_eq!(hit_ids("topic"), vec![topic]);
}
