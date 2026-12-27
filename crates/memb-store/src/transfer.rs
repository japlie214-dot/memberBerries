//! Moving a pocket between machines (0.62.0): the permanent ids, the export and the import.
//!
//! A node's number is only good in its own store: two machines that started from one copy both hand
//! out the next number. So every node also has a ULID, and so has every pocket. Both live in tables
//! of their own; the node record is unchanged, and an older memb reads the store as before. A node
//! an older memb wrote gets its ULID the next time this one opens the store.

use crate::{
    acquire_os_lock, now_ms, stored_node, stored_rev, Revision, Store, META_TABLE, NODES_TABLE,
    REVISIONS_TABLE,
};
use memb_core::{Edge, EdgeDir, Form, Node, NodeStatus, DEFAULT_POCKET};
use redb::{Database, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use ulid::Ulid;

const NODE_UIDS: TableDefinition<u64, &str> = TableDefinition::new("node_uids_v1");
const IDENTITY: TableDefinition<&str, &str> = TableDefinition::new("identity_v1");
const OWN: &str = "pocket";
const JOINED: &str = "joined:";

pub const EXPORT_FORMAT: &str = "memb-export";
pub const EXPORT_VERSION: u32 = 1;
/// Rounds of putting edges right after a merge; each one only follows from the one before.
const MAX_ROUNDS: usize = 1000;

/// Which pocket this is, whatever it is called, and the pockets that were merged into it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Identity {
    pub uid: String,
    #[serde(default)]
    pub joined: Vec<String>,
}

impl Identity {
    /// The same pocket, or one that was merged into the other.
    pub fn is_same(&self, other: &Identity) -> bool {
        self.uid == other.uid
            || self.joined.contains(&other.uid)
            || other.joined.contains(&self.uid)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapEdge {
    pub to: String,
    pub label: String,
    #[serde(default)]
    pub dir: EdgeDir,
}

/// A node as it travels: what it points at is named by ULID. `number` is what it was called where
/// it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapNode {
    pub uid: String,
    pub number: u64,
    pub form: Form,
    pub status: NodeStatus,
    pub title: String,
    pub desc: String,
    pub edges: Vec<SnapEdge>,
    pub properties: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub form_version: u32,
}

impl SnapNode {
    /// What it says, without its number and its times.
    fn content(&self) -> String {
        let mut one = self.clone();
        (one.number, one.created_at_ms, one.updated_at_ms) = (0, 0, 0);
        serde_json::to_string(&one).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapRevision {
    pub node: String,
    pub ts_ms: u64,
    pub op: String,
    pub before: Option<SnapNode>,
    pub after: Option<SnapNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapPocket {
    pub id: String,
    pub title: String,
    pub description: String,
    pub attached: Vec<String>,
}

/// A whole pocket, without conversations. `forms` belongs to the caller: this crate does not know
/// the form registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub format: String,
    pub version: u32,
    pub memb: String,
    pub exported_ms: u64,
    pub identity: Identity,
    pub pocket: SnapPocket,
    #[serde(default)]
    pub forms: Value,
    pub nodes: Vec<SnapNode>,
    #[serde(default)]
    pub history: Vec<SnapRevision>,
}

fn fresh(ms: u64) -> String {
    Ulid::from_datetime(UNIX_EPOCH + Duration::from_millis(ms.min(1 << 47))).to_string()
}

fn is_uid(s: &str) -> bool {
    Ulid::from_string(s).is_ok_and(|u| u.to_string() == s)
}

impl Snapshot {
    /// The file may have been changed by hand: everything an import relies on is checked first.
    pub fn check(&self) -> Result<(), String> {
        if self.format != EXPORT_FORMAT {
            return Err("this is not a memb export".into());
        }
        if self.version != EXPORT_VERSION {
            return Err("this export was made by a newer memb; update memb first".into());
        }
        if !is_uid(&self.identity.uid) || self.identity.joined.iter().any(|u| !is_uid(u)) {
            return Err("the export is damaged: the pocket has no valid id".into());
        }
        let mut uids = BTreeSet::new();
        for n in &self.nodes {
            if !is_uid(&n.uid) || !uids.insert(n.uid.as_str()) {
                return Err("the export is damaged: a node id is not valid or comes twice".into());
            }
            let bytes = serde_json::to_vec(&n.properties).map_or(usize::MAX, |b| b.len());
            if n.title.trim().is_empty() {
                return Err(format!(
                    "the export is damaged: node {} has no title",
                    n.number
                ));
            }
            if n.title.len() > 4 * memb_core::MAX_TITLE_BYTES
                || n.desc.len() > 4 * memb_core::MAX_DESC_BYTES
                || bytes > 4 * memb_core::MAX_PROPERTIES_BYTES
                || n.edges.len() > 4 * memb_core::MAX_EDGES
            {
                return Err(format!(
                    "the export is damaged: node {} breaks a size limit",
                    n.number
                ));
            }
        }
        let known = |u: &String| uids.contains(u.as_str());
        if self.nodes.iter().any(|n| {
            !n.edges.iter().all(|e| known(&e.to)) || !n.supersedes.as_ref().is_none_or(known)
        }) {
            return Err("the export is damaged: an edge points at a node that is not in it".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// What is missing is added; a node both sides have is taken from the side that changed it last.
    Delta,
    /// The active nodes become exactly those of the export; what else was active is withdrawn.
    Replace,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    /// The node here is newer (delta only).
    pub kept: usize,
    pub same: usize,
    /// Active here and not in the export (replace only).
    pub withdrawn: usize,
    /// Changed so that the merged graph keeps its rules, for example a topic brought back because
    /// new facts hang under it.
    pub settled: usize,
}

impl ImportReport {
    pub fn changes(&self) -> usize {
        self.added + self.updated + self.withdrawn + self.settled
    }
}

/// Between the numbers of one store and the ULIDs.
struct Names {
    uid: BTreeMap<u64, String>,
    number: BTreeMap<String, u64>,
}

impl Names {
    fn new(uid: BTreeMap<u64, String>) -> Self {
        let number = uid.iter().map(|(n, u)| (u.clone(), *n)).collect();
        Names { uid, number }
    }

    fn add(&mut self, number: u64, uid: &str) {
        self.uid.insert(number, uid.to_owned());
        self.number.insert(uid.to_owned(), number);
    }

    fn pack(&self, n: &Node) -> Option<SnapNode> {
        let uid = |id: &u64| self.uid.get(id).cloned();
        let mut properties = n.properties.clone();
        if let Some(Value::Array(from)) = properties.get_mut("merged_from") {
            for v in from.iter_mut() {
                if let Some(u) = v.as_u64().and_then(|id| uid(&id)) {
                    *v = Value::String(u);
                }
            }
        }
        Some(SnapNode {
            uid: uid(&n.id)?,
            number: n.id,
            form: n.form,
            status: n.status,
            title: n.title.clone(),
            desc: n.desc.clone(),
            edges: n
                .edges
                .iter()
                .filter_map(|e| {
                    Some(SnapEdge {
                        to: uid(&e.to)?,
                        label: e.label.clone(),
                        dir: e.dir,
                    })
                })
                .collect(),
            properties,
            supersedes: n.supersedes.as_ref().and_then(uid),
            created_at_ms: n.created_at_ms,
            updated_at_ms: n.updated_at_ms,
            form_version: n.form_version,
        })
    }

    fn unpack(&self, s: &SnapNode, pocket: &str) -> Option<Node> {
        let number = |u: &String| self.number.get(u).copied();
        let mut properties = s.properties.clone();
        if let Some(Value::Array(from)) = properties.get_mut("merged_from") {
            for v in from.iter_mut() {
                if let Some(id) = v.as_str().and_then(|u| number(&u.to_owned())) {
                    *v = Value::from(id);
                }
            }
            from.retain(Value::is_u64);
        }
        Some(Node {
            id: number(&s.uid)?,
            title: s.title.clone(),
            desc: s.desc.clone(),
            form: s.form,
            status: s.status,
            edges: s
                .edges
                .iter()
                .filter_map(|e| {
                    Some(Edge {
                        to: number(&e.to)?,
                        label: e.label.clone(),
                        dir: e.dir,
                    })
                })
                .collect(),
            properties,
            supersedes: s.supersedes.as_ref().and_then(number),
            created_at_ms: s.created_at_ms,
            updated_at_ms: s.updated_at_ms,
            pocket: pocket.to_owned(),
            form_version: s.form_version,
        })
    }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// The active node that took the place of `gone`: one that superseded it, or that it was merged into.
fn heir(all: &BTreeMap<u64, Node>, gone: &Node) -> Option<u64> {
    let took = |n: &&Node| {
        n.supersedes == Some(gone.id)
            || n.properties
                .get("merged_from")
                .and_then(Value::as_array)
                .is_some_and(|from| from.iter().any(|v| v.as_u64() == Some(gone.id)))
    };
    all.values()
        .filter(|n| n.status == NodeStatus::Active && n.form == gone.form && n.id != gone.id)
        .find(took)
        .map(|n| n.id)
}

/// Two graphs that were each right can break a rule together. Nothing that was written is lost for
/// it: what active nodes hang under comes back, or they move to the node that took its place; an
/// old version does not live beside its replacement; and of too many lessons at the start, the
/// ones left alone longest give up their place.
fn settle(all: &mut BTreeMap<u64, Node>, now: u64) -> Result<(), String> {
    for _ in 0..MAX_ROUNDS {
        let active = |n: &&Node| n.status == NodeStatus::Active;
        let replaced = all.values().filter(active).find_map(|n| {
            let old = all.get(&n.supersedes?)?;
            (old.status == NodeStatus::Active).then_some(old.id)
        });
        if let Some(id) = replaced {
            if let Some(old) = all.get_mut(&id) {
                (old.status, old.updated_at_ms) = (NodeStatus::Superseded, now);
            }
            continue;
        }
        let lost = all.values().filter(active).find_map(|n| {
            n.edges.iter().find_map(|e| {
                let target = all.get(&e.to)?;
                (target.status != NodeStatus::Active).then_some((n.id, target.id))
            })
        });
        if let Some((from, to)) = lost {
            let next = all.get(&to).and_then(|gone| heir(all, gone));
            match next {
                Some(next) if next != from => {
                    let Some(node) = all.get_mut(&from) else {
                        break;
                    };
                    if node.edges.iter().any(|e| e.to == next) {
                        node.edges.retain(|e| e.to != to);
                    } else {
                        let edges = node.edges.iter_mut().filter(|e| e.to == to);
                        edges.for_each(|e| e.to = next);
                    }
                    node.updated_at_ms = now;
                }
                Some(_) => {
                    // It took the place of its own target: the edge has nothing left to say.
                    let Some(node) = all.get_mut(&from) else {
                        break;
                    };
                    node.edges.retain(|e| e.to != to);
                    node.updated_at_ms = now;
                }
                None => {
                    let Some(node) = all.get_mut(&to) else { break };
                    (node.status, node.updated_at_ms) = (NodeStatus::Active, now);
                }
            }
            continue;
        }
        let crowded = all
            .values()
            .filter(active)
            .filter(|n| Store::verify_start_place(all, Some(n.id), n.form, &n.properties).is_err())
            .min_by_key(|n| (n.updated_at_ms, n.id))
            .map(|n| n.id);
        match crowded.and_then(|id| all.get_mut(&id)) {
            Some(lesson) => {
                lesson.properties.insert("start".into(), Value::Bool(false));
                lesson.updated_at_ms = now;
            }
            None => return Ok(()),
        }
    }
    Err("the two graphs could not be brought together; nothing was changed".into())
}

impl Store {
    /// Gives every node and the pocket itself a ULID where one is missing. Two counts are compared
    /// first, so that opening a store that has them all writes nothing.
    pub(crate) fn ensure_uids(db: &Database) -> Result<(), String> {
        let complete = || -> Option<bool> {
            let r = db.begin_read().ok()?;
            let nodes = r.open_table(NODES_TABLE).ok()?.len().ok()?;
            let uids = r.open_table(NODE_UIDS).ok()?.len().ok()?;
            let own = r.open_table(IDENTITY).ok()?.get(OWN).ok()?.is_some();
            Some(own && nodes == uids)
        };
        if complete() == Some(true) {
            return Ok(());
        }
        #[derive(Deserialize)]
        struct Born {
            #[serde(default)]
            created_at_ms: u64,
        }
        let w = db.begin_write().map_err(text)?;
        {
            let nodes = w.open_table(NODES_TABLE).map_err(text)?;
            let mut uids = w.open_table(NODE_UIDS).map_err(text)?;
            for entry in nodes.iter().map_err(text)? {
                let (id, raw) = entry.map_err(text)?;
                if uids.get(id.value()).map_err(text)?.is_none() {
                    let born: Born = serde_json::from_slice(raw.value()).map_err(text)?;
                    uids.insert(id.value(), fresh(born.created_at_ms).as_str())
                        .map_err(text)?;
                }
            }
            let mut identity = w.open_table(IDENTITY).map_err(text)?;
            if identity.get(OWN).map_err(text)?.is_none() {
                identity
                    .insert(OWN, fresh(now_ms()).as_str())
                    .map_err(text)?;
            }
        }
        w.commit().map_err(text)
    }

    /// The ULID of a node that is being made, in the same write as the node: a copy of the store
    /// never holds a node that is not yet known by one.
    pub(crate) fn name_new(w: &redb::WriteTransaction, id: u64, ts: u64) -> Result<(), String> {
        let mut uids = w.open_table(NODE_UIDS).map_err(text)?;
        uids.insert(id, fresh(ts).as_str())
            .map(|_| ())
            .map_err(text)
    }

    /// The number of the node with this ULID, when the store has it.
    pub(crate) fn number_of(db: &Database, uid: &str) -> Result<Option<u64>, String> {
        let r = db.begin_read().map_err(text)?;
        for entry in r
            .open_table(NODE_UIDS)
            .map_err(text)?
            .iter()
            .map_err(text)?
        {
            let (id, u) = entry.map_err(text)?;
            if u.value() == uid {
                return Ok(Some(id.value()));
            }
        }
        Ok(None)
    }

    pub(crate) fn rename_uid(db: &Database, id: u64, uid: &str) -> Result<(), String> {
        let w = db.begin_write().map_err(text)?;
        w.open_table(NODE_UIDS)
            .map_err(text)?
            .insert(id, uid)
            .map_err(text)?;
        w.commit().map_err(text)
    }

    /// What a [`Store::replace_file`] that was cut off left behind. Only under the store lock.
    pub(crate) fn drop_leftover(&self) {
        let _ = fs::remove_file(self.incoming_path());
    }

    fn incoming_path(&self) -> PathBuf {
        self.root.join("memory.redb.incoming")
    }

    fn names(db: &Database) -> Result<Names, String> {
        let r = db.begin_read().map_err(text)?;
        let mut uid = BTreeMap::new();
        for entry in r
            .open_table(NODE_UIDS)
            .map_err(text)?
            .iter()
            .map_err(text)?
        {
            let (id, u) = entry.map_err(text)?;
            uid.insert(id.value(), u.value().to_owned());
        }
        Ok(Names::new(uid))
    }

    fn read_identity(db: &Database) -> Result<Identity, String> {
        let r = db.begin_read().map_err(text)?;
        let mut found = Identity::default();
        for entry in r.open_table(IDENTITY).map_err(text)?.iter().map_err(text)? {
            let (key, value) = entry.map_err(text)?;
            match key.value().strip_prefix(JOINED) {
                Some(uid) => found.joined.push(uid.to_owned()),
                None if key.value() == OWN => found.uid = value.value().to_owned(),
                None => {}
            }
        }
        Ok(found)
    }

    pub fn identity(&self) -> Result<Identity, String> {
        self.with_db(|db| {
            Self::ensure_uids(db)?;
            Self::read_identity(db)
        })
    }

    /// Records that the pocket `other` was merged into this one, so that its next export is known.
    pub fn join_identity(&self, other: &Identity) -> Result<(), String> {
        self.write_identity(None, other)
    }

    /// This pocket is from now on the pocket `other` (a new or empty one that took its content).
    pub fn adopt_identity(&self, other: &Identity) -> Result<(), String> {
        self.write_identity(Some(&other.uid), other)
    }

    fn write_identity(&self, own: Option<&str>, other: &Identity) -> Result<(), String> {
        self.with_db(|db| {
            Self::ensure_uids(db)?;
            let now = Self::read_identity(db)?;
            let own = own.unwrap_or(&now.uid);
            let w = db.begin_write().map_err(text)?;
            {
                let mut t = w.open_table(IDENTITY).map_err(text)?;
                t.insert(OWN, own).map_err(text)?;
                for uid in other.joined.iter().chain([&other.uid]) {
                    if uid != own {
                        t.insert(format!("{JOINED}{uid}").as_str(), "")
                            .map_err(text)?;
                    }
                }
            }
            w.commit().map_err(text)
        })
    }

    /// The whole pocket as it travels: every node, withdrawn ones too, and the kept revisions.
    pub fn export_snapshot(&self) -> Result<Snapshot, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Self::ensure_uids(&db)?;
        let names = Self::names(&db)?;
        let nodes: Vec<SnapNode> = Self::load_all_nodes_locked(&db)?
            .values()
            .filter_map(|n| names.pack(n))
            .collect();
        let mut history = Vec::new();
        let r = db.begin_read().map_err(text)?;
        for entry in r
            .open_table(REVISIONS_TABLE)
            .map_err(text)?
            .iter()
            .map_err(text)?
        {
            let (_, raw) = entry.map_err(text)?;
            let rev: Revision = serde_json::from_slice(raw.value()).map_err(text)?;
            if let Some(uid) = names.uid.get(&rev.node_id) {
                history.push(SnapRevision {
                    node: uid.clone(),
                    ts_ms: rev.ts_ms,
                    op: rev.op,
                    before: rev.before.as_ref().and_then(|n| names.pack(n)),
                    after: rev.after.as_ref().and_then(|n| names.pack(n)),
                });
            }
        }
        let meta = Self::read_pocket_meta(&db)?;
        let pocket = match meta {
            Some(m) => SnapPocket {
                id: m.id,
                title: m.title,
                description: m.description,
                attached: m.attached,
            },
            None => SnapPocket {
                id: DEFAULT_POCKET.into(),
                title: "Memory Pocket".into(),
                description: String::new(),
                attached: Vec::new(),
            },
        };
        Ok(Snapshot {
            format: EXPORT_FORMAT.into(),
            version: EXPORT_VERSION,
            memb: env!("CARGO_PKG_VERSION").into(),
            exported_ms: now_ms(),
            identity: Self::read_identity(&db)?,
            pocket,
            forms: Value::Null,
            nodes,
            history,
        })
    }

    /// Brings `snap` into this pocket in one write, or says what that would do (`commit` false).
    /// Which pocket it may go into is the caller's question; see [`Identity::is_same`].
    pub fn import_snapshot(
        &self,
        snap: &Snapshot,
        mode: ImportMode,
        commit: bool,
    ) -> Result<ImportReport, String> {
        snap.check()?;
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        self.check_pocket_write(&db, None)?;
        let mut forms: Vec<Form> = Vec::new();
        for n in &snap.nodes {
            if !forms.contains(&n.form) {
                forms.push(n.form);
            }
        }
        for form in forms {
            if self.pocket == DEFAULT_POCKET && !form.is_builtin() {
                return Err("form is not attached to this pocket".into());
            }
            // The caller attaches what is missing before it writes, so a dry run does not mind.
            if commit {
                self.check_pocket_write(&db, Some(form))?;
            }
        }
        Self::ensure_uids(&db)?;
        let mut names = Self::names(&db)?;
        let before = Self::load_all_nodes_locked(&db)?;
        let mut next_id = Self::peek_counter(&db, "next_id")?;

        // A new node keeps its number where that is free, so that a copy reads like the original.
        let mut fresh: Vec<&SnapNode> = Vec::new();
        for n in snap
            .nodes
            .iter()
            .filter(|n| !names.number.contains_key(&n.uid))
        {
            fresh.push(n);
        }
        let new_uids: Vec<String> = fresh.iter().map(|n| n.uid.clone()).collect();
        fresh.retain(|n| {
            let free =
                n.number > 0 && n.number < u64::MAX / 2 && !names.uid.contains_key(&n.number);
            if free {
                names.add(n.number, &n.uid);
            }
            !free
        });
        let highest = names.uid.keys().next_back().copied().unwrap_or(0);
        next_id = next_id.max(highest + 1);
        for n in fresh {
            names.add(next_id, &n.uid);
            next_id += 1;
        }

        let mut report = ImportReport::default();
        let mut lost: Vec<Node> = Vec::new();
        let mut all = before.clone();
        let now = now_ms();
        for theirs in &snap.nodes {
            let node = names
                .unpack(theirs, &self.pocket)
                .ok_or("the export is damaged: a node has no id")?;
            let ours = before.get(&node.id).and_then(|n| names.pack(n));
            let take = match &ours {
                None => {
                    report.added += 1;
                    true
                }
                Some(ours) if ours.content() == theirs.content() => {
                    report.same += 1;
                    // The later time is kept, so that both sides agree on it.
                    ours.updated_at_ms < theirs.updated_at_ms
                }
                Some(ours) => {
                    // Of two changes in the same millisecond, both machines pick the same one.
                    let newer = (theirs.updated_at_ms, theirs.content())
                        > (ours.updated_at_ms, ours.content());
                    let take = mode == ImportMode::Replace || newer;
                    if take {
                        report.updated += 1;
                    } else {
                        report.kept += 1;
                        lost.push(node.clone());
                    }
                    take
                }
            };
            if take {
                all.insert(node.id, node);
            }
        }
        if all.len() > self.max_nodes && report.added > 0 {
            return Err(format!("store reached its node limit ({})", self.max_nodes));
        }
        if mode == ImportMode::Replace {
            let theirs: BTreeSet<&str> = snap.nodes.iter().map(|n| n.uid.as_str()).collect();
            for n in all.values_mut().filter(|n| n.status == NodeStatus::Active) {
                if !names
                    .uid
                    .get(&n.id)
                    .is_some_and(|u| theirs.contains(u.as_str()))
                {
                    (n.status, n.updated_at_ms) = (NodeStatus::Retracted, now);
                    report.withdrawn += 1;
                }
            }
        }
        let merged = all.clone();
        settle(&mut all, now)?;
        report.settled = all
            .iter()
            .filter(|(id, n)| merged.get(id) != Some(n))
            .count();
        if !commit {
            return Ok(report);
        }

        // A version that lost against the one here is kept as a past version too, once.
        if !lost.is_empty() {
            let r = db.begin_read().map_err(text)?;
            let revs = r.open_table(REVISIONS_TABLE).map_err(text)?;
            let mut known: BTreeSet<(u64, String)> = BTreeSet::new();
            for entry in revs.iter().map_err(text)? {
                let (_, raw) = entry.map_err(text)?;
                let rev: Revision = serde_json::from_slice(raw.value()).map_err(text)?;
                if let Some(n) = rev.after.as_ref().and_then(|n| names.pack(n)) {
                    known.insert((rev.node_id, n.content()));
                }
            }
            lost.retain(|n| {
                let content = names.pack(n).map(|n| n.content());
                content.is_some_and(|c| !known.contains(&(n.id, c)))
            });
        }

        let w = db.begin_write().map_err(text)?;
        {
            let mut nodes = w.open_table(NODES_TABLE).map_err(text)?;
            let mut uids = w.open_table(NODE_UIDS).map_err(text)?;
            let mut meta = w.open_table(META_TABLE).map_err(text)?;
            let mut revs = w.open_table(REVISIONS_TABLE).map_err(text)?;
            let mut record = |mut rev: Revision| -> Result<(), String> {
                rev.rev_id = Self::next_counter(&mut meta, "next_rev")?;
                revs.insert(rev.rev_id, stored_rev(&rev)?.as_slice())
                    .map(|_| ())
                    .map_err(text)
            };
            let new: BTreeSet<&str> = new_uids.iter().map(String::as_str).collect();
            for h in snap
                .history
                .iter()
                .filter(|h| new.contains(h.node.as_str()))
            {
                let side =
                    |n: &Option<SnapNode>| n.as_ref().and_then(|n| names.unpack(n, &self.pocket));
                record(Revision {
                    rev_id: 0,
                    ts_ms: h.ts_ms,
                    op: h.op.clone(),
                    node_id: names.number[&h.node],
                    before: side(&h.before),
                    after: side(&h.after),
                })?;
            }
            for theirs in lost {
                record(Revision {
                    rev_id: 0,
                    ts_ms: theirs.updated_at_ms,
                    op: "import_older".into(),
                    node_id: theirs.id,
                    before: None,
                    after: Some(theirs),
                })?;
            }
            for (id, after) in &all {
                let was = before.get(id);
                if was == Some(after) {
                    continue;
                }
                nodes
                    .insert(id, stored_node(after)?.as_slice())
                    .map_err(text)?;
                if was.is_none() {
                    uids.insert(id, names.uid[id].as_str()).map_err(text)?;
                }
                record(Revision {
                    rev_id: 0,
                    ts_ms: now,
                    op: "import".into(),
                    node_id: *id,
                    before: was.cloned(),
                    after: Some(after.clone()),
                })?;
            }
            meta.insert("next_id", next_id.to_le_bytes().as_slice())
                .map_err(text)?;
        }
        w.commit().map_err(text)?;
        Ok(report)
    }

    fn peek_counter(db: &Database, key: &str) -> Result<u64, String> {
        let r = db.begin_read().map_err(text)?;
        let meta = r.open_table(META_TABLE).map_err(text)?;
        let raw = meta
            .get(key)
            .map_err(text)?
            .ok_or_else(|| format!("missing {key} counter"))?;
        <[u8; 8]>::try_from(raw.value())
            .map(u64::from_le_bytes)
            .map_err(|_| format!("invalid {key} counter"))
    }

    /// Copies the store file while nothing can write to it.
    pub fn copy_file_to(&self, dest: &Path) -> Result<u64, String> {
        let _lock = acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Self::ensure_uids(&db)?;
        drop(db);
        fs::copy(self.db_path(), dest).map_err(|e| format!("copy the store: {e}"))
    }

    /// The store in a folder of a backup that was unpacked: `id` is the pocket it holds.
    pub fn open_copy(dir: &Path, id: &str) -> Result<Store, String> {
        let mut store = Store::open(dir)?;
        store.pocket = id.to_owned();
        Ok(store)
    }

    /// Puts the store file `file` (which [`Store::open_copy`] opened without a complaint) in the
    /// place of this one: nodes, history, conversations and all. The counters go on from the higher
    /// of the two, so that a number that was used after the backup never means another node, and
    /// nobody who remembers a version takes the new content for the old.
    pub fn replace_file(&self, file: &Path) -> Result<(), String> {
        let _lock = acquire_os_lock(&self.root)?;
        let counters = ["next_id", "next_rev"];
        let db = self.open_db()?;
        self.check_pocket_write(&db, None)?;
        let ours: Vec<u64> = counters
            .iter()
            .map(|k| Self::peek_counter(&db, k))
            .collect::<Result<_, _>>()?;
        drop(db);
        let incoming = self.incoming_path();
        let placed = (|| {
            fs::copy(file, &incoming).map_err(|e| format!("copy the store: {e}"))?;
            let new = Database::create(&incoming).map_err(|e| format!("open redb: {e}"))?;
            let w = new.begin_write().map_err(text)?;
            for (key, ours) in counters.iter().zip(&ours) {
                let next = Self::peek_counter(&new, key)?.max(*ours) + 1;
                let mut meta = w.open_table(META_TABLE).map_err(text)?;
                meta.insert(*key, next.to_le_bytes().as_slice())
                    .map_err(text)?;
            }
            w.commit().map_err(text)?;
            drop(new);
            let _ = fs::remove_file(self.version_path());
            fs::rename(&incoming, self.db_path()).map_err(|e| format!("replace the store: {e}"))
        })();
        if placed.is_err() {
            let _ = fs::remove_file(&incoming);
        }
        placed
    }
}

/// The custom pocket that is the same one as `identity`, by its permanent id; only without one, a
/// pocket that the other was merged into. A pocket that cannot be opened is passed over.
pub fn pocket_with_identity(
    data_root: &Path,
    identity: &Identity,
) -> Result<Option<String>, String> {
    let mut related = None;
    for id in crate::pocket_ids(data_root)? {
        let Ok((store, _)) = Store::open_pocket(data_root, &id) else {
            continue;
        };
        let here = store.identity()?;
        if here.uid == identity.uid {
            return Ok(Some(id));
        }
        if related.is_none() && here.is_same(identity) {
            related = Some(id);
        }
    }
    Ok(related)
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::{Draft, EdgeSpec, NodePatch};
    use serde_json::json;

    struct Dirs(PathBuf);

    impl Dirs {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("memb-transfer-{name}-{}", Ulid::new()));
            fs::create_dir_all(&dir).unwrap();
            Dirs(dir)
        }
        fn store(&self, name: &str) -> Store {
            Store::open(&self.0.join(name)).unwrap()
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn draft(form: Form, title: &str, to: &[u64]) -> Draft {
        Draft {
            title: title.into(),
            desc: format!("About {title}."),
            form,
            edges: to.iter().map(|t| EdgeSpec::to(*t)).collect(),
            properties: BTreeMap::new(),
        }
    }

    fn add(s: &Store, form: Form, title: &str, to: &[u64]) -> u64 {
        // The next write is a later one, whatever the clock's step is.
        std::thread::sleep(Duration::from_millis(2));
        s.remember(draft(form, title, to)).unwrap().id
    }

    fn rename(s: &Store, id: u64, title: &str) {
        std::thread::sleep(Duration::from_millis(2));
        let patch = NodePatch {
            title: Some(title.into()),
            desc: None,
            edges: None,
            properties: None,
        };
        s.update(id, patch).unwrap();
    }

    fn send(from: &Store, to: &Store, mode: ImportMode) -> ImportReport {
        let text = serde_json::to_string(&from.export_snapshot().unwrap()).unwrap();
        let snap: Snapshot = serde_json::from_str(&text).unwrap();
        let planned = to.import_snapshot(&snap, mode, false).unwrap();
        let done = to.import_snapshot(&snap, mode, true).unwrap();
        assert_eq!(planned, done, "a dry run says what then happens");
        assert!(to.graph_check().unwrap().1.is_empty());
        done
    }

    /// The active titles with what they hang under, without any number.
    fn active(s: &Store) -> BTreeMap<String, Vec<String>> {
        let all = s.load_all_nodes().unwrap();
        all.values()
            .filter(|n| n.status == NodeStatus::Active)
            .map(|n| {
                let up = n.edges.iter().map(|e| all[&e.to].title.clone()).collect();
                (n.title.clone(), up)
            })
            .collect()
    }

    fn titles(s: &Store) -> Vec<String> {
        active(s).into_keys().collect()
    }

    /// One topic with a fact on machine one, and a copy of it on machine two.
    fn branched(d: &Dirs) -> (Store, Store, u64, u64) {
        let one = d.store("one");
        let topic = add(&one, Form::Topic, "Pier", &[]);
        let fact = add(&one, Form::Fact, "Port 1", &[topic]);
        let two = d.store("two");
        assert_eq!(send(&one, &two, ImportMode::Delta).added, 2);
        two.adopt_identity(&one.identity().unwrap()).unwrap();
        (one, two, topic, fact)
    }

    #[test]
    fn every_node_and_pocket_gets_one_lasting_ulid() {
        let d = Dirs::new("uids");
        let s = d.store("a");
        add(&s, Form::Topic, "Pier", &[]);
        let first = s.export_snapshot().unwrap();
        assert!(is_uid(&first.identity.uid) && is_uid(&first.nodes[0].uid));
        let born = Ulid::from_string(&first.nodes[0].uid)
            .unwrap()
            .timestamp_ms();
        assert_eq!(
            born, first.nodes[0].created_at_ms,
            "in the order they were made"
        );
        rename(&s, 1, "Pier Console");
        let again = d.store("a").export_snapshot().unwrap();
        assert_eq!(again.identity, first.identity);
        assert_eq!(again.nodes[0].uid, first.nodes[0].uid);
        add(&s, Form::Topic, "Quay", &[]);
        let bare = |s: &Store| {
            s.with_db(|db| {
                let r = db.begin_read().map_err(text)?;
                let n = r.open_table(NODE_UIDS).map_err(text)?.len().map_err(text)?;
                Ok(n)
            })
        };
        assert_eq!(bare(&s).unwrap(), 2, "in the same write as the node");
        // An older memb wrote a node without one: it gets its own when the store is opened.
        s.with_db(|db| {
            let w = db.begin_write().map_err(text)?;
            w.open_table(NODE_UIDS)
                .map_err(text)?
                .remove(2)
                .map_err(text)?;
            w.commit().map_err(text)
        })
        .unwrap();
        assert_eq!(bare(&s).unwrap(), 1);
        fs::write(d.0.join("a").join("memory.redb.incoming"), "cut off").unwrap();
        assert_eq!(bare(&d.store("a")).unwrap(), 2);
        assert!(!d.0.join("a").join("memory.redb.incoming").exists());
        assert_ne!(d.store("b").identity().unwrap().uid, first.identity.uid);
    }

    #[test]
    fn two_branches_become_one_and_the_latest_change_wins_on_both() {
        let d = Dirs::new("branches");
        let (one, two, topic, fact) = branched(&d);
        // Both hand out number 3 for something else, and both change the same fact.
        assert_eq!(add(&one, Form::Fact, "Only on one", &[topic]), 3);
        assert_eq!(add(&two, Form::Fact, "Only on two", &[topic]), 3);
        rename(&two, fact, "Port 2");
        rename(&one, fact, "Port 3");
        let r = send(&one, &two, ImportMode::Delta);
        assert_eq!((r.added, r.updated, r.kept, r.same), (1, 1, 0, 1));
        let r = send(&two, &one, ImportMode::Delta);
        assert_eq!((r.added, r.updated, r.kept), (1, 0, 0));
        assert_eq!(active(&one), active(&two));
        assert_eq!(
            titles(&one),
            ["Only on one", "Only on two", "Pier", "Port 3"]
        );
        // What lost is in the history, and a second import changes nothing.
        let lost = two.list_revisions(Some(fact), 10).unwrap();
        assert_eq!(lost[0].op, "import");
        assert_eq!(lost[0].before.as_ref().unwrap().title, "Port 2");
        assert_eq!(send(&one, &two, ImportMode::Delta).changes(), 0);
        // The older change does not win either way round, and is kept as a past version, once.
        rename(&one, fact, "Port 5");
        rename(&two, fact, "Port 4");
        for _ in 0..2 {
            assert_eq!(send(&one, &two, ImportMode::Delta).kept, 1);
        }
        assert!(titles(&two).contains(&"Port 4".to_owned()));
        let past = two.list_revisions(Some(fact), 20).unwrap();
        let lost: Vec<_> = past.iter().filter(|r| r.op == "import_older").collect();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].after.as_ref().unwrap().title, "Port 5");
        assert_eq!(add(&two, Form::Topic, "New", &[]), 5);
    }

    #[test]
    fn a_withdrawn_memory_stays_withdrawn_and_what_new_facts_need_comes_back() {
        let d = Dirs::new("withdrawn");
        let (one, two, topic, fact) = branched(&d);
        std::thread::sleep(Duration::from_millis(2));
        one.retract(fact, None, false).unwrap();
        assert_eq!(send(&two, &one, ImportMode::Delta).kept, 1);
        assert_eq!(titles(&one), ["Pier"]);
        std::thread::sleep(Duration::from_millis(2));
        one.retract(topic, None, true).unwrap();
        add(&two, Form::Fact, "Tide", &[topic]);
        let r = send(&one, &two, ImportMode::Delta);
        assert_eq!((r.updated, r.settled), (2, 1));
        assert_eq!(titles(&two), ["Pier", "Tide"]);
        send(&two, &one, ImportMode::Delta);
        assert_eq!(active(&one), active(&two));
    }

    #[test]
    fn a_claim_moves_to_the_fact_that_took_its_facts_place() {
        let d = Dirs::new("heir");
        let (one, two, topic, fact) = branched(&d);
        let kept = add(&one, Form::Fact, "Port is 1", &[topic]);
        let mut props = BTreeMap::new();
        props.insert("merged_from".to_owned(), json!([fact]));
        let patch = NodePatch {
            title: None,
            desc: None,
            edges: None,
            properties: Some(props),
        };
        one.update(kept, patch).unwrap();
        one.retract(fact, None, false).unwrap();
        // Number 3 is another node there, so the reference inside the property must move too.
        assert_eq!(add(&two, Form::Claim, "Why port 1", &[fact]), kept);
        send(&one, &two, ImportMode::Delta);
        assert_eq!(active(&two)["Why port 1"], ["Port is 1"]);
        assert!(!titles(&two).contains(&"Port 1".to_owned()));
        let moved = two.load_all_nodes().unwrap();
        let survivor = moved.values().find(|n| n.title == "Port is 1").unwrap();
        assert_ne!(survivor.id, kept);
        assert_eq!(survivor.properties["merged_from"], json!([fact]));
    }

    #[test]
    fn a_replaced_claim_does_not_live_beside_its_replacement() {
        let d = Dirs::new("pair");
        let (one, two, _, fact) = branched(&d);
        let old = add(&one, Form::Claim, "Because A", &[fact]);
        send(&one, &two, ImportMode::Delta);
        one.supersede(old, draft(Form::Claim, "Because B", &[fact]))
            .unwrap();
        rename(&two, old, "Because A, really");
        send(&one, &two, ImportMode::Delta);
        assert_eq!(titles(&two), ["Because B", "Pier", "Port 1"]);
    }

    #[test]
    fn too_many_lessons_at_the_start_give_way_oldest_first() {
        let d = Dirs::new("start");
        let (one, two, topic, _) = branched(&d);
        let lesson = |s: &Store, title: &str| {
            std::thread::sleep(Duration::from_millis(2));
            let mut l = draft(Form::Lesson, title, &[topic]);
            for (k, v) in [
                ("when", json!("w")),
                ("do", json!("d")),
                ("aim", json!("a")),
                ("start", json!(true)),
            ] {
                l.properties.insert(k.into(), v);
            }
            s.remember(l).unwrap();
        };
        (0..5).for_each(|i| lesson(&one, &format!("One {i}")));
        (0..5).for_each(|i| lesson(&two, &format!("Two {i}")));
        assert_eq!(send(&one, &two, ImportMode::Delta).settled, 3);
        let at_start = |s: &Store| -> Vec<String> {
            let all = s.load_all_nodes().unwrap();
            let mut t: Vec<String> = all
                .values()
                .filter(|n| n.properties.get("start") == Some(&json!(true)))
                .map(|n| n.title.clone())
                .collect();
            t.sort();
            t
        };
        assert_eq!(
            at_start(&two),
            ["One 3", "One 4", "Two 0", "Two 1", "Two 2", "Two 3", "Two 4"]
        );
        send(&two, &one, ImportMode::Delta);
        assert_eq!(at_start(&one), at_start(&two));
    }

    #[test]
    fn replace_makes_the_graph_what_the_export_says() {
        let d = Dirs::new("replace");
        let (one, two, topic, fact) = branched(&d);
        rename(&two, fact, "Port 9");
        add(&two, Form::Fact, "Newer", &[topic]);
        let r = send(&one, &two, ImportMode::Replace);
        assert_eq!((r.updated, r.withdrawn, r.kept), (1, 1, 0));
        assert_eq!(active(&two), active(&one));
        // Withdrawn, not gone.
        assert_eq!(two.load_all_nodes().unwrap().len(), 3);
    }

    #[test]
    fn a_store_file_goes_back_and_its_numbers_go_on() {
        let d = Dirs::new("file");
        let (one, _, topic, fact) = branched(&d);
        let copy = d.0.join("copy");
        fs::create_dir_all(&copy).unwrap();
        one.copy_file_to(&copy.join("memory.redb")).unwrap();
        rename(&one, fact, "Port 7");
        let later = add(&one, Form::Fact, "Later", &[topic]);
        let version = one.kb_version().unwrap();
        let saved = Store::open_copy(&copy, "memory").unwrap();
        assert_eq!(titles(&saved), ["Pier", "Port 1"]);
        one.replace_file(&saved.db_path()).unwrap();
        assert_eq!(titles(&one), ["Pier", "Port 1"]);
        assert_eq!(one.identity().unwrap(), saved.identity().unwrap());
        assert!(one.kb_version().unwrap() > version);
        assert!(add(&one, Form::Topic, "After", &[]) > later);
        assert!(!d.0.join("one").join("memory.redb.incoming").exists());
    }

    #[test]
    fn a_damaged_or_foreign_file_changes_nothing() {
        let d = Dirs::new("damaged");
        let (one, two, _, _) = branched(&d);
        add(&one, Form::Topic, "New", &[]);
        let good = one.export_snapshot().unwrap();
        type Break = fn(&mut Snapshot);
        let cases: [(&str, Break); 7] = [
            ("not a memb export", |s| s.format = "x".into()),
            ("newer memb", |s| s.version = 2),
            ("no valid id", |s| s.identity.uid = "abc".into()),
            ("comes twice", |s| s.nodes[1].uid = s.nodes[0].uid.clone()),
            ("comes twice", |s| s.nodes[0].uid = "../x".into()),
            ("size limit", |s| s.nodes[0].desc = "x".repeat(20_000)),
            ("not in it", |s| {
                s.nodes[1].edges[0].to = Ulid::new().to_string()
            }),
        ];
        let before = active(&two);
        for (say, change) in cases {
            let mut bad = good.clone();
            change(&mut bad);
            let e = two
                .import_snapshot(&bad, ImportMode::Delta, true)
                .unwrap_err();
            assert!(e.contains(say), "{say}: {e}");
        }
        let mut custom = good.clone();
        custom.nodes[2].form = serde_json::from_value(json!("recipe")).unwrap();
        assert!(two
            .import_snapshot(&custom, ImportMode::Delta, true)
            .is_err());
        assert!(d
            .store("one")
            .with_max_nodes(3)
            .import_snapshot(&good, ImportMode::Delta, true)
            .is_ok());
        let full = two.clone().with_max_nodes(2);
        assert!(full
            .import_snapshot(&good, ImportMode::Delta, true)
            .is_err());
        assert_eq!(active(&two), before);
    }

    #[test]
    fn a_pocket_is_known_by_its_id_and_not_by_its_name() {
        let d = Dirs::new("pockets");
        let (a, b) = (d.0.join("a"), d.0.join("b"));
        for root in [&a, &b] {
            Store::open(root).unwrap();
            Store::create_pocket(root, "recipes", "Recipes", "", &["topic"]).unwrap();
        }
        let (from, _) = Store::open_pocket(&a, "recipes").unwrap();
        let theirs = from.identity().unwrap();
        assert_eq!(pocket_with_identity(&b, &theirs).unwrap(), None);
        Store::create_pocket(&b, "other", "Other", "", &["topic"]).unwrap();
        let (other, _) = Store::open_pocket(&b, "other").unwrap();
        other.adopt_identity(&theirs).unwrap();
        assert_eq!(pocket_with_identity(&b, &theirs).unwrap().unwrap(), "other");
        // A pocket that was merged into another is known there from then on, both ways.
        let (recipes, _) = Store::open_pocket(&b, "recipes").unwrap();
        let more = Identity {
            uid: Ulid::new().to_string(),
            joined: vec![],
        };
        recipes.join_identity(&more).unwrap();
        assert!(recipes.identity().unwrap().is_same(&more));
        assert!(more.is_same(&recipes.identity().unwrap()));
        assert!(!theirs.is_same(&more));
    }
}
