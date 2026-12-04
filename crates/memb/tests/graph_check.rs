//! `memb graph check` through the real binary (task T065): it lists the nodes that break the
//! built-in edge rules and changes nothing. Temp data folders only.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use memb_core::{edges_to, Draft, Form};
use memb_store::Store;
use redb::{Database, TableDefinition};
use serde_json::json;

const LEGACY_PROJECTS: TableDefinition<&str, &[u8]> = TableDefinition::new("projects_v1");

struct Env {
    root: PathBuf,
    data: PathBuf,
}

impl Env {
    fn new(name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("memb-graphcheck-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        Self { root, data }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_memb"))
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
            .env("MEMB_DATA_DIR", &self.data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn a_clean_graph_passes_and_the_usage_is_checked() {
    let env = Env::new("clean");
    let store = Store::open(&env.data).unwrap();
    let topic = store
        .remember(Draft {
            title: "T".into(),
            desc: "d".into(),
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::new(),
        })
        .unwrap();
    store
        .remember(Draft {
            title: "F".into(),
            desc: "d".into(),
            form: Form::Fact,
            edges: edges_to(&[topic.id]),
            properties: BTreeMap::new(),
        })
        .unwrap();
    drop(store);
    let ok = env.run(&["graph", "check"]);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(
        out(&ok).contains("2 active node(s) checked, no problems found"),
        "{}",
        out(&ok)
    );
    for bad in [
        &["graph"][..],
        &["graph", "fix"],
        &["graph", "check", "--all"],
    ] {
        let o = env.run(bad);
        assert_eq!(o.status.code(), Some(2), "{bad:?}");
        assert!(String::from_utf8_lossy(&o.stderr).contains("Usage: memb graph check"));
    }
}

#[test]
fn a_migrated_graph_that_breaks_the_rules_is_listed_without_node_text_and_nothing_changes() {
    let env = Env::new("violations");
    {
        let db = Database::create(env.data.join("memory.redb")).unwrap();
        let w = db.begin_write().unwrap();
        {
            let mut table = w.open_table(LEGACY_PROJECTS).unwrap();
            let payload = json!({
                "next": 5,
                "notes": {
                    "1": {"id": 1, "title": "Topic SECRET-TOPIC-TEXT", "body": "b", "kind": "topic", "parents": []},
                    "2": {"id": 2, "title": "Fact", "body": "b", "kind": "knowledge", "parents": [1]},
                    "3": {"id": 3, "title": "Claim SECRET-CLAIM-TEXT", "body": "b", "kind": "claim", "parents": [1]},
                    "4": {"id": 4, "title": "Claim fine", "body": "b", "kind": "claim", "parents": [2]}
                }
            });
            table
                .insert("old", serde_json::to_vec(&payload).unwrap().as_slice())
                .unwrap();
        }
        w.commit().unwrap();
    }
    let first = env.run(&["graph", "check"]);
    let text = out(&first);
    assert_eq!(
        first.status.code(),
        Some(1),
        "{text}{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(text.contains("(Claim): Claim edge target"), "{text}");
    assert!(text.contains("must have form Fact"), "{text}");
    assert!(
        text.contains("4 active node(s) checked, 1 problem(s) found"),
        "{text}"
    );
    assert!(
        !text.contains("SECRET"),
        "a finding never carries node text: {text}"
    );
    let (before, revs_before) = {
        let store = Store::open(&env.data).unwrap();
        (
            store.load_all_nodes().unwrap(),
            store.list_revisions(None, 200).unwrap().len(),
        )
    };
    let second = env.run(&["graph", "check"]);
    assert_eq!(out(&second), text, "the same answer twice");
    let store = Store::open(&env.data).unwrap();
    assert_eq!(
        store.load_all_nodes().unwrap(),
        before,
        "no node was touched"
    );
    assert_eq!(
        store.list_revisions(None, 200).unwrap().len(),
        revs_before,
        "no revision was written"
    );
}
