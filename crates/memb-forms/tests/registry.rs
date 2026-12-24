//! The global form registry, `<data>/forms/forms.redb`, against a throwaway data folder.

use memb_forms::{FormDef, Limits, Registry};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p =
            std::env::temp_dir().join(format!("memb-forms-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn decision(min: u32, values: &[&str]) -> FormDef {
    FormDef::parse(&json!({
      "schema": 1, "name": "decision",
      "fields": [{ "name": "status", "type": "enum", "values": values }],
      "edges": [{ "name": "basis", "label": { "mode": "free", "default": "follows" }, "direction": "out", "targets": ["decision"], "min": min, "max": 4 }]
    }))
    .unwrap()
}

fn plain(name: &str, targets: &[&str]) -> FormDef {
    let edges: Vec<Value> = if targets.is_empty() {
        vec![]
    } else {
        vec![
            json!({"name": "link", "label": {"mode": "free", "default": "uses"}, "direction": "out", "targets": targets, "max": 2}),
        ]
    };
    FormDef::parse(&json!({"schema": 1, "name": name, "edges": edges})).unwrap()
}

fn names(reg: &Registry) -> Vec<(String, u32, bool, bool)> {
    reg.list()
        .unwrap()
        .into_iter()
        .map(|f| (f.name, f.version, f.builtin, f.retired))
        .collect()
}

/// Every refusal is a fixed sentence: it never carries the data folder path.
fn private(dir: &Path, err: String) -> String {
    let shown = dir.display().to_string();
    assert!(
        !err.contains(&shown) && !err.contains("forms.redb") && !err.contains(":\\"),
        "reply leaks a path: {err}"
    );
    err
}

#[test]
fn reads_never_create_anything_and_show_the_builtins() {
    let tmp = TempDir::new("read");
    let reg = Registry::at(&tmp.0).unwrap();
    assert_eq!(
        names(&reg),
        vec![
            ("topic".into(), 1, true, false),
            ("fact".into(), 1, true, false),
            ("claim".into(), 1, true, false),
            ("lesson".into(), 1, true, false)
        ]
    );
    assert_eq!(
        reg.get("fact").unwrap().unwrap().def.edges[0].label.fill(),
        "about"
    );
    assert_eq!(reg.get("knowledge").unwrap().unwrap().def.name, "fact");
    assert!(reg.get("decision").unwrap().is_none());
    assert!(reg.get_version("claim", 2).unwrap().is_none());
    assert!(
        !tmp.0.join("forms").exists(),
        "a read created the forms folder"
    );
    assert!(Registry::at(Path::new("relative")).is_err());
}

#[test]
fn define_update_retire_and_versions() {
    let tmp = TempDir::new("crud");
    let reg = Registry::at(&tmp.0).unwrap();
    let v1 = reg.define(&decision(1, &["proposed", "accepted"])).unwrap();
    assert_eq!((v1.version, v1.builtin, v1.retired), (1, false, false));
    assert!(tmp.0.join("forms").join("forms.redb").is_file());
    assert_eq!(
        private(&tmp.0, reg.define(&decision(1, &["a"])).unwrap_err()),
        "form \"decision\" already exists"
    );

    // An additive update is the next version; the old version stays readable as it was.
    let (v2, changes) = reg
        .update(&decision(0, &["proposed", "accepted", "rejected"]))
        .unwrap();
    assert_eq!(v2.version, 2);
    assert_eq!(
        changes,
        vec![
            "field status: 1 enum value(s) added".to_string(),
            "slot basis: min 1 -> 0".to_string()
        ]
    );
    assert_eq!(reg.get("decision").unwrap().unwrap().version, 2);
    assert_eq!(
        reg.get_version("decision", 1).unwrap().unwrap().def,
        decision(1, &["proposed", "accepted"])
    );
    assert!(reg.get_version("decision", 3).unwrap().is_none());
    assert!(reg.get_version("decision", 0).unwrap().is_none());

    // Not additive, or no change at all, is refused and stores nothing.
    let err = reg.update(&decision(0, &["proposed"])).unwrap_err();
    assert!(
        err.starts_with("form update refused: field \"status\" cannot drop an enum value"),
        "{err}"
    );
    assert_eq!(
        reg.update(&decision(0, &["proposed", "accepted", "rejected"]))
            .unwrap_err(),
        "form update changes nothing"
    );
    assert_eq!(
        reg.update(&plain("ghost", &[])).unwrap_err(),
        "form \"ghost\" not found"
    );
    assert_eq!(reg.get("decision").unwrap().unwrap().version, 2);

    // Retire is reversible and reported in the list.
    assert!(reg.set_retired("decision", true).unwrap());
    assert!(!reg.set_retired("decision", true).unwrap());
    assert!(reg.get("decision").unwrap().unwrap().retired);
    assert!(names(&reg).contains(&("decision".into(), 2, false, true)));
    assert!(reg.set_retired("decision", false).unwrap());
    assert_eq!(
        reg.set_retired("ghost", true).unwrap_err(),
        "form \"ghost\" not found"
    );
}

#[test]
fn builtins_are_untouchable() {
    let tmp = TempDir::new("builtin");
    let reg = Registry::at(&tmp.0).unwrap();
    reg.define(&plain("memo", &[])).unwrap();
    for name in ["topic", "fact", "claim", "knowledge"] {
        assert_eq!(
            reg.set_retired(name, true).unwrap_err(),
            "built-in forms cannot be changed"
        );
        assert_eq!(
            reg.delete(name, |_| Ok(None)).unwrap_err(),
            "built-in forms cannot be changed"
        );
        let mut def = plain("memo", &[]);
        def.name = name.into();
        assert_eq!(
            reg.define(&def).unwrap_err(),
            "built-in forms cannot be changed"
        );
        assert_eq!(
            reg.update(&def).unwrap_err(),
            "built-in forms cannot be changed"
        );
    }
    let fact = reg.get("fact").unwrap().unwrap();
    assert!(fact.builtin);
    assert_eq!(
        reg.update(&fact.def).unwrap_err(),
        "built-in forms cannot be changed"
    );
    // Nothing about the built-ins was written to the registry.
    assert_eq!(names(&reg).iter().filter(|n| !n.2).count(), 1);
}

#[test]
fn targets_must_exist_and_block_deletion() {
    let tmp = TempDir::new("targets");
    let reg = Registry::at(&tmp.0).unwrap();
    assert_eq!(
        reg.define(&plain("extra2", &["memo"])).unwrap_err(),
        "form \"extra2\" names unknown target form \"memo\""
    );
    reg.define(&plain("memo", &["memo", "topic"])).unwrap();
    reg.define(&plain("review", &["memo", "fact"])).unwrap();
    assert_eq!(
        reg.delete("memo", |_| Ok(None)).unwrap_err(),
        "form \"memo\" is an edge target of form \"review\""
    );
    // The pocket scan (P3) gives its own reason; nothing is removed.
    let err = reg
        .delete("review", |n| {
            Ok(Some(format!(
                "form \"{n}\" is attached to pocket \"project-x\" and used by 2 nodes"
            )))
        })
        .unwrap_err();
    assert_eq!(
        err,
        "form \"review\" is attached to pocket \"project-x\" and used by 2 nodes"
    );
    assert!(reg.get("review").unwrap().is_some());
    // Unused and unreferenced: all versions go, and the name can be defined again from version 1.
    reg.update(&{
        let mut d = plain("review", &["memo", "fact"]);
        d.instruction = "Review a memo.".into();
        d
    })
    .unwrap();
    assert_eq!(reg.delete("review", |_| Ok(None)).unwrap(), 2);
    assert!(
        reg.get("review").unwrap().is_none() && reg.get_version("review", 1).unwrap().is_none()
    );
    assert_eq!(
        reg.delete("review", |_| Ok(None)).unwrap_err(),
        "form \"review\" not found"
    );
    assert_eq!(reg.delete("memo", |_| Ok(None)).unwrap(), 1);
    assert_eq!(reg.define(&plain("memo", &[])).unwrap().version, 1);
}

#[test]
fn limits_are_enforced_and_never_above_the_ceilings() {
    let tmp = TempDir::new("limits");
    let reg = Registry::at(&tmp.0).unwrap().with_limits(Limits {
        forms: 2,
        versions: 2,
        definition_bytes: 300,
    });
    reg.define(&plain("a", &[])).unwrap();
    reg.define(&plain("b", &[])).unwrap();
    assert_eq!(
        reg.define(&plain("c", &[])).unwrap_err(),
        "form registry is full (2 custom forms)"
    );
    let mut a2 = plain("a", &[]);
    a2.instruction = "v2".into();
    assert_eq!(reg.update(&a2).unwrap().0.version, 2);
    a2.instruction = "v3".into();
    assert_eq!(
        reg.update(&a2).unwrap_err(),
        "form \"a\" reached its version limit (2)"
    );
    let mut big = plain("b", &[]);
    big.instruction = "x".repeat(300);
    assert_eq!(
        reg.update(&big).unwrap_err(),
        "a form definition is at most 300 bytes"
    );
    // A configured limit above the ceiling is clamped to it.
    let wide = Registry::at(&tmp.0).unwrap().with_limits(Limits {
        forms: 1000,
        versions: 1000,
        definition_bytes: 1 << 20,
    });
    let mut huge = plain("c", &[]);
    huge.instruction = "x".repeat(400);
    huge.fields = (0..24)
        .map(|i| serde_json::from_value(json!({"name": format!("f{i}"), "type": "enum", "values": (0..32).map(|j| format!("value-{j:02}")).collect::<Vec<_>>()})).unwrap())
        .collect();
    assert_eq!(
        wide.define(&huge).unwrap_err(),
        "a form definition is at most 8192 bytes"
    );
}

#[test]
fn custom_forms_cap_at_64_by_default() {
    let tmp = TempDir::new("cap");
    let reg = Registry::at(&tmp.0).unwrap();
    for i in 0..64 {
        reg.define(&plain(&format!("f{i}"), &[])).unwrap();
    }
    assert_eq!(
        reg.define(&plain("f64", &[])).unwrap_err(),
        "form registry is full (64 custom forms)"
    );
    assert_eq!(reg.list().unwrap().len(), 68);
}

#[test]
fn a_hand_edited_or_newer_registry_is_refused() {
    let tmp = TempDir::new("damage");
    let reg = Registry::at(&tmp.0).unwrap();
    reg.define(&plain("memo", &[])).unwrap();
    let file = tmp.0.join("forms").join("forms.redb");
    let forms: redb::TableDefinition<&str, &[u8]> = redb::TableDefinition::new("forms_v1");
    let meta: redb::TableDefinition<&str, &[u8]> = redb::TableDefinition::new("meta_v1");
    {
        // Same meaning, different bytes: not canonical, so it is treated as tampered with.
        let db = redb::Database::create(&file).unwrap();
        let w = db.begin_write().unwrap();
        w.open_table(forms)
            .unwrap()
            .insert("memo@00001", br#"{"name":"memo","schema":1}"#.as_slice())
            .unwrap();
        w.commit().unwrap();
    }
    assert_eq!(
        private(&tmp.0, reg.get("memo").unwrap_err()),
        "form registry is damaged"
    );
    {
        let db = redb::Database::create(&file).unwrap();
        let w = db.begin_write().unwrap();
        w.open_table(meta)
            .unwrap()
            .insert("schema", 2u32.to_le_bytes().as_slice())
            .unwrap();
        w.commit().unwrap();
    }
    assert_eq!(
        reg.list().unwrap_err(),
        "form registry was written by a newer memb"
    );
    assert_eq!(
        reg.define(&plain("other", &[])).unwrap_err(),
        "form registry was written by a newer memb"
    );
    std::fs::write(&file, b"not a database").unwrap();
    assert_eq!(
        private(&tmp.0, reg.list().unwrap_err()),
        "form registry is damaged"
    );
}

#[test]
fn a_held_lock_is_busy_and_a_missing_data_folder_is_not_created() {
    let tmp = TempDir::new("lock");
    let reg = Registry::at(&tmp.0).unwrap();
    reg.define(&plain("memo", &[])).unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(tmp.0.join("forms").join("store.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let started = std::time::Instant::now();
    assert_eq!(
        private(&tmp.0, reg.get("memo").unwrap_err()),
        "form registry is busy; try again"
    );
    assert!(started.elapsed() >= std::time::Duration::from_secs(3));
    lock.unlock().unwrap();
    assert!(reg.get("memo").unwrap().is_some());

    let gone = tmp.0.join("not-there");
    let reg = Registry::at(&gone).unwrap();
    assert_eq!(
        reg.define(&plain("memo", &[])).unwrap_err(),
        "memb data folder does not exist"
    );
    assert!(!gone.exists());
}

#[test]
fn a_link_at_the_forms_folder_is_refused_not_followed() {
    let tmp = TempDir::new("link");
    let elsewhere = tmp.0.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let data = tmp.0.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let forms = data.join("forms");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&forms)
            .arg(&elsewhere)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "could not create a junction");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &forms).unwrap();
    let reg = Registry::at(&data).unwrap();
    assert_eq!(
        reg.list().unwrap_err(),
        "the forms folder is not a plain folder"
    );
    assert_eq!(
        reg.define(&plain("memo", &[])).unwrap_err(),
        "the forms folder is not a plain folder"
    );
    assert_eq!(
        std::fs::read_dir(&elsewhere).unwrap().count(),
        0,
        "something was written through the link"
    );
    // A file where the folder should be is refused the same way.
    std::fs::remove_dir(&forms)
        .or_else(|_| std::fs::remove_file(&forms))
        .unwrap();
    std::fs::write(&forms, b"x").unwrap();
    assert_eq!(
        reg.list().unwrap_err(),
        "the forms folder is not a plain folder"
    );
}
