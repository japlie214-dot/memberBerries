//! `memb export`, `memb import` and `memb backup` (0.62.0), and the weekly backup of the daemon.
//!
//! An export is one pocket as readable JSON, without conversations. A backup is a `.tar.gz` with
//! the store file of every pocket, the forms and config.toml. Both go back with `memb import`: by
//! default what is newer wins node by node (delta), with `--replace` the file wins.
use crate::{config::Config, switches::Switches};
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use memb_forms::{FormDef, Registry};
use memb_store::{
    parse_stamp, pocket_ids, pocket_with_identity, utc_stamp, ImportMode, ImportReport, Snapshot,
    Store, MEMORY_POCKET,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const EXPORT_USAGE: &str = "Usage: memb export [<pocket id>] --out <new file.json>";
pub const IMPORT_USAGE: &str = "Usage: memb import <export.json, backup.tar.gz or the name of a backup> [--pocket <id in the backup>] [--into <pocket id here>] [--replace] [--dry-run] [--yes]";
pub const BACKUP_USAGE: &str = "Usage: memb backup now | list | github setup <owner/repository> | github upload [<backup name>] | github list | github get <backup name> | github off";

const EXT: &str = ".tar.gz";
const FORMAT: &str = "memb-backup";
const VERSION: u32 = 1;
const DAY_MS: u64 = 24 * 3600 * 1000;
/// Copies memb makes before an import; only the newest are kept.
const KEEP_BEFORE_IMPORT: usize = 5;
const MAX_EXPORT_BYTES: u64 = 1 << 30;
const MAX_FILE_BYTES: u64 = 8 << 30;
const MAX_MANIFEST_BYTES: u64 = 1 << 20;

type Out<T> = Result<T, String>;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn say<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{what}: {e}")
}

/// Why a backup was made; it is part of its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Auto,
    Manual,
    BeforeImport,
}

impl Reason {
    const ALL: [Reason; 3] = [Reason::Auto, Reason::Manual, Reason::BeforeImport];

    fn word(self) -> &'static str {
        match self {
            Reason::Auto => "auto",
            Reason::Manual => "manual",
            Reason::BeforeImport => "before-import",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub reason: Reason,
    pub made_ms: u64,
    pub bytes: u64,
}

/// Where backups go: `backup.dir`, or a `backups` folder beside the data folder.
pub fn folder(root: &Path, cfg: &Config) -> Out<PathBuf> {
    if let Some(dir) = &cfg.backup.dir {
        return crate::config::expand_path(dir, "backup.dir");
    }
    // The usual layout is `.memberBerries\data`; a data folder of another name keeps to itself.
    Ok(match root.parent() {
        Some(home) if root.file_name().is_some_and(|n| n == "data") => home.join("backups"),
        _ => root.join("backups"),
    })
}

/// Why and when the backup of this name was made; `None` for any other file.
pub fn read_name(name: &str) -> Option<(Reason, u64)> {
    let rest = name.strip_prefix("memb-")?.strip_suffix(EXT)?;
    Reason::ALL.into_iter().find_map(|r| {
        let stamp = rest.strip_prefix(r.word())?.strip_prefix('-')?;
        Some((r, parse_stamp(stamp)?))
    })
}

/// The backups in `dir`, newest first. Other files are not memb's business and are left out.
pub fn entries(dir: &Path) -> Out<Vec<Entry>> {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("the backup folder cannot be read: {e}")),
    };
    let mut found = Vec::new();
    for file in read.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let Some((reason, made_ms)) = read_name(&name) else {
            continue;
        };
        if let Ok(meta) = fs::symlink_metadata(file.path()).map(|m| (m.is_file(), m.len())) {
            if meta.0 {
                found.push(Entry {
                    path: file.path(),
                    name,
                    reason,
                    made_ms,
                    bytes: meta.1,
                });
            }
        }
    }
    found.sort_by(|a, b| (b.made_ms, &b.name).cmp(&(a.made_ms, &a.name)));
    Ok(found)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Packed {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackedPocket {
    id: String,
    nodes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    memb: String,
    made_ms: u64,
    files: Vec<Packed>,
    pockets: Vec<PackedPocket>,
    /// Pockets that could not be read when the backup was made.
    #[serde(default)]
    skipped: Vec<String>,
}

/// A folder inside the data folder for the time of one command. The store files in it hold private
/// text, so it goes when the command ends, and one that a crash left goes the next time.
pub struct Work(PathBuf);

const WORK: &str = ".transfer-";

impl Work {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn new(root: &Path) -> Out<Work> {
        for old in fs::read_dir(root).into_iter().flatten().flatten() {
            let name = old.file_name().to_string_lossy().into_owned();
            let age = old
                .metadata()
                .ok()
                .filter(|m| m.is_dir() && !m.file_type().is_symlink())
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok());
            if name.starts_with(WORK) && age.is_some_and(|a| a > Duration::from_secs(24 * 3600)) {
                let _ = fs::remove_dir_all(old.path());
            }
        }
        for n in 0..100 {
            let dir = root.join(format!("{WORK}{}-{}-{n}", std::process::id(), now_ms()));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Work(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("no work folder: {e}")),
            }
        }
        Err("no work folder".into())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Copies at most `limit` bytes; gives the length and the SHA-256.
fn copy_hashed(from: &mut dyn Read, to: &mut dyn Write, limit: u64) -> io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok((total, hex(&hash.finalize())));
        }
        total += n as u64;
        if total > limit {
            return Err(io::Error::other("larger than it says"));
        }
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
    }
}

fn pocket_file(id: &str) -> String {
    if id == MEMORY_POCKET {
        "memory/memory.redb".into()
    } else {
        format!("pockets/{id}/memory.redb")
    }
}

/// The only paths a backup may hold; nothing else is ever unpacked.
fn is_known_path(path: &str) -> bool {
    path == "config.toml"
        || path == "forms/forms.redb"
        || path == pocket_file(MEMORY_POCKET)
        || path
            .strip_prefix("pockets/")
            .and_then(|p| p.strip_suffix("/memory.redb"))
            .is_some_and(|id| memb_store::check_pocket_id(id).is_ok())
}

#[derive(Debug)]
pub struct Made {
    pub path: PathBuf,
    pub bytes: u64,
    pub nodes: usize,
    pub pockets: usize,
    pub skipped: Vec<String>,
}

/// Makes one backup, reads it back, and only then gives it its name.
pub fn create(root: &Path, dir: &Path, reason: Reason) -> Out<Made> {
    fs::create_dir_all(dir).map_err(say("the backup folder cannot be made"))?;
    let named = |ms: u64| dir.join(format!("memb-{}-{}{EXT}", reason.word(), utc_stamp(ms)));
    let mut made_ms = now_ms();
    // The name holds the second it was made in: a second backup within it waits for the next one.
    for _ in 0..3 {
        if !named(made_ms).exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1001 - made_ms % 1000));
        made_ms = now_ms();
    }
    let path = named(made_ms);
    if path.exists() {
        return Err("a backup of this second exists already; try again".into());
    }
    let work = Work::new(root)?;
    let mut manifest = Manifest {
        format: FORMAT.into(),
        version: VERSION,
        memb: env!("CARGO_PKG_VERSION").into(),
        made_ms,
        files: Vec::new(),
        pockets: Vec::new(),
        skipped: Vec::new(),
    };
    let place = |name: &str| -> Out<PathBuf> {
        let to = work.0.join(name);
        let parent = to.parent().unwrap_or(&work.0);
        fs::create_dir_all(parent).map_err(say("no work folder"))?;
        Ok(to)
    };
    let mut ids = vec![MEMORY_POCKET.to_owned()];
    ids.extend(pocket_ids(root)?);
    for id in ids {
        let name = pocket_file(&id);
        let to = place(&name)?;
        let copied = (|| {
            let store = if id == MEMORY_POCKET {
                Store::open(root)?
            } else {
                Store::open_pocket(root, &id)?.0
            };
            store.copy_file_to(&to)?;
            Ok::<usize, String>(store.usage()?.total)
        })();
        match copied {
            Ok(nodes) => {
                manifest.pockets.push(PackedPocket { id, nodes });
                manifest.files.push(Packed {
                    path: name,
                    bytes: 0,
                    sha256: String::new(),
                });
            }
            // One damaged pocket must not stop the backup of the rest; the Memory Pocket must be in.
            Err(e) if id == MEMORY_POCKET => return Err(e),
            Err(_) => manifest.skipped.push(id),
        }
    }
    let forms = place("forms/forms.redb")?;
    if Registry::at(root)?.copy_file_to(&forms)? {
        manifest.files.push(Packed {
            path: "forms/forms.redb".into(),
            bytes: 0,
            sha256: String::new(),
        });
    }
    if root.join("config.toml").is_file() {
        fs::copy(root.join("config.toml"), place("config.toml")?)
            .map_err(say("config.toml cannot be copied"))?;
        manifest.files.push(Packed {
            path: "config.toml".into(),
            bytes: 0,
            sha256: String::new(),
        });
    }
    for f in &mut manifest.files {
        let mut from = File::open(work.0.join(&f.path)).map_err(say("the copy cannot be read"))?;
        (f.bytes, f.sha256) = copy_hashed(&mut from, &mut io::sink(), MAX_FILE_BYTES)
            .map_err(say("the copy cannot be read"))?;
    }

    let partial = dir.join(format!(
        "memb-{}-{}.partial",
        reason.word(),
        utc_stamp(made_ms)
    ));
    let written = (|| {
        write_archive(&partial, &work.0, &manifest).map_err(say("the backup cannot be written"))?;
        let check = Work::new(root)?;
        let read = unpack(&partial, &check.0)?;
        for p in &read.pockets {
            let held = open_packed(&check.0, &p.id)?.usage()?.total;
            // A write may fall between the copy and the count; a copy is never far behind.
            if held == 0 && p.nodes > 0 {
                return Err(format!("the backup of pocket {} is empty", p.id));
            }
        }
        fs::rename(&partial, &path).map_err(say("the backup cannot be named"))
    })();
    if let Err(e) = written {
        let _ = fs::remove_file(&partial);
        return Err(e);
    }
    Ok(Made {
        bytes: fs::metadata(&path).map_or(0, |m| m.len()),
        path,
        nodes: manifest.pockets.iter().map(|p| p.nodes).sum(),
        pockets: manifest.pockets.len(),
        skipped: manifest.skipped,
    })
}

fn write_archive(to: &Path, from: &Path, manifest: &Manifest) -> io::Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(to)?;
    let mut tar = tar::Builder::new(GzEncoder::new(file, Compression::default()));
    let entry = |name: &str, bytes: u64| -> io::Result<tar::Header> {
        let mut h = tar::Header::new_gnu();
        h.set_path(name)?;
        h.set_size(bytes);
        h.set_mode(0o600);
        h.set_mtime(manifest.made_ms / 1000);
        h.set_cksum();
        Ok(h)
    };
    let list = serde_json::to_vec_pretty(manifest)?;
    tar.append(&entry("manifest.json", list.len() as u64)?, list.as_slice())?;
    for f in &manifest.files {
        tar.append(&entry(&f.path, f.bytes)?, File::open(from.join(&f.path))?)?;
    }
    let file = tar.into_inner()?.finish()?;
    file.sync_all()
}

/// Unpacks a backup into `to`. The file is not trusted: only known paths that its list names, at
/// their listed size and hash, and every one of them.
fn unpack(path: &Path, to: &Path) -> Out<Manifest> {
    const DAMAGED: &str = "the backup is damaged";
    let file = File::open(path).map_err(say("the backup cannot be opened"))?;
    let mut tar = tar::Archive::new(GzDecoder::new(file));
    let mut manifest: Option<Manifest> = None;
    let mut waiting: BTreeMap<String, Packed> = BTreeMap::new();
    for entry in tar.entries().map_err(say(DAMAGED))? {
        let mut entry = entry.map_err(say(DAMAGED))?;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        if manifest.is_none() {
            let mut raw = Vec::new();
            entry
                .by_ref()
                .take(MAX_MANIFEST_BYTES)
                .read_to_end(&mut raw)
                .map_err(say(DAMAGED))?;
            let read: Manifest = serde_json::from_slice(&raw)
                .ok()
                .filter(|m: &Manifest| name == "manifest.json" && m.format == FORMAT)
                .ok_or("this is not a memb backup")?;
            if read.version != VERSION {
                return Err("this backup was made by a newer memb; update memb first".into());
            }
            for f in &read.files {
                if !is_known_path(&f.path) || waiting.insert(f.path.clone(), f.clone()).is_some() {
                    return Err(format!(
                        "{DAMAGED}: it lists a file that does not belong in it"
                    ));
                }
            }
            let missing = |p: &PackedPocket| !waiting.contains_key(&pocket_file(&p.id));
            if read.pockets.iter().any(missing) {
                return Err(format!("{DAMAGED}: a pocket is missing"));
            }
            manifest = Some(read);
            continue;
        }
        let Some(f) = waiting.remove(&name) else {
            return Err(format!(
                "{DAMAGED}: it holds a file that does not belong in it"
            ));
        };
        if !entry.header().entry_type().is_file() {
            return Err(format!("{DAMAGED}: {name} is not a file"));
        }
        let dest = to.join(&name);
        fs::create_dir_all(dest.parent().unwrap_or(to)).map_err(say("no work folder"))?;
        let mut out = File::create(&dest).map_err(say("no work folder"))?;
        let got =
            copy_hashed(&mut entry, &mut out, f.bytes.min(MAX_FILE_BYTES)).map_err(say(DAMAGED))?;
        if got != (f.bytes, f.sha256) {
            return Err(format!("{DAMAGED}: {name} is not what was saved"));
        }
    }
    if !waiting.is_empty() {
        return Err(format!("{DAMAGED}: it is not complete"));
    }
    manifest.ok_or_else(|| "this is not a memb backup".into())
}

fn open_packed(dir: &Path, id: &str) -> Out<Store> {
    let file = dir.join(pocket_file(id));
    Store::open_copy(file.parent().unwrap_or(dir), id)
}

/// Removes the oldest backups of one kind, so that `keep` are left. Others are never touched.
fn prune(dir: &Path, reason: Reason, keep: usize) -> Out<usize> {
    let mut gone = 0;
    for old in entries(dir)?
        .iter()
        .filter(|e| e.reason == reason)
        .skip(keep)
    {
        fs::remove_file(&old.path).map_err(say("an old backup cannot be removed"))?;
        gone += 1;
    }
    Ok(gone)
}

/// The daemon's weekly backup. `None`: switched off or not due. It goes by the backups that are
/// there, so a week in which the PC was off is made up for at the next start.
pub fn auto(root: &Path, cfg: &Config, now: u64) -> Option<Out<String>> {
    if !cfg.backup.auto {
        return None;
    }
    let run = || -> Out<Option<String>> {
        let dir = folder(root, cfg)?;
        let every = u64::from(cfg.backup.every_days) * DAY_MS;
        let recent = |e: &Entry| {
            // One from the future (the clock was wrong) does not hold up the next.
            e.reason == Reason::Auto && e.made_ms + every > now && e.made_ms <= now + DAY_MS
        };
        if entries(&dir)?.iter().any(recent) {
            return Ok(None);
        }
        let made = create(root, &dir, Reason::Auto)?;
        let mut line = format!(
            "backup made: {} node(s) of {} pocket(s), {} KiB",
            made.nodes,
            made.pockets,
            made.bytes / 1024
        );
        if made.skipped.is_empty() {
            let gone = prune(&dir, Reason::Auto, cfg.backup.keep as usize)?;
            if gone > 0 {
                line.push_str(&format!("; {gone} old one(s) removed"));
            }
        } else {
            // An older backup may hold the last good copy of it.
            line.push_str(&format!(
                "; {} pocket(s) could not be read, so no old backup was removed",
                made.skipped.len()
            ));
        }
        Ok(Some(line))
    };
    run().transpose()
}

/// What `memb doctor` says about the backups, and whether it is a warning.
pub fn state(root: &Path, cfg: &Config, now: u64) -> (bool, String) {
    let found = folder(root, cfg).and_then(|dir| entries(&dir).map(|all| (dir, all)));
    let (dir, all) = match found {
        Ok(found) => found,
        Err(e) => return (true, e),
    };
    let autos: Vec<&Entry> = all.iter().filter(|e| e.reason == Reason::Auto).collect();
    let size: u64 = all.iter().map(|e| e.bytes).sum();
    let mut line = format!(
        "{} automatic and {} other in {}, {} KiB",
        autos.len(),
        all.len() - autos.len(),
        dir.display(),
        size / 1024
    );
    if !cfg.backup.auto {
        line.push_str("; the automatic backup is off (backup.auto)");
        return (false, line);
    }
    let Some(last) = autos.first() else {
        line.push_str("; the daemon makes the first one when it runs");
        return (false, line);
    };
    let days = now.saturating_sub(last.made_ms) / DAY_MS;
    line.push_str(&format!("; the newest automatic one is {days} day(s) old"));
    let late = days > u64::from(cfg.backup.every_days) + 7;
    if late {
        line.push_str(", which is late: is the daemon running? memb.log may say more");
    }
    (late, line)
}

/// A custom form with all its versions, oldest first.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackedForm {
    versions: Vec<Value>,
    retired: bool,
}

/// The custom forms a pocket needs: those in `wanted`, and those their edges point at.
fn pack_forms(registry: &Registry, wanted: BTreeSet<String>) -> Out<Vec<PackedForm>> {
    let mut queue: Vec<String> = wanted.into_iter().collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    while let Some(name) = queue.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let Some(latest) = registry.get(&name)?.filter(|f| !f.builtin) else {
            continue;
        };
        queue.extend(latest.def.target_forms().iter().map(|t| (*t).to_owned()));
        let mut versions = Vec::new();
        for v in 1..=latest.version {
            if let Some(form) = registry.get_version(&name, v)? {
                versions.push(serde_json::to_value(&form.def).map_err(say("form"))?);
            }
        }
        out.push(PackedForm {
            versions,
            retired: latest.retired,
        });
    }
    Ok(out)
}

/// Adds the forms that are missing here. A form of the same name that says something else stays as
/// it is here; its name comes back.
fn bring_forms(registry: &Registry, packed: &[PackedForm]) -> Out<Vec<String>> {
    let mut left: Vec<(Vec<FormDef>, bool)> = Vec::new();
    for p in packed {
        let versions = p
            .versions
            .iter()
            .map(|v| FormDef::parse(v).map_err(|e| format!("a form in the file: {}", e.0)))
            .collect::<Out<Vec<_>>>()?;
        if !versions.is_empty() {
            left.push((versions, p.retired));
        }
    }
    let mut differ = Vec::new();
    // A form can only point at forms that exist, so those come first, whatever the order is.
    while !left.is_empty() {
        let before = left.len();
        let mut last = String::new();
        let mut later = Vec::new();
        for (versions, retired) in left {
            let name = versions[0].name.clone();
            let have = registry.get(&name)?;
            let start = match &have {
                None => 0,
                Some(f) => {
                    let ours = f.def.canonical_bytes();
                    match versions.iter().position(|v| v.canonical_bytes() == ours) {
                        Some(at) => at + 1,
                        None => {
                            differ.push(name);
                            continue;
                        }
                    }
                }
            };
            let result = versions[start..]
                .iter()
                .enumerate()
                .try_for_each(|(i, def)| {
                    if start + i == 0 {
                        registry.define(def).map(|_| ())
                    } else {
                        registry.update(def).map(|_| ())
                    }
                });
            match result {
                Ok(()) if have.is_none() && retired => {
                    registry.set_retired(&name, true)?;
                }
                Ok(()) => {}
                Err(e) => {
                    last = e;
                    later.push((versions, retired));
                }
            }
        }
        if later.len() == before {
            return Err(last);
        }
        left = later;
    }
    Ok(differ)
}

/// One pocket in the file that is imported.
struct Source {
    snap: Snapshot,
    forms: Vec<PackedForm>,
    /// Its store file, when it comes from a backup.
    file: Option<PathBuf>,
}

fn snapshot_with_forms(store: &Store, registry: &Registry) -> Out<(Snapshot, Vec<PackedForm>)> {
    let snap = store.export_snapshot()?;
    let mut wanted: BTreeSet<String> = snap.pocket.attached.iter().cloned().collect();
    wanted.extend(snap.nodes.iter().map(|n| n.form.name().to_owned()));
    let forms = pack_forms(registry, wanted)?;
    Ok((snap, forms))
}

fn is_gzip(path: &Path) -> Out<bool> {
    let mut head = [0u8; 2];
    let mut f = File::open(path).map_err(say("the file cannot be opened"))?;
    Ok(f.read(&mut head).map_err(say("the file cannot be read"))? == 2 && head == [0x1f, 0x8b])
}

fn read_sources(path: &Path, only: Option<&str>, work: &Path) -> Out<(Vec<Source>, u64)> {
    if is_gzip(path)? {
        let manifest = unpack(path, work)?;
        let registry = Registry::at(work)?;
        let mut out = Vec::new();
        for p in &manifest.pockets {
            if only.is_some_and(|id| id != p.id) {
                continue;
            }
            let store = open_packed(work, &p.id)?;
            let (snap, forms) = snapshot_with_forms(&store, &registry)?;
            out.push(Source {
                snap,
                forms,
                file: Some(store.db_path()),
            });
        }
        if out.is_empty() {
            return Err("the backup holds no such pocket".into());
        }
        return Ok((out, manifest.made_ms));
    }
    if only.is_some() {
        return Err("--pocket chooses a pocket of a backup; this file is an export of one".into());
    }
    let len = fs::metadata(path).map_or(0, |m| m.len());
    if len > MAX_EXPORT_BYTES {
        return Err("the file is too large for an export".into());
    }
    let raw = fs::read(path).map_err(say("the file cannot be read"))?;
    let snap: Snapshot =
        serde_json::from_slice(&raw).map_err(|_| "this is not a memb export or backup")?;
    snap.check()?;
    let forms = match &snap.forms {
        Value::Null => Vec::new(),
        v => serde_json::from_value(v.clone()).map_err(|_| "the export is damaged: its forms")?,
    };
    let made = snap.exported_ms;
    let one = Source {
        snap,
        forms,
        file: None,
    };
    Ok((vec![one], made))
}

/// Where a pocket of the file goes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    id: String,
    is_new: bool,
    /// Another pocket than the one in the file, by its permanent id, and the owner said so.
    is_foreign: bool,
    /// Empty here: it becomes the pocket in the file.
    adopts: bool,
}

fn open_here(root: &Path, id: &str) -> Out<Store> {
    if id == memb_core::handbook::POCKET {
        return Err(memb_core::handbook::FIXED.into());
    }
    if id == MEMORY_POCKET {
        Store::open(root)
    } else {
        Store::open_pocket(root, id).map(|(s, _)| s)
    }
}

fn free_id(root: &Path, id: &str, taken: &[String]) -> Out<String> {
    let have = pocket_ids(root)?;
    let is_free = |c: &String| !have.contains(c) && !taken.contains(c);
    let own = id.to_owned();
    if is_free(&own) {
        return Ok(own);
    }
    (2..100)
        .map(|n| {
            let base: String = id.chars().take(28).collect();
            format!("{}-{n}", base.trim_end_matches('-'))
        })
        .find(is_free)
        .ok_or_else(|| "no free pocket id".into())
}

fn target(root: &Path, snap: &Snapshot, into: Option<&str>, taken: &[String]) -> Out<Target> {
    let from_memory = snap.pocket.id == MEMORY_POCKET;
    if into.is_some_and(|id| (id == MEMORY_POCKET) != from_memory) {
        return Err("the Memory Pocket and other pockets cannot be merged with each other".into());
    }
    let here = |id: &str, is_foreign: bool, adopts: bool| Target {
        id: id.to_owned(),
        is_new: false,
        is_foreign,
        adopts,
    };
    let same = |store: &Store| -> Out<bool> { Ok(store.identity()?.is_same(&snap.identity)) };
    if from_memory {
        let memory = Store::open(root)?;
        if same(&memory)? {
            return Ok(here(MEMORY_POCKET, false, false));
        }
        if memory.usage()?.total == 0 {
            return Ok(here(MEMORY_POCKET, false, true));
        }
        if into.is_none() {
            return Err("this file holds another Memory Pocket than the one here: they did not start from the same copy. Nothing was changed. To bring the two together anyway, add --into memory".into());
        }
        return Ok(here(MEMORY_POCKET, true, false));
    }
    if let Some(id) = into {
        let store = open_here(root, id)?;
        let adopts = store.usage()?.total == 0;
        return Ok(here(id, !same(&store)? && !adopts, adopts));
    }
    if let Some(id) = pocket_with_identity(root, &snap.identity)? {
        return Ok(here(&id, false, false));
    }
    memb_store::check_pocket_id(&snap.pocket.id)?;
    Ok(Target {
        id: free_id(root, &snap.pocket.id, taken)?,
        is_new: true,
        is_foreign: false,
        adopts: true,
    })
}

fn all_new(snap: &Snapshot) -> ImportReport {
    ImportReport {
        added: snap.nodes.len(),
        ..ImportReport::default()
    }
}

/// Whether the store file itself goes back, conversations and all. Only into the same pocket (or a
/// new or empty one): of another pocket, what is here is withdrawn and stays in the history.
fn is_whole(source: &Source, target: &Target, mode: ImportMode) -> bool {
    mode == ImportMode::Replace
        && source.file.is_some()
        && source.snap.pocket.id == target.id
        && !target.is_foreign
}

fn apply(root: &Path, source: &Source, target: &Target, mode: ImportMode) -> Out<ImportReport> {
    let snap = &source.snap;
    if target.is_new {
        let attach: Vec<&str> = snap.pocket.attached.iter().map(String::as_str).collect();
        let (title, text) = (&snap.pocket.title, &snap.pocket.description);
        Store::create_pocket(root, &target.id, title, text, &attach)?;
    } else if target.id != MEMORY_POCKET {
        Store::open_pocket(root, &target.id)?;
        let used: BTreeSet<&str> = snap.nodes.iter().map(|n| n.form.name()).collect();
        let (_, meta) = Store::open_pocket(root, &target.id)?;
        if used.iter().any(|f| !meta.attached.iter().any(|a| a == f)) {
            Store::update_pocket_meta(root, &target.id, |m| {
                for f in &used {
                    if !m.attached.iter().any(|a| a == f) {
                        m.attached.push((*f).to_owned());
                    }
                }
            })?;
        }
    }
    let store = open_here(root, &target.id)?;
    let done = if is_whole(source, target, mode) {
        let report = if target.is_new {
            all_new(snap)
        } else {
            store.import_snapshot(snap, mode, false)?
        };
        store
            .replace_file(source.file.as_deref().unwrap_or(Path::new("")))
            .map(|()| report)
    } else {
        store.import_snapshot(snap, mode, true).and_then(|report| {
            if target.adopts {
                store.adopt_identity(&snap.identity)?;
            } else {
                store.join_identity(&snap.identity)?;
            }
            Ok(report)
        })
    };
    if done.is_err() && target.is_new {
        // It was made a moment ago for this import and holds nothing.
        let _ = Store::delete_pocket(root, &target.id, 0);
    }
    done
}

fn line(target: &Target, mode: ImportMode, r: &ImportReport) -> String {
    let mut parts = vec![
        format!("{} added", r.added),
        format!("{} updated", r.updated),
    ];
    if mode == ImportMode::Delta {
        parts.push(format!("{} kept (newer here)", r.kept));
    } else {
        parts.push(format!("{} withdrawn (not in the file)", r.withdrawn));
    }
    parts.push(format!("{} the same", r.same));
    if r.settled > 0 {
        parts.push(format!("{} adjusted to fit together", r.settled));
    }
    let name = match (target.is_new, target.is_foreign) {
        (true, _) => format!("pocket {} (new)", target.id),
        (_, true) => format!(
            "pocket {} (another pocket than the one in the file)",
            target.id
        ),
        _ => format!("pocket {}", target.id),
    };
    format!("{name}: {}", parts.join(", "))
}

struct ImportArgs<'a> {
    file: &'a str,
    pocket: Option<&'a str>,
    into: Option<&'a str>,
    mode: ImportMode,
    dry_run: bool,
    yes: bool,
}

fn import_args(args: &[String]) -> Option<ImportArgs<'_>> {
    let mut out = ImportArgs {
        file: args.first().filter(|f| !f.starts_with("--"))?,
        pocket: None,
        into: None,
        mode: ImportMode::Delta,
        dry_run: false,
        yes: false,
    };
    let mut it = args[1..].iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--pocket" if out.pocket.is_none() => out.pocket = Some(it.next()?),
            "--into" if out.into.is_none() => out.into = Some(it.next()?),
            "--replace" => out.mode = ImportMode::Replace,
            "--dry-run" => out.dry_run = true,
            "--yes" => out.yes = true,
            _ => return None,
        }
    }
    Some(out)
}

fn import(root: &Path, cfg: &Config, args: &ImportArgs, input: &mut dyn BufRead) -> Out<()> {
    let dir = folder(root, cfg)?;
    let named = entries(&dir)
        .unwrap_or_default()
        .into_iter()
        .find(|e| e.name == args.file || e.name.strip_suffix(EXT) == Some(args.file));
    let path = named.map_or_else(|| PathBuf::from(args.file), |e| e.path);
    let work = Work::new(root)?;
    let (sources, made_ms) = read_sources(&path, args.pocket, &work.0)?;
    if args.into.is_some() && sources.len() > 1 {
        return Err("--into takes one pocket: choose it with --pocket".into());
    }

    // Everything is looked at before anything is written.
    let mut plan: Vec<(&Source, Target)> = Vec::new();
    let mut taken = Vec::new();
    let switches = Switches::from_config(cfg);
    for source in &sources {
        let to = target(root, &source.snap, args.into, &taken)?;
        if !to.is_new && switches.pocket_read_only_reason(&to.id).is_some() {
            return Err(format!("pocket {} is read-only", to.id));
        }
        let report = if to.is_new {
            taken.push(to.id.clone());
            all_new(&source.snap)
        } else {
            open_here(root, &to.id)?.import_snapshot(&source.snap, args.mode, false)?
        };
        println!("{}", line(&to, args.mode, &report));
        plan.push((source, to));
    }
    let ahead = |s: &Source| {
        let late = s
            .snap
            .nodes
            .iter()
            .filter(|n| n.updated_at_ms > now_ms() + 3_600_000);
        late.count()
    };
    let ahead: usize = sources.iter().map(ahead).sum();
    if ahead > 0 {
        println!("Attention: {ahead} node(s) in the file carry a time in the future. The clock of that machine was wrong, and they win over newer changes here.");
    }
    if args.dry_run {
        println!("Dry run: nothing was changed.");
        return Ok(());
    }
    if args.mode == ImportMode::Replace {
        let whole = plan.iter().any(|(s, t)| is_whole(s, t, args.mode));
        eprintln!(
            "The file is from {} (UTC). Changes made here since then are dropped{}. The present state is saved first.",
            utc_stamp(made_ms),
            if whole { ", recorded conversations included" } else { "" }
        );
        if !args.yes {
            eprint!("Type REPLACE to go on: ");
            let mut answer = String::new();
            let _ = input.read_line(&mut answer);
            if answer.trim() != "REPLACE" {
                return Err("cancelled; nothing was changed".into());
            }
        }
    }
    let saved = create(root, &dir, Reason::BeforeImport)?;
    println!(
        "The state before the import is saved as {}.",
        name_of(&saved.path)
    );
    let registry = Registry::at(root)?;
    for (source, to) in &plan {
        let differ = bring_forms(&registry, &source.forms)?;
        if !differ.is_empty() {
            println!(
                "Attention: the form(s) {} are different here and stay as they are here.",
                differ.join(", ")
            );
        }
        let report = apply(root, source, to, args.mode).map_err(|e| {
            format!(
                "pocket {}: {e}. Pockets marked Done above are changed, the others are not; `memb import {} --replace` goes back",
                to.id,
                name_of(&saved.path)
            )
        })?;
        println!("Done. {}", line(to, args.mode, &report));
    }
    if sources[0].file.is_some() && args.mode == ImportMode::Replace {
        println!("Settings (config.toml) are in the backup too but were not put back: they belong to the machine.");
    }
    if saved.skipped.is_empty() {
        let _ = prune(&dir, Reason::BeforeImport, KEEP_BEFORE_IMPORT);
    }
    Ok(())
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or(String::new(), |n| n.to_string_lossy().into_owned())
}

fn export(root: &Path, id: &str, out: &str) -> Out<()> {
    let store = open_here(root, id)?;
    let (mut snap, forms) = snapshot_with_forms(&store, &Registry::at(root)?)?;
    snap.forms = serde_json::to_value(forms).map_err(say("form"))?;
    let text = serde_json::to_vec_pretty(&snap).map_err(say("export"))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => "that file exists already; choose a new name".into(),
            _ => format!("the file cannot be written: {e}"),
        })?;
    file.write_all(&text)
        .and_then(|()| file.sync_all())
        .map_err(say("the file cannot be written"))?;
    println!(
        "Exported pocket {id}: {} node(s), withdrawn ones included, {} KiB. No conversations are in it. It is readable text, so keep it as private as your memories.",
        snap.nodes.len(),
        text.len() / 1024
    );
    Ok(())
}

fn finish(result: Out<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("memb: {e}");
            1
        }
    }
}

pub fn run_export(root: &Path, args: &[String]) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (id, out) = match args.as_slice() {
        ["--out", out] => (MEMORY_POCKET, out),
        [id, "--out", out] | ["--out", out, id] if !id.starts_with("--") => (*id, out),
        _ => {
            eprintln!("{EXPORT_USAGE}");
            return 2;
        }
    };
    finish(export(root, id, out))
}

pub fn run_import(root: &Path, cfg: &Config, args: &[String], input: &mut dyn BufRead) -> i32 {
    match import_args(args) {
        Some(args) => finish(import(root, cfg, &args, input)),
        None => {
            eprintln!("{IMPORT_USAGE}");
            2
        }
    }
}

pub fn run_backup(root: &Path, cfg: &Config, args: &[String]) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["now"] => finish(folder(root, cfg).and_then(|dir| {
            let made = create(root, &dir, Reason::Manual)?;
            println!(
                "Saved {} node(s) of {} pocket(s) with forms, settings and conversations, {} KiB: {}",
                made.nodes,
                made.pockets,
                made.bytes / 1024,
                made.path.display()
            );
            if !made.skipped.is_empty() {
                return Err(format!(
                    "these pockets could not be read and are not in it: {}",
                    made.skipped.join(", ")
                ));
            }
            Ok(())
        })),
        ["github", rest @ ..] => match crate::cloud::run(root, cfg, rest) {
            Some(done) => finish(done),
            None => {
                eprintln!("{}", crate::cloud::USAGE);
                2
            }
        },
        ["list"] => finish(folder(root, cfg).and_then(|dir| {
            let all = entries(&dir)?;
            for e in &all {
                println!("{}  {} KiB", e.name, e.bytes / 1024);
            }
            println!(
                "{} backup(s) in {}. `memb import <name>` brings back what is missing, `memb import <name> --replace` goes back to it.",
                all.len(),
                dir.display()
            );
            Ok(())
        })),
        _ => {
            eprintln!("{BACKUP_USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::{Draft, Form};

    struct Root(PathBuf);

    impl Root {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "memb-backup-{tag}-{}-{}",
                std::process::id(),
                now_ms()
            ));
            fs::create_dir_all(dir.join("data")).unwrap();
            Root(dir)
        }
        fn data(&self) -> PathBuf {
            self.0.join("data")
        }
        fn topic(&self, title: &str) {
            let draft = Draft {
                title: title.into(),
                desc: "x".into(),
                form: Form::Topic,
                edges: vec![],
                properties: Default::default(),
            };
            Store::open(&self.data()).unwrap().remember(draft).unwrap();
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn touch(dir: &Path, reason: Reason, ms: u64) -> String {
        let name = format!("memb-{}-{}{EXT}", reason.word(), utc_stamp(ms));
        fs::write(dir.join(&name), "x").unwrap();
        name
    }

    #[test]
    fn the_weekly_backup_keeps_the_newest_and_leaves_yours_alone() {
        let r = Root::new("weekly");
        r.topic("Pier");
        let (root, now) = (r.data(), now_ms());
        let mut cfg = Config::default();
        assert_eq!((cfg.backup.every_days, cfg.backup.keep), (7, 24));
        let dir = folder(&root, &cfg).unwrap();
        assert_eq!(dir, r.0.join("backups"), "beside the data folder");
        // The first is due at once, the next a week later.
        assert!(auto(&root, &cfg, now)
            .unwrap()
            .unwrap()
            .contains("1 node(s)"));
        assert!(auto(&root, &cfg, now + 6 * DAY_MS).is_none());
        for e in entries(&dir).unwrap() {
            fs::remove_file(e.path).unwrap();
        }
        // The PC was off for a while: 30 old ones, the newest 8 days old.
        let old: Vec<String> = (0..30)
            .map(|n| touch(&dir, Reason::Auto, now - (8 + 7 * n) * DAY_MS))
            .collect();
        let mine = touch(&dir, Reason::Manual, now - 900 * DAY_MS);
        let before = touch(&dir, Reason::BeforeImport, now - 900 * DAY_MS);
        fs::write(dir.join("memb-auto-mine.txt"), "mine").unwrap();
        let line = auto(&root, &cfg, now).unwrap().unwrap();
        assert!(line.contains("7 old one(s) removed"), "{line}");
        let left: Vec<String> = entries(&dir).unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(left.len(), 26);
        assert!(left.contains(&mine) && left.contains(&before));
        assert!(
            left.contains(&old[22]) && !left.contains(&old[23]),
            "oldest first out"
        );
        assert!(dir.join("memb-auto-mine.txt").exists());
        cfg.backup.auto = false;
        assert!(auto(&root, &cfg, now + 100 * DAY_MS).is_none());
        // No work folder and no half-written file is left.
        let names = |d: &Path| -> Vec<String> {
            fs::read_dir(d)
                .unwrap()
                .map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        };
        assert!(!names(&root).iter().any(|n| n.starts_with(WORK)));
        assert!(!names(&dir).iter().any(|n| n.ends_with(".partial")));
    }

    #[test]
    fn a_backup_that_cannot_be_made_removes_nothing() {
        let r = Root::new("fails");
        let (root, now) = (r.data(), now_ms());
        fs::write(root.join("memory.redb"), "not a store").unwrap();
        let cfg = Config::default();
        let dir = folder(&root, &cfg).unwrap();
        fs::create_dir_all(&dir).unwrap();
        for n in 0..30 {
            touch(&dir, Reason::Auto, now - (8 + n) * DAY_MS);
        }
        assert!(auto(&root, &cfg, now).unwrap().is_err());
        assert_eq!(entries(&dir).unwrap().len(), 30);
        let (late, line) = state(&root, &cfg, now + 30 * DAY_MS);
        assert!(late && line.contains("late"), "{line}");
    }

    #[test]
    fn only_what_a_backup_may_hold_is_unpacked() {
        let r = Root::new("paths");
        for good in [
            "memory/memory.redb",
            "pockets/recipes/memory.redb",
            "forms/forms.redb",
            "config.toml",
        ] {
            assert!(is_known_path(good), "{good}");
        }
        for bad in [
            "../x",
            "memory/../x",
            "pockets/../memory.redb",
            "pockets/a/b/memory.redb",
            "C:/x",
            "pockets/memory/memory.redb",
            "x",
        ] {
            assert!(!is_known_path(bad), "{bad}");
        }
        // A list that is fine with a file beside it that is not in the list.
        let path = r.0.join("bad.tar.gz");
        let mut tar = tar::Builder::new(GzEncoder::new(
            File::create(&path).unwrap(),
            Compression::fast(),
        ));
        let list = format!(
            r#"{{"format":"{FORMAT}","version":1,"memb":"x","made_ms":1,"files":[],"pockets":[]}}"#
        );
        for (name, body) in [("manifest.json", list.as_str()), ("evil.txt", "evil")] {
            let mut h = tar::Header::new_gnu();
            h.set_path(name).unwrap();
            h.set_size(body.len() as u64);
            h.set_cksum();
            tar.append(&h, body.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        let work = Work::new(&r.data()).unwrap();
        assert!(unpack(&path, &work.0)
            .unwrap_err()
            .contains("does not belong"));
        assert_eq!(fs::read_dir(&work.0).unwrap().count(), 0);
    }
}
