//! The pocket and form tools on the real binary (T062 phase P3): the worked example of the design,
//! the protections of the Memory Pocket and the built-in forms, the delete rules (confirmation,
//! stale count, trash), the owner's gates and what the replies may carry.
//!
//! Everything runs against a temporary data folder with embeddings off; nothing here touches a
//! real store, task or daemon.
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
        for name in [
            "MEMB_NO_MEMORY",
            "MEMB_INTERNAL",
            "MEMB_IGNORE_DIRS",
            "MEMB_EMBED_PORT",
            "MEMB_EMBED_MODEL_ID",
            "MEMB_GEMMA_MODEL_DIR",
            "MEMB_EMBED_MRL_DIM",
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
                "MemberBerriesDaemon-test-pockettools",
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

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let (is_error, text) = self.tool(name, args);
        assert!(!is_error, "{name} failed: {text}");
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    fn refused(&mut self, name: &str, args: Value) -> String {
        let (is_error, text) = self.tool(name, args);
        assert!(is_error, "{name} should have been refused, got: {text}");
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
        "memb-pockettools-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    root
}

fn decision(min_basis: u32) -> Value {
    json!({
      "schema": 1, "name": "decision",
      "instruction": "A decision the project made. Say what was decided and why.",
      "title": {"max_bytes": 120},
      "desc": {"mode": "optional", "max_bytes": 2000},
      "fields": [
        {"name": "rationale", "type": "text", "required": true, "max_bytes": 1000, "description": "Why this was decided"},
        {"name": "status", "type": "enum", "values": ["proposed", "accepted", "rejected"], "default": "proposed"}
      ],
      "extra_properties": "allow",
      "edges": [
        {"name": "basis", "label": {"mode": "free", "default": "follows"}, "direction": "out",
         "targets": ["decision"], "min": min_basis, "max": 4, "description": "The decision this one follows from"}
      ],
      "supersedable": false
    })
}

fn define_decision(c: &mut Client) {
    c.ok(
        "define_form",
        json!({"definition": decision(1), "confirmed": true}),
    );
}

fn setup_project(c: &mut Client) {
    define_decision(c);
    c.ok("create_pocket", json!({"id":"project-x","title":"Project X","description":"Decisions","attach":["decision"],"confirmed":true}));
}

/// Nothing a reply says may carry a path, the user's name or text the caller wrote into a node.
fn assert_private(texts: &[String], root: &Path) {
    let root_text = root.to_string_lossy().to_string();
    let user = std::env::var("USERNAME").unwrap_or_default();
    for t in texts {
        assert!(
            !t.contains(&root_text),
            "reply carries the data folder path: {t}"
        );
        assert!(
            !t.contains("memory.redb") && !t.contains("forms.redb"),
            "reply names a store file: {t}"
        );
        assert!(
            user.len() < 3 || !t.contains(&user),
            "reply carries the user name: {t}"
        );
        assert!(
            !t.contains("SECRET-NODE-TEXT") && !t.contains("zzz-query-marker"),
            "reply echoes node text or a query: {t}"
        );
    }
}

#[test]
fn the_worked_example_of_the_design() {
    let root = temp_root("example");
    let mut c = Client::start(&root);
    let mut seen: Vec<String> = Vec::new();

    // 1 and 2: define the form, create a pocket with it attached.
    let defined = c.ok(
        "define_form",
        json!({"definition": decision(1), "confirmed": true}),
    );
    assert_eq!(
        defined,
        json!({"form":"decision","version":1,"changes":["new form"],"attached_to":[]})
    );
    let created = c.ok("create_pocket", json!({"id":"project-x","title":"Project X","description":"Decisions for project X","attach":["decision"],"confirmed":true}));
    assert_eq!(created["pocket"], "project-x");
    assert_eq!(created["state"], "on");
    assert_eq!(created["attached"], json!(["decision"]));

    // 3: describe_form gives the rules and the template; the instruction is fenced and labelled.
    let described = c.ok("describe_form", json!({"form":"decision"}));
    let template = described["template"].as_str().unwrap();
    assert!(
        template.contains("properties.rationale: required text, up to 1000 bytes"),
        "{template}"
    );
    assert!(
        template.contains("edges (slot basis): 1 to 4 arrows out to nodes of form decision"),
        "{template}"
    );
    assert!(
        template.contains("untrusted text written by whoever defined this form"),
        "{template}"
    );
    assert_eq!(described["definition"]["name"], "decision");
    assert_eq!(described["pockets"][0]["pocket"], "project-x");
    // The instruction text appears only inside describe_form: not in the tool list, not in list_pockets.
    let tools = c.rpc("tools/list", json!({}));
    assert!(!tools.to_string().contains("A decision the project made"));
    assert!(!c
        .ok("list_pockets", json!({}))
        .to_string()
        .contains("A decision the project made"));

    // 4: a decision without its basis is refused, naming the slot and the rule.
    let text = c.refused("remember", json!({"pocket":"project-x","form":"decision","title":"Use redb for storage","desc":"Single file, no server.","properties":{"rationale":"Embedded, ACID, no service to run"},"confirmed":true}));
    assert!(
        text.contains("needs 1 to 4 edges in slot \"basis\""),
        "{text}"
    );
    seen.push(text);

    // 5: lowering a minimum is additive: version 2; the same call now succeeds at form_version 2.
    let updated = c.ok(
        "update_form",
        json!({"name":"decision","definition":decision(0),"confirmed":true}),
    );
    assert_eq!(updated["version"], 2);
    assert_eq!(updated["applies_to"][0]["pocket"], "project-x");
    assert!(
        updated["changes"].to_string().contains("basis"),
        "{updated}"
    );
    let first = c.ok("remember", json!({"pocket":"project-x","form":"decision","title":"Use redb for storage","desc":"Single file, no server.","properties":{"rationale":"Embedded, ACID, no service to run"},"confirmed":true}));
    assert_eq!(first["node"]["form"], "decision");
    assert_eq!(first["node"]["form_version"], 2);
    assert_eq!(first["node"]["pocket"], "project-x");
    assert_eq!(first["node"]["edges"], json!([]));
    assert_eq!(
        first["node"]["properties"]["status"], "proposed",
        "the field default fills in"
    );

    // 6: a second decision with an explicit edge takes the slot default label; a free label works; 11 characters is refused.
    let second = c.ok("remember", json!({"pocket":"project-x","form":"decision","title":"Compact weekly","desc":"x","properties":{"rationale":"Keeps the file small"},"edges":[{"to":1}],"confirmed":true}));
    assert_eq!(second["node"]["edges"][0]["to"], 1);
    assert_eq!(second["node"]["edges"][0]["label"], "follows");
    let third = c.ok("remember", json!({"pocket":"project-x","form":"decision","title":"Overturn it","desc":"x","properties":{"rationale":"r"},"edges":[{"to":1,"label":"refutes"}],"confirmed":true}));
    assert_eq!(third["node"]["edges"][0]["label"], "refutes");
    let text = c.refused("remember", json!({"pocket":"project-x","form":"decision","title":"t","desc":"x","properties":{"rationale":"r"},"edges":[{"to":1,"label":"01234567890"}],"confirmed":true}));
    assert!(text.contains("1 to 10 characters"), "{text}");

    // 7: a bad enum value; a missing required property.
    let text = c.refused("remember", json!({"pocket":"project-x","form":"decision","title":"t","desc":"x","properties":{"rationale":"r","status":"maybe"},"confirmed":true}));
    assert!(
        text.contains("status") && text.contains("proposed"),
        "{text}"
    );
    let text = c.refused(
        "remember",
        json!({"pocket":"project-x","form":"decision","title":"t","desc":"x","confirmed":true}),
    );
    assert!(
        text.contains("\"rationale\" is required by form \"decision\""),
        "{text}"
    );
    seen.push(text);

    // 8: search is siloed: the pocket finds it, the Memory Pocket does not.
    let (_, in_pocket) = c.tool(
        "search",
        json!({"pocket":"project-x","query":"redb storage"}),
    );
    assert!(
        in_pocket.contains("Use redb for storage") && in_pocket.contains("decision"),
        "{in_pocket}"
    );
    let (_, in_memory) = c.tool("search", json!({"query":"redb storage"}));
    assert!(!in_memory.contains("Use redb for storage"), "{in_memory}");
    // inspect, update (title only; the edges are left alone), update with edges.
    let (_, inspected) = c.tool("inspect", json!({"pocket":"project-x","id":2}));
    assert!(inspected.contains("\"form\":\"decision\""), "{inspected}");
    let renamed = c.ok(
        "update",
        json!({"pocket":"project-x","id":2,"title":"Compact every week","confirmed":true}),
    );
    assert_eq!(renamed["node"]["title"], "Compact every week");
    assert_eq!(renamed["node"]["edges"][0]["to"], 1);
    let text = c.refused(
        "update",
        json!({"pocket":"project-x","id":2,"properties":{"status":"maybe"},"confirmed":true}),
    );
    assert!(text.contains("status"), "{text}");

    // 9: the form is in use, so it cannot be deleted; the refusal names the pocket and the count.
    let text = c.refused("delete_form", json!({"name":"decision","confirmed":true}));
    assert!(text.contains("attached to pocket \"project-x\""), "{text}");
    seen.push(text);
    // ... and it cannot be detached while the pocket holds a node of it.
    let text = c.refused(
        "update_pocket",
        json!({"id":"project-x","detach":["decision"],"confirmed":true}),
    );
    assert!(text.contains("still holds nodes of that form"), "{text}");

    // 10: node 1 has dependents, so retract is refused; force_cascade removes the edges to it.
    let text = c.refused(
        "retract",
        json!({"pocket":"project-x","id":1,"confirmed":true}),
    );
    assert!(text.contains("have edges to this node"), "{text}");
    let done = c.ok(
        "retract",
        json!({"pocket":"project-x","id":1,"force_cascade":true,"confirmed":true}),
    );
    assert_eq!(done["retracted_root"], 1);
    let (_, after) = c.tool("inspect", json!({"pocket":"project-x","id":2}));
    assert!(after.contains("\"edges\":[]"), "{after}");

    // The delete: stale count, mismatched confirmation, then the move to the trash.
    let listed = c.ok("list_pockets", json!({}));
    let row = listed["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "project-x")
        .unwrap()
        .clone();
    assert_eq!(row["nodes"], 3);
    let text = c.refused(
        "delete_pocket",
        json!({"id":"project-x","confirm_id":"project-x","node_count":2,"confirmed":true}),
    );
    assert!(
        text.contains("holds 3 nodes now, not 2") && text.contains("node_count 3"),
        "{text}"
    );
    let text = c.refused(
        "delete_pocket",
        json!({"id":"project-x","confirm_id":"project-y","node_count":3,"confirmed":true}),
    );
    assert!(text.contains("same id"), "{text}");
    let deleted = c.ok(
        "delete_pocket",
        json!({"id":"project-x","confirm_id":"project-x","node_count":3,"confirmed":true}),
    );
    assert_eq!(deleted["moved_to_trash"], true);
    assert!(
        !root.join("pockets").join("project-x").exists(),
        "the pocket folder is gone from pockets/"
    );
    let entry = deleted["trash_entry"].as_str().unwrap();
    assert!(
        entry.starts_with("project-x-") && entry.ends_with('Z'),
        "{entry}"
    );
    assert!(
        root.join("pockets")
            .join(".trash")
            .join(entry)
            .join("memory.redb")
            .is_file(),
        "the whole folder is in the trash"
    );
    assert_eq!(c.ok("list_pockets", json!({}))["trashed"], 1);
    // The trashed pocket still counts as a use of the form.
    let text = c.refused("delete_form", json!({"name":"decision","confirmed":true}));
    assert!(text.contains("pocket in the trash"), "{text}");
    // The id is free again.
    c.ok("create_pocket", json!({"id":"project-x","confirmed":true}));

    assert_private(&seen, &root);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_memory_pocket_and_the_built_in_forms_cannot_be_changed_by_any_tool() {
    let root = temp_root("builtin");
    let mut c = Client::start(&root);
    c.ok(
        "remember",
        json!({"title":"Windows paths","desc":"d","form":"topic","confirmed":true}),
    );
    let memory_before = c.ok("list_pockets", json!({"id":"memory"}));
    assert_eq!(memory_before["pocket"]["built_in"], true);

    let built_in = "the Memory Pocket is built in and cannot be changed";
    for (tool, args) in [
        ("create_pocket", json!({"id":"memory","confirmed":true})),
        (
            "update_pocket",
            json!({"id":"memory","title":"x","confirmed":true}),
        ),
        (
            "update_pocket",
            json!({"id":"memory","enabled":false,"confirmed":true}),
        ),
        (
            "update_pocket",
            json!({"id":"memory","mode":"read-only","confirmed":true}),
        ),
        (
            "update_pocket",
            json!({"id":"memory","detach":["claim"],"confirmed":true}),
        ),
        (
            "delete_pocket",
            json!({"id":"memory","confirm_id":"memory","node_count":1,"confirmed":true}),
        ),
    ] {
        let text = c.refused(tool, args.clone());
        assert_eq!(text, built_in, "{tool} {args}");
    }
    let forms = "built-in forms cannot be changed";
    for name in ["topic", "fact", "claim", "knowledge"] {
        let mut def = decision(0);
        def["name"] = json!(name);
        assert_eq!(
            c.refused(
                "define_form",
                json!({"definition": def.clone(), "confirmed": true})
            ),
            forms,
            "define {name}"
        );
        assert_eq!(
            c.refused(
                "update_form",
                json!({"name": name, "definition": def, "confirmed": true})
            ),
            forms,
            "update {name}"
        );
        assert_eq!(
            c.refused(
                "update_form",
                json!({"name": name, "retired": true, "confirmed": true})
            ),
            forms,
            "retire {name}"
        );
        assert_eq!(
            c.refused("delete_form", json!({"name": name, "confirmed": true})),
            forms,
            "delete {name}"
        );
    }
    // Nothing changed.
    let memory_after = c.ok("list_pockets", json!({"id":"memory"}));
    assert_eq!(memory_before, memory_after);
    let all = c.ok("describe_form", json!({}));
    let names: Vec<&str> = all["forms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["form"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["topic", "fact", "claim", "lesson"]);
    // A custom form cannot be written to the Memory Pocket.
    define_decision(&mut c);
    let text = c.refused("remember", json!({"form":"decision","title":"t","desc":"d","properties":{"rationale":"r"},"edges":[],"confirmed":true}));
    assert_eq!(text, "that form is not attached to this pocket");
    // A pocket can attach the built-in forms.
    let made = c.ok(
        "create_pocket",
        json!({"id":"notes","attach":["topic","fact"],"confirmed":true}),
    );
    assert_eq!(made["attached"], json!(["topic", "fact"]));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_owners_gates_switch_agent_create_and_delete_off() {
    let root = temp_root("gates");
    let mut c = Client::start(&root);
    setup_project(&mut c);
    drop(c);
    fs::write(
        root.join("config.toml"),
        "[pockets]\nallow_agent_create = false\nallow_agent_delete = false\n",
    )
    .unwrap();
    let mut c = Client::start(&root);
    let create = "creating pockets and forms is switched off by the owner (config pockets.allow_agent_create)";
    let delete = "deleting pockets and forms is switched off by the owner (config pockets.allow_agent_delete)";
    assert_eq!(
        c.refused("create_pocket", json!({"id":"other","confirmed":true})),
        create
    );
    assert_eq!(
        c.refused(
            "define_form",
            json!({"definition": decision(0), "confirmed": true})
        ),
        create
    );
    assert_eq!(
        c.refused(
            "delete_pocket",
            json!({"id":"project-x","confirm_id":"project-x","node_count":0,"confirmed":true})
        ),
        delete
    );
    assert_eq!(
        c.refused("delete_form", json!({"name":"decision","confirmed":true})),
        delete
    );
    // The read tools and update still work, and nothing was changed.
    assert_eq!(
        c.ok("list_pockets", json!({}))["pockets"]
            .as_array()
            .unwrap()
            .len(),
        3,
        "the two built-in ones and project-x"
    );
    c.ok(
        "update_pocket",
        json!({"id":"project-x","title":"Renamed","confirmed":true}),
    );
    assert!(root.join("pockets").join("project-x").is_dir());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn update_pocket_switches_a_pocket_off_or_read_only_and_checks_attach_and_detach() {
    let root = temp_root("update");
    let mut c = Client::start(&root);
    c.ok(
        "define_form",
        json!({"definition": decision(0), "confirmed": true}),
    );
    c.ok("create_pocket", json!({"id":"lab","confirmed":true}));
    let write = json!({"pocket":"lab","form":"decision","title":"d1","desc":"x","properties":{"rationale":"r"},"confirmed":true});

    // Not attached yet; attach, and the write works. An unknown or retired form cannot be attached.
    assert_eq!(
        c.refused("remember", write.clone()),
        "that form is not attached to this pocket"
    );
    let text = c.refused(
        "update_pocket",
        json!({"id":"lab","attach":["nope"],"confirmed":true}),
    );
    assert!(text.contains("no such form"), "{text}");
    c.ok(
        "update_form",
        json!({"name":"decision","retired":true,"confirmed":true}),
    );
    let text = c.refused(
        "update_pocket",
        json!({"id":"lab","attach":["decision"],"confirmed":true}),
    );
    assert!(text.contains("retired form cannot be attached"), "{text}");
    c.ok(
        "update_form",
        json!({"name":"decision","retired":false,"confirmed":true}),
    );
    let attached = c.ok(
        "update_pocket",
        json!({"id":"lab","attach":["decision","topic"],"confirmed":true}),
    );
    assert_eq!(attached["attached"], json!(["decision", "topic"]));
    c.ok("remember", write.clone());
    // A retired form takes no new nodes but its pockets keep the nodes.
    c.ok(
        "update_form",
        json!({"name":"decision","retired":true,"confirmed":true}),
    );
    let text = c.refused("remember", write.clone());
    assert!(text.contains("retired"), "{text}");
    c.ok(
        "update_form",
        json!({"name":"decision","retired":false,"confirmed":true}),
    );

    // Detach: refused while a node of the form is there, and for a form that is not attached.
    let text = c.refused(
        "update_pocket",
        json!({"id":"lab","detach":["decision"],"confirmed":true}),
    );
    assert!(text.contains("still holds nodes of that form"), "{text}");
    assert_eq!(
        c.refused(
            "update_pocket",
            json!({"id":"lab","detach":["claim"],"confirmed":true})
        ),
        "that form is not attached to this pocket"
    );
    let detached = c.ok(
        "update_pocket",
        json!({"id":"lab","detach":["topic"],"confirmed":true}),
    );
    assert_eq!(detached["attached"], json!(["decision"]));

    // Off: nothing in the pocket is read or written, and the listing says so without counts.
    c.ok(
        "update_pocket",
        json!({"id":"lab","enabled":false,"confirmed":true}),
    );
    for refused in [
        c.refused("remember", write.clone()),
        c.tool("search", json!({"pocket":"lab","query":"d1"})).1,
        c.tool("inspect", json!({"pocket":"lab","id":1})).1,
    ] {
        assert_eq!(refused, "that pocket is switched off");
    }
    let listed = c.ok("list_pockets", json!({}));
    let row = listed["pockets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "lab")
        .unwrap()
        .clone();
    assert_eq!(row["state"], "off");
    assert!(
        row.get("nodes").is_none(),
        "an off pocket shows no counts: {row}"
    );
    c.ok(
        "update_pocket",
        json!({"id":"lab","enabled":true,"confirmed":true}),
    );

    // Read-only: reads work, writes are refused.
    c.ok(
        "update_pocket",
        json!({"id":"lab","mode":"read-only","confirmed":true}),
    );
    assert_eq!(
        c.refused("remember", write.clone()),
        "that pocket is read-only"
    );
    assert_eq!(
        c.refused(
            "update",
            json!({"pocket":"lab","id":1,"title":"x","confirmed":true})
        ),
        "that pocket is read-only"
    );
    assert!(!c.tool("search", json!({"pocket":"lab","query":"d1"})).0);
    c.ok(
        "update_pocket",
        json!({"id":"lab","mode":"read-write","confirmed":true}),
    );
    c.ok("remember", write);

    // Limits and shape.
    let long = "x".repeat(81);
    let text = c.refused(
        "update_pocket",
        json!({"id":"lab","title":long,"confirmed":true}),
    );
    assert!(text.contains("title is at most 80 bytes"), "{text}");
    let text = c.refused("update_pocket", json!({"id":"lab","confirmed":true}));
    assert!(text.starts_with("update_pocket needs"), "{text}");
    let text = c.refused(
        "update_pocket",
        json!({"id":"lab","mode":"sideways","confirmed":true}),
    );
    assert!(text.starts_with("update_pocket needs"), "{text}");
    let text = c.refused(
        "update_pocket",
        json!({"id":"no-such","title":"x","confirmed":true}),
    );
    assert!(text.starts_with("no such pocket"), "{text}");
    // Mutating tools ask for no `confirmed` flag; a caller that still sends one is not refused either.
    c.ok("update_pocket", json!({"id":"lab","title":"x"}));
    c.ok(
        "update_pocket",
        json!({"id":"lab","title":"y","confirmed":true}),
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_agent_builds_uses_and_deletes_a_pocket_with_no_flag_and_no_extra_arguments() {
    let root = temp_root("noflag");
    let mut c = Client::start(&root);
    c.ok("define_form", json!({"definition": decision(0)}));
    c.ok(
        "create_pocket",
        json!({"id":"free","title":"Free","attach":["decision"]}),
    );
    c.ok(
        "remember",
        json!({"pocket":"free","form":"decision","title":"Use redb","desc":"d","properties":{"rationale":"one file"}}),
    );
    // The old flag, still sent by an older caller, changes nothing.
    c.ok(
        "update_pocket",
        json!({"id":"free","title":"Free pocket","confirmed":true}),
    );
    // Deleting needs the id only; the pocket goes to the trash with its node count.
    let gone = c.ok("delete_pocket", json!({"id":"free"}));
    assert_eq!(gone["moved_to_trash"], true, "{gone}");
    assert_eq!(gone["nodes"], 1, "{gone}");
    // A caller that does give a count, or the id twice, is still checked.
    c.ok("create_pocket", json!({"id":"again","attach":["decision"]}));
    let text = c.refused("delete_pocket", json!({"id":"again","confirm_id":"other"}));
    assert!(text.contains("confirm_id"), "{text}");
    let text = c.refused("delete_pocket", json!({"id":"again","node_count":5}));
    assert!(text.contains("holds 0 nodes now"), "{text}");
    c.ok(
        "delete_pocket",
        json!({"id":"again","confirm_id":"again","node_count":0}),
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn replies_are_fixed_and_never_carry_a_path_node_text_or_a_query() {
    let root = temp_root("privacy");
    let mut c = Client::start(&root);
    let mut seen: Vec<String> = Vec::new();
    let mut strict = decision(0);
    strict["name"] = json!("strict");
    strict["extra_properties"] = json!("deny");
    strict["edges"] = json!([]);
    c.ok(
        "define_form",
        json!({"definition": strict, "confirmed": true}),
    );
    c.ok("create_pocket", json!({"id":"vault","description":"C:\\Users\\someone\\secret path","attach":["strict"],"confirmed":true}));

    // A property the form does not allow, named with text that must not come back.
    seen.push(c.refused("remember", json!({"pocket":"vault","form":"strict","title":"SECRET-NODE-TEXT title","desc":"SECRET-NODE-TEXT body","properties":{"rationale":"r","SECRET-NODE-TEXT key":"v"},"confirmed":true})));
    // A definition with a key nobody defined and a wrong type.
    seen.push(c.refused(
        "define_form",
        json!({"definition":{"schema":1,"name":"odd","SECRET-NODE-TEXT":1},"confirmed":true}),
    ));
    seen.push(c.refused(
        "update_pocket",
        json!({"id":"vault","title":"SECRET-NODE-TEXT\u{7}","confirmed":true}),
    ));
    seen.push(c.refused(
        "create_pocket",
        json!({"id":"SECRET-NODE-TEXT","confirmed":true}),
    ));
    seen.push(c.refused("describe_form", json!({"form":"SECRET-NODE-TEXT"})));
    seen.push(c.refused("delete_form", json!({"name":"strict","confirmed":true})));
    // Search and inspect in a pocket never echo the query.
    seen.push(
        c.tool(
            "search",
            json!({"pocket":"vault","query":"zzz-query-marker"}),
        )
        .1,
    );
    seen.push(c.tool("inspect", json!({"pocket":"vault","id":99})).1);
    // list_pockets and describe_form describe structure, not node text.
    c.ok("remember", json!({"pocket":"vault","form":"strict","title":"SECRET-NODE-TEXT is stored","desc":"d","properties":{"rationale":"r"},"confirmed":true}));
    seen.push(c.ok("list_pockets", json!({})).to_string());
    seen.push(c.ok("list_pockets", json!({"id":"vault"})).to_string());
    let described = c.ok("describe_form", json!({"form":"strict"}));
    seen.push(described["pockets"].to_string());
    assert_private(&seen, &root);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn supersede_works_on_a_custom_form_only_when_its_definition_allows_it() {
    let root = temp_root("supersede");
    let mut c = Client::start(&root);
    let mut open = decision(0);
    open["name"] = json!("open");
    open["supersedable"] = json!(true);
    c.ok(
        "define_form",
        json!({"definition": decision(0), "confirmed": true}),
    );
    let mut other = open.clone();
    other["name"] = json!("other");
    c.ok(
        "define_form",
        json!({"definition": open, "confirmed": true}),
    );
    c.ok(
        "define_form",
        json!({"definition": other, "confirmed": true}),
    );
    c.ok(
        "create_pocket",
        json!({"id":"lab","attach":["decision","open","other"],"confirmed":true}),
    );
    let node = |form: &str, title: &str| json!({"pocket":"lab","form":form,"title":title,"desc":"d","properties":{"rationale":"r"},"confirmed":true});
    c.ok("remember", node("decision", "fixed one"));
    c.ok("remember", node("open", "open one"));
    // not supersedable
    let mut next = node("decision", "fixed two");
    next["id"] = json!(1);
    assert_eq!(
        c.refused("supersede", next),
        "that form does not allow supersede: its definition has supersedable false"
    );
    // supersedable: the old node becomes superseded, the new one says what it replaced
    let mut next = node("open", "open two");
    next["id"] = json!(2);
    let done = c.ok("supersede", next);
    assert_eq!(
        (
            done["node"]["form"].as_str(),
            done["node"]["supersedes"].as_u64()
        ),
        (Some("open"), Some(2))
    );
    let (_, old) = c.tool("inspect", json!({"pocket":"lab","id":2}));
    assert!(old.contains("\"status\":\"superseded\""), "{old}");
    // the form of the replacement must be the old node's form
    let mut wrong = node("other", "wrong form");
    wrong["id"] = json!(3);
    let text = c.refused("supersede", wrong);
    assert!(text.contains("same form"), "{text}");
    // a custom form in the Memory Pocket is not attached there
    let mut memory = json!({"form":"open","title":"t","desc":"d","properties":{"rationale":"r"},"id":1,"confirmed":true});
    assert_eq!(
        c.refused("supersede", memory.take()),
        "that form is not attached to this pocket"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_tool_list_has_eighteen_tools_with_the_right_annotations() {
    let root = temp_root("list");
    let mut c = Client::start(&root);
    let tools = c.rpc("tools/list", json!({}));
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    assert_eq!(tools.len(), 18);
    let get = |name: &str| {
        tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("no tool {name}"))
            .clone()
    };
    for name in ["list_pockets", "describe_form"] {
        let t = get(name);
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{name}");
        assert!(
            t["inputSchema"]["properties"].get("confirmed").is_none(),
            "{name} takes no confirmed"
        );
    }
    for name in ["delete_pocket", "delete_form"] {
        let t = get(name);
        assert_eq!(t["annotations"]["destructiveHint"], true, "{name}");
        assert_eq!(t["annotations"]["readOnlyHint"], false, "{name}");
    }
    for name in [
        "create_pocket",
        "update_pocket",
        "define_form",
        "update_form",
    ] {
        let t = get(name);
        assert_eq!(t["annotations"]["destructiveHint"], false, "{name}");
        assert!(
            !t["inputSchema"]["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r == "confirmed"),
            "{name} asks for no confirmed"
        );
        assert!(
            t["inputSchema"]["properties"].get("confirmed").is_none(),
            "{name} has no confirmed property"
        );
    }
    // remember's form is a plain string now (any attached form), no enum.
    let remember = get("remember");
    assert_eq!(
        remember["inputSchema"]["properties"]["form"]["type"],
        "string"
    );
    assert!(remember["inputSchema"]["properties"]["form"]
        .get("enum")
        .is_none());
    // None of the new tools takes a pocket argument (they name a pocket by id).
    for name in [
        "create_pocket",
        "list_pockets",
        "update_pocket",
        "delete_pocket",
        "define_form",
        "describe_form",
        "update_form",
        "delete_form",
    ] {
        assert!(
            get(name)["inputSchema"]["properties"]
                .get("pocket")
                .is_none(),
            "{name}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

/// T074: a refusal names the place and the key (a definition), the allowed values (retract) and
/// the number (a limit), on the real binary, and never echoes what the caller wrote.
#[test]
fn refusals_name_the_key_the_allowed_values_and_the_limit() {
    let root = temp_root("wording");
    let mut c = Client::start(&root);
    let mut seen: Vec<String> = Vec::new();
    let next = "describe_form on topic, fact or claim shows complete definitions as examples";

    let mut bad = decision(1);
    bad["colour"] = json!("red");
    let text = c.refused("define_form", json!({"definition": bad, "confirmed": true}));
    assert!(
        text.starts_with("the form definition is not valid: the definition: unknown key `colour`; allowed keys: schema, name, instruction,"),
        "{text}"
    );
    assert!(text.ends_with(next), "{text}");
    seen.push(text);

    let mut bad = decision(1);
    bad["fields"][0]["type"] = json!("blob");
    let text = c.refused("define_form", json!({"definition": bad, "confirmed": true}));
    assert!(
        text.contains(
            "fields[0] \"rationale\": `type` is `blob`; it must be one of: string, text, integer"
        ),
        "{text}"
    );
    seen.push(text);

    let mut bad = decision(1);
    bad["edges"][0]["max"] = json!("four");
    let text = c.refused("define_form", json!({"definition": bad, "confirmed": true}));
    assert!(
        text.contains(
            "edges[0] \"basis\": `max` must be a non-negative whole number, found a string"
        ),
        "{text}"
    );
    seen.push(text);

    let mut bad = decision(1);
    bad["retract"] = json!("builtin");
    let text = c.refused("define_form", json!({"definition": bad, "confirmed": true}));
    assert_eq!(
        text,
        "retract \"builtin\" is reserved for the built-in forms: use \"no_dependents\" or leave retract out"
    );
    seen.push(text);

    // A caller's free text in a key or a value is shown as `?`.
    let mut bad = decision(1);
    bad["SECRET-NODE-TEXT zzz-query-marker"] = json!(1);
    let text = c.refused("define_form", json!({"definition": bad, "confirmed": true}));
    assert!(text.contains("unknown key `?`;"), "{text}");
    seen.push(text);
    assert!(!c
        .ok("describe_form", json!({}))
        .to_string()
        .contains("decision"));

    // The limits: the field and the number, the form's own number in a custom pocket.
    let text = c.refused(
        "remember",
        json!({"title":"  ","desc":"d","form":"topic","confirmed":true}),
    );
    assert_eq!(
        text,
        "title is empty: it must be 1 to 160 UTF-8 bytes on a single line"
    );
    seen.push(text);
    let text = c.refused(
        "remember",
        json!({"title":"t","desc":" ","form":"topic","confirmed":true}),
    );
    assert_eq!(text, "desc is empty: it must be 1 to 4096 UTF-8 bytes");
    seen.push(text);
    let text = c.refused(
        "remember",
        json!({"title":"x".repeat(161),"desc":"d","form":"topic","confirmed":true}),
    );
    assert_eq!(
        text,
        "title is too long: 160 UTF-8 bytes at most; shorten it"
    );
    seen.push(text);

    setup_project(&mut c);
    let rationale = json!({"rationale":"why"});
    let text = c.refused(
        "remember",
        json!({"pocket":"project-x","form":"decision","title":"x".repeat(121),"desc":"d","properties":rationale,"confirmed":true}),
    );
    assert_eq!(
        text,
        "title is too long: 120 UTF-8 bytes at most; shorten it"
    );
    seen.push(text);
    let text = c.refused(
        "remember",
        json!({"pocket":"project-x","form":"decision","title":"ok","desc":"y".repeat(2001),"properties":rationale,"confirmed":true}),
    );
    assert_eq!(
        text,
        "desc is too long: 2000 UTF-8 bytes at most; shorten it or split the node"
    );
    seen.push(text);
    assert_private(&seen, &root);
    drop(c);
    let _ = fs::remove_dir_all(&root);
}

/// 0.46.0: `search` takes `form` and `where`. They limit the hits before ranking, so a filtered
/// search still lists the best nodes that pass.
#[test]
fn search_can_be_limited_by_form_and_by_property_values() {
    let root = temp_root("searchfilter");
    let mut c = Client::start(&root);
    c.ok("define_form", json!({"definition": decision(0)}));
    c.ok(
        "create_pocket",
        json!({"id":"pf","title":"Filters","description":"d","attach":["decision"]}),
    );
    for (title, status) in [
        ("Orchard watering", "accepted"),
        ("Orchard fencing", "rejected"),
        ("Orchard ladder", "accepted"),
    ] {
        c.ok("remember", json!({"pocket":"pf","form":"decision","title":title,"desc":"x","properties":{"rationale":"r","status":status}}));
    }
    let all = c.tool("search", json!({"pocket":"pf","query":"Orchard"})).1;
    assert!(
        all.contains("watering") && all.contains("fencing") && all.contains("ladder"),
        "{all}"
    );
    let rejected = c
        .tool(
            "search",
            json!({"pocket":"pf","query":"Orchard","where":{"status":"rejected"}}),
        )
        .1;
    assert!(
        rejected.contains("fencing")
            && !rejected.contains("watering")
            && !rejected.contains("ladder"),
        "{rejected}"
    );
    let accepted = c
        .tool("search", json!({"pocket":"pf","query":"Orchard","form":"decision","where":{"status":"accepted"}}))
        .1;
    assert!(
        accepted.contains("watering")
            && accepted.contains("ladder")
            && !accepted.contains("fencing"),
        "{accepted}"
    );
    let none = c
        .tool(
            "search",
            json!({"pocket":"pf","query":"Orchard","form":"claim"}),
        )
        .1;
    assert!(none.contains("0 nodes match"), "{none}");
    let nine: serde_json::Map<String, serde_json::Value> =
        (0..9).map(|i| (format!("p{i}"), json!("v"))).collect();
    let eight: serde_json::Map<String, serde_json::Value> =
        (0..8).map(|i| (format!("p{i}"), json!("v"))).collect();
    let (eight_error, eight_text) = c.tool(
        "search",
        json!({"pocket":"pf","query":"Orchard","where":eight}),
    );
    assert!(!eight_error, "{eight_text}");
    // The old name of the fact form is accepted by the form filter.
    let (old_error, old_text) = c.tool(
        "search",
        json!({"pocket":"pf","query":"Orchard","form":"knowledge"}),
    );
    assert!(!old_error, "{old_text}");
    for bad in [
        json!({"pocket":"pf","query":"Orchard","where":nine}),
        json!({"pocket":"pf","query":"Orchard","where":{"k".repeat(65):"v"}}),
        json!({"pocket":"pf","query":"Orchard","where":{"status":"v".repeat(257)}}),
        json!({"pocket":"pf","query":"Orchard","where":{}}),
        json!({"pocket":"pf","query":"Orchard","where":{"status":["a"]}}),
        json!({"pocket":"pf","query":"Orchard","form":"Not A Form"}),
        json!({"pocket":"pf","query":"Orchard","extra":1}),
    ] {
        let (is_error, text) = c.tool("search", bad);
        assert!(is_error, "{text}");
    }
}

#[test]
fn the_handbook_is_read_like_a_pocket_and_changed_by_nobody() {
    let root = temp_root("handbook");
    let mut c = Client::start(&root);
    let all = c.ok("list_pockets", json!({}));
    let row = &all["pockets"][1];
    assert_eq!(
        (&row["id"], &row["mode"], &row["built_in"]),
        (&json!("Handbook"), &json!("read-only"), &json!(true))
    );
    assert_eq!(row["by_form"], json!({"lesson": 2}));
    // Every key the row of the Memory Pocket has.
    for key in all["pockets"][0].as_object().unwrap().keys() {
        assert!(row.get(key).is_some(), "{key} is missing: {row}");
    }
    assert!(row["last_write_ms"].as_u64().unwrap() > 0);
    // The same mistake gets the same words in every pocket.
    let long = "q".repeat(513);
    for args in [
        json!({"query": ""}),
        json!({"query": "  "}),
        json!({"query": long}),
        json!({"query": 5}),
        json!({}),
        json!({"query": "x", "limit": 3}),
    ] {
        let mut there = args.clone();
        there["pocket"] = json!("Handbook");
        assert_eq!(c.refused("search", there), c.refused("search", args));
    }
    assert!(c
        .refused("search", json!({"query": "x", "pocket": "handbook"}))
        .contains("\"Handbook\""));
    let before = c.ok("list_pockets", json!({"id": "Handbook"}));
    let id = before["pocket"]["lessons"][1]["id"].as_u64().unwrap();
    let read = c.ok("inspect", json!({"pocket": "Handbook", "id": id}));
    assert_eq!(read["node"]["pocket"], "Handbook");
    // A chat shows the number only, so the number is enough.
    assert_eq!(c.ok("inspect", json!({"id": id})), read);
    // A pocket that is no text is refused, also with an id of the Handbook.
    let said = c.refused("inspect", json!({"id": id, "pocket": 5}));
    assert_eq!(said, c.refused("inspect", json!({"id": 1, "pocket": 5})));
    assert_eq!(before["pocket"]["shape"]["properties"][0]["key"], "aim");
    let lesson = json!({"when": "a", "aim": "b"});
    for (tool, args) in [
        (
            "remember",
            json!({"pocket": "Handbook", "form": "lesson", "title": "t", "desc": "d", "properties": lesson, "edges": [{"to": id}]}),
        ),
        (
            "remember",
            json!({"pocket": "Handbook", "form": "decision", "title": "t", "desc": "d"}),
        ),
        (
            "update",
            json!({"pocket": "Handbook", "id": id, "title": "t"}),
        ),
        ("update", json!({"id": id, "title": "t"})),
        (
            "supersede",
            json!({"pocket": "Handbook", "id": id, "form": "lesson", "title": "t", "desc": "d"}),
        ),
        ("retract", json!({"pocket": "Handbook", "id": id})),
        ("retract", json!({"id": id})),
        ("create_pocket", json!({"id": "Handbook"})),
        ("update_pocket", json!({"id": "Handbook", "enabled": false})),
        (
            "update_pocket",
            json!({"id": "Handbook", "mode": "read-write"}),
        ),
        ("delete_pocket", json!({"id": "Handbook"})),
    ] {
        let said = c.refused(tool, args.clone());
        assert_eq!(
            said, "the Handbook is built into memb and cannot be changed",
            "{tool} {args}"
        );
    }
    assert_eq!(c.ok("list_pockets", json!({"id": "Handbook"})), before);
    // Nothing of it is on disk.
    assert!(!root.join("pockets").join("handbook").exists());
    // Without the watch over long chats its lesson is gone, in a running server too.
    std::fs::write(root.join("config.toml"), "[attention]\nenabled = false\n").unwrap();
    let less = c.ok("list_pockets", json!({"id": "Handbook"}));
    assert_eq!(less["pocket"]["lessons"].as_array().unwrap().len(), 1);
}
