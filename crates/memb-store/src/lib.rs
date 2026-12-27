mod custom;
mod kind;
pub mod owner;
mod pocket;
mod shape;
mod transfer;
pub use custom::{CustomParts, TargetLookup};
pub use kind::{classify, ErrorKind};
pub use pocket::{
    check_pocket_id, parse_stamp, pocket_ids, trash_entries, utc_stamp, FormUse, PocketMeta,
    PocketMode, PocketUsage, TrashEntry, MAX_POCKETS, MAX_POCKET_NODES, MAX_TRASH_ENTRIES,
    MEMORY_POCKET, POCKET_META_SCHEMA,
};
pub use shape::{
    shape_of, Anchor, FormCount, PocketShape, PropertyKey, Transition, ANCHORS_MAX, SHAPE_LIST_MAX,
};

pub use transfer::{
    pocket_with_identity, Identity, ImportMode, ImportReport, SnapNode, SnapPocket, Snapshot,
    EXPORT_FORMAT, EXPORT_VERSION,
};

use memb_core::{
    normalize_edges, validate_desc, validate_properties, validate_query, validate_title, Draft,
    Edge, EdgeDir, EdgeSpec, Form, Node, NodePatch, NodeStatus, DEFAULT_FORM_VERSION,
    DEFAULT_POCKET, LEGACY_EDGE_LABEL,
};
use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_NODES: usize = 50_000;
const LEGACY_PROJECTS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("projects_v1");
const LEGACY_SNAPSHOT: TableDefinition<&str, &[u8]> = TableDefinition::new("legacy_snapshot_v2");
pub const NODES_TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("notes_v2");
pub const META_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("meta_v2");
/// Knowledge node id -> ids of its active claim children (JSON array, ascending). A derived
/// index: it is valid for exactly the `kb_version` recorded under `adjacency_version`.
const ADJACENCY_TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("adjacency_v1");
/// The most claims one knowledge node adds to a one-hop expansion, so a single busy
/// knowledge node cannot fill the whole result.
pub const CLAIMS_PER_KNOWLEDGE: usize = 4;

/// What a one-hop expansion left out (T069): see `Store::expand_one_hop_capped`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExpandCaps {
    /// The parent fact of a claim seed was not listed.
    pub edges: bool,
    /// A fact seed has an active claim that was not listed.
    pub claims: bool,
}
#[cfg(test)]
thread_local! {
    static SKIP_PUBLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SLOW_VERSION_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
thread_local! {
    static FULL_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times a store has read every node on the calling thread (a counter for tests
/// and diagnostics: retrieval that is meant to avoid full scans can be checked against it).
pub fn full_scan_count() -> usize {
    FULL_SCANS.with(|c| c.get())
}
pub const REVISIONS_TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("revisions_v2");
/// Revisions (past versions) kept for each node since 0.37.0; older ones are removed by
/// [`Store::prune_revisions`].
pub const MAX_NODE_VERSIONS: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revision {
    pub rev_id: u64,
    pub ts_ms: u64,
    pub op: String,
    /// Stored under its old key `note_id`, so programs from before 0.24.0 read the same record.
    #[serde(rename = "note_id", alias = "node_id")]
    pub node_id: u64,
    pub before: Option<Node>,
    pub after: Option<Node>,
}

/// How a node is written to the store. The node is written with `form`, and also with the old
/// name `kind` (same value) so that a program from before 0.23.0, which requires `kind`, can
/// still read a store a newer program wrote. A reader takes `form` and falls back to `kind`.
/// Only the node's own top-level fields get the copy; its properties are never touched.
///
/// The node is also written with `parents`, the ids its out-edges point at (derived from `edges`),
/// so that a program from before 0.25.0, which knows only parents, can still read the store.
/// A program that rewrites the node loses the edge labels (they read back as the form's default)
/// and keeps the targets.
fn stored_node_value(node: &Node) -> Result<serde_json::Value, String> {
    let mut value = serde_json::to_value(node).map_err(|e| e.to_string())?;
    if let Some(map) = value.as_object_mut() {
        // The derived copies are for older programs, which only ever open the Memory Pocket and so
        // never meet a custom form (T062 P3): a node of a custom form carries neither.
        if node.form.is_builtin() {
            if let Some(form) = map.get("form").cloned() {
                map.insert("kind".into(), form);
            }
            map.insert(
                "parents".into(),
                serde_json::to_value(node.parent_ids()).map_err(|e| e.to_string())?,
            );
        }
    }
    Ok(value)
}

fn stored_node(node: &Node) -> Result<Vec<u8>, String> {
    sorted_bytes(stored_node_value(node)?)
}

/// JSON with its keys in alphabetical order, whatever order a caller gave them in: the web
/// framework turns on serde_json's `preserve_order` for the whole program, and the same node must
/// still be the same bytes.
fn sorted_bytes(mut value: serde_json::Value) -> Result<Vec<u8>, String> {
    value.sort_all_objects();
    serde_json::to_vec(&value).map_err(|e| e.to_string())
}

fn stored_rev(rev: &Revision) -> Result<Vec<u8>, String> {
    let mut value = serde_json::to_value(rev).map_err(|e| e.to_string())?;
    if let Some(map) = value.as_object_mut() {
        for (side, node) in [("before", &rev.before), ("after", &rev.after)] {
            if let Some(node) = node {
                map.insert(side.into(), stored_node_value(node)?);
            }
        }
    }
    sorted_bytes(value)
}

/// One thing `Store::graph_check` found: the node, its form and the rule it breaks (a fixed
/// sentence with ids and numbers only, never node text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GraphIssue {
    pub id: u64,
    pub form: Form,
    pub rule: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Counts {
    pub total: usize,
    pub topics: usize,
    #[serde(alias = "knowledge")]
    pub facts: usize,
    pub claims: usize,
    #[serde(default)]
    pub lessons: usize,
}

/// Exact legacy v0.3.0 `projects_v1` schema (`next`, not `next_id`, with alias fallback).
#[derive(Debug, Deserialize)]
struct LegacyProject {
    #[serde(alias = "next_id")]
    #[allow(dead_code)]
    next: u64,
    /// The v0.3.0 file called these `notes`.
    #[serde(rename = "notes")]
    nodes: BTreeMap<u64, LegacyNode>,
}

#[derive(Debug, Deserialize)]
struct LegacyNode {
    id: u64,
    title: String,
    #[serde(alias = "desc")]
    body: String,
    /// The v1 file format called this field `kind`; that spelling is part of the old format.
    #[serde(rename = "kind", alias = "form")]
    form: Form,
    #[serde(default)]
    parents: Vec<u64>,
}

/// RAII guard holding a real OS-level exclusive lock (Rust 1.89 std::fs::File::try_lock).
struct OsLockGuard {
    file: File,
}

impl Drop for OsLockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// The lock every store call takes, for at most three seconds of waiting.
///
/// A waiter can only look now and then, so a process that makes one call after another could let
/// go and take the lock again before anyone looked, and starve the others until they gave up.
/// `store.queue` prevents that: whoever holds it is next, and a process that just finished must
/// take it like everyone else. It is let go once the store lock is held. It only orders the
/// waiters. `store.lock` alone protects the store, so an older memb that does not know the queue
/// stays safe beside this one, and a queue that cannot be used is passed over.
fn acquire_os_lock(root: &Path) -> Result<OsLockGuard, String> {
    fs::create_dir_all(root).map_err(|e| format!("create data dir: {e}"))?;
    let open = |path: &Path| {
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
    };
    let lock_path = root.join("store.lock");
    let file =
        open(&lock_path).map_err(|e| format!("open lock file {}: {e}", lock_path.display()))?;

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut next = None;
    if let Ok(queue) = open(&root.join("store.queue")) {
        loop {
            match queue.try_lock() {
                Ok(()) => {
                    next = Some(OsLockGuard { file: queue });
                    break;
                }
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                // Out of time, or no locking here: one last look at the store lock itself.
                Err(_) => break,
            }
        }
    }
    // Only the one that is next looks often.
    let pause = Duration::from_millis(if next.is_some() { 3 } else { 25 });
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(OsLockGuard { file }),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(pause);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(format!(
                    "timed out waiting for OS lock on {}",
                    lock_path.display()
                ));
            }
            Err(TryLockError::Error(e)) => {
                return Err(format!("OS lock failed on {}: {e}", lock_path.display()));
            }
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// An open database handle that is only ever held under the store lock. When it is closed
/// it reads the committed version, closes the database, and records the version with the
/// database's final length and modification time in `kb.version` (see `Store::kb_version`),
/// so the record is written in the same critical section as the commit it describes.
struct StoreDb<'a> {
    db: Option<Database>,
    store: &'a Store,
}

impl std::ops::Deref for StoreDb<'_> {
    type Target = Database;
    fn deref(&self) -> &Database {
        self.db
            .as_ref()
            .expect("database handle is open until dropped")
    }
}

impl std::ops::DerefMut for StoreDb<'_> {
    fn deref_mut(&mut self) -> &mut Database {
        self.db
            .as_mut()
            .expect("database handle is open until dropped")
    }
}

impl Drop for StoreDb<'_> {
    fn drop(&mut self) {
        let Some(db) = self.db.take() else { return };
        #[cfg(test)]
        if SKIP_PUBLISH.with(|c| c.get()) {
            return;
        }
        let version = Store::kb_version_locked(&db);
        drop(db); // closing rewrites redb's header: stamp the final state
        match version {
            Ok(v) => self.store.write_version_file(v),
            Err(_) => {
                let _ = fs::remove_file(self.store.version_path());
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
    max_nodes: usize,
    /// The pocket this store is: `memory` for the data folder itself, a pocket id for `pockets/<id>`.
    pocket: String,
}

impl Store {
    pub fn open(root: &Path) -> Result<Self, String> {
        if !root.is_absolute() {
            return Err("MEMB_DATA_DIR must be an absolute path".into());
        }
        let store = Self {
            root: root.to_path_buf(),
            max_nodes: MAX_NODES,
            pocket: DEFAULT_POCKET.to_string(),
        };
        let _lock = acquire_os_lock(root)?;
        store.drop_leftover();
        let db = store.open_db()?;
        Self::init_and_migrate_locked(&db)?;
        Self::ensure_uids(&db)?;
        drop(db); // publishes the version record (under the lock) before `store` moves
        Ok(store)
    }

    /// Lower the node limit (config.toml `storage.max_nodes`). It can never exceed
    /// the built-in `MAX_NODES`, and nodes beyond a lowered limit are kept, not removed.
    pub fn with_max_nodes(mut self, max_nodes: usize) -> Self {
        self.max_nodes = max_nodes.clamp(1, MAX_NODES);
        self
    }

    fn open_db(&self) -> Result<StoreDb<'_>, String> {
        let db = Database::builder()
            .set_cache_size(16 * 1024 * 1024)
            .create(self.db_path())
            .map_err(|e| format!("open redb: {e}"))?;
        Self::verify_legacy(&db)?;
        Ok(StoreDb {
            db: Some(db),
            store: self,
        })
    }

    fn verify_legacy(db: &Database) -> Result<(), String> {
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let meta = match r.open_table(META_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        if meta
            .get("migrated_v1_to_v2")
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Ok(());
        }
        let legacy = r
            .open_table(LEGACY_PROJECTS_TABLE)
            .map_err(|e| format!("legacy table unavailable: {e}"))?;
        let snapshot = r
            .open_table(LEGACY_SNAPSHOT)
            .map_err(|e| format!("legacy snapshot unavailable: {e}"))?;
        let mut a = legacy.iter().map_err(|e| e.to_string())?;
        let mut b = snapshot.iter().map_err(|e| e.to_string())?;
        loop {
            match (a.next(), b.next()) {
                (None, None) => break,
                (Some(Ok((ak, av))), Some(Ok((bk, bv))))
                    if ak.value() == bk.value() && av.value() == bv.value() => {}
                _ => return Err("legacy projects changed since migration; refusing access".into()),
            }
        }
        Ok(())
    }

    /// Run a trusted extension against the database while holding the store lock.
    /// The callback may access only its own tables; it must not change the store's
    /// legacy, snapshot, nodes, metadata, or revision tables. It must not call a
    /// Store method (the lock is not reentrant), retain a database handle, or
    /// start work that outlives the callback. Callback commits are not rolled back
    /// if it returns an error or violates this contract.
    pub fn with_db<T>(&self, f: impl FnOnce(&Database) -> Result<T, String>) -> Result<T, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let result = f(&db);
        {
            let read = db.begin_read().map_err(|e| e.to_string())?;
            let meta = read
                .open_table(META_TABLE)
                .map_err(|e| format!("store metadata unavailable: {e}"))?;
            if meta
                .get("migrated_v1_to_v2")
                .map_err(|e| e.to_string())?
                .is_none()
            {
                return Err("migration marker removed by database callback".into());
            }
        }
        Self::verify_legacy(&db)?;
        result
    }

    /// Compacts `memory.redb` (Phase 4 storage hygiene) while holding the store lock.
    /// Returns the file size before and after. Nodes, revisions and every other table
    /// are unchanged; only unused pages are returned to the file system.
    pub fn compact(&self) -> Result<(u64, u64), String> {
        let _lock = acquire_os_lock(&self.root)?;
        let mut db = self.open_db()?;
        let before = fs::metadata(self.db_path()).map(|m| m.len()).unwrap_or(0);
        db.compact().map_err(|e| format!("compact redb: {e}"))?;
        drop(db);
        let after = fs::metadata(self.db_path()).map(|m| m.len()).unwrap_or(0);
        Ok((before, after))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("memory.redb")
    }

    /// Whether the store already has its tables and the migration marker, so that opening it has
    /// nothing to write.
    fn is_initialized(db: &Database) -> bool {
        let Ok(r) = db.begin_read() else { return false };
        let Ok(meta) = r.open_table(META_TABLE) else {
            return false;
        };
        r.open_table(NODES_TABLE).is_ok()
            && r.open_table(REVISIONS_TABLE).is_ok()
            && matches!(meta.get("migrated_v1_to_v2"), Ok(Some(_)))
    }

    /// Fail-closed atomic migration from `projects_v1` -> `notes_v2`.
    /// - Reads legacy `next` field (with `next_id` alias).
    /// - Aborts the entire transaction (never setting `migrated_v1_to_v2`) if ANY project fails to deserialize
    ///   or if any migrated node count mismatches the legacy count.
    /// - Keeps `projects_v1` intact as a read-only backup.
    fn init_and_migrate_locked(db: &Database) -> Result<(), String> {
        // Every session, hook and command opens the store: a write each time would keep the
        // others waiting for a disk flush that changes nothing.
        if Self::is_initialized(db) {
            return Ok(());
        }
        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let _revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;

            let already_migrated = meta
                .get("migrated_v1_to_v2")
                .map_err(|e| e.to_string())?
                .is_some();

            if !already_migrated {
                if nodes.iter().map_err(|e| e.to_string())?.next().is_some()
                    || meta.iter().map_err(|e| e.to_string())?.next().is_some()
                    || _revs.iter().map_err(|e| e.to_string())?.next().is_some()
                {
                    return Err(
                        "aborting migration: existing v2 data without migration marker".into(),
                    );
                }
                let mut next_id: u64 = 1;
                let mut expected_nodes: usize = 0;
                let mut migrated_nodes: usize = 0;

                {
                    let legacy = w
                        .open_table(LEGACY_PROJECTS_TABLE)
                        .map_err(|e| e.to_string())?;
                    let mut snapshot = w.open_table(LEGACY_SNAPSHOT).map_err(|e| e.to_string())?;
                    let mut parsed_projects: Vec<(String, LegacyProject)> = Vec::new();
                    for item in legacy.iter().map_err(|e| e.to_string())? {
                        let (k, v) = item.map_err(|e| e.to_string())?;
                        snapshot
                            .insert(k.value(), v.value())
                            .map_err(|e| e.to_string())?;
                        let slug = k.value().to_string();
                        let lp: LegacyProject = serde_json::from_slice(v.value()).map_err(|e| {
                            format!(
                                "aborting v1->v2 migration: failed to deserialize legacy project '{slug}': {e}"
                            )
                        })?;
                        expected_nodes += lp.nodes.len();
                        parsed_projects.push((slug, lp));
                    }

                    let ts = now_ms();
                    for (slug, lp) in parsed_projects {
                        let mut id_remap = BTreeMap::new();
                        for (&old_id, node) in &lp.nodes {
                            if old_id != node.id {
                                return Err(format!(
                                    "aborting migration: project '{slug}' node key/id mismatch"
                                ));
                            }
                            id_remap.insert(old_id, next_id);
                            next_id = next_id.checked_add(1).ok_or("migration ID overflow")?;
                        }
                        for (old_id, ln) in lp.nodes {
                            let new_id = id_remap[&old_id];
                            let mut parents = Vec::with_capacity(ln.parents.len());
                            for pid in ln.parents {
                                let mapped = id_remap.get(&pid).copied().ok_or_else(|| {
                                    format!(
                                        "aborting v1->v2 migration: legacy project '{slug}' node {} references missing parent {}",
                                        ln.id, pid
                                    )
                                })?;
                                parents.push(mapped);
                            }
                            let mut properties = BTreeMap::new();
                            properties.insert("legacy_project".into(), json!(slug));
                            properties.insert("legacy_id".into(), json!(ln.id));

                            let node = Node {
                                id: new_id,
                                title: ln.title,
                                desc: ln.body,
                                form: ln.form,
                                status: NodeStatus::Active,
                                // The v1 project file carries parents only: they become out-edges
                                // with the form's default label. No form rule is checked here (it
                                // never was); `memb graph check` lists what would not pass.
                                edges: parents
                                    .into_iter()
                                    .map(|to| Edge {
                                        to,
                                        label: ln
                                            .form
                                            .default_edge_label()
                                            .unwrap_or(LEGACY_EDGE_LABEL)
                                            .to_string(),
                                        dir: EdgeDir::Out,
                                    })
                                    .collect(),
                                properties,
                                supersedes: None,
                                created_at_ms: ts,
                                updated_at_ms: ts,
                                pocket: DEFAULT_POCKET.to_string(),
                                form_version: DEFAULT_FORM_VERSION,
                            };
                            let bytes = stored_node(&node).map_err(|e| e.to_string())?;
                            nodes
                                .insert(new_id, bytes.as_slice())
                                .map_err(|e| e.to_string())?;
                            migrated_nodes += 1;
                        }
                    }
                }

                if migrated_nodes != expected_nodes {
                    return Err(format!(
                        "aborting v1->v2 migration: count mismatch (expected {expected_nodes}, migrated {migrated_nodes})"
                    ));
                }

                if meta.get("next_id").map_err(|e| e.to_string())?.is_none() {
                    meta.insert("next_id", next_id.to_le_bytes().as_slice())
                        .map_err(|e| e.to_string())?;
                }
                if meta.get("next_rev").map_err(|e| e.to_string())?.is_none() {
                    meta.insert("next_rev", 1u64.to_le_bytes().as_slice())
                        .map_err(|e| e.to_string())?;
                }
                meta.insert("migrated_v1_to_v2", b"1".as_slice())
                    .map_err(|e| e.to_string())?;
            }
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_all_nodes(&self) -> Result<BTreeMap<u64, Node>, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Self::load_all_nodes_locked(&db)
    }

    fn load_all_nodes_locked(db: &Database) -> Result<BTreeMap<u64, Node>, String> {
        FULL_SCANS.with(|c| c.set(c.get() + 1));
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let table = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
        let mut out = BTreeMap::new();
        for item in table.iter().map_err(|e| e.to_string())? {
            let (k, v) = item.map_err(|e| e.to_string())?;
            let node: Node = serde_json::from_slice(v.value()).map_err(|e| e.to_string())?;
            if k.value() != node.id {
                return Err("node key/id mismatch".into());
            }
            out.insert(k.value(), node);
        }
        Ok(out)
    }

    /// The rule on the other end of an edge: every target exists, is active and has the form the
    /// declaring form points at (a fact points at topics, a claim at facts).
    fn verify_edge_targets(
        all: &BTreeMap<u64, Node>,
        form: Form,
        edges: &[Edge],
    ) -> Result<(), String> {
        let required = match form {
            // A custom form's edges are checked against its definition (the caller's closure of
            // `remember_custom` and `update_custom`), never by the built-in rule.
            Form::Topic | Form::Custom(_) => return Ok(()),
            Form::Fact | Form::Lesson => Form::Topic,
            Form::Claim => Form::Fact,
        };
        for edge in edges {
            let pid = edge.to;
            let target = all
                .get(&pid)
                .ok_or_else(|| format!("edge target node {pid} does not exist"))?;
            if target.status != NodeStatus::Active {
                return Err(format!("edge target node {pid} is not active"));
            }
            if target.form != required {
                return Err(format!(
                    "{:?} edge target {pid} must have form {:?}, found {:?}",
                    form, required, target.form
                ));
            }
        }
        Ok(())
    }

    /// A session starts with at most `MOST_AT_START` lessons. A lesson that asks for a place gets it
    /// only while every project it counts in has one left; the refusal names who holds them.
    fn verify_start_place(
        all: &BTreeMap<u64, Node>,
        id: Option<u64>,
        form: Form,
        properties: &BTreeMap<String, Value>,
    ) -> Result<(), String> {
        if form != Form::Lesson || properties.get("start") != Some(&Value::Bool(true)) {
            return Ok(());
        }
        let list = |p: Option<&Value>| -> Vec<String> {
            p.and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect()
        };
        let mut places = list(properties.get("projects"));
        let everywhere = places.is_empty();
        let others = || all.values().filter(|n| Some(n.id) != id);
        if everywhere {
            // It takes a place in every project that has lessons of its own, and where none has.
            places = others()
                .flat_map(|n| list(n.properties.get("projects")))
                .collect();
            places.push(String::new());
        }
        for project in &places {
            let holders: Vec<String> = others()
                .filter(|n| memb_core::starts_with_lesson(n, Some(project)))
                .map(|n| format!("#{}", n.id))
                .collect();
            if holders.len() >= memb_core::MOST_AT_START {
                let (most, holders) = (memb_core::MOST_AT_START, holders.join(" "));
                return Err(format!(
                    "all {most} start places are taken by {holders}; set start to false on one of them first"
                ));
            }
        }
        Ok(())
    }

    /// The same for nodes that an undo brings back, in the graph as it will be.
    fn verify_start_places(all: &BTreeMap<u64, Node>, ids: &[u64]) -> Result<(), String> {
        for n in ids.iter().filter_map(|id| all.get(id)) {
            if n.status == NodeStatus::Active {
                Self::verify_start_place(all, Some(n.id), n.form, &n.properties)?;
            }
        }
        Ok(())
    }

    /// Re-checks the stored edges of a node that is being restored or kept (a rollback): the same
    /// shape rules a new node gets, then its targets.
    fn verify_stored_edges(all: &BTreeMap<u64, Node>, node: &Node) -> Result<(), String> {
        let specs: Vec<EdgeSpec> = node.edges.iter().map(EdgeSpec::from).collect();
        let normal = normalize_edges(node.form, &specs).map_err(|e| e.to_string())?;
        if normal != node.edges {
            return Err("before-image does not satisfy current validation".into());
        }
        Self::verify_edge_targets(all, node.form, &node.edges)
    }

    /// A node and the node that replaced it are never both active: undoing only the old half of a
    /// supersede would leave two live versions of one claim. Only pairs that involve a node the
    /// rollback changes (`touched`) are checked, so a pair left by an older version does not block
    /// an unrelated rollback.
    fn verify_no_live_pair(all: &BTreeMap<u64, Node>, touched: &[u64]) -> Result<(), String> {
        for node in all.values().filter(|n| n.status == NodeStatus::Active) {
            if let Some(old) = node.supersedes.and_then(|s| all.get(&s)) {
                if old.status == NodeStatus::Active
                    && (touched.contains(&node.id) || touched.contains(&old.id))
                {
                    return Err(format!(
                        "rollback conflict: node {} and node {}, which replaced it, would both be active; undo the whole supersede",
                        old.id, node.id
                    ));
                }
            }
        }
        Ok(())
    }

    fn next_counter(meta: &mut redb::Table<&str, &[u8]>, key: &str) -> Result<u64, String> {
        let cur = match meta.get(key).map_err(|e| e.to_string())? {
            Some(v) => u64::from_le_bytes(
                v.value()
                    .try_into()
                    .map_err(|_| format!("invalid {key} counter"))?,
            ),
            None => return Err(format!("missing {key} counter")),
        };
        if cur == 0 {
            return Err(format!("invalid {key} counter"));
        }
        let next = cur.checked_add(1).ok_or("counter overflow")?;
        meta.insert(key, next.to_le_bytes().as_slice())
            .map_err(|e| e.to_string())?;
        Ok(cur)
    }

    pub fn remember(&self, draft: Draft) -> Result<Node, String> {
        let draft = draft.validate().map_err(|e| e.to_string())?;
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, Some(draft.form))?;
        let existing = Self::load_all_nodes_locked(&db)?;
        if existing.len() >= self.max_nodes {
            return Err(format!("store reached its node limit ({})", self.max_nodes));
        }
        Self::verify_edge_targets(&existing, draft.form, &draft.edges)?;
        Self::verify_start_place(&existing, None, draft.form, &draft.properties)?;

        let ts = now_ms();
        let w = db.begin_write().map_err(|e| e.to_string())?;
        let node = {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let id = Self::next_counter(&mut meta, "next_id")?;
            Self::name_new(&w, id, ts)?;
            let rev_id = Self::next_counter(&mut meta, "next_rev")?;
            if nodes.get(id).map_err(|e| e.to_string())?.is_some()
                || revs.get(rev_id).map_err(|e| e.to_string())?.is_some()
            {
                return Err("counter collision".into());
            }

            let node = Node {
                id,
                title: draft.title,
                desc: draft.desc,
                form: draft.form,
                status: NodeStatus::Active,
                edges: draft.edges,
                properties: draft.properties,
                supersedes: None,
                created_at_ms: ts,
                updated_at_ms: ts,
                pocket: self.pocket.clone(),
                form_version: DEFAULT_FORM_VERSION,
            };
            let bytes = stored_node(&node).map_err(|e| e.to_string())?;
            nodes
                .insert(id, bytes.as_slice())
                .map_err(|e| e.to_string())?;

            let rev = Revision {
                rev_id,
                ts_ms: ts,
                op: "remember".into(),
                node_id: id,
                before: None,
                after: Some(node.clone()),
            };
            let rbytes = stored_rev(&rev).map_err(|e| e.to_string())?;
            revs.insert(rev_id, rbytes.as_slice())
                .map_err(|e| e.to_string())?;
            node
        };
        w.commit().map_err(|e| e.to_string())?;
        Ok(node)
    }

    pub fn update(&self, id: u64, patch: NodePatch) -> Result<Node, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, None)?;
        let existing = Self::load_all_nodes_locked(&db)?;
        let before = existing
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("node {id} not found"))?;
        if before.status != NodeStatus::Active {
            return Err(format!("cannot update non-active node {id}"));
        }

        let after = Self::patched(&existing, &before, patch)?;

        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let rev_id = Self::next_counter(&mut meta, "next_rev")?;
            if revs.get(rev_id).map_err(|e| e.to_string())?.is_some() {
                return Err("revision counter collision".into());
            }
            let bytes = stored_node(&after).map_err(|e| e.to_string())?;
            nodes
                .insert(id, bytes.as_slice())
                .map_err(|e| e.to_string())?;
            let rev = Revision {
                rev_id,
                ts_ms: after.updated_at_ms,
                op: "update".into(),
                node_id: id,
                before: Some(before),
                after: Some(after.clone()),
            };
            let rbytes = stored_rev(&rev).map_err(|e| e.to_string())?;
            revs.insert(rev_id, rbytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(after)
    }

    /// Whether the patch breaks a rule of the node itself. Writes nothing. A start place is left out:
    /// one may become free before the patch is applied.
    pub fn check_patch(
        all: &BTreeMap<u64, Node>,
        before: &Node,
        patch: NodePatch,
    ) -> Result<(), String> {
        Self::patched_node(all, before, patch).map(|_| ())
    }

    /// `before` with the patch, checked against the graph `all`.
    fn patched(all: &BTreeMap<u64, Node>, before: &Node, patch: NodePatch) -> Result<Node, String> {
        let after = Self::patched_node(all, before, patch)?;
        Self::verify_start_place(all, Some(before.id), after.form, &after.properties)?;
        Ok(after)
    }

    fn patched_node(
        all: &BTreeMap<u64, Node>,
        before: &Node,
        patch: NodePatch,
    ) -> Result<Node, String> {
        let mut after = before.clone();
        if let Some(t) = patch.title {
            after.title = validate_title(&t).map_err(|e| e.to_string())?;
        }
        if let Some(d) = patch.desc {
            after.desc = validate_desc(&d).map_err(|e| e.to_string())?;
        }
        if let Some(specs) = patch.edges {
            let valid = normalize_edges(after.form, &specs).map_err(|e| e.to_string())?;
            Self::verify_edge_targets(all, after.form, &valid)?;
            after.edges = valid;
        }
        if let Some(pmap) = patch.properties {
            for (k, v) in pmap {
                if v.is_null() {
                    after.properties.remove(&k);
                } else {
                    after.properties.insert(k, v);
                }
            }
            validate_properties(after.form, &after.properties).map_err(|e| e.to_string())?;
        }
        memb_core::validate_lesson(after.form, &after.desc, &after.properties)
            .map_err(|e| e.to_string())?;
        after.updated_at_ms = now_ms();
        Ok(after)
    }

    /// Makes one lesson of two in one write: `keep` gets the patch and `retire` is withdrawn. What the
    /// patch leaves out is kept from both: the topics, the triggers (the kept lesson's first, as many
    /// as fit), a start place if either had one, and the sources. With `commit` false it only says
    /// whether it could be done. Undone by rolling its two revisions back together.
    pub fn merge_lessons(
        &self,
        keep: u64,
        retire: u64,
        patch: NodePatch,
        sources: &[Value],
        commit: bool,
    ) -> Result<Node, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, None)?;
        let mut all = Self::load_all_nodes_locked(&db)?;
        let lesson = |id: u64| {
            all.get(&id)
                .filter(|n| {
                    n.status == NodeStatus::Active && n.form == Form::Lesson && keep != retire
                })
                .cloned()
                .ok_or("a merge needs two different active lessons")
        };
        let (kept, old) = (lesson(keep)?, lesson(retire)?);
        let mut patch = patch;
        let mut props = patch.properties.take().unwrap_or_default();
        if !props.contains_key("projects") && !memb_core::same_projects(&kept, &old) {
            return Err("the two lessons count in different projects: say in patch.properties.projects where the merged one counts, null for everywhere".into());
        }
        let list = |n: &Node, key: &str| -> Vec<Value> {
            let found = n.properties.get(key).and_then(Value::as_array);
            found.cloned().unwrap_or_default()
        };
        if !props.contains_key("start") {
            let starts = |n: &Node| n.properties.get("start") == Some(&Value::Bool(true));
            if starts(&kept) || starts(&old) {
                props.insert("start".into(), Value::Bool(true));
            }
        }
        if !props.contains_key("triggers") {
            let mut said = std::collections::BTreeSet::new();
            let mut both = memb_core::triggers(&kept);
            both.extend(memb_core::triggers(&old));
            both.retain(|t| said.insert(memb_core::plain_words(t)));
            both.truncate(memb_core::MAX_TRIGGERS);
            if !both.is_empty() {
                props.insert("triggers".into(), serde_json::json!(both));
            }
        }
        // Nothing worked out is lost with the lesson that goes, unless both do not fit.
        if !props.contains_key(memb_core::DETAILS) {
            let (ours, theirs) = (memb_core::details(&kept), memb_core::details(&old));
            let both = match (ours, theirs) {
                (Some(a), Some(b)) if a != b => format!("{a}\n\n{b}"),
                (a, b) => a.or(b).unwrap_or_default().to_owned(),
            };
            if both.len() > memb_core::MAX_LESSON_DETAILS_BYTES {
                return Err("the details of the two lessons do not fit in one: give the merged text in patch.properties.details".into());
            }
            if !both.is_empty() {
                props.insert(memb_core::DETAILS.into(), Value::String(both));
            }
        }
        let mut from = list(&kept, "merged_from");
        from.extend(list(&old, "merged_from"));
        from.push(serde_json::json!(retire));
        let mut cited = list(&kept, "source_chunks");
        cited.extend(list(&old, "source_chunks"));
        cited.extend(sources.iter().cloned());
        for (key, values) in [("merged_from", from), ("source_chunks", cited)] {
            let mut once: Vec<Value> = Vec::new();
            for v in values {
                if !once.contains(&v) {
                    once.push(v);
                }
            }
            if !once.is_empty() {
                props.insert(key.into(), Value::Array(once));
            }
        }
        patch.properties = Some(props);
        if patch.edges.is_none() {
            let mut edges = kept.edges.clone();
            for e in &old.edges {
                if !edges.iter().any(|k| k.to == e.to) {
                    edges.push(e.clone());
                }
            }
            edges.truncate(8);
            let spec = |e: &memb_core::Edge| EdgeSpec {
                to: e.to,
                label: Some(e.label.clone()),
                dir: e.dir,
            };
            patch.edges = Some(edges.iter().map(spec).collect());
        }
        let mut gone = old.clone();
        gone.status = NodeStatus::Retracted;
        // Its start place is free for the merged one.
        all.insert(retire, gone.clone());
        let merged = Self::patched(&all, &kept, patch)?;
        gone.updated_at_ms = merged.updated_at_ms;
        if !commit {
            return Ok(merged);
        }
        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            for (op, before, after) in [("update", kept, merged.clone()), ("retract", old, gone)] {
                let rev_id = Self::next_counter(&mut meta, "next_rev")?;
                if revs.get(rev_id).map_err(|e| e.to_string())?.is_some() {
                    return Err("revision counter collision".into());
                }
                let bytes = stored_node(&after).map_err(|e| e.to_string())?;
                nodes
                    .insert(after.id, bytes.as_slice())
                    .map_err(|e| e.to_string())?;
                let rev = stored_rev(&Revision {
                    rev_id,
                    ts_ms: after.updated_at_ms,
                    op: op.into(),
                    node_id: after.id,
                    before: Some(before),
                    after: Some(after),
                })
                .map_err(|e| e.to_string())?;
                revs.insert(rev_id, rev.as_slice())
                    .map_err(|e| e.to_string())?;
            }
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(merged)
    }

    /// Keeps the newest `keep` revisions of every node (at least one) and removes the older ones,
    /// in one write. The newest revision of a node is never removed. Returns how many were
    /// removed. A proposal whose revisions were removed can no longer be rolled back.
    pub fn prune_revisions(&self, keep: usize) -> Result<usize, String> {
        #[derive(Deserialize)]
        struct Owner {
            #[serde(rename = "note_id", alias = "node_id")]
            node_id: u64,
        }
        let keep = keep.max(1);
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let w = db.begin_write().map_err(|e| e.to_string())?;
        let removed = {
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let mut per_node: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            for entry in revs.iter().map_err(|e| e.to_string())? {
                let (key, value) = entry.map_err(|e| e.to_string())?;
                let owner: Owner =
                    serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
                per_node.entry(owner.node_id).or_default().push(key.value());
            }
            let mut doomed: Vec<u64> = Vec::new();
            for ids in per_node.values() {
                // Keys ascend, so the first ones are the oldest.
                doomed.extend(ids.iter().copied().take(ids.len().saturating_sub(keep)));
            }
            for id in &doomed {
                revs.remove(*id).map_err(|e| e.to_string())?;
            }
            doomed.len()
        };
        w.commit().map_err(|e| e.to_string())?;
        Ok(removed)
    }

    /// Read one revision without changing the store. Any preview composed with
    /// a separate node read is advisory; rollback independently rechecks state.
    pub fn revision(&self, id: u64) -> Result<Option<Revision>, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let read = db.begin_read().map_err(|e| e.to_string())?;
        let table = read
            .open_table(REVISIONS_TABLE)
            .map_err(|e| e.to_string())?;
        let revision = table
            .get(id)
            .map_err(|e| e.to_string())?
            .map(|value| {
                serde_json::from_slice::<Revision>(value.value()).map_err(|e| e.to_string())
            })
            .transpose()?;
        if revision.as_ref().is_some_and(|rev| rev.rev_id != id) {
            return Err("revision key/id mismatch".into());
        }
        Ok(revision)
    }

    /// Newest-first revision history (read-only), optionally for one node. `limit` is capped at 200.
    pub fn list_revisions(
        &self,
        node_id: Option<u64>,
        limit: usize,
    ) -> Result<Vec<Revision>, String> {
        let limit = limit.clamp(1, 200);
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let read = db.begin_read().map_err(|e| e.to_string())?;
        let table = match read.open_table(REVISIONS_TABLE) {
            Ok(table) => table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(Vec::new()),
            Err(e) => return Err(e.to_string()),
        };
        let mut found = Vec::new();
        for entry in table.iter().map_err(|e| e.to_string())?.rev() {
            let (key, value) = entry.map_err(|e| e.to_string())?;
            let revision: Revision =
                serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
            if revision.rev_id != key.value() {
                return Err("revision key/id mismatch".into());
            }
            if node_id.is_none_or(|id| id == revision.node_id) {
                found.push(revision);
                if found.len() == limit {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// Reverse a single update if its after-image is still current. Operations
    /// involving creation, deletion, supersession or cascades are unsupported.
    pub fn rollback_revision(&self, revision_id: u64) -> Result<Node, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let mut all = Self::load_all_nodes_locked(&db)?;
        let revision: Revision = {
            let r = db.begin_read().map_err(|e| e.to_string())?;
            let revs = r.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let value = revs
                .get(revision_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("revision {revision_id} not found"))?;
            serde_json::from_slice(value.value()).map_err(|e| e.to_string())?
        };
        if revision.rev_id != revision_id || revision.op != "update" {
            return Err(
                "unsupported or inconsistent revision; only single-node updates can be rolled back"
                    .into(),
            );
        }
        let before = revision.before.ok_or("revision has no before-image")?;
        let after = revision.after.ok_or("revision has no after-image")?;
        if before.id != revision.node_id
            || after.id != revision.node_id
            || before.form != after.form
            || before.status != NodeStatus::Active
            || after.status != NodeStatus::Active
            || before.created_at_ms != after.created_at_ms
            || before.supersedes != after.supersedes
        {
            return Err("inconsistent update revision".into());
        }
        if all.get(&revision.node_id) != Some(&after) {
            return Err("rollback conflict: current node differs from revision after-image".into());
        }
        let draft = Draft {
            title: before.title.clone(),
            desc: before.desc.clone(),
            form: before.form,
            edges: before.edges.iter().map(EdgeSpec::from).collect(),
            properties: before.properties.clone(),
        };
        let checked = draft.clone().validate().map_err(|e| e.to_string())?;
        if checked.title != before.title
            || checked.desc != before.desc
            || checked.edges != before.edges
            || checked.properties != before.properties
        {
            return Err("before-image does not satisfy current validation".into());
        }
        let mut restored = before;
        restored.updated_at_ms = now_ms();
        all.insert(restored.id, restored.clone());
        for node in all.values().filter(|n| n.status == NodeStatus::Active) {
            Self::verify_stored_edges(&all, node)?;
        }
        Self::verify_no_live_pair(&all, &[restored.id])?;
        Self::verify_start_places(&all, &[restored.id])?;
        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let new_id = Self::next_counter(&mut meta, "next_rev")?;
            if revs.get(new_id).map_err(|e| e.to_string())?.is_some() {
                return Err("revision counter collision".into());
            }
            let bytes = stored_node(&restored).map_err(|e| e.to_string())?;
            nodes
                .insert(restored.id, bytes.as_slice())
                .map_err(|e| e.to_string())?;
            let record = Revision {
                rev_id: new_id,
                ts_ms: restored.updated_at_ms,
                op: format!("rollback_update:{revision_id}"),
                node_id: restored.id,
                before: Some(after),
                after: Some(restored.clone()),
            };
            let bytes = stored_rev(&record).map_err(|e| e.to_string())?;
            revs.insert(new_id, bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(restored)
    }

    /// Highest revision id so far (0 when there is none).
    pub fn latest_revision_id(&self) -> Result<u64, String> {
        Ok(self
            .list_revisions(None, 1)?
            .first()
            .map_or(0, |r| r.rev_id))
    }

    /// Reverse a group of revisions atomically, newest first, all or nothing.
    ///
    /// Supported: `update`, `remember`, `supersede_new`, `supersede_old` and `retract`.
    /// A created node is not deleted: it becomes `Retracted`. A superseded or retracted
    /// node becomes active again with its earlier content. Every step needs the node to
    /// still equal that revision's after-image (no later edit), and the graph must stay
    /// valid (for example a created topic cannot be undone while an active node still
    /// hangs under it). Each step records its own `rollback_<op>:<id>` revision.
    pub fn rollback_revisions(&self, ids: &[u64]) -> Result<Vec<Node>, String> {
        if ids.is_empty() || ids.len() > 200 {
            return Err("give between 1 and 200 revisions".into());
        }
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let mut all = Self::load_all_nodes_locked(&db)?;
        let mut revisions = Vec::new();
        {
            let r = db.begin_read().map_err(|e| e.to_string())?;
            let revs = r.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            for id in ids.iter().rev() {
                let value = revs
                    .get(*id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("revision {id} not found"))?;
                let rev: Revision =
                    serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
                if rev.rev_id != *id {
                    return Err("revision key/id mismatch".into());
                }
                revisions.push(rev);
            }
        }
        let ts = now_ms();
        let mut steps: Vec<(u64, String, Node, Node)> = Vec::new(); // (node, op, from, to)
        for rev in &revisions {
            let after = rev.after.clone().ok_or("revision has no after-image")?;
            if after.id != rev.node_id {
                return Err("inconsistent revision".into());
            }
            if all.get(&rev.node_id) != Some(&after) {
                return Err(format!(
                    "rollback conflict: node {} differs from revision {} after-image",
                    rev.node_id, rev.rev_id
                ));
            }
            let mut to = match rev.op.as_str() {
                "remember" | "supersede_new" => {
                    if rev.before.is_some() {
                        return Err("inconsistent creation revision".into());
                    }
                    let mut n = after.clone();
                    n.status = NodeStatus::Retracted;
                    n
                }
                "update" | "supersede_old" | "retract" => {
                    let before = rev.before.clone().ok_or("revision has no before-image")?;
                    if before.id != rev.node_id
                        || before.form != after.form
                        || before.created_at_ms != after.created_at_ms
                    {
                        return Err("inconsistent revision".into());
                    }
                    before
                }
                _ => {
                    return Err(format!(
                        "revision {} (`{}`) cannot be rolled back",
                        rev.rev_id, rev.op
                    ))
                }
            };
            to.updated_at_ms = ts;
            all.insert(to.id, to.clone());
            steps.push((rev.rev_id, rev.op.clone(), after, to));
        }
        for node in all.values().filter(|n| n.status == NodeStatus::Active) {
            Self::verify_stored_edges(&all, node)?;
        }
        let touched: Vec<u64> = steps.iter().map(|(_, _, _, to)| to.id).collect();
        Self::verify_no_live_pair(&all, &touched)?;
        Self::verify_start_places(&all, &touched)?;
        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            for (rev_id, op, from, to) in &steps {
                let new_id = Self::next_counter(&mut meta, "next_rev")?;
                if revs.get(new_id).map_err(|e| e.to_string())?.is_some() {
                    return Err("revision counter collision".into());
                }
                let bytes = stored_node(to).map_err(|e| e.to_string())?;
                nodes
                    .insert(to.id, bytes.as_slice())
                    .map_err(|e| e.to_string())?;
                let record = Revision {
                    rev_id: new_id,
                    ts_ms: ts,
                    op: format!("rollback_{op}:{rev_id}"),
                    node_id: to.id,
                    before: Some(from.clone()),
                    after: Some(to.clone()),
                };
                let bytes = stored_rev(&record).map_err(|e| e.to_string())?;
                revs.insert(new_id, bytes.as_slice())
                    .map_err(|e| e.to_string())?;
            }
        }
        w.commit().map_err(|e| e.to_string())?;
        Ok(steps.into_iter().map(|(_, _, _, to)| to).collect())
    }

    pub fn supersede(&self, old_id: u64, draft: Draft) -> Result<Node, String> {
        let draft = draft.validate().map_err(|e| e.to_string())?;
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, Some(draft.form))?;
        let existing = Self::load_all_nodes_locked(&db)?;
        let mut old_node = existing
            .get(&old_id)
            .cloned()
            .ok_or_else(|| format!("node {old_id} not found"))?;
        if old_node.status != NodeStatus::Active {
            return Err("cannot supersede non-active node".into());
        }
        if existing.len() >= self.max_nodes {
            return Err(format!("store reached its node limit ({})", self.max_nodes));
        }
        if old_node.form != Form::Claim || draft.form != Form::Claim {
            return Err("supersede is restricted to claim nodes".into());
        }
        Self::verify_edge_targets(&existing, draft.form, &draft.edges)?;

        // The new version is about the same projects unless it says otherwise.
        let mut draft = draft;
        if let Some(projects) = old_node.properties.get("projects") {
            let projects = projects.clone();
            draft
                .properties
                .entry("projects".into())
                .or_insert(projects);
            validate_properties(draft.form, &draft.properties).map_err(|e| e.to_string())?;
        }

        let ts = now_ms();
        let before_old = old_node.clone();
        old_node.status = NodeStatus::Superseded;
        old_node.updated_at_ms = ts;

        let w = db.begin_write().map_err(|e| e.to_string())?;
        let new_node = {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            let new_id = Self::next_counter(&mut meta, "next_id")?;
            Self::name_new(&w, new_id, ts)?;
            let rev_old = Self::next_counter(&mut meta, "next_rev")?;
            let rev_new = Self::next_counter(&mut meta, "next_rev")?;
            if nodes.get(new_id).map_err(|e| e.to_string())?.is_some()
                || revs.get(rev_old).map_err(|e| e.to_string())?.is_some()
                || revs.get(rev_new).map_err(|e| e.to_string())?.is_some()
            {
                return Err("counter collision".into());
            }

            let new_node = Node {
                id: new_id,
                title: draft.title,
                desc: draft.desc,
                form: Form::Claim,
                status: NodeStatus::Active,
                edges: draft.edges,
                properties: draft.properties,
                supersedes: Some(old_id),
                created_at_ms: ts,
                updated_at_ms: ts,
                pocket: self.pocket.clone(),
                form_version: DEFAULT_FORM_VERSION,
            };

            let ob = stored_node(&old_node).map_err(|e| e.to_string())?;
            let nb = stored_node(&new_node).map_err(|e| e.to_string())?;
            nodes
                .insert(old_id, ob.as_slice())
                .map_err(|e| e.to_string())?;
            nodes
                .insert(new_id, nb.as_slice())
                .map_err(|e| e.to_string())?;

            let r1 = stored_rev(&Revision {
                rev_id: rev_old,
                ts_ms: ts,
                op: "supersede_old".into(),
                node_id: old_id,
                before: Some(before_old),
                after: Some(old_node),
            })
            .map_err(|e| e.to_string())?;
            let r2 = stored_rev(&Revision {
                rev_id: rev_new,
                ts_ms: ts,
                op: "supersede_new".into(),
                node_id: new_id,
                before: None,
                after: Some(new_node.clone()),
            })
            .map_err(|e| e.to_string())?;
            revs.insert(rev_old, r1.as_slice())
                .map_err(|e| e.to_string())?;
            revs.insert(rev_new, r2.as_slice())
                .map_err(|e| e.to_string())?;
            new_node
        };
        w.commit().map_err(|e| e.to_string())?;
        Ok(new_node)
    }

    pub fn retract(
        &self,
        id: u64,
        migrate_to_topic_id: Option<u64>,
        force_cascade: bool,
    ) -> Result<Value, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, None)?;
        let all = Self::load_all_nodes_locked(&db)?;
        let target = all
            .get(&id)
            .cloned()
            .ok_or_else(|| format!("node {id} not found"))?;
        if target.status != NodeStatus::Active {
            return Err("cannot retract non-active node".into());
        }
        let ts = now_ms();
        let mut mutated: Vec<(Node, Node)> = Vec::new();

        match target.form {
            Form::Custom(_) => {
                // A custom form retracts only when nothing depends on the node (`no_dependents`),
                // unless force_cascade: then the dependents lose their edges to it and stay.
                if migrate_to_topic_id.is_some() {
                    return Err("migrate_to_topic_id applies to topic nodes only".into());
                }
                let dependents: Vec<&Node> = all
                    .values()
                    .filter(|n| n.status == NodeStatus::Active && n.id != id && n.has_edge_to(id))
                    .collect();
                if !dependents.is_empty() && !force_cascade {
                    return Err(format!(
                        "node {id} has {} dependent node(s); pass force_cascade=true",
                        dependents.len()
                    ));
                }
                for child in dependents {
                    let mut next = child.clone();
                    next.remove_edges_to(id);
                    next.updated_at_ms = ts;
                    mutated.push((child.clone(), next));
                }
                let mut updated = target.clone();
                updated.status = NodeStatus::Retracted;
                updated.updated_at_ms = ts;
                mutated.push((target, updated));
            }
            Form::Claim | Form::Lesson => {
                let mut updated = target.clone();
                updated.status = NodeStatus::Retracted;
                updated.updated_at_ms = ts;
                mutated.push((target, updated));
            }
            Form::Fact => {
                let mut updated = target.clone();
                updated.status = NodeStatus::Retracted;
                updated.updated_at_ms = ts;
                mutated.push((target, updated));

                for child in all.values().filter(|n| {
                    n.status == NodeStatus::Active && n.form == Form::Claim && n.has_edge_to(id)
                }) {
                    let mut next = child.clone();
                    next.remove_edges_to(id);
                    if next.edges.is_empty() {
                        next.status = NodeStatus::Retracted;
                    }
                    next.updated_at_ms = ts;
                    mutated.push((child.clone(), next));
                }
            }
            Form::Topic => {
                let sole_children: Vec<Node> = all
                    .values()
                    .filter(|n| {
                        n.status == NodeStatus::Active
                            && matches!(n.form, Form::Fact | Form::Lesson)
                            && n.parent_ids() == vec![id]
                    })
                    .cloned()
                    .collect();

                if !sole_children.is_empty() && migrate_to_topic_id.is_none() && !force_cascade {
                    return Err(format!(
                        "topic {id} has {} sole-linked fact or lesson node(s); pass migrate_to_topic_id or force_cascade=true",
                        sole_children.len()
                    ));
                }

                if let Some(dest) = migrate_to_topic_id {
                    let dest_topic = all
                        .get(&dest)
                        .ok_or_else(|| format!("migrate_to_topic_id {dest} does not exist"))?;
                    if dest == id
                        || dest_topic.form != Form::Topic
                        || dest_topic.status != NodeStatus::Active
                    {
                        return Err(
                            "migrate_to_topic_id must reference a different active topic".into(),
                        );
                    }
                    for child in all.values().filter(|n| {
                        n.status == NodeStatus::Active
                            && matches!(n.form, Form::Fact | Form::Lesson)
                            && n.has_edge_to(id)
                    }) {
                        let mut next = child.clone();
                        next.retarget_edges(id, dest);
                        next.updated_at_ms = ts;
                        mutated.push((child.clone(), next));
                    }
                } else {
                    let mut retracted_k = BTreeSet::new();
                    for child in all.values().filter(|n| {
                        n.status == NodeStatus::Active
                            && matches!(n.form, Form::Fact | Form::Lesson)
                            && n.has_edge_to(id)
                    }) {
                        let mut next = child.clone();
                        next.remove_edges_to(id);
                        if next.edges.is_empty() {
                            next.status = NodeStatus::Retracted;
                            retracted_k.insert(next.id);
                        }
                        next.updated_at_ms = ts;
                        mutated.push((child.clone(), next));
                    }
                    for claim in all.values().filter(|n| {
                        n.status == NodeStatus::Active
                            && n.form == Form::Claim
                            && n.edges.iter().any(|e| retracted_k.contains(&e.to))
                    }) {
                        let mut next = claim.clone();
                        next.edges.retain(|e| !retracted_k.contains(&e.to));
                        if next.edges.is_empty() {
                            next.status = NodeStatus::Retracted;
                        }
                        next.updated_at_ms = ts;
                        mutated.push((claim.clone(), next));
                    }
                }

                let mut updated = target.clone();
                updated.status = NodeStatus::Retracted;
                updated.updated_at_ms = ts;
                mutated.push((target, updated));
            }
        }

        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
            for (before, after) in &mutated {
                let rev_id = Self::next_counter(&mut meta, "next_rev")?;
                if revs.get(rev_id).map_err(|e| e.to_string())?.is_some() {
                    return Err("revision counter collision".into());
                }
                let bytes = stored_node(after).map_err(|e| e.to_string())?;
                nodes
                    .insert(after.id, bytes.as_slice())
                    .map_err(|e| e.to_string())?;
                let rbytes = stored_rev(&Revision {
                    rev_id,
                    ts_ms: ts,
                    op: "retract".into(),
                    node_id: after.id,
                    before: Some(before.clone()),
                    after: Some(after.clone()),
                })
                .map_err(|e| e.to_string())?;
                revs.insert(rev_id, rbytes.as_slice())
                    .map_err(|e| e.to_string())?;
            }
        }
        w.commit().map_err(|e| e.to_string())?;

        Ok(json!({
            "retracted_root": id,
            "affected_nodes": mutated.iter().map(|(_, a)| a.id).collect::<Vec<_>>()
        }))
    }

    pub fn inspect(&self, id: u64) -> Result<Option<Node>, String> {
        let all = self.load_all_nodes()?;
        Ok(all.get(&id).cloned())
    }

    pub fn search_lexical_ids(&self, query: &str, limit: usize) -> Result<Vec<u64>, String> {
        Ok(self
            .search_lexical_scored(query, limit)?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    /// Lexical matches with their scores, best first. A term counts for more the fewer active
    /// nodes contain it (IDF), and filler words ("what", "the", "how") count for nothing unless
    /// the question consists of nothing else. The score is between 0 and 1 and measures how
    /// telling the shared words are: each question word found in the node has a strength between
    /// 0 and 1 that grows with its rarity (a word only one node contains is about 0.9, a word in
    /// a fifth of the nodes about 0.4; found in the title it counts fully, only in the description
    /// three quarters), and the strengths combine as independent evidence, 1 - product of (1 - strength).
    /// One rare shared word therefore scores high on its own, and a few common ones do not. The
    /// result is scaled by the square root of the share of the question's words the node contains,
    /// so an incidental overlap with a long paraphrased question stays low.
    pub fn search_lexical_scored(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(u64, f64)>, String> {
        let all = self.load_all_nodes()?;
        Self::lexical_scored(&all, query, limit, None)
    }

    /// `search_lexical_scored` over nodes the caller has loaded already, with optional extra
    /// text per node id that counts as part of that node's description (the words of its own
    /// out-edges, which the search layer indexes next to the stored text; nothing is stored).
    pub fn lexical_scored_in(
        all: &BTreeMap<u64, Node>,
        query: &str,
        limit: usize,
        extra: Option<&BTreeMap<u64, String>>,
    ) -> Result<Vec<(u64, f64)>, String> {
        Self::lexical_scored(all, query, limit, extra)
    }

    /// `expand_one_hop` over nodes the caller has loaded already (no database access): the seeds,
    /// then the parents of claim seeds and the first claims of fact seeds, up to `max_total`.
    pub fn expand_in(all: &BTreeMap<u64, Node>, seed_ids: &[u64], max_total: usize) -> Vec<Node> {
        Self::expand_from(all, seed_ids, max_total)
    }

    fn lexical_scored(
        all: &BTreeMap<u64, Node>,
        query: &str,
        limit: usize,
        extra: Option<&BTreeMap<u64, String>>,
    ) -> Result<Vec<(u64, f64)>, String> {
        let q = validate_query(query).map_err(|e| e.to_string())?;
        let all_terms = tokenize(&q);
        let content: BTreeSet<String> = all_terms
            .iter()
            .filter(|t| !is_stop_word(t))
            .cloned()
            .collect();
        let terms = if content.is_empty() {
            all_terms
        } else {
            content
        };
        let active: Vec<(&Node, BTreeSet<String>, BTreeSet<String>)> = all
            .values()
            .filter(|n| n.status == NodeStatus::Active)
            .map(|n| {
                let mut desc = tokenize(&n.desc);
                desc.extend(tokenize(&memb_core::lesson_hints(n)));
                if let Some(more) = extra.and_then(|m| m.get(&n.id)) {
                    desc.extend(tokenize(more));
                }
                (n, tokenize(&n.title), desc)
            })
            .collect();
        let n_nodes = active.len() as f64;
        let idf: BTreeMap<&String, f64> = terms
            .iter()
            .map(|t| {
                let df = active
                    .iter()
                    .filter(|(_, title, desc)| title.contains(t) || desc.contains(t))
                    .count() as f64;
                (t, (1.0 + n_nodes / (1.0 + df)).ln())
            })
            .collect();
        let rarest = (1.0 + n_nodes).ln();
        let mut scored: Vec<(u64, f64)> = active
            .iter()
            .filter_map(|(n, title, desc)| {
                let strengths: Vec<f64> = terms
                    .iter()
                    .map(|t| {
                        idf[t] / rarest
                            * if title.contains(t) {
                                1.0
                            } else if desc.contains(t) {
                                0.75
                            } else {
                                0.0
                            }
                    })
                    .collect();
                let matched = strengths.iter().filter(|s| **s > 0.0).count() as f64;
                let miss: f64 = strengths.iter().map(|s| 1.0 - s.min(1.0)).product();
                // A long question that shares one word with a node is mostly about something
                // else; a short one that is all in the node is quoting it.
                let score = (1.0 - miss) * (matched / terms.len() as f64).sqrt();
                (score > 0.0).then_some((n.id, score))
            })
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scored.truncate(limit);
        Ok(scored)
    }

    /// For each given node id that is active: the active nodes one edge away that are used to
    /// score a search (a claim's parent knowledge node; a knowledge node's claims, at most
    /// `CLAIMS_PER_KNOWLEDGE`). Point reads through the adjacency index, no full scan.
    pub fn graph_neighbors(&self, ids: &[u64]) -> Result<BTreeMap<u64, Vec<u64>>, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Self::ensure_adjacency(&db)?;
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let nodes = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
        let adj = r.open_table(ADJACENCY_TABLE).map_err(|e| e.to_string())?;
        let get = |id: u64| -> Result<Option<Node>, String> {
            Ok(match nodes.get(id).map_err(|e| e.to_string())? {
                Some(v) => {
                    Some(serde_json::from_slice::<Node>(v.value()).map_err(|e| e.to_string())?)
                }
                None => None,
            }
            .filter(|n| n.status == NodeStatus::Active))
        };
        let mut out = BTreeMap::new();
        for &id in ids {
            let Some(n) = get(id)? else { continue };
            let mut near = Vec::new();
            match n.form {
                Form::Claim => {
                    for pid in n.parent_ids() {
                        if get(pid)?.is_some_and(|p| p.form == Form::Fact) {
                            near.push(pid);
                        }
                    }
                }
                Form::Fact => {
                    let kids: Vec<u64> = match adj.get(id).map_err(|e| e.to_string())? {
                        Some(v) => serde_json::from_slice(v.value()).map_err(|e| e.to_string())?,
                        None => Vec::new(),
                    };
                    for cid in kids.into_iter().take(CLAIMS_PER_KNOWLEDGE) {
                        if get(cid)?.is_some() {
                            near.push(cid);
                        }
                    }
                }
                Form::Topic | Form::Lesson | Form::Custom(_) => {}
            }
            out.insert(id, near);
        }
        Ok(out)
    }

    /// The knowledge base version (`project_kb_version`): it changes with every node change
    /// (create, update, supersede, retract, rollback), so anything derived from the nodes can
    /// record the version it was built at and be rebuilt only when this number moves.
    ///
    /// The fast path trusts the small `kb.version` file only while it is self-validating: it
    /// records the version with the length and modification time of `memory.redb` as they
    /// were when the last database handle was closed, still under the store lock (`StoreDb`
    /// does this for every handle `open_db` hands out, so every committing writer publishes
    /// in the same critical section as its commit). One `stat` of the database then shows
    /// whether anything touched it since, by this or any other writer: a writer that died
    /// before publishing, or an older build that never publishes, still changes the length
    /// or the time (opening and closing redb alone rewrites its header). Otherwise the
    /// database is opened, the counter read, and the file rewritten.
    pub fn kb_version(&self) -> Result<u64, String> {
        if let Some(v) = self.validated_version() {
            return Ok(v);
        }
        #[cfg(test)]
        SLOW_VERSION_CHECKS.with(|c| c.set(c.get() + 1));
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Self::kb_version_locked(&db) // `db` publishes the version when it closes
    }

    fn version_path(&self) -> PathBuf {
        self.root.join("kb.version")
    }

    fn db_stamp(&self) -> Option<(u64, u128)> {
        let m = fs::metadata(self.db_path()).ok()?;
        let ns = m
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some((m.len(), ns))
    }

    /// The recorded version, only if the file parses and its (length, mtime) equals the
    /// database's right now.
    fn validated_version(&self) -> Option<u64> {
        let stamp = self.db_stamp()?;
        let text = fs::read_to_string(self.version_path()).ok()?;
        let mut f = text.split_whitespace();
        if f.next()? != "v3" {
            return None;
        }
        let version: u64 = f.next()?.parse().ok()?;
        let len: u64 = f.next()?.parse().ok()?;
        let mtime: u128 = f.next()?.parse().ok()?;
        if f.next().is_some() || (len, mtime) != stamp {
            return None;
        }
        Some(version)
    }

    /// Writes `kb.version` for version `v`, stamping the database as it is now (all handles
    /// closed, store lock held). Any failure removes the file; if even that fails, the old
    /// record's stamp no longer matches the database, so it is never trusted.
    fn write_version_file(&self, v: u64) {
        let ok = (|| {
            let (len, mtime) = self.db_stamp()?;
            let tmp = self
                .root
                .join(format!("kb.version.{}.tmp", std::process::id()));
            if fs::write(&tmp, format!("v3 {v} {len} {mtime}")).is_err()
                || fs::rename(&tmp, self.version_path()).is_err()
            {
                let _ = fs::remove_file(&tmp);
                return None;
            }
            Some(())
        })();
        if ok.is_none() {
            let _ = fs::remove_file(self.version_path());
        }
    }

    fn kb_version_locked(db: &Database) -> Result<u64, String> {
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let meta = r.open_table(META_TABLE).map_err(|e| e.to_string())?;
        let v = meta
            .get("next_rev")
            .map_err(|e| e.to_string())?
            .ok_or("missing next_rev counter")?;
        Ok(u64::from_le_bytes(
            v.value()
                .try_into()
                .map_err(|_| "invalid next_rev counter".to_string())?,
        ))
    }

    /// Rebuilds the adjacency index when the knowledge base changed since it was built
    /// (one full read of the nodes, on the first expansion after a change only).
    fn ensure_adjacency(db: &Database) -> Result<(), String> {
        let version = Self::kb_version_locked(db)?;
        {
            let r = db.begin_read().map_err(|e| e.to_string())?;
            let meta = r.open_table(META_TABLE).map_err(|e| e.to_string())?;
            let built = meta
                .get("adjacency_version")
                .map_err(|e| e.to_string())?
                .and_then(|v| <[u8; 8]>::try_from(v.value()).ok())
                .map(u64::from_le_bytes);
            if built == Some(version) {
                return Ok(());
            }
        }
        let all = Self::load_all_nodes_locked(db)?;
        let mut claims: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for c in all
            .values()
            .filter(|c| c.status == NodeStatus::Active && c.form == Form::Claim)
        {
            for pid in c.parent_ids() {
                if all
                    .get(&pid)
                    .is_some_and(|p| p.status == NodeStatus::Active && p.form == Form::Fact)
                {
                    claims.entry(pid).or_default().push(c.id);
                }
            }
        }
        let w = db.begin_write().map_err(|e| e.to_string())?;
        {
            let _ = w.delete_table(ADJACENCY_TABLE);
            let mut adj = w.open_table(ADJACENCY_TABLE).map_err(|e| e.to_string())?;
            for (id, kids) in &claims {
                let bytes = serde_json::to_vec(kids).map_err(|e| e.to_string())?;
                adj.insert(*id, bytes.as_slice())
                    .map_err(|e| e.to_string())?;
            }
            let mut meta = w.open_table(META_TABLE).map_err(|e| e.to_string())?;
            meta.insert("adjacency_version", version.to_le_bytes().as_slice())
                .map_err(|e| e.to_string())?;
        }
        w.commit().map_err(|e| e.to_string())
    }

    /// The ids that are active nodes right now, in the given order (point reads).
    pub fn filter_active(&self, ids: &[u64]) -> Result<Vec<u64>, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let nodes = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for &id in ids {
            if let Some(v) = nodes.get(id).map_err(|e| e.to_string())? {
                let n: Node = serde_json::from_slice(v.value()).map_err(|e| e.to_string())?;
                if n.status == NodeStatus::Active {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    /// One-hop expansion of retrieval seeds without reading every node: the seeds first, then
    /// for each seed a claim adds its active parent knowledge and a knowledge node adds up to
    /// `CLAIMS_PER_KNOWLEDGE` of its active claims, through the adjacency index and point reads.
    pub fn expand_one_hop(&self, seed_ids: &[u64], max_total: usize) -> Result<Vec<Node>, String> {
        self.expand_one_hop_capped(seed_ids, max_total)
            .map(|(nodes, _)| nodes)
    }

    /// `expand_one_hop`, plus what the cut left out (T069): `edges` when the parent fact of a claim
    /// seed was not listed, `claims` when a fact seed has an active claim that was not listed
    /// (the limit per fact, or `max_total`, ran out).
    pub fn expand_one_hop_capped(
        &self,
        seed_ids: &[u64],
        max_total: usize,
    ) -> Result<(Vec<Node>, ExpandCaps), String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Self::ensure_adjacency(&db)?;
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let nodes = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
        let adj = r.open_table(ADJACENCY_TABLE).map_err(|e| e.to_string())?;
        let mut memo: BTreeMap<u64, Option<Node>> = BTreeMap::new();
        let mut active = |id: u64| -> Result<Option<Node>, String> {
            if let std::collections::btree_map::Entry::Vacant(e) = memo.entry(id) {
                let node = match nodes.get(id).map_err(|e| e.to_string())? {
                    Some(v) => {
                        Some(serde_json::from_slice::<Node>(v.value()).map_err(|e| e.to_string())?)
                    }
                    None => None,
                };
                e.insert(node.filter(|n| n.status == NodeStatus::Active));
            }
            Ok(memo[&id].clone())
        };
        let mut selected: Vec<u64> = Vec::new();
        for &id in seed_ids {
            if selected.len() >= max_total {
                break;
            }
            if !selected.contains(&id) && active(id)?.is_some() {
                selected.push(id);
            }
        }
        for &id in seed_ids {
            if selected.len() >= max_total {
                break;
            }
            let Some(n) = active(id)? else { continue };
            match n.form {
                Form::Claim => {
                    for pid in n.parent_ids() {
                        if selected.len() >= max_total {
                            break;
                        }
                        if !selected.contains(&pid) && active(pid)?.is_some() {
                            selected.push(pid);
                        }
                    }
                }
                Form::Fact => {
                    let kids: Vec<u64> = match adj.get(id).map_err(|e| e.to_string())? {
                        Some(v) => serde_json::from_slice(v.value()).map_err(|e| e.to_string())?,
                        None => Vec::new(),
                    };
                    for cid in kids.into_iter().take(CLAIMS_PER_KNOWLEDGE) {
                        if selected.len() >= max_total {
                            break;
                        }
                        if !selected.contains(&cid) && active(cid)?.is_some() {
                            selected.push(cid);
                        }
                    }
                }
                Form::Topic | Form::Lesson | Form::Custom(_) => {}
            }
        }
        // What the cut left out: the parent fact of a claim seed, the claims of a fact seed.
        let mut caps = ExpandCaps::default();
        for &id in seed_ids {
            let Some(n) = active(id)? else { continue };
            match n.form {
                Form::Claim => {
                    for pid in n.parent_ids() {
                        if !selected.contains(&pid) && active(pid)?.is_some() {
                            caps.edges = true;
                        }
                    }
                }
                Form::Fact => {
                    let kids: Vec<u64> = match adj.get(id).map_err(|e| e.to_string())? {
                        Some(v) => serde_json::from_slice(v.value()).map_err(|e| e.to_string())?,
                        None => Vec::new(),
                    };
                    for cid in kids {
                        if !selected.contains(&cid) && active(cid)?.is_some() {
                            caps.claims = true;
                        }
                    }
                }
                Form::Topic | Form::Lesson | Form::Custom(_) => {}
            }
        }
        let mut out = Vec::new();
        for id in selected {
            if let Some(n) = active(id)? {
                out.push(n);
            }
        }
        Ok((out, caps))
    }

    fn expand_from(all: &BTreeMap<u64, Node>, seed_ids: &[u64], max_total: usize) -> Vec<Node> {
        let mut selected = Vec::new();
        for &id in seed_ids {
            if selected.len() >= max_total {
                break;
            }
            if all.get(&id).is_some_and(|n| n.status == NodeStatus::Active)
                && !selected.contains(&id)
            {
                selected.push(id);
            }
        }
        for &id in seed_ids {
            if selected.len() >= max_total {
                break;
            }
            if let Some(n) = all.get(&id).filter(|n| n.status == NodeStatus::Active) {
                match n.form {
                    Form::Claim => {
                        for pid in n.parent_ids() {
                            if selected.len() >= max_total {
                                break;
                            }
                            if all
                                .get(&pid)
                                .is_some_and(|p| p.status == NodeStatus::Active)
                                && !selected.contains(&pid)
                            {
                                selected.push(pid);
                            }
                        }
                    }
                    Form::Fact => {
                        for c in all
                            .values()
                            .filter(|c| {
                                c.status == NodeStatus::Active
                                    && c.form == Form::Claim
                                    && c.has_edge_to(id)
                            })
                            .take(CLAIMS_PER_KNOWLEDGE)
                        {
                            if selected.len() >= max_total {
                                break;
                            }
                            if !selected.contains(&c.id) {
                                selected.push(c.id);
                            }
                        }
                    }
                    Form::Topic | Form::Lesson | Form::Custom(_) => {}
                }
            }
        }
        selected
            .into_iter()
            .filter_map(|id| all.get(&id).cloned())
            .collect()
    }

    pub fn search(&self, query: &str) -> Result<Vec<Node>, String> {
        let all = self.load_all_nodes()?;
        let direct: Vec<u64> = Self::lexical_scored(&all, query, 5, None)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        Ok(Self::expand_from(&all, &direct, 8))
    }

    pub fn snapshot(&self, query: Option<&str>, after: Option<u64>) -> Result<Value, String> {
        let all = self.load_all_nodes()?;
        if query.is_some_and(|q| q.len() > memb_core::MAX_QUERY_BYTES) {
            return Err("query exceeds 512 bytes".into());
        }
        let q = query
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        let active: Vec<&Node> = all
            .values()
            .filter(|n| n.status == NodeStatus::Active)
            .collect();
        let counts = count_nodes(&active);

        let filtered: Vec<&Node> = active
            .into_iter()
            .filter(|n| after.map(|a| n.id > a).unwrap_or(true))
            .filter(|n| {
                q.as_ref().is_none_or(|needle| {
                    n.title.to_lowercase().contains(needle)
                        || n.desc.to_lowercase().contains(needle)
                })
            })
            .collect();

        let has_more = filtered.len() > 12;
        let page: Vec<&Node> = filtered.into_iter().take(12).collect();
        let next = if has_more {
            page.last().map(|n| n.id.to_string())
        } else {
            None
        };
        Ok(json!({ "counts": counts, "nodes": page, "next": next }))
    }

    /// Reads every node and lists what breaks the built-in edge rules: an active topic that
    /// declares edges, an active fact or claim with none (or more than 8, or two to one target, or
    /// an edge that does not point out), an edge to a node that is missing, inactive or of the
    /// wrong form, and a stored node whose `parents` copy disagrees with its `edges`. Nothing is
    /// written. Such nodes can exist in a store migrated from a v1 project file (whose parents were
    /// never checked against the form rules); they stay readable either way.
    pub fn graph_check(&self) -> Result<(usize, Vec<GraphIssue>), String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        let all = Self::load_all_nodes_locked(&db)?;
        let mut issues = Vec::new();
        for n in all
            .values()
            .filter(|n| n.status == NodeStatus::Active && n.form.is_builtin())
        {
            let specs: Vec<EdgeSpec> = n.edges.iter().map(EdgeSpec::from).collect();
            let problem = match normalize_edges(n.form, &specs) {
                Err(e) => Some(e.to_string()),
                Ok(_) => Self::verify_edge_targets(&all, n.form, &n.edges).err(),
            };
            if let Some(rule) = problem {
                issues.push(GraphIssue {
                    id: n.id,
                    form: n.form,
                    rule,
                });
            }
        }
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let table = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
        for item in table.iter().map_err(|e| e.to_string())? {
            let (k, v) = item.map_err(|e| e.to_string())?;
            let Ok(raw) = serde_json::from_slice::<Value>(v.value()) else {
                continue;
            };
            let (Some(edges), Some(parents)) = (
                raw.get("edges").and_then(Value::as_array),
                raw.get("parents").and_then(Value::as_array),
            ) else {
                continue;
            };
            let mut derived: Vec<u64> = Vec::new();
            for e in edges {
                let out = e.get("dir").is_none_or(|d| d == "out");
                if let (true, Some(to)) = (out, e.get("to").and_then(Value::as_u64)) {
                    if !derived.contains(&to) {
                        derived.push(to);
                    }
                }
            }
            let stored: Vec<u64> = parents.iter().filter_map(Value::as_u64).collect();
            if derived != stored {
                if let Some(n) = all.get(&k.value()) {
                    issues.push(GraphIssue {
                        id: n.id,
                        form: n.form,
                        rule: "the stored parents list and the edges disagree (the edges win)"
                            .into(),
                    });
                }
            }
        }
        issues.sort_by_key(|i| i.id);
        let checked = all
            .values()
            .filter(|n| n.status == NodeStatus::Active)
            .count();
        Ok((checked, issues))
    }

    pub fn graph(&self, include_inactive: bool) -> Result<Value, String> {
        Ok(graph_json(&self.load_all_nodes()?, include_inactive))
    }
}

/// The graph of these nodes as the Inspector draws it.
pub fn graph_json(all: &BTreeMap<u64, Node>, include_inactive: bool) -> Value {
    let list: Vec<&Node> = all
        .values()
        .filter(|n| include_inactive || n.status == NodeStatus::Active)
        .collect();
    // The counts are of live nodes only: superseded and retracted nodes shown with
    // `include_inactive` are listed apart in `retired`.
    let active: Vec<&Node> = list
        .iter()
        .copied()
        .filter(|n| n.status == NodeStatus::Active)
        .collect();
    let counts = count_nodes(&active);
    let retired = list.len() - active.len();
    let nodes: Vec<Value> = list
        .into_iter()
        .map(|n| {
            json!({
                "id": n.id.to_string(),
                "title": n.title,
                "desc": n.desc,
                "form": n.form,
                "status": n.status,
                "parents": n.parent_ids().iter().map(u64::to_string).collect::<Vec<_>>(),
                "edges": n.edges.iter().map(|e| {
                    let mut edge = json!({"to": e.to.to_string(), "label": e.label});
                    if e.dir != EdgeDir::Out {
                        edge["dir"] = json!(e.dir);
                    }
                    edge
                }).collect::<Vec<_>>(),
                "properties": n.properties,
                "supersedes": n.supersedes.map(|s| s.to_string()),
                "created_at_ms": n.created_at_ms,
                "updated_at_ms": n.updated_at_ms,
            })
        })
        .collect();
    json!({ "nodes": nodes, "counts": counts, "retired": retired })
}

fn count_nodes(list: &[&Node]) -> Counts {
    let mut c = Counts {
        total: list.len(),
        topics: 0,
        facts: 0,
        claims: 0,
        lessons: 0,
    };
    for n in list {
        match n.form {
            Form::Topic => c.topics += 1,
            Form::Fact => c.facts += 1,
            Form::Claim => c.claims += 1,
            Form::Lesson => c.lessons += 1,
            // Custom forms are counted in `total` only (the counts are the Memory Pocket's).
            Form::Custom(_) => {}
        }
    }
    c
}

/// Filler words that say nothing about which node a question is after.
fn is_stop_word(w: &str) -> bool {
    const STOP: [&str; 62] = [
        "a", "an", "the", "is", "are", "was", "were", "be", "been", "do", "does", "did", "i", "we",
        "you", "it", "my", "our", "your", "of", "to", "in", "on", "at", "for", "with", "by",
        "from", "as", "and", "or", "but", "if", "so", "that", "this", "these", "those", "there",
        "what", "which", "who", "whom", "when", "where", "why", "how", "can", "could", "should",
        "would", "will", "way", "any", "about", "into", "than", "then", "up", "out", "not", "no",
    ];
    STOP.contains(&w)
}

fn tokenize(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        loop {
            let p = std::env::temp_dir().join(format!(
                "memb_test_{}_{}_{}_{}",
                tag,
                std::process::id(),
                now_ms(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            match fs::create_dir(&p) {
                Ok(()) => return p,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory: {e}"),
            }
        }
    }

    fn topic(store: &Store, title: &str, desc: &str) -> u64 {
        store
            .remember(Draft {
                title: title.into(),
                desc: desc.into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap()
            .id
    }

    #[test]
    fn lexical_scores_say_how_telling_the_shared_words_are() {
        let dir = temp_dir("lexscore");
        let store = Store::open(&dir).unwrap();
        let rare = topic(
            &store,
            "Quorum fencing",
            "Writers hold a lease before touching the shared volume.",
        );
        let mut common = Vec::new();
        for i in 0..9 {
            common.push(topic(
                &store,
                &format!("Release step {i}"),
                "The release build runs the tests and then the deploy.",
            ));
        }
        // A question made of one rare word and filler finds its node, and scores high.
        let hits = store
            .search_lexical_scored("what is the way that we handle quorum", 5)
            .unwrap();
        assert_eq!(hits[0].0, rare);
        assert!(
            hits[0].1 > 0.5 && hits[0].1 <= 1.0,
            "one rare shared word scores high: {}",
            hits[0].1
        );
        // A long question that only shares a common word with many nodes scores low everywhere.
        let hits = store
            .search_lexical_scored(
                "how do I get my changes onto the servers once somebody approved the release",
                20,
            )
            .unwrap();
        assert!(
            !hits.is_empty() && hits.iter().all(|(_, s)| *s < 0.5),
            "incidental overlap stays low: {hits:?}"
        );
        // A question made only of filler words still searches (nothing else to go on) and a miss returns nothing.
        store.search_lexical_scored("what is the", 5).unwrap();
        assert!(store
            .search_lexical_scored("zzzzqqq", 5)
            .unwrap()
            .is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn graph_neighbors_link_a_claim_to_its_knowledge_node_and_back() {
        let dir = temp_dir("neighbors");
        let store = Store::open(&dir).unwrap();
        let topic_id = topic(&store, "Topic", "root");
        let draft = |title: &str, form, parents: Vec<u64>| Draft {
            title: title.into(),
            desc: "d".into(),
            form,
            edges: memb_core::edges_to(&parents),
            properties: BTreeMap::new(),
        };
        let k = store
            .remember(draft("K", Form::Fact, vec![topic_id]))
            .unwrap()
            .id;
        let c1 = store
            .remember(draft("C1", Form::Claim, vec![k]))
            .unwrap()
            .id;
        let c2 = store
            .remember(draft("C2", Form::Claim, vec![k]))
            .unwrap()
            .id;
        let near = store.graph_neighbors(&[c1, k, topic_id, 9999]).unwrap();
        assert_eq!(near[&c1], vec![k]);
        assert_eq!(near[&k], vec![c1, c2]);
        assert!(near[&topic_id].is_empty(), "topics are not graph-scored");
        assert!(!near.contains_key(&9999), "an unknown id is skipped");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Child half of the cross-process version tests. `MEMB_TEST_NO_PUBLISH` makes it behave
    /// like a writer that never writes `kb.version` (an older build, or one that died first).
    #[test]
    fn version_check_child_writer() {
        let Ok(dir) = std::env::var("MEMB_TEST_VERSION_CHILD") else {
            return;
        };
        if std::env::var("MEMB_TEST_NO_PUBLISH").is_ok() {
            SKIP_PUBLISH.with(|c| c.set(true));
        }
        let store = Store::open(Path::new(&dir)).unwrap();
        store
            .remember(Draft {
                title: "from the child".into(),
                desc: "text".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
    }

    fn run_child(dir: &Path, no_publish: bool) {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "tests::version_check_child_writer",
            "--nocapture",
        ])
        .env("MEMB_TEST_VERSION_CHILD", dir);
        if no_publish {
            cmd.env("MEMB_TEST_NO_PUBLISH", "1");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn slow_checks() -> usize {
        SLOW_VERSION_CHECKS.with(|c| c.get())
    }

    /// Checks the version, then that further calls are answered from the file (no database open).
    fn assert_fast_once_settled(store: &Store, expect: u64) {
        assert_eq!(store.kb_version().unwrap(), expect); // may repair the file (slow)
        let before = slow_checks();
        for _ in 0..5 {
            assert_eq!(store.kb_version().unwrap(), expect);
        }
        assert_eq!(
            slow_checks(),
            before,
            "an unchanged knowledge base is answered from the file"
        );
    }

    #[test]
    fn a_node_change_from_another_process_is_seen_by_the_next_version_check() {
        let dir = temp_dir("xproc");
        let store = Store::open(&dir).unwrap();
        let v0 = store.kb_version().unwrap();
        assert_fast_once_settled(&store, v0);
        run_child(&dir, false);
        let v1 = store.kb_version().unwrap();
        assert!(
            v1 > v0,
            "the other process's node moved the version ({v0} -> {v1})"
        );
        assert_eq!(store.load_all_nodes().unwrap().len(), 1);
        assert_fast_once_settled(&store, v1);
        run_child(&dir, false);
        assert!(store.kb_version().unwrap() > v1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_writer_that_never_publishes_is_still_seen() {
        let dir = temp_dir("foreign");
        let store = Store::open(&dir).unwrap();
        let v0 = store.kb_version().unwrap();
        assert_fast_once_settled(&store, v0);
        let published = fs::read_to_string(dir.join("kb.version")).unwrap();
        run_child(&dir, true);
        assert_eq!(
            fs::read_to_string(dir.join("kb.version")).unwrap(),
            published,
            "the foreign writer left kb.version alone"
        );
        let v1 = store.kb_version().unwrap();
        assert!(
            v1 > v0,
            "a commit by a writer that does not publish moved the version ({v0} -> {v1})"
        );
        assert_fast_once_settled(&store, v1);
        // And again, with the file already settled at the new value.
        run_child(&dir, true);
        assert!(store.kb_version().unwrap() > v1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_writer_that_dies_between_commit_and_publish_is_seen_and_the_file_is_repaired() {
        let dir = temp_dir("crash");
        let store = Store::open(&dir).unwrap();
        let v0 = store.kb_version().unwrap();
        assert_fast_once_settled(&store, v0);
        SKIP_PUBLISH.with(|c| c.set(true)); // the commit happens, the publish does not
        let node = store
            .remember(Draft {
                title: "committed, never published".into(),
                desc: "text".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        SKIP_PUBLISH.with(|c| c.set(false));
        assert!(
            fs::read_to_string(dir.join("kb.version"))
                .unwrap()
                .starts_with(&format!("v3 {v0} ")),
            "still the old record"
        );
        let v1 = store.kb_version().unwrap();
        assert!(
            v1 > v0,
            "the committed change is visible ({v0} -> {v1}, node {})",
            node.id
        );
        assert_fast_once_settled(&store, v1);
        assert!(
            fs::read_to_string(dir.join("kb.version"))
                .unwrap()
                .starts_with(&format!("v3 {v1} ")),
            "the file was repaired"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_garbled_or_stale_version_file_falls_back_to_the_database() {
        let dir = temp_dir("garbled");
        let store = Store::open(&dir).unwrap();
        store
            .remember(Draft {
                title: "n".into(),
                desc: "text".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        let v = store.kb_version().unwrap();
        for bad in [
            "",
            "garbage",
            "0",
            "v3 0 0 0 0",
            "v3 999 1 2 3",
            "v3 7 notanumber 1 2",
            "v3 1 2 3 4 5",
        ] {
            fs::write(dir.join("kb.version"), bad).unwrap();
            assert_eq!(store.kb_version().unwrap(), v, "file {bad:?}");
        }
        fs::remove_file(dir.join("kb.version")).unwrap();
        assert_eq!(store.kb_version().unwrap(), v, "a missing file");
        assert!(
            fs::read_to_string(dir.join("kb.version"))
                .unwrap()
                .starts_with(&format!("v3 {v} ")),
            "is rewritten"
        );
        // A record that validates against a database that has since changed is never trusted:
        // keep an old record, change the database, put the record back.
        store.kb_version().unwrap();
        let old = fs::read_to_string(dir.join("kb.version")).unwrap();
        store
            .remember(Draft {
                title: "m".into(),
                desc: "text".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        fs::write(dir.join("kb.version"), old).unwrap();
        assert!(
            store.kb_version().unwrap() > v,
            "an old record does not validate against a newer database"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// Release-build breakdown of the version check: `cargo test -p memb-store --release -- --ignored --nocapture version_check_cost`
    #[test]
    #[ignore]
    fn version_check_cost() {
        let dir = temp_dir("cost");
        let store = Store::open(&dir).unwrap();
        for i in 0..500 {
            store
                .remember(Draft {
                    title: format!("node {i}"),
                    desc: "some text about the thing ".repeat(8),
                    form: Form::Topic,
                    edges: vec![],
                    properties: BTreeMap::new(),
                })
                .unwrap();
        }
        let n = 50u32;
        let time = |label: &str, f: &dyn Fn()| {
            f();
            let t = Instant::now();
            for _ in 0..n {
                f();
            }
            println!(
                "{label}: {:.3} ms",
                t.elapsed().as_secs_f64() * 1000.0 / n as f64
            );
        };
        time("os lock only", &|| drop(acquire_os_lock(&dir).unwrap()));
        time("open redb (no legacy check)", &|| {
            drop(
                Database::builder()
                    .set_cache_size(16 * 1024 * 1024)
                    .create(store.db_path())
                    .unwrap(),
            )
        });
        let db = store.open_db().unwrap();
        time("legacy verification (open handle)", &|| {
            Store::verify_legacy(&db).unwrap()
        });
        time("read next_rev (open handle)", &|| {
            let _ = Store::kb_version_locked(&db).unwrap();
        });
        drop(db);
        time(
            "slow-path kb_version (lock + open + legacy + read + publish on close)",
            &|| {
                let _lock = acquire_os_lock(&dir).unwrap();
                let db = store.open_db().unwrap();
                Store::kb_version_locked(&db).unwrap();
            },
        );
        store.kb_version().unwrap();
        time("fast-path kb_version (stat + version file)", &|| {
            let _ = store.kb_version().unwrap();
        });
        time(
            "filter_active, one id (one open, publishes on close)",
            &|| {
                let _ = store.filter_active(&[1]).unwrap();
            },
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// A process that makes one call after another must not keep the others out: the first
    /// waiter holds the queue, so the busy one has to line up behind it.
    #[test]
    fn a_busy_caller_lines_up_behind_whoever_waits() {
        let dir = temp_dir("queue");
        drop(Store::open(&dir).unwrap());
        let held = acquire_os_lock(&dir).unwrap();
        let root = dir.clone();
        let waiter = std::thread::spawn(move || {
            let got = acquire_os_lock(&root).is_ok();
            (got, Instant::now())
        });
        let queue = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join("store.queue"))
            .unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        while queue.try_lock().is_ok() {
            queue.unlock().unwrap();
            assert!(Instant::now() < end, "the waiter never took the queue");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(held);
        // The busy caller asks again at once, and still comes second.
        let again = acquire_os_lock(&dir).unwrap();
        let second = Instant::now();
        let (got, first) = waiter.join().unwrap();
        assert!(got && first <= second);
        drop(again);

        // An entry in the queue's place that cannot be locked never blocks the store.
        drop(queue);
        fs::remove_file(dir.join("store.queue")).unwrap();
        fs::create_dir(dir.join("store.queue")).unwrap();
        drop(acquire_os_lock(&dir).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn revisions_list_newest_first_filter_by_node_and_respect_the_limit() {
        let dir = temp_dir("revlist");
        let store = Store::open(&dir).unwrap();
        assert!(store.list_revisions(None, 10).unwrap().is_empty());
        let topic = |title: &str| Draft {
            title: title.into(),
            desc: "text".into(),
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::new(),
        };
        let a = store.remember(topic("A")).unwrap();
        let b = store.remember(topic("B")).unwrap();
        store
            .update(
                a.id,
                NodePatch {
                    desc: Some("edited".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let all = store.list_revisions(None, 10).unwrap();
        assert_eq!(
            all.iter().map(|r| r.rev_id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert_eq!(all[0].op, "update");
        assert_eq!(
            store
                .list_revisions(Some(a.id), 10)
                .unwrap()
                .iter()
                .map(|r| r.rev_id)
                .collect::<Vec<_>>(),
            vec![3, 1]
        );
        assert_eq!(store.list_revisions(Some(b.id), 10).unwrap().len(), 1);
        assert_eq!(store.list_revisions(None, 2).unwrap().len(), 2);
        assert_eq!(store.list_revisions(Some(999), 10).unwrap().len(), 0);
        assert_eq!(store.list_revisions(None, 0).unwrap().len(), 1); // limit is clamped to at least one
    }

    #[test]
    fn configured_node_limit_applies_to_remember_and_supersede_but_never_exceeds_the_hard_cap() {
        let dir = temp_dir("limit");
        let store = Store::open(&dir).unwrap().with_max_nodes(2);
        let topic = |title: &str| Draft {
            title: title.into(),
            desc: "text".into(),
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::new(),
        };
        let a = store.remember(topic("A")).unwrap();
        store.remember(topic("B")).unwrap();
        assert!(store
            .remember(topic("C"))
            .unwrap_err()
            .contains("node limit (2)"));
        assert!(store
            .supersede(a.id, topic("A2"))
            .unwrap_err()
            .contains("node limit (2)"));
        // Existing nodes stay readable and editable at the limit.
        assert!(store
            .update(
                a.id,
                NodePatch {
                    desc: Some("edited".into()),
                    ..Default::default()
                }
            )
            .is_ok());
        // A larger configured value is clamped to the built-in cap; zero is clamped to one.
        assert_eq!(
            Store::open(&dir)
                .unwrap()
                .with_max_nodes(usize::MAX)
                .max_nodes,
            MAX_NODES
        );
        assert_eq!(Store::open(&dir).unwrap().with_max_nodes(0).max_nodes, 1);
    }

    #[test]
    fn expansion_uses_the_adjacency_index_caps_claims_and_rebuilds_only_after_a_change() {
        let dir = temp_dir("adjacency");
        let store = Store::open(&dir).unwrap();
        let node = |title: &str, form: Form, parents: Vec<u64>| Draft {
            title: title.into(),
            desc: "text".into(),
            form,
            edges: memb_core::edges_to(&parents),
            properties: BTreeMap::new(),
        };
        let topic = store.remember(node("T", Form::Topic, vec![])).unwrap();
        let k = store
            .remember(node("K", Form::Fact, vec![topic.id]))
            .unwrap();
        let other = store
            .remember(node("K2", Form::Fact, vec![topic.id]))
            .unwrap();
        let claims: Vec<u64> = (0..6)
            .map(|i| {
                store
                    .remember(node(&format!("c{i}"), Form::Claim, vec![k.id]))
                    .unwrap()
                    .id
            })
            .collect();
        let version = store.kb_version().unwrap();
        // The first expansion builds the index (one full read); later ones read no more than the few nodes they need.
        let before = full_scan_count();
        let hop = store.expand_one_hop(&[k.id], 8).unwrap();
        assert_eq!(full_scan_count() - before, 1, "index built once");
        let ids: Vec<u64> = hop.iter().map(|n| n.id).collect();
        assert_eq!(
            ids,
            vec![k.id, claims[0], claims[1], claims[2], claims[3]],
            "the seed, then at most {CLAIMS_PER_KNOWLEDGE} claims in id order"
        );
        let before = full_scan_count();
        for _ in 0..50 {
            assert_eq!(
                store.expand_one_hop(&[k.id], 8).unwrap().len(),
                1 + CLAIMS_PER_KNOWLEDGE
            );
        }
        // A claim brings its parent knowledge; a seed that is not active, or does not exist, brings nothing.
        assert_eq!(
            store
                .expand_one_hop(&[claims[5]], 8)
                .unwrap()
                .iter()
                .map(|n| n.id)
                .collect::<Vec<_>>(),
            vec![claims[5], k.id]
        );
        assert!(store.expand_one_hop(&[9999], 8).unwrap().is_empty());
        assert_eq!(
            store.filter_active(&[claims[5], 9999, k.id]).unwrap(),
            vec![claims[5], k.id]
        );
        assert_eq!(store.expand_one_hop(&[other.id], 8).unwrap().len(), 1);
        assert_eq!(full_scan_count(), before, "no expansion read every node");
        assert_eq!(
            store.kb_version().unwrap(),
            version,
            "reads do not change the version"
        );
        // A change moves the version; the next expansion rebuilds once and sees it.
        store.retract(claims[0], None, false).unwrap();
        assert!(store.kb_version().unwrap() > version);
        let before = full_scan_count(); // the retraction itself read the nodes
        let ids: Vec<u64> = store
            .expand_one_hop(&[k.id], 8)
            .unwrap()
            .iter()
            .map(|n| n.id)
            .collect();
        assert_eq!(ids, vec![k.id, claims[1], claims[2], claims[3], claims[4]]);
        assert_eq!(
            full_scan_count() - before,
            1,
            "rebuilt once after the change"
        );
        store.expand_one_hop(&[k.id], 8).unwrap();
        assert_eq!(full_scan_count() - before, 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rollback_update_checks_conflicts_dependencies_and_records_revision() {
        let dir = temp_dir("rollback");
        let store = Store::open(&dir).unwrap();
        let topic = |title: &str| Draft {
            title: title.into(),
            desc: "text".into(),
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::new(),
        };
        let a = store.remember(topic("A")).unwrap(); // revision 1
        let b = store.remember(topic("B")).unwrap(); // revision 2
        let k = store
            .remember(Draft {
                title: "K".into(),
                desc: "text".into(),
                form: Form::Fact,
                edges: memb_core::edges_to(&[a.id]),
                properties: BTreeMap::new(),
            })
            .unwrap(); // 3
        let updated = store
            .update(
                k.id,
                NodePatch {
                    edges: Some(memb_core::edges_to(&[b.id])),
                    ..Default::default()
                },
            )
            .unwrap(); // 4
        let preview = store.revision(4).unwrap().unwrap();
        assert_eq!(preview.before.as_ref().unwrap().parent_ids(), vec![a.id]);
        assert_eq!(preview.after.as_ref(), Some(&updated));
        assert!(store.revision(999).unwrap().is_none());
        assert_eq!(store.inspect(k.id).unwrap().unwrap(), updated);
        let restored = store.rollback_revision(4).unwrap(); // 5
        assert_eq!(restored.parent_ids(), vec![a.id]);
        assert!(store.rollback_revision(4).unwrap_err().contains("conflict"));
        store
            .update(
                k.id,
                NodePatch {
                    edges: Some(memb_core::edges_to(&[b.id])),
                    ..Default::default()
                },
            )
            .unwrap(); // 6
        store.retract(a.id, None, false).unwrap(); // 7
        assert!(store.rollback_revision(6).is_err());
        assert_eq!(
            store.inspect(k.id).unwrap().unwrap().parent_ids(),
            vec![b.id]
        );
        assert!(store
            .rollback_revision(7)
            .unwrap_err()
            .contains("unsupported"));
        store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
                let v = t.get(5).map_err(|e| e.to_string())?.unwrap();
                let rev: Revision = serde_json::from_slice(v.value()).map_err(|e| e.to_string())?;
                assert_eq!(rev.op, "rollback_update:4");
                Ok(())
            })
            .unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn grouped_rollback_reverses_creations_supersessions_and_retractions() {
        let dir = temp_dir("group_rollback");
        let store = Store::open(&dir).unwrap();
        let d = |title: &str, form: Form, parents: Vec<u64>| Draft {
            title: title.into(),
            desc: "text".into(),
            form,
            edges: memb_core::edges_to(&parents),
            properties: BTreeMap::new(),
        };
        let t = store.remember(d("T", Form::Topic, vec![])).unwrap();
        let k = store.remember(d("K", Form::Fact, vec![t.id])).unwrap();
        let c = store.remember(d("C", Form::Claim, vec![k.id])).unwrap();
        // A new version keeps the projects of the old one, unless it names its own.
        let with = |title: &str, projects: serde_json::Value| {
            let mut draft = d(title, Form::Claim, vec![k.id]);
            draft.properties.insert("projects".into(), projects);
            draft
        };
        let first = store.remember(with("P1", json!(["pier", "cv"]))).unwrap();
        let kept = store
            .supersede(first.id, d("P2", Form::Claim, vec![k.id]))
            .unwrap();
        assert_eq!(kept.properties["projects"], json!(["pier", "cv"]));
        let own = store.supersede(kept.id, with("P3", json!([]))).unwrap();
        assert_eq!(own.properties["projects"], json!([]));
        let mark = store.latest_revision_id().unwrap();
        // One "curation edit": supersede the claim.
        let c2 = store
            .supersede(c.id, d("C2", Form::Claim, vec![k.id]))
            .unwrap();
        let group: Vec<u64> = (mark + 1..=store.latest_revision_id().unwrap()).collect();
        assert_eq!(group.len(), 2);
        let back = store.rollback_revisions(&group).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(
            store.inspect(c.id).unwrap().unwrap().status,
            NodeStatus::Active
        );
        assert_eq!(
            store.inspect(c2.id).unwrap().unwrap().status,
            NodeStatus::Retracted
        );
        assert!(
            store
                .rollback_revisions(&group)
                .unwrap_err()
                .contains("conflict"),
            "a group cannot be undone twice"
        );
        // A retraction is undone.
        let mark = store.latest_revision_id().unwrap();
        store.retract(c.id, None, false).unwrap();
        let group: Vec<u64> = (mark + 1..=store.latest_revision_id().unwrap()).collect();
        store.rollback_revisions(&group).unwrap();
        assert_eq!(
            store.inspect(c.id).unwrap().unwrap().status,
            NodeStatus::Active
        );
        // A creation is undone, but not while something active hangs under it.
        let mark = store.latest_revision_id().unwrap();
        let k2 = store.remember(d("K2", Form::Fact, vec![t.id])).unwrap();
        let kid = (mark + 1..=store.latest_revision_id().unwrap()).collect::<Vec<_>>();
        let child = store.remember(d("C3", Form::Claim, vec![k2.id])).unwrap();
        assert!(store.rollback_revisions(&kid).is_err());
        assert_eq!(
            store.inspect(k2.id).unwrap().unwrap().status,
            NodeStatus::Active
        );
        store.retract(child.id, None, false).unwrap();
        // The claim was edited later (retracted), so the creation of K2 can go but a stale group cannot.
        store.rollback_revisions(&kid).unwrap();
        assert_eq!(
            store.inspect(k2.id).unwrap().unwrap().status,
            NodeStatus::Retracted
        );
        // Rollback records are not themselves rollbackable, and unknown ids fail without changes.
        let last = store.latest_revision_id().unwrap();
        assert!(store
            .rollback_revisions(&[last])
            .unwrap_err()
            .contains("cannot be rolled back"));
        assert!(store.rollback_revisions(&[last + 5]).is_err());
        assert!(store.rollback_revisions(&[]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn undoing_only_the_old_half_of_a_supersede_is_refused_while_the_new_node_is_active() {
        let dir = temp_dir("half_supersede");
        let store = Store::open(&dir).unwrap();
        let d = |title: &str, form: Form, parents: Vec<u64>| Draft {
            title: title.into(),
            desc: "text".into(),
            form,
            edges: memb_core::edges_to(&parents),
            properties: BTreeMap::new(),
        };
        let t = store.remember(d("T", Form::Topic, vec![])).unwrap();
        let k = store.remember(d("K", Form::Fact, vec![t.id])).unwrap();
        let c = store.remember(d("C", Form::Claim, vec![k.id])).unwrap();
        let mark = store.latest_revision_id().unwrap();
        let c2 = store
            .supersede(c.id, d("C2", Form::Claim, vec![k.id]))
            .unwrap();
        let revs = store.list_revisions(None, 50).unwrap();
        let old_half = revs
            .iter()
            .find(|r| r.rev_id > mark && r.op == "supersede_old")
            .expect("supersede_old revision")
            .rev_id;
        let err = store.rollback_revisions(&[old_half]).unwrap_err();
        assert!(err.contains("supersede"), "{err}");
        // Nothing changed: the old node is still superseded and the new one active.
        assert_eq!(
            store.inspect(c.id).unwrap().unwrap().status,
            NodeStatus::Superseded
        );
        assert_eq!(
            store.inspect(c2.id).unwrap().unwrap().status,
            NodeStatus::Active
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_live_pair_left_elsewhere_does_not_block_an_unrelated_rollback() {
        let dir = temp_dir("old_pair");
        let store = Store::open(&dir).unwrap();
        let d = |title: &str, form: Form, parents: Vec<u64>| Draft {
            title: title.into(),
            desc: "text".into(),
            form,
            edges: memb_core::edges_to(&parents),
            properties: BTreeMap::new(),
        };
        let t = store.remember(d("T", Form::Topic, vec![])).unwrap();
        let k = store.remember(d("K", Form::Fact, vec![t.id])).unwrap();
        let c = store.remember(d("C", Form::Claim, vec![k.id])).unwrap();
        let c2 = store
            .supersede(c.id, d("C2", Form::Claim, vec![k.id]))
            .unwrap();
        // Force the pair an older version could leave: the old claim active beside its replacement.
        store
            .with_db(|db| {
                let mut old = Store::load_all_nodes_locked(db)?.remove(&c.id).unwrap();
                old.status = NodeStatus::Active;
                let w = db.begin_write().map_err(|e| e.to_string())?;
                {
                    let mut nodes = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                    let bytes = stored_node(&old).map_err(|e| e.to_string())?;
                    nodes
                        .insert(old.id, bytes.as_slice())
                        .map_err(|e| e.to_string())?;
                }
                w.commit().map_err(|e| e.to_string())?;
                Ok(())
            })
            .unwrap();
        // An unrelated creation is undone without trouble.
        let mark = store.latest_revision_id().unwrap();
        let other = store.remember(d("K2", Form::Fact, vec![t.id])).unwrap();
        let group: Vec<u64> = (mark + 1..=store.latest_revision_id().unwrap()).collect();
        store.rollback_revisions(&group).unwrap();
        assert_eq!(
            store.inspect(other.id).unwrap().unwrap().status,
            NodeStatus::Retracted
        );
        // A rollback that touches one half of the pair is refused.
        let mark = store.latest_revision_id().unwrap();
        let patch = serde_json::from_value(serde_json::json!({"desc":"changed"})).unwrap();
        store.update(c2.id, patch).unwrap();
        let group: Vec<u64> = (mark + 1..=store.latest_revision_id().unwrap()).collect();
        let err = store.rollback_revisions(&group).unwrap_err();
        assert!(err.contains("both be active"), "{err}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn with_db_keeps_extension_data_and_detects_legacy_changes() {
        const EXT: TableDefinition<&str, &[u8]> = TableDefinition::new("synthetic_extension");
        let dir = temp_dir("with_db");
        let store = Store::open(&dir).unwrap();
        store
            .with_db(|db| {
                let w = db.begin_write().map_err(|e| e.to_string())?;
                {
                    let mut t = w.open_table(EXT).map_err(|e| e.to_string())?;
                    t.insert("key", b"value".as_slice())
                        .map_err(|e| e.to_string())?;
                }
                w.commit().map_err(|e| e.to_string())
            })
            .unwrap();
        let value = store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r.open_table(EXT).map_err(|e| e.to_string())?;
                let value = t
                    .get("key")
                    .map_err(|e| e.to_string())?
                    .unwrap()
                    .value()
                    .to_vec();
                Ok(value)
            })
            .unwrap();
        assert_eq!(value, b"value");
        let err = store
            .with_db(|db| {
                let w = db.begin_write().map_err(|e| e.to_string())?;
                {
                    let mut t = w
                        .open_table(LEGACY_PROJECTS_TABLE)
                        .map_err(|e| e.to_string())?;
                    t.insert("unexpected", b"{}".as_slice())
                        .map_err(|e| e.to_string())?;
                }
                w.commit().map_err(|e| e.to_string())
            })
            .unwrap_err();
        assert!(err.contains("legacy projects changed"));
        assert!(store.load_all_nodes().is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn expansion_excludes_inactive_seeds_and_parents_and_obeys_limit() {
        let dir = temp_dir("active_search");
        let store = Store::open(&dir).unwrap();
        let topic = store
            .remember(Draft {
                title: "topic".into(),
                desc: "searchword".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap();
        let knowledge = store
            .remember(Draft {
                title: "knowledge".into(),
                desc: "searchword".into(),
                form: Form::Fact,
                edges: memb_core::edges_to(&[topic.id]),
                properties: BTreeMap::new(),
            })
            .unwrap();
        let claim = store
            .remember(Draft {
                title: "claim".into(),
                desc: "searchword".into(),
                form: Form::Claim,
                edges: memb_core::edges_to(&[knowledge.id]),
                properties: BTreeMap::new(),
            })
            .unwrap();
        store.retract(claim.id, None, false).unwrap();
        assert!(store.expand_one_hop(&[claim.id], 8).unwrap().is_empty());
        assert!(
            store
                .expand_one_hop(&[topic.id, knowledge.id], 1)
                .unwrap()
                .len()
                == 1
        );
        assert!(store
            .search("searchword")
            .unwrap()
            .iter()
            .all(|n| n.status == NodeStatus::Active));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_store_written_with_the_old_kind_name_still_opens_searches_and_rewrites_as_fact() {
        let dir = temp_dir("old_kind_name");
        {
            let store = Store::open(&dir).unwrap();
            let topic = store
                .remember(Draft {
                    title: "Orchard".into(),
                    desc: "oldname".into(),
                    form: Form::Topic,
                    edges: vec![],
                    properties: BTreeMap::new(),
                })
                .unwrap();
            let fact = store
                .remember(Draft {
                    title: "Care".into(),
                    desc: "oldname".into(),
                    form: Form::Fact,
                    edges: memb_core::edges_to(&[topic.id]),
                    properties: BTreeMap::new(),
                })
                .unwrap();
            store
                .remember(Draft {
                    title: "Water".into(),
                    desc: "oldname".into(),
                    form: Form::Claim,
                    edges: memb_core::edges_to(&[fact.id]),
                    properties: BTreeMap::new(),
                })
                .unwrap();
            // Rewrite the stored fact the way a pre-0.19.0 build wrote it.
            store
                .with_db(|db| {
                    let w = db.begin_write().map_err(|e| e.to_string())?;
                    {
                        let mut t = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                        let bytes = t
                            .get(fact.id)
                            .map_err(|e| e.to_string())?
                            .unwrap()
                            .value()
                            .to_vec();
                        let text = String::from_utf8(bytes).unwrap();
                        assert!(
                            text.contains("\"form\":\"fact\"")
                                && text.contains("\"kind\":\"fact\""),
                            "{text}"
                        );
                        // A pre-0.19.0 record: only `kind`, spelled `knowledge`, and no pocket or form version.
                        let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
                        let m = v.as_object_mut().unwrap();
                        m.remove("form");
                        m.remove("pocket");
                        m.remove("form_version");
                        m.insert("kind".into(), json!("knowledge"));
                        let old = serde_json::to_string(&v).unwrap();
                        t.insert(fact.id, old.as_bytes())
                            .map_err(|e| e.to_string())?;
                    }
                    w.commit().map_err(|e| e.to_string())
                })
                .unwrap();
        }
        let store = Store::open(&dir).unwrap();
        let found = store.search("oldname").unwrap();
        assert_eq!(found.len(), 3);
        assert!(found
            .iter()
            .any(|n| n.form == Form::Fact && n.title == "Care"));
        let counts = count_nodes(&found.iter().collect::<Vec<_>>());
        assert_eq!((counts.topics, counts.facts, counts.claims), (1, 1, 1));
        // The graph still links the fact to its claim, and an update writes the new name.
        let fact_id = found.iter().find(|n| n.form == Form::Fact).unwrap().id;
        assert_eq!(store.expand_one_hop(&[fact_id], 8).unwrap().len(), 2);
        store
            .update(
                fact_id,
                NodePatch {
                    title: Some("Care v2".into()),
                    desc: None,
                    edges: None,
                    properties: None,
                },
            )
            .unwrap();
        let raw = store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                let v = t
                    .get(fact_id)
                    .map_err(|e| e.to_string())?
                    .unwrap()
                    .value()
                    .to_vec();
                Ok(String::from_utf8(v).unwrap())
            })
            .unwrap();
        assert!(
            raw.contains("\"form\":\"fact\"")
                && raw.contains("\"kind\":\"fact\"")
                && !raw.contains("knowledge"),
            "{raw}"
        );
        assert!(
            raw.contains("\"pocket\":\"memory\"") && raw.contains("\"form_version\":1"),
            "{raw}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_stored_node_has_its_keys_in_order_whatever_order_they_came_in() {
        let dir = temp_dir("key_order");
        let store = Store::open(&dir).unwrap();
        let draft = Draft {
            title: "Order".into(),
            desc: "Keys".into(),
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::from([("p".to_string(), json!({"z": 1, "a": {"y": 1, "b": 2}}))]),
        };
        let node = store.remember(draft).unwrap();
        let text = String::from_utf8(stored_node(&node).unwrap()).unwrap();
        assert!(text.contains(r#""p":{"a":{"b":2,"y":1},"z":1}"#), "{text}");
        assert!(text.starts_with(r#"{"created_at_ms""#), "{text}");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Nodes are written with `form` and, for the transition, a copy under the old name `kind`,
    /// so a program from before 0.23.0 (which requires `kind`) still reads a newer store. The
    /// copy never lands inside a node's properties, even if they have keys named like fields.
    #[test]
    fn stored_nodes_carry_form_pocket_and_a_kind_copy_for_older_programs() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OldNode {
            id: u64,
            title: String,
            desc: String,
            kind: memb_core::Form,
            #[serde(default)]
            properties: BTreeMap<String, serde_json::Value>,
        }
        let dir = temp_dir("dual_write");
        let store = Store::open(&dir).unwrap();
        let mut props = BTreeMap::new();
        props.insert("form".to_string(), json!("custom"));
        props.insert("desc".to_string(), json!("a property named like a field"));
        let topic = store
            .remember(Draft {
                title: "T".into(),
                desc: "d".into(),
                form: Form::Topic,
                edges: vec![],
                properties: props.clone(),
            })
            .unwrap();
        let fact = store
            .remember(Draft {
                title: "F".into(),
                desc: "d".into(),
                form: Form::Fact,
                edges: memb_core::edges_to(&[topic.id]),
                properties: BTreeMap::new(),
            })
            .unwrap();
        store
            .update(
                fact.id,
                NodePatch {
                    title: Some("F2".into()),
                    desc: None,
                    edges: None,
                    properties: None,
                },
            )
            .unwrap();
        let raw: Vec<(u64, Vec<u8>)> = store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                let mut out = vec![];
                for row in t.iter().map_err(|e| e.to_string())? {
                    let (k, v) = row.map_err(|e| e.to_string())?;
                    out.push((k.value(), v.value().to_vec()));
                }
                Ok(out)
            })
            .unwrap();
        assert_eq!(raw.len(), 2);
        for (id, bytes) in &raw {
            let v: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            assert_eq!(v["form"], v["kind"], "node {id}: {v}");
            assert_eq!(v["pocket"], "memory");
            assert_eq!(v["form_version"], 1);
            let old: OldNode =
                serde_json::from_slice(bytes).expect("an older reader still parses the record");
            assert_eq!(old.id, *id);
        }
        // The user's own property keys are untouched: no `kind` appears inside properties.
        let t: serde_json::Value =
            serde_json::from_slice(&raw.iter().find(|(i, _)| *i == topic.id).unwrap().1).unwrap();
        assert_eq!(
            t["properties"],
            json!({"form": "custom", "desc": "a property named like a field"})
        );
        assert!(t["properties"].get("kind").is_none());
        // Revisions carry the same copy on both sides, and read back.
        let revs: Vec<Vec<u8>> = store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
                let mut out = vec![];
                for row in t.iter().map_err(|e| e.to_string())? {
                    out.push(row.map_err(|e| e.to_string())?.1.value().to_vec());
                }
                Ok(out)
            })
            .unwrap();
        assert_eq!(revs.len(), 3);
        for bytes in &revs {
            let rev: Revision = serde_json::from_slice(bytes).unwrap();
            let v: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            // T064: the key a revision is stored under is still `note_id`, so older programs read it.
            assert!(
                v.get("note_id").is_some() && v.get("node_id").is_none(),
                "{v}"
            );
            let mut renamed = v.clone();
            let id = renamed.as_object_mut().unwrap().remove("note_id").unwrap();
            renamed["node_id"] = id;
            let read_back: Revision =
                serde_json::from_value(renamed).expect("the new spelling is read too");
            assert_eq!(read_back.node_id, rev.node_id);
            for (side, node) in [("before", &rev.before), ("after", &rev.after)] {
                if let Some(n) = node {
                    assert_eq!(v[side]["form"], v[side]["kind"], "{v}");
                    assert_eq!(v[side]["form"], json!(n.form));
                } else {
                    assert!(v[side].is_null());
                }
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// A store written by 0.22.0 (field `kind` only, no pocket or form version) opens, reads,
    /// updates and rolls back with the 0.23.0 reader.
    #[test]
    fn a_store_written_before_form_existed_reads_and_updates() {
        let dir = temp_dir("pre_form_store");
        let (topic_id, fact_id);
        {
            let store = Store::open(&dir).unwrap();
            topic_id = store
                .remember(Draft {
                    title: "Orchard".into(),
                    desc: "trees".into(),
                    form: Form::Topic,
                    edges: vec![],
                    properties: BTreeMap::new(),
                })
                .unwrap()
                .id;
            fact_id = store
                .remember(Draft {
                    title: "Care".into(),
                    desc: "water on Mondays".into(),
                    form: Form::Fact,
                    edges: memb_core::edges_to(&[topic_id]),
                    properties: BTreeMap::new(),
                })
                .unwrap()
                .id;
            // Rewrite every node and revision the way 0.22.0 wrote them: `kind` only.
            store
                .with_db(|db| {
                    let w = db.begin_write().map_err(|e| e.to_string())?;
                    fn strip(v: &mut serde_json::Value) {
                        if let Some(m) = v.as_object_mut() {
                            m.remove("form");
                            m.remove("pocket");
                            m.remove("form_version");
                        }
                    }
                    {
                        let mut t = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                        for id in [topic_id, fact_id] {
                            let bytes = t
                                .get(id)
                                .map_err(|e| e.to_string())?
                                .unwrap()
                                .value()
                                .to_vec();
                            let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                            strip(&mut v);
                            assert!(v.get("kind").is_some());
                            t.insert(id, serde_json::to_vec(&v).unwrap().as_slice())
                                .map_err(|e| e.to_string())?;
                        }
                        let mut r = w.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
                        let rows: Vec<(u64, Vec<u8>)> = r
                            .iter()
                            .map_err(|e| e.to_string())?
                            .map(|x| {
                                let (k, v) = x.unwrap();
                                (k.value(), v.value().to_vec())
                            })
                            .collect();
                        for (k, bytes) in rows {
                            let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                            for side in ["before", "after"] {
                                if let Some(n) = v.get_mut(side) {
                                    strip(n);
                                }
                            }
                            r.insert(k, serde_json::to_vec(&v).unwrap().as_slice())
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    w.commit().map_err(|e| e.to_string())
                })
                .unwrap();
        }
        let store = Store::open(&dir).unwrap();
        let found = store.search("Mondays").unwrap();
        let fact = found
            .iter()
            .find(|n| n.id == fact_id)
            .expect("node present");
        assert_eq!(
            (fact.form, fact.pocket.as_str(), fact.form_version),
            (Form::Fact, "memory", 1)
        );
        let updated = store
            .update(
                fact_id,
                NodePatch {
                    title: Some("Care v2".into()),
                    desc: None,
                    edges: None,
                    properties: None,
                },
            )
            .unwrap();
        assert_eq!(updated.form, Form::Fact);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn separate_handles_and_legacy_mutation_fail_closed() {
        let dir = temp_dir("legacy_change");
        let a = Store::open(&dir).unwrap();
        let b = Store::open(&dir).unwrap();
        let draft = Draft {
            title: "topic".into(),
            desc: "text".into(),
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::new(),
        };
        let first = a.remember(draft.clone()).unwrap();
        let second = b.remember(draft).unwrap();
        assert_ne!(first.id, second.id);
        {
            let db = Database::open(dir.join("memory.redb")).unwrap();
            let w = db.begin_write().unwrap();
            {
                let mut table = w.open_table(LEGACY_PROJECTS_TABLE).unwrap();
                table
                    .insert("late", br#"{\"next\":0,\"notes\":{}}"#.as_slice())
                    .unwrap();
            }
            w.commit().unwrap();
        }
        assert!(a
            .load_all_nodes()
            .unwrap_err()
            .contains("legacy projects changed"));
        assert!(Store::open(&dir)
            .err()
            .unwrap()
            .contains("legacy projects changed"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migration_refuses_existing_v2_data() {
        let dir = temp_dir("v2_collision");
        {
            let db = Database::create(dir.join("memory.redb")).unwrap();
            let w = db.begin_write().unwrap();
            {
                let mut table = w.open_table(NODES_TABLE).unwrap();
                table.insert(1, b"existing".as_slice()).unwrap();
            }
            w.commit().unwrap();
        }
        assert!(Store::open(&dir)
            .err()
            .unwrap()
            .contains("existing v2 data"));
        let db = Database::open(dir.join("memory.redb")).unwrap();
        let r = db.begin_read().unwrap();
        let table = r.open_table(NODES_TABLE).unwrap();
        assert_eq!(table.get(1).unwrap().unwrap().value(), b"existing");
        drop(table);
        drop(r);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrates_legacy_projects_v1_with_next_field_losslessly() {
        let dir = temp_dir("mig_ok");
        {
            let db = Database::create(dir.join("memory.redb")).unwrap();
            let w = db.begin_write().unwrap();
            {
                let mut tbl = w.open_table(LEGACY_PROJECTS_TABLE).unwrap();
                let payload = serde_json::json!({
                    "next": 3,
                    "notes": {
                        "1": {"id": 1, "title": "Rust", "body": "Systems language", "kind": "topic", "parents": []},
                        "2": {"id": 2, "title": "redb", "body": "Embedded KV store", "kind": "knowledge", "parents": [1]}
                    }
                });
                let bytes = serde_json::to_vec(&payload).unwrap();
                tbl.insert("alpha", bytes.as_slice()).unwrap();
            }
            w.commit().unwrap();
        }

        let store = Store::open(&dir).expect("migration must succeed");
        let all = store.load_all_nodes().unwrap();
        assert_eq!(all.len(), 2);
        let k = all.values().find(|n| n.form == Form::Fact).unwrap();
        assert_eq!(k.desc, "Embedded KV store");
        assert_eq!(k.properties.get("legacy_project"), Some(&json!("alpha")));
        assert_eq!(k.edges.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn aborts_migration_on_corrupt_legacy_project_without_marking_complete() {
        let dir = temp_dir("mig_fail");
        {
            let db = Database::create(dir.join("memory.redb")).unwrap();
            let w = db.begin_write().unwrap();
            {
                let mut tbl = w.open_table(LEGACY_PROJECTS_TABLE).unwrap();
                tbl.insert("broken", b"{not valid json".as_slice()).unwrap();
            }
            w.commit().unwrap();
        }

        let err = Store::open(&dir).expect_err("must fail closed on corrupt legacy project");
        assert!(err.contains("aborting v1->v2 migration"));
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod compact_tests {
    use super::*;
    use memb_core::{Draft, Form};

    #[test]
    fn compaction_keeps_every_node_and_revision_and_never_grows_the_file() {
        let dir = std::env::temp_dir().join(format!("memb-compact-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let mut ids = Vec::new();
        for i in 0..200 {
            let node = store
                .remember(Draft {
                    title: format!("node {i}"),
                    desc: "x".repeat(2000),
                    form: Form::Topic,
                    edges: vec![],
                    properties: Default::default(),
                })
                .unwrap();
            ids.push(node.id);
        }
        for id in &ids[..150] {
            store.retract(*id, None, false).unwrap();
        }
        let nodes_before = store.load_all_nodes().unwrap();
        let revisions_before = store.list_revisions(None, 200).unwrap().len();
        let (before, after) = store.compact().unwrap();
        assert!(after <= before, "{after} > {before}");
        assert_eq!(
            store.load_all_nodes().unwrap(),
            nodes_before,
            "nodes are untouched"
        );
        assert_eq!(
            store.list_revisions(None, 200).unwrap().len(),
            revisions_before
        );
        // A second pass has nothing left to give back and still works.
        let (again_before, again_after) = store.compact().unwrap();
        assert!(again_after <= again_before);
        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod edge_store_tests {
    use super::*;
    use memb_core::{edges_to, EdgeDir, EdgeSpec};

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        loop {
            let p = std::env::temp_dir().join(format!(
                "memb_edge_{}_{}_{}_{}",
                tag,
                std::process::id(),
                now_ms(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            match fs::create_dir(&p) {
                Ok(()) => return p,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test directory: {e}"),
            }
        }
    }

    fn draft(title: &str, form: Form, edges: Vec<EdgeSpec>) -> Draft {
        Draft {
            title: title.into(),
            desc: "text".into(),
            form,
            edges,
            properties: BTreeMap::new(),
        }
    }

    fn spec(to: u64, label: &str) -> EdgeSpec {
        EdgeSpec {
            to,
            label: Some(label.into()),
            dir: EdgeDir::Out,
        }
    }

    fn edge(to: u64, label: &str) -> Edge {
        Edge {
            to,
            label: label.into(),
            dir: EdgeDir::Out,
        }
    }

    /// The stored bytes of a node, as a program from before 0.25.0 would read them.
    fn raw(store: &Store, id: u64) -> Value {
        store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                let bytes = t
                    .get(id)
                    .map_err(|e| e.to_string())?
                    .unwrap()
                    .value()
                    .to_vec();
                Ok(serde_json::from_slice::<Value>(&bytes).unwrap())
            })
            .unwrap()
    }

    #[test]
    fn one_hop_expansion_reports_what_the_cut_left_out() {
        let dir = temp_dir("capped");
        let store = Store::open(&dir).unwrap();
        let t = store.remember(draft("T", Form::Topic, vec![])).unwrap().id;
        let f = store
            .remember(draft("F", Form::Fact, vec![EdgeSpec::to(t)]))
            .unwrap()
            .id;
        let claims: Vec<u64> = (0..6)
            .map(|i| {
                store
                    .remember(draft(&format!("C{i}"), Form::Claim, vec![EdgeSpec::to(f)]))
                    .unwrap()
                    .id
            })
            .collect();
        // the limit per fact: 4 of 6 claims are listed
        let (nodes, caps) = store.expand_one_hop_capped(&[f], 8).unwrap();
        assert_eq!(nodes.len(), 1 + CLAIMS_PER_KNOWLEDGE);
        assert_eq!(
            caps,
            ExpandCaps {
                edges: false,
                claims: true
            }
        );
        // a fact whose claims all fit
        let g = store
            .remember(draft("G", Form::Fact, vec![EdgeSpec::to(t)]))
            .unwrap()
            .id;
        let one = store
            .remember(draft("only claim", Form::Claim, vec![EdgeSpec::to(g)]))
            .unwrap()
            .id;
        let (nodes, caps) = store.expand_one_hop_capped(&[g], 8).unwrap();
        assert_eq!(nodes.iter().map(|n| n.id).collect::<Vec<_>>(), vec![g, one]);
        assert_eq!(caps, ExpandCaps::default());
        // the slots: claim seeds need their parent facts and there is no room for them
        let tiny = store.expand_one_hop_capped(&claims[..2], 2).unwrap();
        assert_eq!(tiny.0.len(), 2);
        assert!(
            tiny.1.edges,
            "the parent fact of a claim seed did not fit: {:?}",
            tiny.1
        );
        // with room, nothing is left out
        assert_eq!(
            store.expand_one_hop_capped(&claims[..1], 8).unwrap().1,
            ExpandCaps::default()
        );
        // a retracted claim is not left out
        for c in &claims[..2] {
            store.retract(*c, None, false).unwrap();
        }
        let (_, caps) = store.expand_one_hop_capped(&[f], 8).unwrap();
        assert!(
            !caps.claims,
            "4 active claims are left and the limit per fact is 4: {caps:?}"
        );
        assert_eq!(
            store.expand_one_hop(&[f], 8).unwrap().len(),
            1 + CLAIMS_PER_KNOWLEDGE
        );
    }

    #[test]
    fn labelled_edges_are_stored_with_a_derived_parents_copy_and_replies_carry_edges_only() {
        let dir = temp_dir("stored");
        let store = Store::open(&dir).unwrap();
        let t1 = store.remember(draft("T1", Form::Topic, vec![])).unwrap().id;
        let t2 = store.remember(draft("T2", Form::Topic, vec![])).unwrap().id;
        let f = store
            .remember(draft(
                "F",
                Form::Fact,
                vec![spec(t2, "in"), EdgeSpec::to(t1)],
            ))
            .unwrap();
        assert_eq!(
            f.edges,
            vec![edge(t2, "in"), edge(t1, "about")],
            "the given label, then the form's default, in the order given"
        );
        let stored = raw(&store, f.id);
        assert_eq!(
            stored["edges"],
            json!([{"to": t2, "label": "in"}, {"to": t1, "label": "about"}])
        );
        assert_eq!(
            stored["parents"],
            json!([t2, t1]),
            "the derived copy an older program reads"
        );
        assert_eq!(stored["kind"], json!("fact"));
        let reply = serde_json::to_value(&f).unwrap();
        assert!(
            reply.get("parents").is_none(),
            "a node as a reply never carries parents"
        );
        assert!(reply.get("edges").is_some());
        let topic_stored = raw(&store, t1);
        assert_eq!(topic_stored["edges"], json!([]));
        assert_eq!(topic_stored["parents"], json!([]));
        // The revision records carry the same two spellings, so an older program can roll back.
        let rev = store.list_revisions(Some(f.id), 1).unwrap().remove(0);
        let rev_raw: Value = store
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r.open_table(REVISIONS_TABLE).map_err(|e| e.to_string())?;
                let bytes = t
                    .get(rev.rev_id)
                    .map_err(|e| e.to_string())?
                    .unwrap()
                    .value()
                    .to_vec();
                Ok(serde_json::from_slice::<Value>(&bytes).unwrap())
            })
            .unwrap();
        assert_eq!(rev_raw["after"]["parents"], json!([t2, t1]));
        assert_eq!(rev_raw["after"]["edges"][0]["label"], json!("in"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_fact_needs_topic_targets_and_a_claim_needs_fact_targets_on_every_write_path() {
        let dir = temp_dir("targets");
        let store = Store::open(&dir).unwrap();
        let topic = store.remember(draft("T", Form::Topic, vec![])).unwrap().id;
        let fact = store
            .remember(draft("F", Form::Fact, edges_to(&[topic])))
            .unwrap()
            .id;
        let claim = store
            .remember(draft("C", Form::Claim, vec![spec(fact, "cites")]))
            .unwrap()
            .id;
        let other_topic = store.remember(draft("T2", Form::Topic, vec![])).unwrap().id;

        // remember
        assert!(store
            .remember(draft("bad", Form::Fact, edges_to(&[fact])))
            .unwrap_err()
            .starts_with("Fact edge target"));
        assert!(store
            .remember(draft("bad", Form::Claim, edges_to(&[topic])))
            .unwrap_err()
            .starts_with("Claim edge target"));
        assert_eq!(
            store
                .remember(draft("bad", Form::Fact, edges_to(&[9999])))
                .unwrap_err(),
            "edge target node 9999 does not exist"
        );
        // update
        let patch = |edges: Vec<EdgeSpec>| NodePatch {
            edges: Some(edges),
            ..Default::default()
        };
        assert!(store
            .update(fact, patch(edges_to(&[claim])))
            .unwrap_err()
            .starts_with("Fact edge target"));
        assert!(store
            .update(claim, patch(edges_to(&[topic])))
            .unwrap_err()
            .starts_with("Claim edge target"));
        assert_eq!(
            store.update(fact, patch(vec![])).unwrap_err(),
            "Fact nodes require 1..=8 edges"
        );
        let moved = store
            .update(fact, patch(vec![spec(other_topic, "inside")]))
            .unwrap();
        assert_eq!(
            moved.edges,
            vec![edge(other_topic, "inside")],
            "labels survive an update"
        );
        // supersede
        assert!(store
            .supersede(claim, draft("new", Form::Claim, edges_to(&[topic])))
            .unwrap_err()
            .starts_with("Claim edge target"));
        let replacement = store
            .supersede(
                claim,
                draft("new", Form::Claim, vec![spec(fact, "rests on")]),
            )
            .unwrap();
        assert_eq!(replacement.edges, vec![edge(fact, "rests on")]);
        // an inactive target
        store.retract(replacement.id, None, false).unwrap();
        let sole = store
            .remember(draft("lonely", Form::Topic, vec![]))
            .unwrap()
            .id;
        store.retract(sole, None, false).unwrap();
        assert_eq!(
            store
                .remember(draft("bad", Form::Fact, edges_to(&[sole])))
                .unwrap_err(),
            format!("edge target node {sole} is not active")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_update_that_leaves_edges_alone_does_not_recheck_them_and_the_edges_survive() {
        let dir = temp_dir("keep");
        let store = Store::open(&dir).unwrap();
        let topic = store.remember(draft("T", Form::Topic, vec![])).unwrap().id;
        let fact = store
            .remember(draft("F", Form::Fact, vec![spec(topic, "mine")]))
            .unwrap()
            .id;
        let renamed = store
            .update(
                fact,
                NodePatch {
                    title: Some("F2".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(renamed.edges, vec![edge(topic, "mine")]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rollback_restores_labelled_edges() {
        let dir = temp_dir("rollback");
        let store = Store::open(&dir).unwrap();
        let a = store.remember(draft("A", Form::Topic, vec![])).unwrap().id;
        let b = store.remember(draft("B", Form::Topic, vec![])).unwrap().id;
        let k = store
            .remember(draft("K", Form::Fact, vec![spec(a, "mine")]))
            .unwrap()
            .id;
        store
            .update(
                k,
                NodePatch {
                    edges: Some(vec![spec(b, "other")]),
                    ..Default::default()
                },
            )
            .unwrap();
        let rev = store.latest_revision_id().unwrap();
        let restored = store.rollback_revision(rev).unwrap();
        assert_eq!(restored.edges, vec![edge(a, "mine")]);
        assert_eq!(
            store.inspect(k).unwrap().unwrap().edges,
            vec![edge(a, "mine")]
        );
        store
            .update(
                k,
                NodePatch {
                    edges: Some(vec![spec(b, "other")]),
                    ..Default::default()
                },
            )
            .unwrap();
        let group = store.latest_revision_id().unwrap();
        let back = store.rollback_revisions(&[group]).unwrap();
        assert_eq!(back[0].edges, vec![edge(a, "mine")]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_record_with_only_parents_loads_with_default_labels_and_keeps_its_targets() {
        let dir = temp_dir("oldrecord");
        let store = Store::open(&dir).unwrap();
        let topic = store.remember(draft("T", Form::Topic, vec![])).unwrap().id;
        let fact = store
            .remember(draft("F", Form::Fact, vec![spec(topic, "mine")]))
            .unwrap()
            .id;
        let claim = store
            .remember(draft("C", Form::Claim, edges_to(&[fact])))
            .unwrap()
            .id;
        // Make the records look like an older program wrote them: no `edges` key at all.
        store
            .with_db(|db| {
                let w = db.begin_write().map_err(|e| e.to_string())?;
                {
                    let mut t = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                    for id in [topic, fact, claim] {
                        let bytes = t
                            .get(id)
                            .map_err(|e| e.to_string())?
                            .unwrap()
                            .value()
                            .to_vec();
                        let mut v: Value = serde_json::from_slice(&bytes).unwrap();
                        v.as_object_mut().unwrap().remove("edges");
                        t.insert(id, serde_json::to_vec(&v).unwrap().as_slice())
                            .map_err(|e| e.to_string())?;
                    }
                }
                w.commit().map_err(|e| e.to_string())
            })
            .unwrap();
        let all = store.load_all_nodes().unwrap();
        assert_eq!(
            all[&fact].edges,
            vec![edge(topic, "about")],
            "the label was lost with the old write, the target was not"
        );
        assert_eq!(all[&claim].edges, vec![edge(fact, "cites")]);
        assert!(all[&topic].edges.is_empty());
        assert_eq!(
            store.graph_check().unwrap().1,
            vec![],
            "an old record is a valid graph"
        );
        // Writing the node again stores edges in the new form.
        store
            .update(
                fact,
                NodePatch {
                    title: Some("F2".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            raw(&store, fact)["edges"],
            json!([{"to": topic, "label": "about"}])
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_lesson_has_its_rules_and_only_seven_start_a_session() {
        let root = temp_dir("lesson");
        let store = Store::open(&root).unwrap();
        let topic = store
            .remember(draft("Work", Form::Topic, vec![]))
            .unwrap()
            .id;
        let other = store
            .remember(draft("Else", Form::Topic, vec![]))
            .unwrap()
            .id;
        let lesson = |title: &str, start: bool, projects: &[&str]| {
            let mut d = draft(title, Form::Lesson, vec![EdgeSpec::to(topic)]);
            d.properties = BTreeMap::from([
                ("when".to_owned(), json!("About to say that it works")),
                ("aim".to_owned(), json!("Nothing broken is called done")),
                ("start".to_owned(), json!(start)),
                ("projects".to_owned(), json!(projects)),
            ]);
            d
        };
        let patch = |props: Value| NodePatch {
            properties: Some(serde_json::from_value(props).unwrap()),
            ..Default::default()
        };
        // Without a situation or a goal it is no lesson, and an update cannot take them away.
        let bare = store.remember(draft("Bare", Form::Lesson, vec![EdgeSpec::to(topic)]));
        assert!(bare.unwrap_err().contains("property when"));
        let first = store.remember(lesson("One", true, &[])).unwrap().id;
        let gone = store.update(first, patch(json!({"aim": null})));
        assert!(gone.unwrap_err().contains("property aim"));
        // Six general ones and one of pier: pier is full, dock has one place left.
        for i in 0..5 {
            store
                .remember(lesson(&format!("General {i}"), true, &[]))
                .unwrap();
        }
        store.remember(lesson("Pier", true, &["pier"])).unwrap();
        let full = |r: Result<Node, String>| {
            let e = r.unwrap_err();
            assert!(e.starts_with("all 7 start places are taken by #"), "{e}");
            assert_eq!(classify(&e), ErrorKind::Invalid);
        };
        full(store.remember(lesson("Pier again", true, &["Pier"])));
        full(store.remember(lesson("Everywhere", true, &[])));
        let dock = store.remember(lesson("Dock", true, &["dock"])).unwrap().id;
        let waiting = store
            .remember(lesson("Waiting", false, &["pier"]))
            .unwrap()
            .id;
        full(store.update(waiting, patch(json!({"start": true}))));
        store.update(first, patch(json!({"start": false}))).unwrap();
        store
            .update(waiting, patch(json!({"start": true})))
            .unwrap();
        // An undo cannot bring back an eighth either, neither of an edit nor of a withdrawal.
        let last = || store.latest_revision_id().unwrap();
        store
            .update(waiting, patch(json!({"start": false})))
            .unwrap();
        let edit = last();
        let taker = store.remember(lesson("Taker", true, &["pier"])).unwrap().id;
        full(store.rollback_revision(edit));
        store.retract(taker, None, false).unwrap();
        let withdrawal = last();
        store.rollback_revision(edit).unwrap();
        full(
            store
                .rollback_revisions(&[withdrawal])
                .map(|mut n| n.remove(0)),
        );
        // Two become one in one step: the start place, topics and triggers of both, and an undo.
        let two = store.remember(lesson("Two", false, &[])).unwrap().id;
        let mut words = patch(json!({"triggers": ["you said so", "try it"]}));
        words.edges = Some(vec![EdgeSpec::to(other)]);
        store.update(two, words).unwrap();
        let long = "y".repeat(memb_core::MAX_LESSON_DETAILS_BYTES);
        let own = json!({"triggers": ["Try it!", "it broke"], "details": long});
        store.update(waiting, patch(own)).unwrap();
        store
            .update(two, patch(json!({"details": "1. Run it"})))
            .unwrap();
        let merge = |p: Value, commit| store.merge_lessons(two, waiting, patch(p), &[], commit);
        assert!(merge(json!({"projects": ["pier"]}), false)
            .unwrap_err()
            .contains("do not fit"));
        store
            .update(waiting, patch(json!({"details": "2. Look"})))
            .unwrap();
        assert!(merge(json!({}), true)
            .unwrap_err()
            .contains("different projects"));
        let mark = last();
        let seen = merge(json!({"projects": ["pier"]}), false).unwrap();
        assert_eq!(last(), mark, "a trial writes nothing");
        let done = merge(json!({"projects": ["pier"]}), true).unwrap();
        assert_eq!(seen.properties, done.properties);
        assert_eq!(done.properties["details"], json!("1. Run it\n\n2. Look"));
        assert_eq!(done.properties["start"], json!(true));
        assert_eq!(done.properties["merged_from"], json!([waiting]));
        assert_eq!(
            done.properties["triggers"],
            json!(["you said so", "try it", "it broke"])
        );
        assert!(done.has_edge_to(topic) && done.has_edge_to(other));
        let state = |id| store.inspect(id).unwrap().unwrap();
        assert_eq!(state(waiting).status, NodeStatus::Retracted);
        let again = merge(json!({}), true).unwrap_err();
        assert_eq!(classify(&again), ErrorKind::Invalid);
        store.rollback_revisions(&[mark + 1, mark + 2]).unwrap();
        assert_eq!(state(waiting).status, NodeStatus::Active);
        assert_eq!(state(two).title, "Two");
        assert!(!state(two).has_edge_to(topic));
        store.retract(two, None, false).unwrap();
        // It hangs under its topic like a fact.
        assert!(store.retract(topic, None, false).is_err());
        store.retract(topic, Some(other), false).unwrap();
        assert!(store.inspect(dock).unwrap().unwrap().has_edge_to(other));
        store.retract(other, None, true).unwrap();
        assert_eq!(
            store.inspect(dock).unwrap().unwrap().status,
            NodeStatus::Retracted
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn retract_cascades_work_on_edges_and_keep_labels_when_a_fact_moves_topics() {
        let dir = temp_dir("cascade");
        let store = Store::open(&dir).unwrap();
        let t1 = store.remember(draft("T1", Form::Topic, vec![])).unwrap().id;
        let t2 = store.remember(draft("T2", Form::Topic, vec![])).unwrap().id;
        let f = store
            .remember(draft("F", Form::Fact, vec![spec(t1, "mine")]))
            .unwrap()
            .id;
        let both = store
            .remember(draft(
                "Both",
                Form::Fact,
                vec![spec(t1, "left"), spec(t2, "right")],
            ))
            .unwrap()
            .id;
        let c = store
            .remember(draft("C", Form::Claim, vec![spec(f, "refutes")]))
            .unwrap()
            .id;
        // Migrating the topic's sole-linked fact keeps its label; a fact already under the target just loses the old edge.
        store.retract(t1, Some(t2), false).unwrap();
        let moved = store.inspect(f).unwrap().unwrap();
        assert_eq!(
            moved.edges,
            vec![edge(t2, "mine")],
            "re-pointed, label kept"
        );
        let other = store.inspect(both).unwrap().unwrap();
        assert_eq!(
            other.edges,
            vec![edge(t2, "right")],
            "it already pointed at the destination"
        );
        assert_eq!(other.status, NodeStatus::Active);
        // Retracting the fact takes the edge out of its claim, and a claim left with none is retracted.
        store.retract(f, None, false).unwrap();
        let claim = store.inspect(c).unwrap().unwrap();
        assert!(claim.edges.is_empty());
        assert_eq!(claim.status, NodeStatus::Retracted);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_topic_with_a_sole_linked_fact_still_needs_a_decision() {
        let dir = temp_dir("sole");
        let store = Store::open(&dir).unwrap();
        let t = store.remember(draft("T", Form::Topic, vec![])).unwrap().id;
        store
            .remember(draft("F", Form::Fact, vec![spec(t, "mine")]))
            .unwrap();
        let err = store.retract(t, None, false).unwrap_err();
        assert!(
            err.ends_with(
                "sole-linked fact or lesson node(s); pass migrate_to_topic_id or force_cascade=true"
            ),
            "{err}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_migrated_v1_project_gets_default_labelled_edges_and_graph_check_lists_what_breaks_the_rules(
    ) {
        let dir = temp_dir("graphcheck");
        {
            let db = Database::create(dir.join("memory.redb")).unwrap();
            let w = db.begin_write().unwrap();
            {
                let mut tbl = w.open_table(LEGACY_PROJECTS_TABLE).unwrap();
                // 1 topic; 2 a fact under it; 3 a claim under the fact (fine); 4 a claim directly under
                // the topic (breaks the claim rule); 5 a fact with no parent; 6 a topic with a parent.
                let payload = json!({
                    "next": 7,
                    "notes": {
                        "1": {"id": 1, "title": "Topic", "body": "b", "kind": "topic", "parents": []},
                        "2": {"id": 2, "title": "Fact", "body": "b", "kind": "knowledge", "parents": [1]},
                        "3": {"id": 3, "title": "Claim ok", "body": "b", "kind": "claim", "parents": [2]},
                        "4": {"id": 4, "title": "Claim bad", "body": "b", "kind": "claim", "parents": [1]},
                        "5": {"id": 5, "title": "Fact bare", "body": "b", "kind": "knowledge", "parents": []},
                        "6": {"id": 6, "title": "Topic bad", "body": "b", "kind": "topic", "parents": [1]}
                    }
                });
                tbl.insert("old", serde_json::to_vec(&payload).unwrap().as_slice())
                    .unwrap();
            }
            w.commit().unwrap();
        }
        let store = Store::open(&dir)
            .expect("the migration copies parents without a form check, as it always did");
        let all = store.load_all_nodes().unwrap();
        let by_title = |t: &str| all.values().find(|n| n.title == t).unwrap().clone();
        assert_eq!(by_title("Fact").edges[0].label, "about");
        assert_eq!(by_title("Claim ok").edges[0].label, "cites");
        assert_eq!(by_title("Topic bad").edges[0].label, LEGACY_EDGE_LABEL);
        let before = store.load_all_nodes().unwrap();
        let (checked, issues) = store.graph_check().unwrap();
        assert_eq!(checked, 6);
        let found: Vec<(String, String)> = issues
            .iter()
            .map(|i| (all[&i.id].title.clone(), i.rule.clone()))
            .collect();
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found.iter().any(|(t, r)| t == "Claim bad"
                && r.starts_with("Claim edge target")
                && r.contains("must have form Fact")),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|(t, r)| t == "Fact bare" && r == "Fact nodes require 1..=8 edges"),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|(t, r)| t == "Topic bad" && r == "topic nodes must not have edges"),
            "{found:?}"
        );
        assert!(
            issues
                .iter()
                .all(|i| !i.rule.contains("Claim bad") && !i.rule.contains("Fact bare")),
            "a rule never carries node text"
        );
        assert_eq!(
            store.load_all_nodes().unwrap(),
            before,
            "graph check changes nothing"
        );
        // They stay readable and editable (read never validates; an update that leaves edges alone does not recheck them) ...
        let bad = by_title("Claim bad").id;
        assert!(store
            .update(
                bad,
                NodePatch {
                    title: Some("Claim bad v2".into()),
                    ..Default::default()
                }
            )
            .is_ok());
        // ... and writing their edges runs the rules.
        let topic = by_title("Topic").id;
        assert!(store
            .update(
                bad,
                NodePatch {
                    edges: Some(edges_to(&[topic])),
                    ..Default::default()
                }
            )
            .is_err());
        assert!(store
            .update(
                bad,
                NodePatch {
                    edges: Some(edges_to(&[by_title("Fact").id])),
                    ..Default::default()
                }
            )
            .is_ok());
        assert_eq!(store.graph_check().unwrap().1.len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn graph_check_reports_a_parents_list_that_disagrees_with_the_edges() {
        let dir = temp_dir("mismatch");
        let store = Store::open(&dir).unwrap();
        let t1 = store.remember(draft("T1", Form::Topic, vec![])).unwrap().id;
        let t2 = store.remember(draft("T2", Form::Topic, vec![])).unwrap().id;
        let f = store
            .remember(draft("F", Form::Fact, edges_to(&[t1])))
            .unwrap()
            .id;
        assert!(store.graph_check().unwrap().1.is_empty());
        store
            .with_db(|db| {
                let w = db.begin_write().map_err(|e| e.to_string())?;
                {
                    let mut t = w.open_table(NODES_TABLE).map_err(|e| e.to_string())?;
                    let bytes = t
                        .get(f)
                        .map_err(|e| e.to_string())?
                        .unwrap()
                        .value()
                        .to_vec();
                    let mut v: Value = serde_json::from_slice(&bytes).unwrap();
                    v["parents"] = json!([t2]);
                    t.insert(f, serde_json::to_vec(&v).unwrap().as_slice())
                        .map_err(|e| e.to_string())?;
                }
                w.commit().map_err(|e| e.to_string())
            })
            .unwrap();
        let issues = store.graph_check().unwrap().1;
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].id, f);
        assert!(issues[0].rule.contains("disagree"));
        assert_eq!(
            store.inspect(f).unwrap().unwrap().edges,
            vec![edge(t1, "about")],
            "the edges win"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_expansion_and_the_adjacency_follow_edges() {
        let dir = temp_dir("expand");
        let store = Store::open(&dir).unwrap();
        let topic = store.remember(draft("T", Form::Topic, vec![])).unwrap().id;
        let fact = store
            .remember(draft(
                "fact searchword",
                Form::Fact,
                vec![spec(topic, "mine")],
            ))
            .unwrap()
            .id;
        let claim = store
            .remember(draft(
                "claim searchword",
                Form::Claim,
                vec![spec(fact, "refutes")],
            ))
            .unwrap()
            .id;
        let near = store.expand_one_hop(&[claim], 8).unwrap();
        assert!(
            near.iter().any(|n| n.id == fact),
            "a claim pulls in the fact it points at, whatever the label"
        );
        let near = store.expand_one_hop(&[fact], 8).unwrap();
        assert!(
            near.iter().any(|n| n.id == claim),
            "a fact pulls in the claims that point at it"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
