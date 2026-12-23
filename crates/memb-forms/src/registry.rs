//! The global registry of custom forms, `<data>/forms/forms.redb` (design section 5).
//!
//! - `forms_v1`: `name@<5-digit version>` to the canonical definition bytes, immutable once written.
//! - `form_state_v1`: `name` to `{latest, retired, created_ms, updated_ms}`.
//! - `meta_v1`: `schema` to the registry schema number.
//!
//! The built-in forms are entries the program supplies and never stores; every write refuses them.
//! A read never creates anything: with no registry file there are only the built-ins. Every access
//! holds `<data>/forms/store.lock` (the same 3-second OS lock as a store). Replies are fixed
//! sentences that name forms, never a path or a definition body.

use crate::builtin::{builtin_form, builtin_forms, is_reserved_form_name};
use crate::def::FormDef;
use crate::evolve::additive_changes;
use crate::{MAX_CUSTOM_FORMS, MAX_DEFINITION_BYTES, MAX_FORM_VERSIONS};
use redb::{Database, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FORMS: TableDefinition<&str, &[u8]> = TableDefinition::new("forms_v1");
const STATE: TableDefinition<&str, &[u8]> = TableDefinition::new("form_state_v1");
const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta_v1");
/// The registry schema this program reads and writes.
pub const REGISTRY_SCHEMA: u32 = 1;
const FILE_NAME: &str = "forms.redb";
const LOCK_NAME: &str = "store.lock";

const BUSY: &str = "form registry is busy; try again";
const DAMAGED: &str = "form registry is damaged";
const NOT_PLAIN: &str = "the forms folder is not a plain folder";
const UNREADABLE: &str = "form registry could not be opened";
const BUILTIN: &str = "built-in forms cannot be changed";

/// Limits the user may lower in config (P4 wires the keys); never above the ceilings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub forms: usize,
    pub versions: u32,
    pub definition_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            forms: MAX_CUSTOM_FORMS,
            versions: MAX_FORM_VERSIONS,
            definition_bytes: MAX_DEFINITION_BYTES,
        }
    }
}

impl Limits {
    fn clamped(self) -> Self {
        Limits {
            forms: self.forms.clamp(1, MAX_CUSTOM_FORMS),
            versions: self.versions.clamp(1, MAX_FORM_VERSIONS),
            definition_bytes: self.definition_bytes.clamp(1, MAX_DEFINITION_BYTES),
        }
    }
}

/// One version of a form, built in or stored.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredForm {
    pub def: FormDef,
    pub version: u32,
    pub builtin: bool,
    pub retired: bool,
    pub created_ms: u64,
}

/// One line of the form list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FormInfo {
    pub name: String,
    pub version: u32,
    pub builtin: bool,
    pub retired: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FormState {
    latest: u32,
    retired: bool,
    created_ms: u64,
    updated_ms: u64,
}

struct LockGuard {
    file: File,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn key(name: &str, version: u32) -> String {
    format!("{name}@{version:05}")
}

fn damaged<E>(_: E) -> String {
    DAMAGED.to_string()
}

pub struct Registry {
    dir: PathBuf,
    limits: Limits,
}

impl Registry {
    /// The registry of the data folder `data_dir` (which must be an absolute path). Nothing is
    /// opened or created until a call needs it.
    pub fn at(data_dir: &Path) -> Result<Self, String> {
        if !data_dir.is_absolute() {
            return Err("MEMB_DATA_DIR must be an absolute path".into());
        }
        Ok(Registry {
            dir: data_dir.join("forms"),
            limits: Limits::default(),
        })
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits.clamped();
        self
    }

    fn file(&self) -> PathBuf {
        self.dir.join(FILE_NAME)
    }

    /// Whether the forms folder exists as a plain folder. A link or junction there is refused,
    /// never followed.
    fn folder_present(&self) -> Result<bool, String> {
        match fs::symlink_metadata(&self.dir) {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() || is_reparse_point(&m) => {
                Err(NOT_PLAIN.into())
            }
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(UNREADABLE.into()),
        }
    }

    fn lock(&self) -> Result<LockGuard, String> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.dir.join(LOCK_NAME))
            .map_err(|_| UNREADABLE.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(LockGuard { file }),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                Err(TryLockError::WouldBlock) => return Err(BUSY.into()),
                Err(TryLockError::Error(_)) => return Err(UNREADABLE.into()),
            }
        }
    }

    /// Runs `f` on the registry database for reading, or returns `None` when there is no
    /// registry yet. Never creates the folder or the file.
    fn read<T>(&self, f: impl FnOnce(&Database) -> Result<T, String>) -> Result<Option<T>, String> {
        if !self.folder_present()? {
            return Ok(None);
        }
        let _lock = self.lock()?;
        if !self.file().exists() {
            return Ok(None);
        }
        let db = Database::open(self.file()).map_err(|e| match e {
            redb::DatabaseError::DatabaseAlreadyOpen => BUSY.to_string(),
            _ => DAMAGED.to_string(),
        })?;
        check_schema(&db)?;
        f(&db).map(Some)
    }

    /// Copies the registry file while nothing can write to it. False: there is none yet.
    pub fn copy_file_to(&self, dest: &Path) -> Result<bool, String> {
        if !self.folder_present()? {
            return Ok(false);
        }
        let _lock = self.lock()?;
        if !self.file().exists() {
            return Ok(false);
        }
        fs::copy(self.file(), dest)
            .map(|_| true)
            .map_err(|_| UNREADABLE.to_string())
    }

    /// Runs `f` on the registry database for writing, creating the folder and file if needed.
    /// The data folder itself must already exist.
    fn write<T>(&self, f: impl FnOnce(&Database) -> Result<T, String>) -> Result<T, String> {
        if !self.folder_present()? {
            let parent = self.dir.parent().ok_or(UNREADABLE)?;
            if !parent.is_dir() {
                return Err("memb data folder does not exist".into());
            }
            fs::create_dir(&self.dir).map_err(|_| UNREADABLE.to_string())?;
        }
        let _lock = self.lock()?;
        let fresh = !self.file().exists();
        let db = Database::create(self.file()).map_err(|e| match e {
            redb::DatabaseError::DatabaseAlreadyOpen => BUSY.to_string(),
            _ => DAMAGED.to_string(),
        })?;
        if fresh {
            let w = db.begin_write().map_err(damaged)?;
            {
                let mut meta = w.open_table(META).map_err(damaged)?;
                meta.insert("schema", REGISTRY_SCHEMA.to_le_bytes().as_slice())
                    .map_err(damaged)?;
                w.open_table(FORMS).map_err(damaged)?;
                w.open_table(STATE).map_err(damaged)?;
            }
            w.commit().map_err(damaged)?;
        }
        check_schema(&db)?;
        f(&db)
    }

    /// Every form: the built-ins first, then the stored forms by name, each at its latest version.
    pub fn list(&self) -> Result<Vec<FormInfo>, String> {
        let mut out: Vec<FormInfo> = builtin_forms()
            .iter()
            .map(|d| FormInfo {
                name: d.name.clone(),
                version: 1,
                builtin: true,
                retired: false,
            })
            .collect();
        let stored = self.read(|db| {
            let r = db.begin_read().map_err(damaged)?;
            let states = r.open_table(STATE).map_err(damaged)?;
            let mut v = Vec::new();
            for item in states.iter().map_err(damaged)? {
                let (k, s) = item.map_err(damaged)?;
                let s: FormState = serde_json::from_slice(s.value()).map_err(damaged)?;
                v.push(FormInfo {
                    name: k.value().to_string(),
                    version: s.latest,
                    builtin: false,
                    retired: s.retired,
                });
            }
            Ok(v)
        })?;
        out.extend(stored.unwrap_or_default());
        Ok(out)
    }

    /// Every form with its definition, in the order of `list`.
    pub fn all(&self) -> Result<Vec<StoredForm>, String> {
        let mut out: Vec<StoredForm> = builtin_forms().iter().map(builtin_entry).collect();
        let names: Vec<String> = self
            .list()?
            .into_iter()
            .filter(|f| !f.builtin)
            .map(|f| f.name)
            .collect();
        let stored = self.read(|db| {
            names
                .iter()
                .filter_map(|n| load(db, n, None).transpose())
                .collect::<Result<Vec<_>, _>>()
        })?;
        out.extend(stored.unwrap_or_default());
        Ok(out)
    }

    /// A form at its latest version.
    pub fn get(&self, name: &str) -> Result<Option<StoredForm>, String> {
        if let Some(def) = builtin_form(name) {
            return Ok(Some(builtin_entry(def)));
        }
        Ok(self.read(|db| load(db, name, None))?.flatten())
    }

    /// One version of a form (the version a node records in `form_version`).
    pub fn get_version(&self, name: &str, version: u32) -> Result<Option<StoredForm>, String> {
        if let Some(def) = builtin_form(name) {
            return Ok((version == 1).then(|| builtin_entry(def)));
        }
        Ok(self.read(|db| load(db, name, Some(version)))?.flatten())
    }

    /// Stores a new custom form at version 1.
    pub fn define(&self, def: &FormDef) -> Result<StoredForm, String> {
        def.check().map_err(|e| e.0)?;
        self.check_size(def)?;
        let limits = self.limits;
        self.write(|db| {
            let w = db.begin_write().map_err(damaged)?;
            let stored = {
                let mut forms = w.open_table(FORMS).map_err(damaged)?;
                let mut states = w.open_table(STATE).map_err(damaged)?;
                if states.get(def.name.as_str()).map_err(damaged)?.is_some() {
                    return Err(format!("form \"{}\" already exists", def.name));
                }
                if states.len().map_err(damaged)? as usize >= limits.forms {
                    return Err(format!(
                        "form registry is full ({} custom forms)",
                        limits.forms
                    ));
                }
                check_targets(&states, def)?;
                let ts = now_ms();
                forms
                    .insert(key(&def.name, 1).as_str(), def.canonical_bytes().as_slice())
                    .map_err(damaged)?;
                let state = FormState {
                    latest: 1,
                    retired: false,
                    created_ms: ts,
                    updated_ms: ts,
                };
                states
                    .insert(
                        def.name.as_str(),
                        serde_json::to_vec(&state).map_err(damaged)?.as_slice(),
                    )
                    .map_err(damaged)?;
                StoredForm {
                    def: def.clone(),
                    version: 1,
                    builtin: false,
                    retired: false,
                    created_ms: ts,
                }
            };
            w.commit().map_err(damaged)?;
            Ok(stored)
        })
    }

    /// Stores the next version of a custom form, if every change is additive. Returns the new
    /// version and the list of changes.
    pub fn update(&self, def: &FormDef) -> Result<(StoredForm, Vec<String>), String> {
        def.check().map_err(|e| e.0)?;
        self.check_size(def)?;
        let limits = self.limits;
        self.write(|db| {
            let w = db.begin_write().map_err(damaged)?;
            let out = {
                let mut forms = w.open_table(FORMS).map_err(damaged)?;
                let mut states = w.open_table(STATE).map_err(damaged)?;
                let mut state: FormState = match states.get(def.name.as_str()).map_err(damaged)? {
                    Some(s) => serde_json::from_slice(s.value()).map_err(damaged)?,
                    None => return Err(format!("form \"{}\" not found", def.name)),
                };
                let old = read_def(&forms, &def.name, state.latest)?.ok_or(DAMAGED)?;
                let changes = additive_changes(&old, def).map_err(|e| e.0)?;
                if changes.is_empty() {
                    return Err("form update changes nothing".into());
                }
                if state.latest >= limits.versions {
                    return Err(format!(
                        "form \"{}\" reached its version limit ({})",
                        def.name, limits.versions
                    ));
                }
                check_targets(&states, def)?;
                let ts = now_ms();
                state.latest += 1;
                state.updated_ms = ts;
                forms
                    .insert(
                        key(&def.name, state.latest).as_str(),
                        def.canonical_bytes().as_slice(),
                    )
                    .map_err(damaged)?;
                states
                    .insert(
                        def.name.as_str(),
                        serde_json::to_vec(&state).map_err(damaged)?.as_slice(),
                    )
                    .map_err(damaged)?;
                (
                    StoredForm {
                        def: def.clone(),
                        version: state.latest,
                        builtin: false,
                        retired: state.retired,
                        created_ms: ts,
                    },
                    changes,
                )
            };
            w.commit().map_err(damaged)?;
            Ok(out)
        })
    }

    /// Retires a custom form (no new nodes of it) or brings it back. True when the state changed.
    pub fn set_retired(&self, name: &str, retired: bool) -> Result<bool, String> {
        if is_reserved_form_name(name) {
            return Err(BUILTIN.into());
        }
        let missing = || format!("form \"{name}\" not found");
        if !self.folder_present()? || !self.file().exists() {
            return Err(missing());
        }
        self.write(|db| {
            let w = db.begin_write().map_err(damaged)?;
            let changed = {
                let mut states = w.open_table(STATE).map_err(damaged)?;
                let mut state: FormState = match states.get(name).map_err(damaged)? {
                    Some(s) => serde_json::from_slice(s.value()).map_err(damaged)?,
                    None => return Err(missing()),
                };
                if state.retired == retired {
                    false
                } else {
                    state.retired = retired;
                    state.updated_ms = now_ms();
                    states
                        .insert(
                            name,
                            serde_json::to_vec(&state).map_err(damaged)?.as_slice(),
                        )
                        .map_err(damaged)?;
                    true
                }
            };
            w.commit().map_err(damaged)?;
            Ok(changed)
        })
    }

    /// Removes a custom form and all its versions. Refused for a built-in, for a form another form
    /// names as an edge target, and whenever `in_use` gives a reason (P3 passes the scan of every
    /// pocket, trash included). Returns how many versions were removed.
    pub fn delete(
        &self,
        name: &str,
        in_use: impl FnOnce(&str) -> Result<Option<String>, String>,
    ) -> Result<u32, String> {
        if is_reserved_form_name(name) {
            return Err(BUILTIN.into());
        }
        let missing = || format!("form \"{name}\" not found");
        if !self.folder_present()? || !self.file().exists() {
            return Err(missing());
        }
        self.write(|db| {
            let w = db.begin_write().map_err(damaged)?;
            let removed = {
                let mut forms = w.open_table(FORMS).map_err(damaged)?;
                let mut states = w.open_table(STATE).map_err(damaged)?;
                let state: FormState = match states.get(name).map_err(damaged)? {
                    Some(s) => serde_json::from_slice(s.value()).map_err(damaged)?,
                    None => return Err(missing()),
                };
                // Versions only ever add target forms, so each form's latest version names all
                // the targets it ever had.
                let mut others = Vec::new();
                for item in states.iter().map_err(damaged)? {
                    let (k, s) = item.map_err(damaged)?;
                    let s: FormState = serde_json::from_slice(s.value()).map_err(damaged)?;
                    others.push((k.value().to_string(), s.latest));
                }
                for (other, latest) in others.iter().filter(|(o, _)| o != name) {
                    let def = read_def(&forms, other, *latest)?.ok_or(DAMAGED)?;
                    if def.target_forms().contains(&name) {
                        return Err(format!(
                            "form \"{name}\" is an edge target of form \"{other}\""
                        ));
                    }
                }
                if let Some(reason) = in_use(name)? {
                    return Err(reason);
                }
                for v in 1..=state.latest {
                    forms.remove(key(name, v).as_str()).map_err(damaged)?;
                }
                states.remove(name).map_err(damaged)?;
                state.latest
            };
            w.commit().map_err(damaged)?;
            Ok(removed)
        })
    }

    fn check_size(&self, def: &FormDef) -> Result<(), String> {
        if def.canonical_bytes().len() > self.limits.definition_bytes {
            return Err(format!(
                "a form definition is at most {} bytes",
                self.limits.definition_bytes
            ));
        }
        Ok(())
    }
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

fn builtin_entry(def: &FormDef) -> StoredForm {
    StoredForm {
        def: def.clone(),
        version: 1,
        builtin: true,
        retired: false,
        created_ms: 0,
    }
}

fn check_schema(db: &Database) -> Result<(), String> {
    let r = db.begin_read().map_err(damaged)?;
    let meta = r.open_table(META).map_err(damaged)?;
    let v = meta.get("schema").map_err(damaged)?.ok_or(DAMAGED)?;
    let n = u32::from_le_bytes(v.value().try_into().map_err(damaged)?);
    if n > REGISTRY_SCHEMA {
        return Err("form registry was written by a newer memb".into());
    }
    if n != REGISTRY_SCHEMA {
        return Err(DAMAGED.into());
    }
    Ok(())
}

/// Reads one stored version and checks it is intact: it parses, passes the custom-form rules,
/// carries its own name, and its bytes are canonical (a hand edit shows up here).
fn read_def(
    forms: &impl ReadableTable<&'static str, &'static [u8]>,
    name: &str,
    version: u32,
) -> Result<Option<FormDef>, String> {
    let Some(bytes) = forms.get(key(name, version).as_str()).map_err(damaged)? else {
        return Ok(None);
    };
    let bytes = bytes.value().to_vec();
    let def: FormDef = serde_json::from_slice(&bytes).map_err(damaged)?;
    if def.name != name || def.check().is_err() || def.canonical_bytes() != bytes {
        return Err(DAMAGED.into());
    }
    Ok(Some(def))
}

fn load(db: &Database, name: &str, version: Option<u32>) -> Result<Option<StoredForm>, String> {
    let r = db.begin_read().map_err(damaged)?;
    let states = r.open_table(STATE).map_err(damaged)?;
    let forms = r.open_table(FORMS).map_err(damaged)?;
    let Some(state) = states.get(name).map_err(damaged)? else {
        return Ok(None);
    };
    let state: FormState = serde_json::from_slice(state.value()).map_err(damaged)?;
    let version = version.unwrap_or(state.latest);
    if version == 0 || version > state.latest {
        return Ok(None);
    }
    let def = read_def(&forms, name, version)?.ok_or(DAMAGED)?;
    Ok(Some(StoredForm {
        def,
        version,
        builtin: false,
        retired: state.retired,
        created_ms: state.created_ms,
    }))
}

/// Every target form a definition names exists: a built-in, a stored form, or the form itself.
fn check_targets(
    states: &impl ReadableTable<&'static str, &'static [u8]>,
    def: &FormDef,
) -> Result<(), String> {
    for t in def.target_forms() {
        if builtin_form(t).is_none() && states.get(t).map_err(damaged)?.is_none() {
            return Err(format!(
                "form \"{}\" names unknown target form \"{t}\"",
                def.name
            ));
        }
    }
    Ok(())
}
