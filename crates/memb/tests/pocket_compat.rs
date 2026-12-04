//! A program that does not know about pockets still reads and writes the Memory Pocket after a
//! pockets-aware build has written to it and created pockets beside it (T062 phase P2).
//!
//! It needs a real older build, so it is `#[ignore]`d and runs only when `MEMB_OLD_MEMB` names a
//! 0.29.0 `memb.exe` (the last build before pockets), for example:
//!
//! `MEMB_OLD_MEMB=C:\tmp\t0690\debug\memb.exe cargo test -p memb --test pocket_compat -- --ignored`
//!
//! Embeddings are switched off, so no model runtime is needed. The test uses a temporary data
//! folder, a throwaway task name and `MEMB_NO_TASK_*`; it never touches a real store or task.
use memb_store::Store;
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
    fn start(exe: &Path, root: &Path) -> Self {
        let mut command = Command::new(exe);
        for name in [
            "MEMB_NO_MEMORY",
            "MEMB_INTERNAL",
            "MEMB_IGNORE_DIRS",
            "MEMB_EMBED_PORT",
            "MEMB_EMBED_MODEL_ID",
            "MEMB_GEMMA_MODEL_DIR",
        ] {
            command.env_remove(name);
        }
        let mut child = command
            .arg("mcp")
            .env("MEMB_EMBED_DISABLE", "1")
            .env("MEMB_DATA_DIR", root)
            .env("MEMB_SCROLL_CAPTURE", "0")
            .env("MEMB_NO_FIRST_RUN", "1")
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_NO_TASK_START", "1")
            .env(
                "MEMB_DAEMON_TASK_NAME",
                "MemberBerriesDaemon-test-pocketcompat",
            )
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
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_root() -> PathBuf {
    let root = std::env::temp_dir().join(format!("memb-pocketcompat-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
#[ignore = "needs MEMB_OLD_MEMB: a real 0.29.0 memb.exe"]
fn an_older_program_reads_and_writes_the_memory_pocket_beside_pockets() {
    let old = PathBuf::from(
        std::env::var("MEMB_OLD_MEMB").expect("set MEMB_OLD_MEMB to a 0.29.0 memb.exe"),
    );
    assert!(old.is_file(), "MEMB_OLD_MEMB is not a file");
    let new = PathBuf::from(env!("CARGO_BIN_EXE_memb"));
    let root = temp_root();

    // 1. the new build writes the Memory Pocket and makes a pocket beside it
    Store::create_pocket(&root, "lab", "Lab", "", &["topic", "fact", "claim"]).unwrap();
    let (topic, fact);
    {
        let mut c = Client::start(&new, &root);
        topic = c.remember(
            "topic",
            "Quokka habitat",
            "islands off western australia",
            &[],
        );
        fact = c.remember(
            "fact",
            "Quokkas live on Rottnest",
            "a large population lives there",
            &[topic],
        );
        let (err, text) = c.tool("remember", json!({"title":"Lab topic","desc":"in the pocket","form":"topic","edges":[],"pocket":"lab","confirmed":true}));
        assert!(!err, "{text}");
    }
    let new_inspect: Vec<String> = {
        let mut c = Client::start(&new, &root);
        [topic, fact]
            .iter()
            .map(|id| c.tool("inspect", json!({"id":id})).1)
            .collect()
    };

    // 2. the older program reads the same nodes byte for byte, searches, and writes
    let claim;
    {
        let mut c = Client::start(&old, &root);
        for (id, expected) in [topic, fact].iter().zip(&new_inspect) {
            let (err, text) = c.tool("inspect", json!({"id":id}));
            assert!(!err, "{text}");
            assert_eq!(
                &text, expected,
                "the older program reads node {id} differently"
            );
        }
        let (err, found) = c.tool("search", json!({"query":"quokkas rottnest"}));
        assert!(
            !err && found.contains("Quokkas live on Rottnest"),
            "{found}"
        );
        claim = c.remember(
            "claim",
            "Rottnest has no predators",
            "so the colony thrives",
            &[fact],
        );
        let (err, text) = c.tool("update", json!({"id":topic,"desc":"islands off western australia, rich in scrub","confirmed":true}));
        assert!(!err, "{text}");
    }

    // 3. the new build reads what the older one wrote, and its pocket is intact
    {
        let mut c = Client::start(&new, &root);
        let (err, text) = c.tool("inspect", json!({"id":claim}));
        assert!(
            !err && text.contains("Rottnest has no predators")
                && text.contains("\"pocket\":\"memory\""),
            "{text}"
        );
        let (err, text) = c.tool("inspect", json!({"id":topic}));
        assert!(!err && text.contains("rich in scrub"), "{text}");
        let (err, text) = c.tool("search", json!({"query":"lab topic","pocket":"lab"}));
        assert!(
            !err && text.contains("Lab topic") && text.contains("pocket lab"),
            "{text}"
        );
        let (err, text) = c.tool("search", json!({"query":"rottnest predators"}));
        assert!(!err && text.contains("Rottnest has no predators"), "{text}");
        let again = c.remember("claim", "Rottnest has a ferry", "from Fremantle", &[fact]);
        assert!(again > claim);
    }
    // the older program never created or changed anything in pockets/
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
