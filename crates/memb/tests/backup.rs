//! `memb export`, `memb import` and `memb backup` on the real binary (0.62.0). Two data folders
//! stand for two machines; nothing here touches a real store, task or daemon.
use memb_core::{Draft, EdgeSpec, Form, NodePatch, NodeStatus};
use memb_store::Store;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct Pc(PathBuf);

impl Pc {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("memb-transfer-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        Pc(dir)
    }
    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
    fn file(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
    fn run(&self, args: &[&str], stdin: &str) -> (i32, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_memb"))
            .args(args)
            .env_clear()
            .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
            .env("MEMB_DATA_DIR", self.data())
            .env("MEMB_NO_FIRST_RUN", "1")
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_NO_TASK_START", "1")
            .env("MEMB_EMBED_DISABLE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let o = child.wait_with_output().unwrap();
        let text = [o.stdout, o.stderr].concat();
        (o.status.code().unwrap(), String::from_utf8(text).unwrap())
    }
    fn ok(&self, args: &[&str]) -> String {
        let (code, text) = self.run(args, "");
        assert_eq!(code, 0, "{args:?}: {text}");
        text
    }
    fn refused(&self, args: &[&str], say: &str) {
        let (code, text) = self.run(args, "");
        assert_ne!(code, 0, "{args:?}: {text}");
        assert!(text.contains(say), "{args:?}: {text}");
    }
    fn store(&self) -> Store {
        Store::open(&self.data()).unwrap()
    }
    fn backups(&self, kind: &str) -> Vec<String> {
        let Ok(dir) = fs::read_dir(self.0.join("backups")) else {
            return Vec::new();
        };
        dir.map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&format!("memb-{kind}-")))
            .collect()
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn add(s: &Store, form: Form, title: &str, to: &[u64]) -> u64 {
    std::thread::sleep(std::time::Duration::from_millis(3));
    s.remember(Draft {
        title: title.into(),
        desc: format!("About {title}."),
        form,
        edges: to.iter().map(|t| EdgeSpec::to(*t)).collect(),
        properties: BTreeMap::new(),
    })
    .unwrap()
    .id
}

fn rename(s: &Store, id: u64, title: &str) {
    std::thread::sleep(std::time::Duration::from_millis(3));
    let patch = NodePatch {
        title: Some(title.into()),
        desc: None,
        edges: None,
        properties: None,
    };
    s.update(id, patch).unwrap();
}

fn titles(s: &Store) -> Vec<String> {
    let mut t: Vec<String> = s
        .load_all_nodes()
        .unwrap()
        .into_values()
        .filter(|n| n.status == NodeStatus::Active)
        .map(|n| n.title)
        .collect();
    t.sort();
    t
}

#[test]
fn two_machines_of_one_copy_come_together() {
    let (a, b) = (Pc::new("a"), Pc::new("b"));
    let topic = add(&a.store(), Form::Topic, "Pier", &[]);
    let fact = add(&a.store(), Form::Fact, "Port 1", &[topic]);
    let first = a.file("first.json");
    a.ok(&["export", "--out", &first]);
    a.refused(&["export", "--out", &first], "exists already");
    let said = b.ok(&["import", &first]);
    assert!(said.contains("2 added"), "{said}");
    // They branch: a node of its own on each, under the same number, and one changed on both.
    add(&a.store(), Form::Fact, "Only A", &[topic]);
    add(&b.store(), Form::Fact, "Only B", &[topic]);
    rename(&a.store(), fact, "Port 2");
    rename(&b.store(), fact, "Port 3");
    let (from_a, from_b) = (a.file("a.json"), a.file("b.json"));
    a.ok(&["export", "memory", "--out", &from_a]);
    let dry = b.ok(&["import", &from_a, "--dry-run"]);
    assert!(dry.contains("1 added, 0 updated, 1 kept"), "{dry}");
    assert_eq!(titles(&b.store()), ["Only B", "Pier", "Port 3"]);
    b.ok(&["import", &from_a]);
    b.ok(&["export", "--out", &from_b]);
    a.ok(&["import", &from_b]);
    assert_eq!(titles(&a.store()), ["Only A", "Only B", "Pier", "Port 3"]);
    assert_eq!(titles(&a.store()), titles(&b.store()));
    b.ok(&["doctor"]);
    // An export holds no conversation and no path.
    let text = fs::read_to_string(&from_a).unwrap();
    assert!(!text.contains("transfer-a"));
}

#[test]
fn another_memory_pocket_is_only_merged_when_you_say_so() {
    let (a, b) = (Pc::new("own-a"), Pc::new("own-b"));
    add(&a.store(), Form::Topic, "Pier", &[]);
    add(&b.store(), Form::Topic, "Quay", &[]);
    let file = a.file("a.json");
    a.ok(&["export", "--out", &file]);
    b.refused(&["import", &file], "another Memory Pocket");
    b.refused(
        &["import", &file, "--replace", "--yes"],
        "another Memory Pocket",
    );
    assert_eq!(titles(&b.store()), ["Quay"]);
    assert!(b.backups("before-import").is_empty());
    b.ok(&["import", &file, "--into", "memory"]);
    assert_eq!(titles(&b.store()), ["Pier", "Quay"]);
    // From then on it is known. Each import makes a backup first, also within one second.
    for _ in 0..3 {
        assert!(b.ok(&["import", &file]).contains("0 added"));
    }
    assert_eq!(b.backups("before-import").len(), 4);
    for bad in [
        &["import"][..],
        &["import", "--replace"],
        &["import", &file, "--what"],
        &["export"],
        &["backup"],
    ] {
        assert_eq!(b.run(bad, "").0, 2, "{bad:?}");
    }
    let plain = b.file("x.json");
    fs::write(&plain, "{}").unwrap();
    b.refused(&["import", &plain], "not a memb export or backup");
    b.refused(&["import", "nowhere.json"], "cannot be opened");
}

fn form(name: &str) -> Value {
    json!({"schema": 1, "name": name, "title": {"max_bytes": 80},
        "desc": {"mode": "optional", "max_bytes": 400}, "fields": []})
}

#[test]
fn a_custom_pocket_travels_with_its_forms_and_is_known_by_its_id() {
    let (a, b) = (Pc::new("pocket-a"), Pc::new("pocket-b"));
    let def = a.file("form.json");
    fs::write(&def, form("dish").to_string()).unwrap();
    let (code, said) = a.run(&["form", "define", &def], "");
    assert_eq!(code, 0, "{said}");
    a.ok(&[
        "pocket",
        "create",
        "recipes",
        "--title",
        "Recipes",
        "--attach",
        "topic,dish",
    ]);
    let (s, _) = Store::open_pocket(&a.data(), "recipes").unwrap();
    add(&s, Form::Topic, "Soups", &[]);
    let file = a.file("recipes.json");
    a.ok(&["export", "recipes", "--out", &file]);
    // A pocket of the same name is another pocket.
    b.store();
    b.ok(&[
        "pocket", "create", "recipes", "--title", "Mine", "--attach", "topic",
    ]);
    let said = b.ok(&["import", &file]);
    assert!(said.contains("pocket recipes-2 (new)"), "{said}");
    let (theirs, meta) = Store::open_pocket(&b.data(), "recipes-2").unwrap();
    assert_eq!(titles(&theirs), ["Soups"]);
    assert_eq!((meta.title.as_str(), meta.attached.len()), ("Recipes", 2));
    assert!(b.ok(&["form", "show", "dish"]).contains("dish"));
    // The next export finds it under its other name.
    add(&s, Form::Topic, "Stews", &[]);
    let next = a.file("next.json");
    a.ok(&["export", "recipes", "--out", &next]);
    let said = b.ok(&["import", &next]);
    assert!(said.contains("pocket recipes-2: 1 added"), "{said}");
    b.refused(&["import", &next, "--into", "memory"], "cannot be merged");
    // Replacing another pocket on purpose withdraws what is here; it is not wiped.
    let (mine, _) = Store::open_pocket(&b.data(), "recipes").unwrap();
    let own = mine.identity().unwrap().uid;
    add(&mine, Form::Topic, "Heron", &[]);
    a.ok(&["backup", "now"]);
    let saved = a.0.join("backups").join(a.backups("manual").remove(0));
    let saved = saved.to_string_lossy();
    let said = b.ok(&[
        "import",
        &saved,
        "--pocket",
        "recipes",
        "--into",
        "recipes",
        "--replace",
        "--yes",
    ]);
    assert!(said.contains("another pocket than the one"), "{said}");
    assert!(said.contains("1 withdrawn"), "{said}");
    assert_eq!(titles(&mine), ["Soups", "Stews"]);
    assert_eq!(mine.load_all_nodes().unwrap().len(), 3);
    assert_eq!(mine.identity().unwrap().uid, own);
    b.ok(&["pocket", "read-only", "recipes-2"]);
    b.refused(&["import", &next], "read-only");
}

#[test]
fn a_backup_goes_back_whole_or_brings_back_what_is_missing() {
    let a = Pc::new("backup");
    let topic = add(&a.store(), Form::Topic, "Pier", &[]);
    let fact = add(&a.store(), Form::Fact, "Port 1", &[topic]);
    a.ok(&[
        "pocket", "create", "recipes", "--title", "Recipes", "--attach", "topic",
    ]);
    let (s, _) = Store::open_pocket(&a.data(), "recipes").unwrap();
    add(&s, Form::Topic, "Soups", &[]);
    let said = a.ok(&["backup", "now"]);
    assert!(said.contains("3 node(s) of 2 pocket(s)"), "{said}");
    let name = a.backups("manual").remove(0);
    assert!(a.ok(&["backup", "list"]).contains(&name));
    rename(&a.store(), fact, "Port 2");
    add(&a.store(), Form::Fact, "Later", &[topic]);
    add(&s, Form::Topic, "Stews", &[]);
    // Delta: nothing is missing, so nothing changes.
    let said = a.ok(&["import", &name, "--pocket", "memory"]);
    assert!(said.contains("0 added, 0 updated, 1 kept"), "{said}");
    assert_eq!(titles(&a.store()), ["Later", "Pier", "Port 2"]);
    // Replace asks first, and saves the present state.
    let args = ["import", name.as_str(), "--replace"];
    let (code, said) = a.run(&args, "no\n");
    assert!(code == 1 && said.contains("cancelled"), "{said}");
    assert_eq!(titles(&a.store()), ["Later", "Pier", "Port 2"]);
    let (code, said) = a.run(&args, "REPLACE\n");
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("conversations included"), "{said}");
    assert_eq!(titles(&a.store()), ["Pier", "Port 1"]);
    let (s, _) = Store::open_pocket(&a.data(), "recipes").unwrap();
    assert_eq!(titles(&s), ["Soups"]);
    // And back again from the copy memb made before it.
    let mut saved = a.backups("before-import");
    saved.sort();
    let last = saved.pop().unwrap();
    a.ok(&["import", &last, "--replace", "--yes"]);
    assert_eq!(titles(&a.store()), ["Later", "Pier", "Port 2"]);
    // A backup with one flipped byte is refused and changes nothing.
    let bad = a.file("bad.tar.gz");
    let mut raw = fs::read(a.0.join("backups").join(&name)).unwrap();
    let at = raw.len() / 2;
    raw[at] ^= 0x40;
    fs::write(&bad, &raw).unwrap();
    a.refused(&["import", &bad, "--replace", "--yes"], "damaged");
    fs::write(&bad, &raw[..at]).unwrap();
    a.refused(&["import", &bad, "--replace", "--yes"], "damaged");
    assert_eq!(titles(&a.store()), ["Later", "Pier", "Port 2"]);
    let left = |d: &Path| {
        let mut it = fs::read_dir(d).unwrap().flatten();
        it.any(|f| f.file_name().to_string_lossy().starts_with(".transfer-"))
    };
    assert!(!left(&a.data()));
    let doctor = a.run(&["doctor"], "").1;
    assert!(doctor.contains("backups: 0 automatic"), "{doctor}");
}

#[test]
fn a_backup_makes_a_new_machine_the_same() {
    let (a, b) = (Pc::new("full-a"), Pc::new("full-b"));
    add(&a.store(), Form::Topic, "Pier", &[]);
    a.ok(&[
        "pocket", "create", "recipes", "--title", "Recipes", "--attach", "topic",
    ]);
    let (s, _) = Store::open_pocket(&a.data(), "recipes").unwrap();
    add(&s, Form::Topic, "Soups", &[]);
    a.ok(&["backup", "now"]);
    let file = a.0.join("backups").join(a.backups("manual").remove(0));
    b.ok(&["import", &file.to_string_lossy(), "--replace", "--yes"]);
    assert_eq!(titles(&b.store()), ["Pier"]);
    let (theirs, _) = Store::open_pocket(&b.data(), "recipes").unwrap();
    assert_eq!(titles(&theirs), ["Soups"]);
    assert_eq!(theirs.identity().unwrap(), s.identity().unwrap());
    assert_eq!(b.store().identity().unwrap(), a.store().identity().unwrap());
}
