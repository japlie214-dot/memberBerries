//! Stands in for Claude Code in the tests of `memb curate`: it is started the same way, starts
//! memb's curator tools from the file it is given, and works by calling them. No model is involved.
//!
//! What it does stands in `reply-<model>.json`, or else `reply.json`, in the folder it runs in:
//! without either it does what fits `memb curate --test`:
//! `{"summary": [bullets], "explicit_signal": bool, "proposals": [arguments of propose; the action
//! DEFER calls defer], "finish": bool}`. A text instead of an object is only answered, without a
//! tool. `--model fail` ends with exit code 3. Every run it is given is added to `given.jsonl` in
//! memb's data folder.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

/// Without a file: what fits the made-up chat of `memb curate --test`.
const TRY_OUT: &str = r#"{"summary": ["A bullet"], "explicit_signal": true, "proposals": [{"action": "KNOWLEDGE_UPSERT",
    "title": "Grace period", "desc": "Ten seconds", "parents": [1], "source_chunks": ["chk_cc_try-out_0000"]}]}"#;

struct Tools {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Tools {
    fn send(&mut self, message: &Value) {
        writeln!(self.input, "{message}").unwrap();
    }
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
    /// The text of a tool's reply; a refusal is also said on stderr.
    fn call(&mut self, name: &str, arguments: Value) -> String {
        let reply = self.ask("tools/call", json!({"name": name, "arguments": arguments}));
        let text = reply["result"]["content"][0]["text"].as_str();
        let text = text.unwrap_or_default().to_string();
        if reply["result"]["isError"] != json!(false) {
            eprintln!("{name} refused: {text} {}", reply["error"]);
        }
        text
    }
}

fn say(answer: &str) {
    println!(
        "{}",
        json!({"type": "result", "is_error": false, "result": answer})
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut prompt = String::new();
    std::io::stdin().read_to_string(&mut prompt).unwrap();
    let model = args
        .iter()
        .position(|a| a == "--model")
        .map_or("", |i| args[i + 1].as_str());
    if model == "fail" {
        std::process::exit(3);
    }
    let config = args
        .iter()
        .find_map(|a| a.strip_prefix("--mcp-config="))
        .expect("started without memb's tools");
    let config: Value = serde_json::from_str(&std::fs::read_to_string(config).unwrap()).unwrap();
    let server = &config["mcpServers"]["memb"];
    let vars: Vec<(String, String)> = server["env"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, value)| {
            let value = value.as_str().unwrap();
            let named = value.strip_prefix("${").and_then(|v| v.strip_suffix('}'));
            let value = named.map_or(value.to_string(), |v| std::env::var(v).unwrap());
            (name.clone(), value)
        })
        .collect();
    let var = |name: &str| vars.iter().find(|(n, _)| n == name).unwrap().1.clone();
    let data = std::path::PathBuf::from(var("MEMB_DATA_DIR"));
    let run = data
        .join("curator-run")
        .join(format!("{}.json", var("MEMB_CURATOR_RUN")));
    let run: Value = serde_json::from_str(&std::fs::read_to_string(run).unwrap()).unwrap();
    let mut given = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("given.jsonl"))
        .unwrap();
    writeln!(given, "{run}").unwrap();
    println!(
        "{}",
        json!({"type": "system", "subtype": "init", "tools": ["mcp__memb__finish"]})
    );

    let reply = std::fs::read_to_string(format!("reply-{model}.json"))
        .or_else(|_| std::fs::read_to_string("reply.json"))
        .unwrap_or_else(|_| TRY_OUT.into());
    let reply: Value = serde_json::from_str(&reply).unwrap();
    if let Some(text) = reply.as_str() {
        say(text);
        return;
    }
    let mut child = Command::new(server["command"].as_str().unwrap())
        .args(["mcp", "--curator"])
        .envs(vars)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut tools = Tools {
        input: child.stdin.take().unwrap(),
        output: BufReader::new(child.stdout.take().unwrap()),
        id: 0,
    };
    tools.ask(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
    );
    tools.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let offered = tools.ask("tools/list", json!({}))["result"]["tools"].to_string();
    if offered.contains("\"save_summary\"") {
        let mut chunks: Vec<&str> = prompt
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .filter(|w| w.starts_with("chk_"))
            .collect();
        chunks.dedup();
        for chunk in chunks {
            let mut at = json!({"chunk_id": chunk});
            loop {
                let page = tools.call("scroll_chunk_read", at.clone());
                let body = page.split_once('\n').map_or("{}", |(_, body)| body);
                let page: Value = serde_json::from_str(body).unwrap();
                if page["chunk"]["next_offset"].is_null() {
                    break;
                }
                at["offset"] = page["chunk"]["next_offset"].clone();
                at["from_char"] = json!(page["chunk"]["next_from_char"].as_u64().unwrap_or(0));
            }
            tools.call(
                "save_summary",
                json!({"chunk_id": chunk, "bullets": reply["summary"], "explicit_signal": reply["explicit_signal"]}),
            );
        }
        tools.call("finish", json!({}));
    } else {
        tools.call("curator_packets", json!({}));
        // A second look finds nothing more.
        let first = run["earlier"].is_null();
        for wanted in reply["proposals"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|_| first)
        {
            if wanted["action"] == "DEFER" {
                let chunks = &wanted["source_chunks"];
                tools.call(
                    "defer",
                    json!({"chunk_ids": chunks, "reason": "not_durable"}),
                );
            } else {
                tools.call("propose", wanted.clone());
            }
        }
        if reply["finish"] != json!(false) {
            // Held back once when chunks have no answer.
            tools.call("finish", json!({}));
            tools.call("finish", json!({}));
        }
    }
    drop(tools);
    child.wait().unwrap();
    say("Done. {\"summary\": [\"never read\"], \"proposals\": []}");
}
