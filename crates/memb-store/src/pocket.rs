//! Pocket storage (T062 phase P2).
//!
//! The Memory Pocket is the data folder itself (`memory.redb`, unchanged). A custom pocket is a
//! folder `<data>/pockets/<id>/` that holds its own `memory.redb`, `store.lock` and `kb.version`
//! and one record `pocket_meta_v1` (title, description, switches, the forms attached to it). A
//! pocket's `Store` is an ordinary `Store` rooted at that folder, so its nodes, vectors, hot
//! index and version counter are all its own: nothing is shared between pockets and deleting a
//! pocket is deleting a folder.
//!
//! Opening never creates (`Store::open_pocket` refuses a missing folder, so a typo answers "no
//! such pocket"); only `Store::create_pocket` creates one. One lock is new: `pockets/.admin.lock`,
//! taken shared while a pocket is opened and exclusive while one is created, so a create never
//! races an open. (Delete, restore and purge arrive with the pocket tools and will hold it for
//! the whole operation.)
//!
//! The Memory Pocket's file is not touched by anything here, so an older program still reads it.

use super::{now_ms, Store, MAX_NODES};
use memb_core::{Form, DEFAULT_POCKET};
use redb::{Database, TableDefinition};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The id of the built-in pocket. A custom pocket can never take it.
pub const MEMORY_POCKET: &str = DEFAULT_POCKET;
/// Most custom pockets there can be.
pub const MAX_POCKETS: usize = 16;
/// Most nodes one custom pocket holds.
pub const MAX_POCKET_NODES: usize = 20_000;
/// The schema number of `pocket_meta_v1`.
pub const POCKET_META_SCHEMA: u32 = 1;
/// Most bytes of a pocket's title and of its description.
pub const MAX_POCKET_TITLE_BYTES: usize = 80;
pub const MAX_POCKET_DESC_BYTES: usize = 160;

const POCKET_META_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("pocket_meta_v1");
const META_KEY: &str = "meta";
const POCKETS_DIR: &str = "pockets";
const ADMIN_LOCK: &str = ".admin.lock";

/// Names a custom pocket may not take: the built-in pocket, folders memb itself keeps in the data
/// folder, and the Windows device names (a folder of that name cannot be used on Windows).
const RESERVED: &[&str] = &[
    "memory", "default", "all", "system", "pockets", "forms", "models", "secrets", "config", "curator-sandbox", "tmp", "trash",
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4",
    "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Whether a pocket accepts writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PocketMode {
    #[serde(rename = "read-write")]
    ReadWrite,
    #[serde(rename = "read-only")]
    ReadOnly,
}

/// The record in a custom pocket's own file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PocketMeta {
    pub schema: u32,
    /// Immutable; equals the folder name.
    pub id: String,
    pub title: String,
    pub description: String,
    pub enabled: bool,
    pub mode: PocketMode,
    /// The forms that can be written in this pocket (names).
    pub attached: Vec<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// A pocket id: `[a-z][a-z0-9-]{0,31}`, not ending in `-`, no `--`, and not reserved. (`memory` is
/// reserved: it names the built-in pocket and is routed by the caller, never opened as a custom
/// one.) The messages are fixed and never quote the id.
pub fn check_pocket_id(id: &str) -> Result<(), String> {
    let bytes = id.as_bytes();
    let shape = !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !id.ends_with('-')
        && !id.contains("--");
    if !shape {
        return Err("pocket id is not valid".into());
    }
    if RESERVED.contains(&id) {
        return Err("pocket id is reserved".into());
    }
    Ok(())
}

fn pockets_dir(data_root: &Path) -> PathBuf {
    data_root.join(POCKETS_DIR)
}

#[cfg(windows)]
fn is_reparse_point(m: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_: &fs::Metadata) -> bool {
    false
}

/// `Ok(true)` for a plain folder, `Ok(false)` when there is nothing there, an error for a link,
/// a junction or a file (never followed, nothing is written through it).
fn plain_folder(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() || is_reparse_point(&m) => {
            Err("the pockets folder is not a plain folder".into())
        }
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("create data dir: the pockets folder cannot be read".into()),
    }
}

/// The admin lock, shared or exclusive, released when dropped.
struct AdminLock {
    file: fs::File,
}

impl Drop for AdminLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn admin_lock(pockets: &Path, exclusive: bool) -> Result<AdminLock, String> {
    let path = pockets.join(ADMIN_LOCK);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|_| "open lock file: the pockets admin lock cannot be opened".to_string())?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let attempt = if exclusive { file.try_lock() } else { file.try_lock_shared() };
        match attempt {
            Ok(()) => return Ok(AdminLock { file }),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Err(TryLockError::WouldBlock) => return Err("timed out waiting for OS lock on the pockets admin lock".into()),
            Err(TryLockError::Error(_)) => return Err("OS lock failed on the pockets admin lock".into()),
        }
    }
}

/// The ids of the custom pockets that exist (folders with a valid id), in id order. A missing
/// `pockets/` folder is no pockets; a link there is refused.
pub fn pocket_ids(data_root: &Path) -> Result<Vec<String>, String> {
    let dir = pockets_dir(data_root);
    if !plain_folder(&dir)? {
        return Ok(Vec::new());
    }
    let mut ids = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|_| "create data dir: the pockets folder cannot be read".to_string())? {
        let entry = entry.map_err(|_| "create data dir: the pockets folder cannot be read".to_string())?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if check_pocket_id(&name).is_ok() && plain_folder(&entry.path()).unwrap_or(false) {
            ids.push(name);
        }
    }
    ids.sort();
    Ok(ids)
}

fn check_text(label_ok: bool, text: &str, limit: usize) -> bool {
    label_ok && text.len() <= limit && !text.chars().any(|c| c.is_control())
}

impl Store {
    /// The pocket this store is: `memory`, or the id of a custom pocket.
    pub fn pocket_id(&self) -> &str {
        &self.pocket
    }

    /// The most nodes this store holds.
    pub fn max_nodes(&self) -> usize {
        self.max_nodes
    }

    /// Opens an existing custom pocket. It never creates one: a missing folder is "no such
    /// pocket". The returned store carries the pocket's id (its nodes say so) and the pocket
    /// node limit.
    pub fn open_pocket(data_root: &Path, id: &str) -> Result<(Store, PocketMeta), String> {
        // A reserved id cannot name a pocket, so there is none to open.
        match check_pocket_id(id) {
            Err(e) if e == "pocket id is reserved" => return Err("no such pocket".into()),
            other => other?,
        }
        if !data_root.is_absolute() {
            return Err("MEMB_DATA_DIR must be an absolute path".into());
        }
        let pockets = pockets_dir(data_root);
        if !plain_folder(&pockets)? {
            return Err("no such pocket".into());
        }
        let folder = pockets.join(id);
        if !plain_folder(&folder)? {
            return Err("no such pocket".into());
        }
        let _admin = admin_lock(&pockets, false)?;
        let mut store = Store::open(&folder)?;
        store.pocket = id.to_owned();
        store.max_nodes = MAX_POCKET_NODES.min(MAX_NODES);
        let meta = store.pocket_meta()?.ok_or("pocket metadata is damaged")?;
        if meta.id != id {
            return Err("pocket metadata is damaged".into());
        }
        Ok((store, meta))
    }

    /// Creates a custom pocket (an internal function until the pocket tools exist): the folder,
    /// its own store file and the metadata record. `attach` names the forms that can be written
    /// in it. Refused: a bad or reserved id, an id that exists, the 16-pocket limit, a data folder
    /// that does not exist, text over the limits.
    pub fn create_pocket(
        data_root: &Path,
        id: &str,
        title: &str,
        description: &str,
        attach: &[&str],
    ) -> Result<PocketMeta, String> {
        check_pocket_id(id)?;
        if !check_text(true, title, MAX_POCKET_TITLE_BYTES) || !check_text(true, description, MAX_POCKET_DESC_BYTES) {
            return Err("pocket title or description is too long or has control characters".into());
        }
        let mut attached: Vec<String> = Vec::new();
        for name in attach {
            if !matches!(*name, "topic" | "fact" | "claim") {
                return Err("form is not attached to this pocket".into());
            }
            if !attached.iter().any(|a| a == name) {
                attached.push((*name).to_owned());
            }
        }
        if !data_root.is_absolute() {
            return Err("MEMB_DATA_DIR must be an absolute path".into());
        }
        if !matches!(fs::symlink_metadata(data_root), Ok(m) if m.is_dir()) {
            return Err("create data dir: the memb data folder does not exist".into());
        }
        let pockets = pockets_dir(data_root);
        if !plain_folder(&pockets)? {
            match fs::create_dir(&pockets) {
                Ok(()) => {}
                // another create made it first: fine, as long as it is a plain folder
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && plain_folder(&pockets)? => {}
                Err(_) => return Err("create data dir: the pockets folder cannot be created".into()),
            }
        }
        let _admin = admin_lock(&pockets, true)?;
        let existing = pocket_ids(data_root)?;
        if existing.iter().any(|e| e == id) {
            return Err("a pocket with that id already exists".into());
        }
        if existing.len() >= MAX_POCKETS {
            return Err(format!("pocket limit reached ({MAX_POCKETS})"));
        }
        let folder = pockets.join(id);
        fs::create_dir(&folder).map_err(|_| "create data dir: the pocket folder cannot be created".to_string())?;
        let made = (|| {
            let mut store = Store::open(&folder)?;
            store.pocket = id.to_owned();
            let now = now_ms();
            let meta = PocketMeta {
                schema: POCKET_META_SCHEMA,
                id: id.to_owned(),
                title: title.to_owned(),
                description: description.to_owned(),
                enabled: true,
                mode: PocketMode::ReadWrite,
                attached,
                created_ms: now,
                updated_ms: now,
            };
            store.write_pocket_meta(&meta)?;
            Ok(meta)
        })();
        if made.is_err() {
            // Nothing else can be in a folder that was just created under the exclusive lock.
            let _ = fs::remove_dir_all(&folder);
        }
        made
    }

    /// Changes a custom pocket's record (an internal function until the `update_pocket` tool
    /// exists): `change` edits a copy; the id, the schema and the attached forms are checked
    /// again (only built-in forms can be attached for now) and the record is written back.
    pub fn update_pocket_meta(
        data_root: &Path,
        id: &str,
        change: impl FnOnce(&mut PocketMeta),
    ) -> Result<PocketMeta, String> {
        let (store, mut meta) = Store::open_pocket(data_root, id)?;
        change(&mut meta);
        if meta.id != id
            || meta.schema != POCKET_META_SCHEMA
            || !check_text(true, &meta.title, MAX_POCKET_TITLE_BYTES)
            || !check_text(true, &meta.description, MAX_POCKET_DESC_BYTES)
        {
            return Err("pocket title or description is too long or has control characters".into());
        }
        if meta.attached.iter().any(|a| !matches!(a.as_str(), "topic" | "fact" | "claim")) {
            return Err("form is not attached to this pocket".into());
        }
        meta.updated_ms = now_ms();
        store.write_pocket_meta(&meta)?;
        Ok(meta)
    }

    /// The pocket's own record, or `None` in a store that has none (the Memory Pocket).
    pub fn pocket_meta(&self) -> Result<Option<PocketMeta>, String> {
        self.with_db(Self::read_pocket_meta)
    }

    fn read_pocket_meta(db: &Database) -> Result<Option<PocketMeta>, String> {
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let table = match r.open_table(POCKET_META_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let Some(raw) = table.get(META_KEY).map_err(|e| e.to_string())? else { return Ok(None) };
        let meta: PocketMeta =
            serde_json::from_slice(raw.value()).map_err(|_| "pocket metadata is damaged".to_string())?;
        if meta.schema != POCKET_META_SCHEMA {
            return Err("pocket metadata is damaged".into());
        }
        Ok(Some(meta))
    }

    fn write_pocket_meta(&self, meta: &PocketMeta) -> Result<(), String> {
        let bytes = serde_json::to_vec(meta).map_err(|e| e.to_string())?;
        self.with_db(|db| {
            let w = db.begin_write().map_err(|e| e.to_string())?;
            {
                let mut t = w.open_table(POCKET_META_TABLE).map_err(|e| e.to_string())?;
                t.insert(META_KEY, bytes.as_slice()).map_err(|e| e.to_string())?;
            }
            w.commit().map_err(|e| e.to_string())
        })
    }

    /// The rules of a custom pocket on every write, checked under the store lock with the
    /// pocket's own record: it is switched on, it takes writes and the form is attached. The
    /// Memory Pocket has no record and no rules here.
    pub(crate) fn check_pocket_write(&self, db: &Database, form: Option<Form>) -> Result<(), String> {
        if self.pocket == MEMORY_POCKET {
            return Ok(());
        }
        let meta = Self::read_pocket_meta(db)?.ok_or("pocket metadata is damaged")?;
        if !meta.enabled {
            return Err("pocket is switched off".into());
        }
        if meta.mode == PocketMode::ReadOnly {
            return Err("pocket is read-only".into());
        }
        if let Some(form) = form {
            if !meta.attached.iter().any(|a| a == form.name()) {
                return Err("form is not attached to this pocket".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify;
    use crate::ErrorKind;
    use memb_core::{Draft, EdgeSpec};
    use std::collections::BTreeMap;

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "memb_pocket_{tag}_{}_{}_{}",
            std::process::id(),
            now_ms(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn draft(title: &str, form: Form, targets: &[u64]) -> Draft {
        Draft {
            title: title.into(),
            desc: format!("{title} in detail"),
            form,
            edges: targets.iter().map(|t| EdgeSpec::to(*t)).collect(),
            properties: BTreeMap::new(),
        }
    }

    const ALL: [&str; 3] = ["topic", "fact", "claim"];

    #[test]
    fn pocket_ids_follow_the_charset_and_the_reserved_list() {
        for ok in ["a", "lab", "project-x", "p2", "a-b-c", &"a".repeat(32)] {
            assert_eq!(check_pocket_id(ok), Ok(()), "{ok}");
        }
        for bad in ["", "Lab", "2lab", "-lab", "lab-", "la--b", "la b", "lab/x", "lab.x", "lab_x", "l\u{e9}", &"a".repeat(33), "..", "a\\b"] {
            assert_eq!(check_pocket_id(bad), Err("pocket id is not valid".into()), "{bad:?}");
        }
        for reserved in [
            "memory", "default", "all", "system", "pockets", "forms", "models", "secrets", "config", "curator-sandbox", "tmp", "trash",
            "con", "prn", "aux", "nul", "com1", "com9", "lpt1", "lpt9",
        ] {
            assert_eq!(check_pocket_id(reserved), Err("pocket id is reserved".into()), "{reserved}");
        }
    }

    #[test]
    fn creating_makes_a_folder_with_its_own_store_and_opening_never_creates() {
        let root = temp_dir("create");
        // nothing exists yet: a typo or a missing pockets folder is "no such pocket", and nothing appears
        assert_eq!(Store::open_pocket(&root, "lab").unwrap_err(), "no such pocket");
        assert!(!root.join("pockets").exists());
        let meta = Store::create_pocket(&root, "lab", "Lab", "scratch pad", &ALL).unwrap();
        assert_eq!((meta.id.as_str(), meta.enabled, meta.mode), ("lab", true, PocketMode::ReadWrite));
        assert!(root.join("pockets/lab/memory.redb").is_file() && root.join("pockets/lab/store.lock").is_file());
        assert_eq!(Store::open_pocket(&root, "projct-x").unwrap_err(), "no such pocket");
        assert!(!root.join("pockets/projct-x").exists(), "opening must never create a pocket");
        assert_eq!(Store::open_pocket(&root, "default").unwrap_err(), "no such pocket");
        assert_eq!(Store::open_pocket(&root, "Bad Id").unwrap_err(), "pocket id is not valid");
        let (store, again) = Store::open_pocket(&root, "lab").unwrap();
        assert_eq!(again, meta);
        assert_eq!((store.pocket_id(), store.max_nodes()), ("lab", MAX_POCKET_NODES));
        assert_eq!(pocket_ids(&root).unwrap(), vec!["lab".to_string()]);
        // a second create of the same id, and an id that cannot be a pocket
        assert_eq!(Store::create_pocket(&root, "lab", "", "", &[]).unwrap_err(), "a pocket with that id already exists");
        assert_eq!(Store::create_pocket(&root, "memory", "", "", &[]).unwrap_err(), "pocket id is reserved");
        assert_eq!(Store::create_pocket(&root, "x", "t", "d", &["essay"]).unwrap_err(), "form is not attached to this pocket");
        assert!(!root.join("pockets/x").exists(), "a refused create leaves no folder");
    }

    #[test]
    fn a_missing_data_folder_is_not_created_by_a_pocket() {
        let root = temp_dir("missing").join("nowhere");
        let error = Store::create_pocket(&root, "lab", "", "", &[]).unwrap_err();
        assert_eq!(classify(&error), ErrorKind::DataFolder, "{error}");
        assert!(!root.exists());
    }

    #[test]
    fn pockets_are_siloed_numbered_separately_and_stamp_their_nodes() {
        let root = temp_dir("silo");
        let memory = Store::open(&root).unwrap();
        Store::create_pocket(&root, "lab", "Lab", "", &ALL).unwrap();
        Store::create_pocket(&root, "kit", "Kit", "", &ALL).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        let (kit, _) = Store::open_pocket(&root, "kit").unwrap();
        let m1 = memory.remember(draft("Memory topic", Form::Topic, &[])).unwrap();
        let m2 = memory.remember(draft("Memory topic two", Form::Topic, &[])).unwrap();
        let l1 = lab.remember(draft("Lab topic", Form::Topic, &[])).unwrap();
        let k1 = kit.remember(draft("Kit topic", Form::Topic, &[])).unwrap();
        assert_eq!((m1.id, m2.id, l1.id, k1.id), (1, 2, 1, 1), "each pocket numbers its own nodes");
        assert_eq!((m1.pocket.as_str(), l1.pocket.as_str(), k1.pocket.as_str()), ("memory", "lab", "kit"));
        assert_eq!(lab.load_all_nodes().unwrap().len(), 1);
        assert_eq!(lab.search_lexical_ids("Memory", 10).unwrap(), Vec::<u64>::new());
        assert_eq!(lab.search_lexical_ids("Lab", 10).unwrap(), vec![1]);
        assert_eq!(memory.search_lexical_ids("Lab", 10).unwrap(), Vec::<u64>::new());
        // an edge never crosses pockets: id 2 exists in memory, not in lab
        let error = lab.remember(draft("A fact", Form::Fact, &[m2.id])).unwrap_err();
        assert_eq!(classify(&error), ErrorKind::NotFound, "{error}");
        // and the stored record says which pocket it is in
        assert_eq!(lab.inspect(1).unwrap().unwrap().pocket, "lab");
    }

    #[test]
    fn the_memory_pockets_file_is_untouched_by_pockets() {
        let root = temp_dir("untouched");
        let memory = Store::open(&root).unwrap();
        memory.remember(draft("Memory topic", Form::Topic, &[])).unwrap();
        let before = fs::read(root.join("memory.redb")).unwrap();
        Store::create_pocket(&root, "lab", "Lab", "", &ALL).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        lab.remember(draft("Lab topic", Form::Topic, &[])).unwrap();
        lab.retract(1, None, false).unwrap();
        assert_eq!(fs::read(root.join("memory.redb")).unwrap(), before, "the Memory Pocket's file changed");
    }

    #[test]
    fn the_limits_are_sixteen_pockets_and_the_node_limit() {
        let root = temp_dir("limits");
        for i in 0..MAX_POCKETS {
            Store::create_pocket(&root, &format!("p{i}"), "", "", &ALL).unwrap();
        }
        let error = Store::create_pocket(&root, "one-more", "", "", &[]).unwrap_err();
        assert_eq!(error, "pocket limit reached (16)");
        assert_eq!(classify(&error), ErrorKind::LimitReached);
        assert_eq!(pocket_ids(&root).unwrap().len(), 16);
        assert!(!root.join("pockets/one-more").exists());
        // the node limit of a pocket is the store's own limit
        let (small, _) = Store::open_pocket(&root, "p0").unwrap();
        let small = small.with_max_nodes(2);
        small.remember(draft("one", Form::Topic, &[])).unwrap();
        small.remember(draft("two", Form::Topic, &[])).unwrap();
        let error = small.remember(draft("three", Form::Topic, &[])).unwrap_err();
        assert_eq!(classify(&error), ErrorKind::LimitReached, "{error}");
        assert_eq!(MAX_POCKET_NODES, 20_000);
    }

    #[test]
    fn attached_forms_the_mode_and_the_switch_are_checked_on_every_write() {
        let root = temp_dir("rules");
        Store::create_pocket(&root, "lab", "Lab", "", &["topic"]).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        let t = lab.remember(draft("Topic", Form::Topic, &[])).unwrap();
        let error = lab.remember(draft("Fact", Form::Fact, &[t.id])).unwrap_err();
        assert_eq!(error, "form is not attached to this pocket");
        assert_eq!(classify(&error), ErrorKind::Invalid);
        // attaching the fact form lets it through
        Store::update_pocket_meta(&root, "lab", |m| m.attached.push("fact".into())).unwrap();
        let f = lab.remember(draft("Fact", Form::Fact, &[t.id])).unwrap();
        // read-only: every write refuses, reads work
        Store::update_pocket_meta(&root, "lab", |m| m.mode = PocketMode::ReadOnly).unwrap();
        for result in [
            lab.remember(draft("Another", Form::Topic, &[])).map(|_| ()),
            lab.update(t.id, memb_core::NodePatch { title: Some("Renamed".into()), ..Default::default() }).map(|_| ()),
            lab.retract(f.id, None, false).map(|_| ()),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error, "pocket is read-only");
            assert_eq!(classify(&error), ErrorKind::Invalid, "read-only must not classify as a data folder problem");
        }
        assert!(lab.inspect(t.id).unwrap().is_some());
        // switched off
        Store::update_pocket_meta(&root, "lab", |m| {
            m.mode = PocketMode::ReadWrite;
            m.enabled = false;
        })
        .unwrap();
        assert_eq!(lab.remember(draft("Another", Form::Topic, &[])).unwrap_err(), "pocket is switched off");
        // the id cannot be changed through the record
        assert!(Store::update_pocket_meta(&root, "lab", |m| m.id = "other".into()).is_err());
        assert_eq!(lab.pocket_meta().unwrap().unwrap().id, "lab");
    }

    #[test]
    fn a_damaged_or_missing_record_is_refused() {
        let root = temp_dir("damaged");
        // a folder that was never made by create_pocket is not a pocket
        fs::create_dir_all(root.join("pockets/stray")).unwrap();
        let error = Store::open_pocket(&root, "stray").unwrap_err();
        assert_eq!(error, "pocket metadata is damaged");
        assert_eq!(classify(&error), ErrorKind::Damaged);
    }

    #[test]
    fn a_link_where_pockets_or_a_pocket_should_be_is_refused_and_nothing_is_written_through_it() {
        let root = temp_dir("links");
        let elsewhere = temp_dir("elsewhere");
        let link = |at: &Path, to: &Path| {
            #[cfg(windows)]
            {
                let status = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(at)
                    .arg(to)
                    .stdout(std::process::Stdio::null())
                    .status()
                    .unwrap();
                assert!(status.success(), "could not create a junction");
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(to, at).unwrap();
        };
        link(&root.join("pockets"), &elsewhere);
        for result in [Store::create_pocket(&root, "lab", "", "", &[]).map(|_| ()), Store::open_pocket(&root, "lab").map(|_| ())] {
            let error = result.unwrap_err();
            assert_eq!(error, "the pockets folder is not a plain folder");
            assert_eq!(classify(&error), ErrorKind::DataFolder);
        }
        assert_eq!(pocket_ids(&root).unwrap_err(), "the pockets folder is not a plain folder");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "something was written through the link");
        // a link in place of one pocket
        let root2 = temp_dir("links2");
        fs::create_dir_all(root2.join("pockets")).unwrap();
        link(&root2.join("pockets").join("lab"), &elsewhere);
        assert_eq!(Store::open_pocket(&root2, "lab").unwrap_err(), "the pockets folder is not a plain folder");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "something was written through the link");
    }

    #[test]
    fn several_creates_of_one_id_leave_exactly_one_pocket() {
        let root = temp_dir("race");
        let handles: Vec<_> = (0..6)
            .map(|_| {
                let root = root.clone();
                std::thread::spawn(move || Store::create_pocket(&root, "lab", "Lab", "", &ALL))
            })
            .collect();
        let results: Vec<Result<PocketMeta, String>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1, "{results:?}");
        assert!(results.iter().filter_map(|r| r.as_ref().err()).all(|e| e == "a pocket with that id already exists"), "{results:?}");
        assert_eq!(pocket_ids(&root).unwrap(), vec!["lab".to_string()]);
    }

    #[test]
    fn a_held_lock_on_one_pocket_does_not_delay_another_or_memory() {
        let root = temp_dir("held");
        let memory = Store::open(&root).unwrap();
        Store::create_pocket(&root, "lab", "", "", &ALL).unwrap();
        Store::create_pocket(&root, "kit", "", "", &ALL).unwrap();
        let (kit, _) = Store::open_pocket(&root, "kit").unwrap();
        let held = OpenOptions::new().read(true).write(true).open(root.join("pockets/lab/store.lock")).unwrap();
        held.try_lock().unwrap();
        let start = Instant::now();
        memory.remember(draft("m", Form::Topic, &[])).unwrap();
        kit.remember(draft("k", Form::Topic, &[])).unwrap();
        assert!(start.elapsed() < Duration::from_secs(2), "a write waited on another pocket's lock");
        // the held pocket itself is busy, with the fixed Busy kind
        let error = Store::open_pocket(&root, "lab").unwrap_err();
        assert_eq!(classify(&error), ErrorKind::Busy, "{error}");
        held.unlock().unwrap();
    }
}
