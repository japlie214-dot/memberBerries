//! Past versions of a node: the newest 10 of each are kept, and a node can be put back to one of
//! them (0.37.0). Through the real binary on a temp data folder. Windows only, like memb.
#![cfg(windows)]
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use memb_core::{Draft, Form, NodePatch};
use memb_store::Store;
use serde_json::json;

fn dir(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("memb-history-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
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

fn cli(root: &PathBuf, args: &[&str], stdin: &str, internal: bool) -> (String, String, bool) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
    c.args(args)
        .current_dir(root)
        .env("MEMB_DATA_DIR", root)
        .env_remove("MEMB_INTERNAL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if internal {
        c.env("MEMB_INTERNAL", "1");
    }
    let mut child = c.spawn().unwrap();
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
fn the_newest_ten_versions_of_each_node_are_kept_and_a_node_can_be_restored_to_one() {
    let root = dir("main");
    let store = Store::open(&root).unwrap();
    let topic = node(&store, Form::Topic, "Release process", None);
    let fact = node(&store, Form::Fact, "Release gate", Some(topic));
    // 12 updates: v5 is the one restored later; v8 adds a property that v5 did not have.
    for i in 1..=12 {
        let mut properties = BTreeMap::new();
        if i == 8 {
            properties.insert("extra".to_string(), json!("1"));
        }
        store
            .update(
                fact,
                NodePatch {
                    title: None,
                    desc: Some(format!("v{i}")),
                    edges: None,
                    properties: (!properties.is_empty()).then_some(properties),
                },
            )
            .unwrap();
    }
    let before = store.list_revisions(Some(fact), 200).unwrap();
    assert_eq!(before.len(), 13, "1 create and 12 updates");
    let oldest_id = before.last().unwrap().rev_id;
    let newest_id = before.first().unwrap().rev_id;
    let topic_revisions = store.list_revisions(Some(topic), 200).unwrap().len();
    drop(store);

    // Prune keeps the newest 10 of the node and leaves the other node alone.
    let (out, err, ok) = cli(&root, &["history", "prune"], "", false);
    assert!(
        ok && out.contains("Removed 3 past version(s); the newest 10"),
        "{out}{err}"
    );
    let store = Store::open(&root).unwrap();
    let kept = store.list_revisions(Some(fact), 200).unwrap();
    assert_eq!(kept.len(), 10);
    assert_eq!(kept.first().unwrap().rev_id, newest_id);
    assert!(kept.iter().all(|r| r.rev_id > oldest_id));
    assert_eq!(
        store.list_revisions(Some(topic), 200).unwrap().len(),
        topic_revisions
    );
    let v5 = kept
        .iter()
        .find(|r| r.after.as_ref().is_some_and(|n| n.desc == "v5"))
        .unwrap()
        .rev_id;
    drop(store);
    // A second prune removes nothing.
    let (out, _, ok) = cli(&root, &["history", "prune"], "", false);
    assert!(ok && out.contains("Removed 0 past version(s)"), "{out}");

    // A version that was pruned cannot be restored, and says why.
    let fact_s = fact.to_string();
    let (_, err, ok) = cli(
        &root,
        &[
            "restore",
            "--node",
            &fact_s,
            "--rev",
            &oldest_id.to_string(),
        ],
        "",
        false,
    );
    assert!(!ok && err.contains("not kept"), "{err}");
    // A revision of another node is refused.
    let (_, err, ok) = cli(
        &root,
        &[
            "restore",
            "--node",
            &topic.to_string(),
            "--rev",
            &v5.to_string(),
        ],
        "",
        false,
    );
    assert!(!ok && err.contains("belongs to another node"), "{err}");
    // The curator's own session cannot restore.
    let rev_s = v5.to_string();
    let (_, err, ok) = cli(
        &root,
        &["restore", "--node", &fact_s, "--rev", &rev_s],
        "RESTORE x\n",
        true,
    );
    assert!(
        !ok && err.contains("refusing to restore a node from inside a curation"),
        "{err}"
    );
    // A wrong confirmation changes nothing.
    let (out, err, ok) = cli(
        &root,
        &["restore", "--node", &fact_s, "--rev", &rev_s],
        "no\n",
        false,
    );
    assert!(
        !ok && err.contains("nothing was changed") && out.contains("Type RESTORE"),
        "{out}{err}"
    );
    let store = Store::open(&root).unwrap();
    assert_eq!(store.inspect(fact).unwrap().unwrap().desc, "v12");
    drop(store);

    // The typed confirmation puts the node back: description and properties as they were at v5.
    let (out, err, ok) = cli(
        &root,
        &["restore", "--node", &fact_s, "--rev", &rev_s],
        &format!("RESTORE {fact} {v5}\n"),
        false,
    );
    assert!(ok && out.contains("Restored node"), "{out}{err}");
    let store = Store::open(&root).unwrap();
    let now = store.inspect(fact).unwrap().unwrap();
    assert_eq!(now.desc, "v5");
    assert!(
        !now.properties.contains_key("extra"),
        "{:?}",
        now.properties
    );
    // The restore is itself a version, and restoring the current version is refused.
    let newest = store.list_revisions(Some(fact), 1).unwrap();
    assert_eq!(newest[0].op, "update");
    assert_eq!(newest[0].after.as_ref().unwrap().desc, "v5");
    drop(store);
    let (_, err, ok) = cli(
        &root,
        &[
            "restore",
            "--node",
            &fact_s,
            "--rev",
            &newest[0].rev_id.to_string(),
        ],
        "",
        false,
    );
    assert!(!ok && err.contains("already is that version"), "{err}");
    // Usage errors.
    let (_, err, ok) = cli(&root, &["restore", "--node", "0", "--rev", "1"], "", false);
    assert!(!ok && err.contains("Usage: memb restore"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}
