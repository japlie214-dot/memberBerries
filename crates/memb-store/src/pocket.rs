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
use memb_core::{is_form_name, Form, NodeStatus, DEFAULT_POCKET};
use redb::{Database, TableDefinition};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The id of the built-in pocket. A custom pocket can never take it.
pub const MEMORY_POCKET: &str = DEFAULT_POCKET;
/// Most custom pockets there can be.
pub const MAX_POCKETS: usize = 16;
/// Most nodes one custom pocket holds.
pub const MAX_POCKET_NODES: usize = 20_000;
/// Most forms one pocket can have attached.
pub const MAX_ATTACHED_FORMS: usize = 32;
/// Most entries the trash holds; a delete is refused when it is full.
pub const MAX_TRASH_ENTRIES: usize = 16;
/// The schema number of `pocket_meta_v1`.
pub const POCKET_META_SCHEMA: u32 = 1;
/// Most bytes of a pocket's title and of its description.
pub const MAX_POCKET_TITLE_BYTES: usize = 80;
pub const MAX_POCKET_DESC_BYTES: usize = 160;

const POCKET_META_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("pocket_meta_v1");
const META_KEY: &str = "meta";
const POCKETS_DIR: &str = "pockets";
const ADMIN_LOCK: &str = ".admin.lock";
const TRASH_DIR: &str = ".trash";

/// Names a custom pocket may not take: the built-in pockets, folders memb itself keeps in the data
/// folder, and the Windows device names (a folder of that name cannot be used on Windows).
const RESERVED: &[&str] = &[
    "memory",
    "default",
    "all",
    "system",
    "pockets",
    "forms",
    "models",
    "secrets",
    "config",
    "curator-sandbox",
    "tmp",
    "trash",
    "con",
    "prn",
    "aux",
    "nul",
    "com1",
    "com2",
    "com3",
    "com4",
    "com5",
    "com6",
    "com7",
    "com8",
    "com9",
    "lpt1",
    "lpt2",
    "lpt3",
    "lpt4",
    "lpt5",
    "lpt6",
    "lpt7",
    "lpt8",
    "lpt9",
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
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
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
        let attempt = if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        match attempt {
            Ok(()) => return Ok(AdminLock { file }),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25))
            }
            Err(TryLockError::WouldBlock) => {
                return Err("timed out waiting for OS lock on the pockets admin lock".into())
            }
            Err(TryLockError::Error(_)) => {
                return Err("OS lock failed on the pockets admin lock".into())
            }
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
    for entry in fs::read_dir(&dir)
        .map_err(|_| "create data dir: the pockets folder cannot be read".to_string())?
    {
        let entry =
            entry.map_err(|_| "create data dir: the pockets folder cannot be read".to_string())?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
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
        if !check_text(true, title, MAX_POCKET_TITLE_BYTES)
            || !check_text(true, description, MAX_POCKET_DESC_BYTES)
        {
            return Err("pocket title or description is too long or has control characters".into());
        }
        let mut attached: Vec<String> = Vec::new();
        for name in attach {
            // A name has to be a form name; that the form exists is the caller's check (the
            // registry is not the store's business).
            if !is_form_name(name) {
                return Err("form name is not valid".into());
            }
            if !attached.iter().any(|a| a == name) {
                attached.push((*name).to_owned());
            }
        }
        if attached.len() > MAX_ATTACHED_FORMS {
            return Err(format!(
                "pocket attaches at most {MAX_ATTACHED_FORMS} forms"
            ));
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
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists && plain_folder(&pockets)? => {
                }
                Err(_) => {
                    return Err("create data dir: the pockets folder cannot be created".into())
                }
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
        fs::create_dir(&folder)
            .map_err(|_| "create data dir: the pocket folder cannot be created".to_string())?;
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
        if meta.attached.iter().any(|a| !is_form_name(a)) {
            return Err("form name is not valid".into());
        }
        if meta.attached.len() > MAX_ATTACHED_FORMS {
            return Err(format!(
                "pocket attaches at most {MAX_ATTACHED_FORMS} forms"
            ));
        }
        meta.updated_ms = now_ms();
        store.write_pocket_meta(&meta)?;
        Ok(meta)
    }

    /// The pocket's own record, or `None` in a store that has none (the Memory Pocket).
    pub fn pocket_meta(&self) -> Result<Option<PocketMeta>, String> {
        self.with_db(Self::read_pocket_meta)
    }

    pub(crate) fn read_pocket_meta(db: &Database) -> Result<Option<PocketMeta>, String> {
        let r = db.begin_read().map_err(|e| e.to_string())?;
        let table = match r.open_table(POCKET_META_TABLE) {
            Ok(t) => t,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let Some(raw) = table.get(META_KEY).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let meta: PocketMeta = serde_json::from_slice(raw.value())
            .map_err(|_| "pocket metadata is damaged".to_string())?;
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
                t.insert(META_KEY, bytes.as_slice())
                    .map_err(|e| e.to_string())?;
            }
            w.commit().map_err(|e| e.to_string())
        })
    }

    /// The rules of a custom pocket on every write, checked under the store lock with the
    /// pocket's own record: it is switched on, it takes writes and the form is attached. The
    /// Memory Pocket has no record and no rules here.
    pub(crate) fn check_pocket_write(
        &self,
        db: &Database,
        form: Option<Form>,
    ) -> Result<(), String> {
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

/// Nodes of a pocket by status and by form (all statuses), counted under the pocket's lock.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct PocketUsage {
    /// Every node, whatever its status: the number `delete_pocket` echoes.
    pub total: usize,
    pub active: usize,
    /// Nodes per form name, all statuses.
    pub by_form: BTreeMap<String, usize>,
    /// Nodes per status (`active`, `superseded`, `retracted`; all three always present).
    pub by_status: BTreeMap<String, usize>,
    /// Edges declared by active nodes (an edge to a node that is not active counts too).
    pub edges: usize,
    /// The latest update time of any node, in milliseconds since the Unix epoch (0 when empty).
    pub last_write_ms: u64,
}

/// An entry of the trash: the folder name (`<id>-<UTC timestamp>`) and the id it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashEntry {
    pub name: String,
    pub id: String,
}

/// Why a form is in use (see `Store::form_use`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormUse {
    /// A pocket (or a trashed pocket) has the form attached.
    Attached { pocket: String, trashed: bool },
    /// A pocket (or a trashed pocket) holds nodes of the form (all statuses).
    Nodes {
        pocket: String,
        trashed: bool,
        count: usize,
    },
    /// A pocket the owner switched off is not read (nothing in it is counted), so whether it
    /// holds nodes of the form is unknown: the form counts as in use.
    Switched { pocket: String },
}

fn trash_dir(data_root: &Path) -> PathBuf {
    pockets_dir(data_root).join(TRASH_DIR)
}

impl TrashEntry {
    /// When the pocket was moved to the trash (milliseconds since the Unix epoch), from the
    /// timestamp in the entry's name.
    pub fn deleted_ms(&self) -> Option<u64> {
        let (_, stamp) = self.name.rsplit_once('-')?;
        parse_stamp(stamp)
    }
}

/// The inverse of `utc_stamp`: `YYYYMMDDTHHMMSSZ` to milliseconds since the Unix epoch.
pub fn parse_stamp(stamp: &str) -> Option<u64> {
    let b = stamp.as_bytes();
    if b.len() != 16
        || b[8] != b'T'
        || b[15] != b'Z'
        || !b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit)
    {
        return None;
    }
    let num = |r: std::ops::Range<usize>| stamp[r].parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
    let (hh, mm, ss) = (num(9..11)?, num(11..13)?, num(13..15)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss)
        .ok()
        .map(|s| s * 1000)
}

/// `YYYYMMDDTHHMMSSZ` for a time in milliseconds since the Unix epoch.
pub fn utc_stamp(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// The entries in the trash, in name order. No `pockets/` or no `.trash` folder is an empty trash;
/// a link or file there is refused, never followed.
pub fn trash_entries(data_root: &Path) -> Result<Vec<TrashEntry>, String> {
    let dir = trash_dir(data_root);
    if !plain_folder(&pockets_dir(data_root))? || !trash_plain(&dir)? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir)
        .map_err(|_| "create data dir: the pockets trash folder cannot be read".to_string())?
    {
        let entry = entry
            .map_err(|_| "create data dir: the pockets trash folder cannot be read".to_string())?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !plain_folder(&entry.path()).unwrap_or(false) {
            continue;
        }
        // `<id>-<stamp>`: the id is everything before the last `-`.
        if let Some((id, stamp)) = name.rsplit_once('-') {
            if check_pocket_id(id).is_ok() && stamp.len() == 16 && stamp.ends_with('Z') {
                out.push(TrashEntry {
                    name: name.clone(),
                    id: id.to_owned(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn trash_plain(dir: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() || is_reparse_point(&m) => {
            Err("create data dir: the pockets trash folder cannot be used".into())
        }
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("create data dir: the pockets trash folder cannot be read".into()),
    }
}

impl Store {
    /// Counts this pocket's nodes (all statuses) by status and form, under its lock.
    pub fn usage(&self) -> Result<PocketUsage, String> {
        let _lock = super::acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Self::usage_locked(&db)
    }

    fn usage_locked(db: &Database) -> Result<PocketUsage, String> {
        let all = Self::load_all_nodes_locked(db)?;
        let mut usage = PocketUsage {
            total: all.len(),
            ..PocketUsage::default()
        };
        for status in ["active", "superseded", "retracted"] {
            usage.by_status.insert(status.to_owned(), 0);
        }
        for node in all.values() {
            let word = match node.status {
                NodeStatus::Active => "active",
                NodeStatus::Superseded => "superseded",
                NodeStatus::Retracted => "retracted",
            };
            *usage.by_status.entry(word.to_owned()).or_insert(0) += 1;
            if node.status == NodeStatus::Active {
                usage.active += 1;
                usage.edges += node.edges.len();
            }
            usage.last_write_ms = usage.last_write_ms.max(node.updated_at_ms);
            *usage
                .by_form
                .entry(node.form.name().to_owned())
                .or_insert(0) += 1;
        }
        Ok(usage)
    }

    /// The shape of this pocket's nodes (T070): see `shape_of`. Read-only, under the pocket's lock.
    pub fn shape(&self) -> Result<crate::PocketShape, String> {
        let _lock = super::acquire_os_lock(&self.root)?;
        let db = self.open_db()?;
        Ok(crate::shape_of(&Self::load_all_nodes_locked(&db)?))
    }

    /// Changes a custom pocket's record with a look at what it holds, all under the pocket's lock
    /// (so a node cannot be written between the check and the change): `change` edits a copy and
    /// may refuse. The id and schema cannot change; text and the attached list are checked again.
    pub fn update_pocket_checked(
        data_root: &Path,
        id: &str,
        change: impl FnOnce(&mut PocketMeta, &PocketUsage) -> Result<(), String>,
    ) -> Result<PocketMeta, String> {
        let (store, mut meta) = Store::open_pocket(data_root, id)?;
        store.with_db(|db| {
            let usage = Self::usage_locked(db)?;
            change(&mut meta, &usage)?;
            if meta.id != id
                || meta.schema != POCKET_META_SCHEMA
                || !check_text(true, &meta.title, MAX_POCKET_TITLE_BYTES)
                || !check_text(true, &meta.description, MAX_POCKET_DESC_BYTES)
            {
                return Err(
                    "pocket title or description is too long or has control characters".into(),
                );
            }
            if meta.attached.iter().any(|a| !is_form_name(a)) {
                return Err("form name is not valid".into());
            }
            if meta.attached.len() > MAX_ATTACHED_FORMS {
                return Err(format!(
                    "pocket attaches at most {MAX_ATTACHED_FORMS} forms"
                ));
            }
            meta.updated_ms = now_ms();
            let bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
            let w = db.begin_write().map_err(|e| e.to_string())?;
            {
                let mut t = w.open_table(POCKET_META_TABLE).map_err(|e| e.to_string())?;
                t.insert(META_KEY, bytes.as_slice())
                    .map_err(|e| e.to_string())?;
            }
            w.commit().map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(meta)
    }

    /// Moves a custom pocket to the trash (`pockets/.trash/<id>-<UTC timestamp>/`): the whole
    /// folder, renamed under the exclusive admin lock, so nothing can open it meanwhile and the
    /// id is free again. `expected_nodes` must equal the number of nodes the pocket holds now (all
    /// statuses); a mismatch means it changed since the caller looked, and is refused with the
    /// current number (`pocket changed: node count is N`). Refused too: a full trash, a pocket
    /// that is busy, a link where a folder should be. Nothing is deleted; `memb pocket purge` (the
    /// user's command) is the only way a trash entry is ever removed.
    pub fn delete_pocket(
        data_root: &Path,
        id: &str,
        expected_nodes: usize,
    ) -> Result<TrashEntry, String> {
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
        let _admin = admin_lock(&pockets, true)?;
        let folder = pockets.join(id);
        if !plain_folder(&folder)? {
            return Err("no such pocket".into());
        }
        let trash = trash_dir(data_root);
        let trash_exists = trash_plain(&trash)?;
        if trash_exists && trash_entries(data_root)?.len() >= MAX_TRASH_ENTRIES {
            return Err(format!("trash is full ({MAX_TRASH_ENTRIES} entries)"));
        }
        {
            let mut store = Store::open(&folder)?;
            store.pocket = id.to_owned();
            let meta = store.pocket_meta()?.ok_or("pocket metadata is damaged")?;
            if meta.id != id {
                return Err("pocket metadata is damaged".into());
            }
            let usage = store.usage()?;
            if usage.total != expected_nodes {
                return Err(format!("pocket changed: node count is {}", usage.total));
            }
            // `store` holds no open file: the lock and the database are released after each call.
        }
        if !trash_exists {
            match fs::create_dir(&trash) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && trash_plain(&trash)? => {
                }
                Err(_) => {
                    return Err(
                        "create data dir: the pockets trash folder cannot be created".into(),
                    )
                }
            }
        }
        let name = format!("{id}-{}", utc_stamp(now_ms()));
        let dest = trash.join(&name);
        if fs::symlink_metadata(&dest).is_ok() {
            return Err("pocket trash entry already exists; try again in a second".into());
        }
        fs::rename(&folder, &dest).map_err(|_| {
            "create data dir: the pocket folder cannot be moved to the trash".to_string()
        })?;
        Ok(TrashEntry {
            name,
            id: id.to_owned(),
        })
    }

    /// Brings a pocket back from the trash (`memb pocket restore`, the owner's command; no tool
    /// does this). `entry` is the trash folder name (`<id>-<UTC timestamp>`). Refused: an entry
    /// that is not in the trash, an id that is taken again, the 16-pocket limit, a pocket whose
    /// record is damaged, a link where a folder should be. The folder is renamed back under the
    /// exclusive admin lock, so nothing can open the id meanwhile.
    pub fn restore_pocket(data_root: &Path, entry: &str) -> Result<PocketMeta, String> {
        if !data_root.is_absolute() {
            return Err("MEMB_DATA_DIR must be an absolute path".into());
        }
        let pockets = pockets_dir(data_root);
        if !plain_folder(&pockets)? {
            return Err("no such trash entry".into());
        }
        let _admin = admin_lock(&pockets, true)?;
        let Some(found) = trash_entries(data_root)?
            .into_iter()
            .find(|e| e.name == entry)
        else {
            return Err("no such trash entry".into());
        };
        let from = trash_dir(data_root).join(&found.name);
        let to = pockets.join(&found.id);
        if fs::symlink_metadata(&to).is_ok() {
            return Err("a pocket with that id already exists".into());
        }
        if pocket_ids(data_root)?.len() >= MAX_POCKETS {
            return Err(format!("pocket limit reached ({MAX_POCKETS})"));
        }
        {
            let mut store = Store::open(&from)?;
            store.pocket = found.id.clone();
            let meta = store.pocket_meta()?.ok_or("pocket metadata is damaged")?;
            if meta.id != found.id {
                return Err("pocket metadata is damaged".into());
            }
        }
        fs::rename(&from, &to).map_err(|_| {
            "create data dir: the pocket folder cannot be restored from the trash".to_string()
        })?;
        let mut store = Store::open(&to)?;
        store.pocket = found.id.clone();
        store
            .pocket_meta()?
            .ok_or_else(|| "pocket metadata is damaged".to_string())
    }

    /// Removes one entry of the trash for good (`memb pocket purge`, the owner's command; no tool
    /// does this). Only a plain folder that `trash_entries` lists is removed, under the exclusive
    /// admin lock; a link inside it is removed as a link and never followed (`remove_dir_all` does
    /// not cross one). Nothing outside `pockets/.trash/<entry>/` is touched.
    pub fn purge_trash_entry(data_root: &Path, entry: &str) -> Result<(), String> {
        if !data_root.is_absolute() {
            return Err("MEMB_DATA_DIR must be an absolute path".into());
        }
        let pockets = pockets_dir(data_root);
        if !plain_folder(&pockets)? {
            return Err("no such trash entry".into());
        }
        let _admin = admin_lock(&pockets, true)?;
        let Some(found) = trash_entries(data_root)?
            .into_iter()
            .find(|e| e.name == entry)
        else {
            return Err("no such trash entry".into());
        };
        let folder = trash_dir(data_root).join(&found.name);
        if !plain_folder(&folder)? {
            return Err("no such trash entry".into());
        }
        fs::remove_dir_all(&folder)
            .map_err(|_| "create data dir: the trash entry cannot be removed".to_string())
    }

    /// Where a form is in use across every pocket and every trashed pocket: attached, or holding
    /// a node of that form (all statuses). `None` means nothing uses it. A pocket that cannot be
    /// read (busy, damaged) is an error, so a delete is refused rather than guessed.
    pub fn form_use(data_root: &Path, form: &str) -> Result<Option<FormUse>, String> {
        Self::form_use_skipping(data_root, form, &[])
    }

    /// `form_use` that does not read the nodes of the pockets in `switched_off` (the owner's
    /// switches): their attached list still counts, and a pocket that does not have the form
    /// attached makes the form count as in use (`FormUse::Switched`), because what it holds is
    /// not looked at.
    pub fn form_use_skipping(
        data_root: &Path,
        form: &str,
        switched_off: &[String],
    ) -> Result<Option<FormUse>, String> {
        let check = |store: &Store,
                     meta: &PocketMeta,
                     pocket: &str,
                     trashed: bool|
         -> Result<Option<FormUse>, String> {
            if meta.attached.iter().any(|a| a == form) {
                return Ok(Some(FormUse::Attached {
                    pocket: pocket.to_owned(),
                    trashed,
                }));
            }
            let usage = store.usage()?;
            Ok(usage.by_form.get(form).map(|&count| FormUse::Nodes {
                pocket: pocket.to_owned(),
                trashed,
                count,
            }))
        };
        for id in pocket_ids(data_root)? {
            let (store, meta) = Store::open_pocket(data_root, &id)?;
            if switched_off.contains(&id) {
                if meta.attached.iter().any(|a| a == form) {
                    return Ok(Some(FormUse::Attached {
                        pocket: id,
                        trashed: false,
                    }));
                }
                return Ok(Some(FormUse::Switched { pocket: id }));
            }
            if let Some(found) = check(&store, &meta, &id, false)? {
                return Ok(Some(found));
            }
        }
        for entry in trash_entries(data_root)? {
            let folder = trash_dir(data_root).join(&entry.name);
            let mut store = Store::open(&folder)?;
            store.pocket = entry.id.clone();
            let meta = store.pocket_meta()?.ok_or("pocket metadata is damaged")?;
            if let Some(found) = check(&store, &meta, &entry.name, true)? {
                return Ok(Some(found));
            }
        }
        Ok(None)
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
        for bad in [
            "",
            "Lab",
            "2lab",
            "-lab",
            "lab-",
            "la--b",
            "la b",
            "lab/x",
            "lab.x",
            "lab_x",
            "l\u{e9}",
            &"a".repeat(33),
            "..",
            "a\\b",
        ] {
            assert_eq!(
                check_pocket_id(bad),
                Err("pocket id is not valid".into()),
                "{bad:?}"
            );
        }
        for reserved in [
            "memory",
            "default",
            "all",
            "system",
            "pockets",
            "forms",
            "models",
            "secrets",
            "config",
            "curator-sandbox",
            "tmp",
            "trash",
            "con",
            "prn",
            "aux",
            "nul",
            "com1",
            "com9",
            "lpt1",
            "lpt9",
        ] {
            assert_eq!(
                check_pocket_id(reserved),
                Err("pocket id is reserved".into()),
                "{reserved}"
            );
        }
    }

    #[test]
    fn creating_makes_a_folder_with_its_own_store_and_opening_never_creates() {
        let root = temp_dir("create");
        // nothing exists yet: a typo or a missing pockets folder is "no such pocket", and nothing appears
        assert_eq!(
            Store::open_pocket(&root, "lab").unwrap_err(),
            "no such pocket"
        );
        assert!(!root.join("pockets").exists());
        let meta = Store::create_pocket(&root, "lab", "Lab", "scratch pad", &ALL).unwrap();
        assert_eq!(
            (meta.id.as_str(), meta.enabled, meta.mode),
            ("lab", true, PocketMode::ReadWrite)
        );
        assert!(
            root.join("pockets/lab/memory.redb").is_file()
                && root.join("pockets/lab/store.lock").is_file()
        );
        assert_eq!(
            Store::open_pocket(&root, "projct-x").unwrap_err(),
            "no such pocket"
        );
        assert!(
            !root.join("pockets/projct-x").exists(),
            "opening must never create a pocket"
        );
        assert_eq!(
            Store::open_pocket(&root, "default").unwrap_err(),
            "no such pocket"
        );
        assert_eq!(
            Store::open_pocket(&root, "Bad Id").unwrap_err(),
            "pocket id is not valid"
        );
        let (store, again) = Store::open_pocket(&root, "lab").unwrap();
        assert_eq!(again, meta);
        assert_eq!(
            (store.pocket_id(), store.max_nodes()),
            ("lab", MAX_POCKET_NODES)
        );
        assert_eq!(pocket_ids(&root).unwrap(), vec!["lab".to_string()]);
        // a second create of the same id, and an id that cannot be a pocket
        assert_eq!(
            Store::create_pocket(&root, "lab", "", "", &[]).unwrap_err(),
            "a pocket with that id already exists"
        );
        assert_eq!(
            Store::create_pocket(&root, "memory", "", "", &[]).unwrap_err(),
            "pocket id is reserved"
        );
        assert_eq!(
            Store::create_pocket(&root, "x", "t", "d", &["Essay"]).unwrap_err(),
            "form name is not valid"
        );
        assert!(
            !root.join("pockets/x").exists(),
            "a refused create leaves no folder"
        );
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
        let m1 = memory
            .remember(draft("Memory topic", Form::Topic, &[]))
            .unwrap();
        let m2 = memory
            .remember(draft("Memory topic two", Form::Topic, &[]))
            .unwrap();
        let l1 = lab.remember(draft("Lab topic", Form::Topic, &[])).unwrap();
        let k1 = kit.remember(draft("Kit topic", Form::Topic, &[])).unwrap();
        assert_eq!(
            (m1.id, m2.id, l1.id, k1.id),
            (1, 2, 1, 1),
            "each pocket numbers its own nodes"
        );
        assert_eq!(
            (m1.pocket.as_str(), l1.pocket.as_str(), k1.pocket.as_str()),
            ("memory", "lab", "kit")
        );
        assert_eq!(lab.load_all_nodes().unwrap().len(), 1);
        assert_eq!(
            lab.search_lexical_ids("Memory", 10).unwrap(),
            Vec::<u64>::new()
        );
        assert_eq!(lab.search_lexical_ids("Lab", 10).unwrap(), vec![1]);
        assert_eq!(
            memory.search_lexical_ids("Lab", 10).unwrap(),
            Vec::<u64>::new()
        );
        // an edge never crosses pockets: id 2 exists in memory, not in lab
        let error = lab
            .remember(draft("A fact", Form::Fact, &[m2.id]))
            .unwrap_err();
        assert_eq!(classify(&error), ErrorKind::NotFound, "{error}");
        // and the stored record says which pocket it is in
        assert_eq!(lab.inspect(1).unwrap().unwrap().pocket, "lab");
    }

    #[test]
    fn the_memory_pockets_file_is_untouched_by_pockets() {
        let root = temp_dir("untouched");
        let memory = Store::open(&root).unwrap();
        memory
            .remember(draft("Memory topic", Form::Topic, &[]))
            .unwrap();
        let before = fs::read(root.join("memory.redb")).unwrap();
        Store::create_pocket(&root, "lab", "Lab", "", &ALL).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        lab.remember(draft("Lab topic", Form::Topic, &[])).unwrap();
        lab.retract(1, None, false).unwrap();
        assert_eq!(
            fs::read(root.join("memory.redb")).unwrap(),
            before,
            "the Memory Pocket's file changed"
        );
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
        let error = small
            .remember(draft("three", Form::Topic, &[]))
            .unwrap_err();
        assert_eq!(classify(&error), ErrorKind::LimitReached, "{error}");
        assert_eq!(MAX_POCKET_NODES, 20_000);
    }

    #[test]
    fn attached_forms_the_mode_and_the_switch_are_checked_on_every_write() {
        let root = temp_dir("rules");
        Store::create_pocket(&root, "lab", "Lab", "", &["topic"]).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        let t = lab.remember(draft("Topic", Form::Topic, &[])).unwrap();
        let error = lab
            .remember(draft("Fact", Form::Fact, &[t.id]))
            .unwrap_err();
        assert_eq!(error, "form is not attached to this pocket");
        assert_eq!(classify(&error), ErrorKind::Invalid);
        // attaching the fact form lets it through
        Store::update_pocket_meta(&root, "lab", |m| m.attached.push("fact".into())).unwrap();
        let f = lab.remember(draft("Fact", Form::Fact, &[t.id])).unwrap();
        // read-only: every write refuses, reads work
        Store::update_pocket_meta(&root, "lab", |m| m.mode = PocketMode::ReadOnly).unwrap();
        for result in [
            lab.remember(draft("Another", Form::Topic, &[])).map(|_| ()),
            lab.update(
                t.id,
                memb_core::NodePatch {
                    title: Some("Renamed".into()),
                    ..Default::default()
                },
            )
            .map(|_| ()),
            lab.retract(f.id, None, false).map(|_| ()),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error, "pocket is read-only");
            assert_eq!(
                classify(&error),
                ErrorKind::Invalid,
                "read-only must not classify as a data folder problem"
            );
        }
        assert!(lab.inspect(t.id).unwrap().is_some());
        // switched off
        Store::update_pocket_meta(&root, "lab", |m| {
            m.mode = PocketMode::ReadWrite;
            m.enabled = false;
        })
        .unwrap();
        assert_eq!(
            lab.remember(draft("Another", Form::Topic, &[]))
                .unwrap_err(),
            "pocket is switched off"
        );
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
        for result in [
            Store::create_pocket(&root, "lab", "", "", &[]).map(|_| ()),
            Store::open_pocket(&root, "lab").map(|_| ()),
        ] {
            let error = result.unwrap_err();
            assert_eq!(error, "the pockets folder is not a plain folder");
            assert_eq!(classify(&error), ErrorKind::DataFolder);
        }
        assert_eq!(
            pocket_ids(&root).unwrap_err(),
            "the pockets folder is not a plain folder"
        );
        assert_eq!(
            fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "something was written through the link"
        );
        // a link in place of one pocket
        let root2 = temp_dir("links2");
        fs::create_dir_all(root2.join("pockets")).unwrap();
        link(&root2.join("pockets").join("lab"), &elsewhere);
        assert_eq!(
            Store::open_pocket(&root2, "lab").unwrap_err(),
            "the pockets folder is not a plain folder"
        );
        assert_eq!(
            fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "something was written through the link"
        );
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
        let results: Vec<Result<PocketMeta, String>> =
            handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert!(
            results
                .iter()
                .filter_map(|r| r.as_ref().err())
                .all(|e| e == "a pocket with that id already exists"),
            "{results:?}"
        );
        assert_eq!(pocket_ids(&root).unwrap(), vec!["lab".to_string()]);
    }

    #[test]
    fn a_held_lock_on_one_pocket_does_not_delay_another_or_memory() {
        let root = temp_dir("held");
        let memory = Store::open(&root).unwrap();
        Store::create_pocket(&root, "lab", "", "", &ALL).unwrap();
        Store::create_pocket(&root, "kit", "", "", &ALL).unwrap();
        let (kit, _) = Store::open_pocket(&root, "kit").unwrap();
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join("pockets/lab/store.lock"))
            .unwrap();
        held.try_lock().unwrap();
        let start = Instant::now();
        memory.remember(draft("m", Form::Topic, &[])).unwrap();
        kit.remember(draft("k", Form::Topic, &[])).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "a write waited on another pocket's lock"
        );
        // the held pocket itself is busy, with the fixed Busy kind
        let error = Store::open_pocket(&root, "lab").unwrap_err();
        assert_eq!(classify(&error), ErrorKind::Busy, "{error}");
        held.unlock().unwrap();
    }
}

/// The pocket administration of phase P3: delete to the trash, the usage scan for forms, the
/// checked update, nodes of a custom form (written through the caller's check).
#[cfg(test)]
mod admin_tests {
    use super::*;
    use crate::{classify, CustomParts, ErrorKind};
    use memb_core::{Draft, EdgeSpec};

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "memb_admin_{tag}_{}_{}_{}",
            std::process::id(),
            now_ms(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn topic(title: &str) -> Draft {
        Draft {
            title: title.into(),
            desc: format!("{title} in detail"),
            form: Form::Topic,
            edges: vec![],
            properties: BTreeMap::new(),
        }
    }

    fn custom(name: &str) -> Form {
        Form::from_name(name).unwrap()
    }

    fn parts(title: &str, edges: Vec<memb_core::Edge>) -> CustomParts {
        CustomParts {
            title: title.into(),
            desc: "d".into(),
            edges,
            properties: BTreeMap::new(),
            form_version: 3,
        }
    }

    fn link(at: &Path, to: &Path) {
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
    }

    #[test]
    fn stamps_parse_back_to_the_same_time() {
        for ms in [
            0u64,
            951_782_400_000,
            1_700_000_000_000,
            1_798_761_599_000,
            4_102_444_799_000,
        ] {
            assert_eq!(parse_stamp(&utc_stamp(ms)), Some(ms), "{ms}");
        }
        for bad in [
            "",
            "20231114T221320",
            "20231114X221320Z",
            "20231314T221320Z",
            "20231114T251320Z",
            "2023111aT221320Z",
            "20231114T221320Zz",
        ] {
            assert_eq!(parse_stamp(bad), None, "{bad}");
        }
        let e = TrashEntry {
            name: "lab-20231114T221320Z".into(),
            id: "lab".into(),
        };
        assert_eq!(e.deleted_ms(), Some(1_700_000_000_000));
    }

    #[test]
    fn restore_brings_the_whole_pocket_back_and_refuses_what_it_must() {
        let root = temp_dir("restore");
        Store::create_pocket(&root, "lab", "Lab", "scratch", &ALL).unwrap();
        let (store, _) = Store::open_pocket(&root, "lab").unwrap();
        let topic = store.remember(topic("Anchor")).unwrap();
        drop(store);
        let entry = Store::delete_pocket(&root, "lab", 1).unwrap();
        assert_eq!(
            Store::open_pocket(&root, "lab").unwrap_err(),
            "no such pocket"
        );
        // not an entry, a path trick, an id instead of an entry name
        for bad in ["nope", "lab", "..", "lab-20231114T221320Z", "../lab"] {
            assert_eq!(
                Store::restore_pocket(&root, bad).unwrap_err(),
                "no such trash entry",
                "{bad}"
            );
        }
        // the id was taken again meanwhile: refused, the entry stays
        Store::create_pocket(&root, "lab", "Other", "", &[]).unwrap();
        assert_eq!(
            Store::restore_pocket(&root, &entry.name).unwrap_err(),
            "a pocket with that id already exists"
        );
        assert_eq!(trash_entries(&root).unwrap().len(), 1);
        fs::remove_dir_all(root.join("pockets/lab")).unwrap();
        let meta = Store::restore_pocket(&root, &entry.name).unwrap();
        assert_eq!((meta.id.as_str(), meta.title.as_str()), ("lab", "Lab"));
        assert!(trash_entries(&root).unwrap().is_empty());
        let (store, _) = Store::open_pocket(&root, "lab").unwrap();
        assert_eq!(
            store.inspect(topic.id).unwrap().unwrap().title,
            "Anchor",
            "the nodes came back"
        );
    }

    #[test]
    fn restore_respects_the_pocket_limit() {
        let root = temp_dir("restore_limit");
        Store::create_pocket(&root, "lab", "", "", &[]).unwrap();
        let entry = Store::delete_pocket(&root, "lab", 0).unwrap();
        for i in 0..MAX_POCKETS {
            Store::create_pocket(&root, &format!("p{i}"), "", "", &[]).unwrap();
        }
        assert_eq!(
            Store::restore_pocket(&root, &entry.name).unwrap_err(),
            format!("pocket limit reached ({MAX_POCKETS})")
        );
        assert_eq!(
            trash_entries(&root).unwrap().len(),
            1,
            "a refused restore leaves the entry"
        );
    }

    #[test]
    fn purge_removes_only_the_named_entry_and_never_follows_a_link() {
        let root = temp_dir("purge");
        let outside = temp_dir("purge_outside");
        fs::write(outside.join("keep.txt"), "must survive").unwrap();
        Store::create_pocket(&root, "lab", "", "", &[]).unwrap();
        Store::create_pocket(&root, "other", "", "", &[]).unwrap();
        let a = Store::delete_pocket(&root, "lab", 0).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        let b = Store::delete_pocket(&root, "other", 0).unwrap();
        assert_ne!(a.name, b.name);
        // a link inside the entry: removed as a link, its target untouched
        link(
            &root
                .join("pockets")
                .join(".trash")
                .join(&a.name)
                .join("sneaky"),
            &outside,
        );
        for bad in ["nope", "..", "lab", "../lab", &format!("{}/x", a.name)] {
            assert_eq!(
                Store::purge_trash_entry(&root, bad).unwrap_err(),
                "no such trash entry",
                "{bad}"
            );
        }
        Store::purge_trash_entry(&root, &a.name).unwrap();
        assert!(
            outside.join("keep.txt").is_file(),
            "a purge must not follow a link out of the entry"
        );
        let left = trash_entries(&root).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, b.name, "the other entry is untouched");
    }

    #[test]
    fn a_switched_off_pocket_is_not_read_and_keeps_its_form_in_use() {
        let root = temp_dir("form_skip");
        Store::create_pocket(&root, "lab", "", "", &["topic"]).unwrap();
        Store::create_pocket(&root, "quiet", "", "", &[]).unwrap();
        // nothing skipped: the form `essay` is not used anywhere
        assert_eq!(Store::form_use_skipping(&root, "essay", &[]).unwrap(), None);
        // a skipped pocket cannot be checked, so the form counts as in use
        assert_eq!(
            Store::form_use_skipping(&root, "essay", &["quiet".to_string()]).unwrap(),
            Some(FormUse::Switched {
                pocket: "quiet".into()
            })
        );
        // a skipped pocket that has the form attached says so
        assert_eq!(
            Store::form_use_skipping(&root, "topic", &["lab".to_string()]).unwrap(),
            Some(FormUse::Attached {
                pocket: "lab".into(),
                trashed: false
            })
        );
    }

    #[test]
    fn utc_stamps_are_calendar_correct() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(1_700_000_000_000), "20231114T221320Z");
        assert_eq!(utc_stamp(951_782_400_000), "20000229T000000Z", "a leap day");
        assert_eq!(utc_stamp(1_798_761_599_000), "20261231T235959Z");
    }

    #[test]
    fn delete_checks_the_count_then_moves_the_whole_folder_to_the_trash() {
        let root = temp_dir("delete");
        let memory = Store::open(&root).unwrap();
        memory.remember(topic("kept in memory")).unwrap();
        let memory_bytes = fs::read(root.join("memory.redb")).unwrap();
        Store::create_pocket(&root, "lab", "Lab", "", &["topic"]).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        for t in ["a", "b", "c"] {
            lab.remember(topic(t)).unwrap();
        }
        // A wrong count is refused with the current one, and nothing moves.
        assert_eq!(
            Store::delete_pocket(&root, "lab", 2).unwrap_err(),
            "pocket changed: node count is 3"
        );
        assert!(root.join("pockets/lab/memory.redb").is_file());
        assert!(
            !root.join("pockets/.trash").exists(),
            "a refused delete creates no trash"
        );
        // The right count moves the folder (every file in it) to pockets/.trash/<id>-<stamp>.
        let entry = Store::delete_pocket(&root, "lab", 3).unwrap();
        assert!(
            entry.name.starts_with("lab-") && entry.name.ends_with('Z') && entry.id == "lab",
            "{entry:?}"
        );
        assert!(!root.join("pockets/lab").exists());
        assert!(root
            .join("pockets/.trash")
            .join(&entry.name)
            .join("memory.redb")
            .is_file());
        assert!(root
            .join("pockets/.trash")
            .join(&entry.name)
            .join("store.lock")
            .is_file());
        assert_eq!(trash_entries(&root).unwrap(), vec![entry.clone()]);
        assert_eq!(
            pocket_ids(&root).unwrap(),
            Vec::<String>::new(),
            "a trashed pocket is not a pocket"
        );
        assert_eq!(
            Store::open_pocket(&root, "lab").unwrap_err(),
            "no such pocket"
        );
        // Nothing was purged: the trashed pocket still reads, and its id is free again.
        let mut trashed = Store::open(&root.join("pockets/.trash").join(&entry.name)).unwrap();
        trashed.pocket = "lab".into();
        assert_eq!(trashed.load_all_nodes().unwrap().len(), 3);
        Store::create_pocket(&root, "lab", "Lab again", "", &["topic"]).unwrap();
        // The Memory Pocket's file is untouched by every pocket operation.
        assert_eq!(
            fs::read(root.join("memory.redb")).unwrap(),
            memory_bytes,
            "the Memory Pocket file changed"
        );
        // A missing, reserved or malformed id.
        assert_eq!(
            Store::delete_pocket(&root, "nowhere", 0).unwrap_err(),
            "no such pocket"
        );
        assert_eq!(
            Store::delete_pocket(&root, "memory", 0).unwrap_err(),
            "no such pocket"
        );
        assert_eq!(
            Store::delete_pocket(&root, "Bad Id", 0).unwrap_err(),
            "pocket id is not valid"
        );
    }

    #[test]
    fn a_full_trash_refuses_another_delete_and_leaves_the_pocket() {
        let root = temp_dir("full");
        Store::create_pocket(&root, "lab", "", "", &ALL).unwrap();
        let trash = root.join("pockets/.trash");
        fs::create_dir_all(&trash).unwrap();
        for i in 0..MAX_TRASH_ENTRIES {
            fs::create_dir(trash.join(format!("old{i}-20200101T0000{i:02}Z"))).unwrap();
        }
        assert_eq!(trash_entries(&root).unwrap().len(), MAX_TRASH_ENTRIES);
        let error = Store::delete_pocket(&root, "lab", 0).unwrap_err();
        assert_eq!(error, "trash is full (16 entries)");
        assert_eq!(classify(&error), ErrorKind::LimitReached);
        assert!(
            root.join("pockets/lab/memory.redb").is_file(),
            "the pocket must stay"
        );
    }

    const ALL: [&str; 3] = ["topic", "fact", "claim"];

    #[test]
    fn delete_refuses_a_link_where_a_folder_should_be_and_writes_nothing_through_it() {
        let elsewhere = temp_dir("elsewhere");
        // a link in place of the pocket
        let root = temp_dir("dlink1");
        fs::create_dir_all(root.join("pockets")).unwrap();
        link(&root.join("pockets").join("lab"), &elsewhere);
        assert_eq!(
            Store::delete_pocket(&root, "lab", 0).unwrap_err(),
            "the pockets folder is not a plain folder"
        );
        // a link in place of the trash
        let root2 = temp_dir("dlink2");
        Store::create_pocket(&root2, "lab", "", "", &ALL).unwrap();
        link(&root2.join("pockets").join(".trash"), &elsewhere);
        let error = Store::delete_pocket(&root2, "lab", 0).unwrap_err();
        assert_eq!(
            error,
            "create data dir: the pockets trash folder cannot be used"
        );
        assert_eq!(classify(&error), ErrorKind::DataFolder);
        assert!(
            root2.join("pockets/lab/memory.redb").is_file(),
            "the pocket stays when the trash cannot be used"
        );
        // a link in place of pockets/
        let root3 = temp_dir("dlink3");
        link(&root3.join("pockets"), &elsewhere);
        assert_eq!(
            Store::delete_pocket(&root3, "lab", 0).unwrap_err(),
            "the pockets folder is not a plain folder"
        );
        assert_eq!(
            fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "something was written through a link"
        );
    }

    #[test]
    fn a_delete_waits_for_the_admin_lock_and_a_held_pocket_lock_is_busy_not_deleted() {
        let root = temp_dir("busy");
        Store::create_pocket(&root, "lab", "", "", &ALL).unwrap();
        let held = OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join("pockets/lab/store.lock"))
            .unwrap();
        held.try_lock().unwrap();
        let error = Store::delete_pocket(&root, "lab", 0).unwrap_err();
        assert_eq!(classify(&error), ErrorKind::Busy, "{error}");
        assert!(root.join("pockets/lab/memory.redb").is_file());
        held.unlock().unwrap();
        drop(held);
        assert!(Store::delete_pocket(&root, "lab", 0).is_ok());
    }

    #[test]
    fn nodes_of_a_custom_form_are_written_through_the_callers_check_and_only_in_a_pocket_that_has_the_form(
    ) {
        let root = temp_dir("custom");
        let memory = Store::open(&root).unwrap();
        let form = custom("decision");
        // The Memory Pocket never takes a custom form.
        assert_eq!(
            memory
                .remember_custom(form, |_| Ok(parts("t", vec![])))
                .unwrap_err(),
            "form is not attached to this pocket"
        );
        Store::create_pocket(&root, "lab", "", "", &["decision"]).unwrap();
        Store::create_pocket(&root, "bare", "", "", &["topic"]).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        let (bare, _) = Store::open_pocket(&root, "bare").unwrap();
        assert_eq!(
            bare.remember_custom(form, |_| Ok(parts("t", vec![])))
                .unwrap_err(),
            "form is not attached to this pocket"
        );
        // A built-in form is refused here (it has its own path).
        assert_eq!(
            lab.remember_custom(Form::Topic, |_| Ok(parts("t", vec![])))
                .unwrap_err(),
            "form is not attached to this pocket"
        );
        // The caller's refusal comes back unchanged and nothing is stored.
        assert_eq!(
            lab.remember_custom(form, |_| Err("nope".into()))
                .unwrap_err(),
            "nope"
        );
        assert_eq!(lab.load_all_nodes().unwrap().len(), 0);
        // The closure sees the pocket's own nodes only.
        let first = lab
            .remember_custom(form, |lookup| {
                assert!(lookup(1).is_none());
                Ok(parts("first", vec![]))
            })
            .unwrap();
        assert_eq!(
            (first.id, first.form_version, first.pocket.as_str()),
            (1, 3, "lab")
        );
        let edge = memb_core::Edge {
            to: 1,
            label: "follows".into(),
            dir: memb_core::EdgeDir::Out,
        };
        let second = lab
            .remember_custom(form, |lookup| {
                assert_eq!(lookup(1), Some(("decision".to_string(), true)));
                Ok(parts("second", vec![edge.clone()]))
            })
            .unwrap();
        assert_eq!(second.edges, vec![edge.clone()]);
        // Stored with the form name and without the derived copies older programs read.
        let raw: Vec<(u64, serde_json::Value)> = lab
            .with_db(|db| {
                let r = db.begin_read().map_err(|e| e.to_string())?;
                let t = r
                    .open_table(crate::NODES_TABLE)
                    .map_err(|e| e.to_string())?;
                let mut out = vec![];
                for row in redb::ReadableTable::iter(&t).map_err(|e| e.to_string())? {
                    let (k, v) = row.map_err(|e| e.to_string())?;
                    out.push((k.value(), serde_json::from_slice(v.value()).unwrap()));
                }
                Ok(out)
            })
            .unwrap();
        for (_, v) in &raw {
            assert_eq!(v["form"], "decision");
            assert!(v.get("kind").is_none() && v.get("parents").is_none(), "{v}");
            assert_eq!(v["pocket"], "lab");
        }
        // They read back through the ordinary reader.
        assert_eq!(lab.inspect(2).unwrap().unwrap().form, form);
        // update_custom replaces the checked parts; a ordinary update path is not used for them.
        let updated = lab
            .update_custom(2, |before, _| {
                assert_eq!(before.title, "second");
                Ok(parts("second, renamed", before.edges.clone()))
            })
            .unwrap();
        assert_eq!(
            (updated.title.as_str(), updated.edges.len()),
            ("second, renamed", 1)
        );
        assert_eq!(
            memory
                .update_custom(1, |_, _| Ok(parts("x", vec![])))
                .unwrap_err(),
            "form is not attached to this pocket"
        );
        // A built-in node in a pocket cannot be changed through update_custom.
        let t = lab.remember(topic("built-in"));
        assert_eq!(
            t.unwrap_err(),
            "form is not attached to this pocket",
            "topic is not attached to lab"
        );
        // Retract: a node with dependents is refused, force_cascade removes the edges to it.
        let error = lab.retract(1, None, false).unwrap_err();
        assert_eq!(
            error,
            "node 1 has 1 dependent node(s); pass force_cascade=true"
        );
        assert_eq!(classify(&error), ErrorKind::Invalid);
        assert_eq!(
            lab.retract(1, Some(5), true).unwrap_err(),
            "migrate_to_topic_id applies to topic nodes only"
        );
        lab.retract(1, None, true).unwrap();
        let after = lab.load_all_nodes().unwrap();
        assert_eq!(after[&1].status, NodeStatus::Retracted);
        assert!(after[&2].edges.is_empty() && after[&2].status == NodeStatus::Active);
        // supersede does not apply to a custom node.
        let d = Draft {
            title: "n".into(),
            desc: "d".into(),
            form,
            edges: vec![EdgeSpec::to(2)],
            properties: BTreeMap::new(),
        };
        assert_eq!(
            lab.supersede(2, d).unwrap_err(),
            "a custom form is checked against its definition"
        );
        // Switched off and read-only apply to custom writes too.
        Store::update_pocket_meta(&root, "lab", |m| m.mode = PocketMode::ReadOnly).unwrap();
        assert_eq!(
            lab.remember_custom(form, |_| Ok(parts("x", vec![])))
                .unwrap_err(),
            "pocket is read-only"
        );
        assert_eq!(
            lab.update_custom(2, |b, _| Ok(parts("x", b.edges.clone())))
                .unwrap_err(),
            "pocket is read-only"
        );
    }

    #[test]
    fn form_use_sees_attached_forms_nodes_and_the_trash() {
        let root = temp_dir("formuse");
        let form = custom("decision");
        assert_eq!(
            Store::form_use(&root, "decision").unwrap(),
            None,
            "no pockets, no use"
        );
        Store::create_pocket(&root, "lab", "", "", &["decision"]).unwrap();
        assert_eq!(
            Store::form_use(&root, "decision").unwrap(),
            Some(FormUse::Attached {
                pocket: "lab".into(),
                trashed: false
            })
        );
        assert_eq!(Store::form_use(&root, "other").unwrap(), None);
        // Detach while empty works; with a node the checked update refuses.
        let meta = Store::update_pocket_checked(&root, "lab", |m, usage| {
            assert_eq!(usage.total, 0);
            m.attached.clear();
            Ok(())
        })
        .unwrap();
        assert!(meta.attached.is_empty());
        assert_eq!(Store::form_use(&root, "decision").unwrap(), None);
        Store::update_pocket_checked(&root, "lab", |m, _| {
            m.attached.push("decision".into());
            Ok(())
        })
        .unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        lab.remember_custom(form, |_| Ok(parts("n", vec![])))
            .unwrap();
        let refused = Store::update_pocket_checked(&root, "lab", |m, usage| {
            assert_eq!(
                (
                    usage.total,
                    usage.active,
                    usage.by_form.get("decision").copied()
                ),
                (1, 1, Some(1))
            );
            if usage.by_form.contains_key("decision") {
                return Err("pocket still holds nodes of that form".into());
            }
            m.attached.clear();
            Ok(())
        });
        assert_eq!(
            refused.unwrap_err(),
            "pocket still holds nodes of that form"
        );
        assert_eq!(
            lab.pocket_meta().unwrap().unwrap().attached,
            vec!["decision".to_string()],
            "a refused change writes nothing"
        );
        // The id and schema cannot be changed through the checked update either.
        assert!(Store::update_pocket_checked(&root, "lab", |m, _| {
            m.id = "other".into();
            Ok(())
        })
        .is_err());
        assert!(Store::update_pocket_checked(&root, "lab", |m, _| {
            m.attached = vec!["Bad Name".into()];
            Ok(())
        })
        .is_err());
        assert!(Store::update_pocket_checked(&root, "lab", |m, _| {
            m.attached = (0..33).map(|i| format!("f{i}")).collect();
            Ok(())
        })
        .is_err());
        // Trashing the pocket keeps the form in use.
        Store::delete_pocket(&root, "lab", 1).unwrap();
        let used = Store::form_use(&root, "decision").unwrap();
        assert!(
            matches!(used, Some(FormUse::Attached { trashed: true, .. })),
            "{used:?}"
        );
    }

    #[test]
    fn a_custom_node_is_superseded_by_a_node_of_the_same_form() {
        let root = temp_dir("supersede");
        let form = custom("decision");
        Store::create_pocket(&root, "lab", "", "", &["decision"]).unwrap();
        let (lab, _) = Store::open_pocket(&root, "lab").unwrap();
        let first = lab
            .remember_custom(form, |_| Ok(parts("first", vec![])))
            .unwrap();
        let second = lab
            .supersede_custom(first.id, |before, lookup| {
                assert_eq!(before.id, first.id);
                // the node being replaced is not a valid target for its replacement
                assert_eq!(lookup(first.id), Some(("decision".to_string(), false)));
                Ok(parts("second", vec![]))
            })
            .unwrap();
        assert_eq!(
            (second.supersedes, second.form, second.status),
            (Some(first.id), form, NodeStatus::Active)
        );
        let all = lab.load_all_nodes().unwrap();
        assert_eq!(all[&first.id].status, NodeStatus::Superseded);
        // a superseded node cannot be superseded again; a missing one is not found
        assert_eq!(
            lab.supersede_custom(first.id, |_, _| Ok(parts("x", vec![])))
                .unwrap_err(),
            "cannot supersede non-active node"
        );
        assert_eq!(
            lab.supersede_custom(99, |_, _| Ok(parts("x", vec![])))
                .unwrap_err(),
            "node 99 not found"
        );
        // the caller's refusal comes back and nothing is written
        assert_eq!(
            lab.supersede_custom(second.id, |_, _| Err("nope".into()))
                .unwrap_err(),
            "nope"
        );
        assert_eq!(lab.load_all_nodes().unwrap().len(), 2);
        // the Memory Pocket has none, and read-only refuses
        let memory = Store::open(&root).unwrap();
        assert_eq!(
            memory
                .supersede_custom(1, |_, _| Ok(parts("x", vec![])))
                .unwrap_err(),
            "form is not attached to this pocket"
        );
        Store::update_pocket_meta(&root, "lab", |m| m.mode = PocketMode::ReadOnly).unwrap();
        assert_eq!(
            lab.supersede_custom(second.id, |_, _| Ok(parts("x", vec![])))
                .unwrap_err(),
            "pocket is read-only"
        );
    }
}
