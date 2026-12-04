//! A program from before custom forms still reads and writes the Memory Pocket after a build with
//! custom forms has defined a form, created a pocket, written a node of that form and deleted a
//! pocket (T062 phase P3), and it refuses a custom pocket cleanly instead of reading it wrongly.
//!
//! It needs a real older build, so it is `#[ignore]`d and runs only when `MEMB_OLD_MEMB` names a
//! 0.29.0 `memb.exe`, for example:
//!
//! `MEMB_OLD_MEMB=C:\tmp\t0690\debug\memb.exe cargo test -p memb --test custom_form_compat -- --ignored`
//!
//! Embeddings are switched off. The test uses temporary data folders, a throwaway task name and
//! `MEMB_NO_TASK_*`; it never touches a real store, task or daemon.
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
                "MemberBerriesDaemon-test-formcompat",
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

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let (err, text) = self.tool(name, args);
        assert!(!err, "{name} failed: {text}");
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp_root() -> PathBuf {
    let root = std::env::temp_dir().join(format!("memb-formcompat-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
#[ignore = "needs MEMB_OLD_MEMB: a real 0.29.0 memb.exe"]
fn an_older_program_reads_the_memory_pocket_beside_custom_forms_and_refuses_a_custom_pocket() {
    let old = PathBuf::from(
        std::env::var("MEMB_OLD_MEMB").expect("set MEMB_OLD_MEMB to a 0.29.0 memb.exe"),
    );
    assert!(old.is_file(), "MEMB_OLD_MEMB is not a file");
    let new = PathBuf::from(env!("CARGO_BIN_EXE_memb"));
    let root = temp_root();

    // 1. the new build writes the Memory Pocket, then defines a form, creates a pocket with it,
    //    writes a node of the form, and creates and deletes a second pocket
    let (topic, fact);
    let memory_before: Vec<String>;
    {
        let mut c = Client::start(&new, &root);
        topic = c.ok("remember", json!({"title":"Quokka habitat","desc":"islands off western australia","form":"topic","confirmed":true}))["node"]["id"].as_u64().unwrap();
        fact = c.ok("remember", json!({"title":"Quokkas live on Rottnest","desc":"a large population","form":"fact","edges":[{"to":topic}],"confirmed":true}))["node"]["id"].as_u64().unwrap();
        memory_before = [topic, fact]
            .iter()
            .map(|id| c.tool("inspect", json!({"id":id})).1)
            .collect();
        c.ok("define_form", json!({"definition":{"schema":1,"name":"decision","desc":{"mode":"optional","max_bytes":500},"fields":[{"name":"rationale","type":"text","required":true,"max_bytes":500}],"edges":[]},"confirmed":true}));
        c.ok(
            "create_pocket",
            json!({"id":"project-x","attach":["decision"],"confirmed":true}),
        );
        c.ok("remember", json!({"pocket":"project-x","form":"decision","title":"Use redb","desc":"d","properties":{"rationale":"embedded"},"confirmed":true}));
        c.ok("create_pocket", json!({"id":"scratch","confirmed":true}));
        c.ok(
            "delete_pocket",
            json!({"id":"scratch","confirm_id":"scratch","node_count":0,"confirmed":true}),
        );
    }

    // 2. the older program reads the Memory Pocket exactly as the new build wrote it, and writes to it
    let claim;
    {
        let mut c = Client::start(&old, &root);
        for (id, expected) in [topic, fact].iter().zip(&memory_before) {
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
        let (err, text) = c.tool("remember", json!({"title":"Rottnest has no predators","desc":"so the colony thrives","form":"claim","edges":[{"to":fact}],"confirmed":true}));
        assert!(!err, "{text}");
        claim = serde_json::from_str::<Value>(&text).unwrap()["node"]["id"]
            .as_u64()
            .unwrap();
    }

    // 3. pointed at the custom pocket's folder the older program refuses the node of a form it does
    //    not know: an error answer, the process keeps answering, and nothing is changed
    let pocket = root.join("pockets").join("project-x");
    {
        let mut c = Client::start(&old, &pocket);
        let (err, text) = c.tool("inspect", json!({"id":1}));
        assert!(
            err,
            "the older program should refuse a node of a custom form, got: {text}"
        );
        assert!(
            !text.contains("decision") && !text.contains("Use redb"),
            "the refusal must not echo the node: {text}"
        );
        let (err, _) = c.tool("search", json!({"query":"redb"}));
        assert!(
            err,
            "search over a pocket the older program cannot read should be refused too"
        );
        let (err, _) = c.tool("inspect", json!({"id":1}));
        assert!(err, "the server must keep answering");
    }

    // 4. the new build reads everything: the pocket node untouched, the older program's claim
    {
        let mut c = Client::start(&new, &root);
        let (err, text) = c.tool("inspect", json!({"pocket":"project-x","id":1}));
        assert!(
            !err && text.contains("\"form\":\"decision\"") && text.contains("Use redb"),
            "{text}"
        );
        let (err, text) = c.tool("inspect", json!({"id":claim}));
        assert!(!err && text.contains("Rottnest has no predators"), "{text}");
        let listed = c.ok("list_pockets", json!({}));
        assert_eq!(listed["trashed"], 1);
    }
}
