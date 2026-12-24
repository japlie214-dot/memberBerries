//! Backups on GitHub (0.63.0): the automatic backups, encrypted, as files of a release in a private
//! repository of the owner.
//!
//! What leaves the machine is encrypted first, with a recovery key that only the owner has written
//! down. The files are assets of a release and not commits, because a commit keeps every old file
//! for ever. `gh`, the GitHub command line program, does the talking: memb never sees the sign-in.
use crate::{
    backup::{self, Entry, Reason},
    config::{Backup, Config},
};
use ring::{aead, digest, hkdf, rand};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const USAGE: &str = "Usage: memb backup github setup <owner/repository> | upload [<backup name>] | list | get <backup name> | off";

const KEY_FILE: &str = "backup.key";
const DONE_FILE: &str = "backup.uploaded";
const ENC: &str = ".enc";
const TAG: &str = "memb-";
const DAY_MS: u64 = 24 * 3600 * 1000;

type Out<T> = Result<T, String>;

fn say<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{what}: {e}")
}

// ---------------------------------------------------------------------------------------------
// The recovery key and the encryption.

const MAGIC: &[u8; 8] = b"MEMBENC1";
const SALT: usize = 32;
const CHUNK: usize = 1 << 20;
const TAG_LEN: usize = 16;
const SECRET: usize = 20;
const CHECK: usize = 5;
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const WRONG_KEY: &str = "the recovery key does not fit this file, or the file is damaged";

fn random<const N: usize>() -> Out<[u8; N]> {
    let rng = rand::SystemRandom::new();
    rand::generate::<[u8; N]>(&rng)
        .map(|r| r.expose())
        .map_err(|_| "the system gives no random numbers".into())
}

fn check_bytes(secret: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, secret).as_ref()[..CHECK].to_vec()
}

/// 160 random bits as eight groups of five letters and digits, with a check on typing errors.
pub fn key_text(secret: &[u8; SECRET]) -> String {
    let mut bytes = secret.to_vec();
    bytes.extend(check_bytes(secret));
    let letters: Vec<char> = bytes
        .chunks(5)
        .flat_map(|five| {
            let n = five.iter().fold(0u64, |n, b| n << 8 | u64::from(*b));
            (0..8)
                .rev()
                .map(move |i| char::from(LETTERS[(n >> (5 * i) & 31) as usize]))
        })
        .collect();
    let groups: Vec<String> = letters.chunks(5).map(|g| g.iter().collect()).collect();
    groups.join("-")
}

pub fn key_from_text(text: &str) -> Out<[u8; SECRET]> {
    const BAD: &str = "that is not a recovery key: it has eight groups of five letters and digits";
    let mut values = Vec::new();
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let at = LETTERS
            .iter()
            .position(|l| char::from(*l) == c)
            .ok_or(BAD)?;
        values.push(at as u64);
    }
    if values.len() != 40 {
        return Err(BAD.into());
    }
    let bytes: Vec<u8> = values
        .chunks(8)
        .flat_map(|eight| {
            let n = eight.iter().fold(0u64, |n, v| n << 5 | v);
            (0..5).rev().map(move |i| (n >> (8 * i)) as u8)
        })
        .collect();
    let secret: [u8; SECRET] = bytes[..SECRET].try_into().map_err(|_| BAD)?;
    if bytes[SECRET..] != check_bytes(&secret)[..] {
        return Err("that recovery key has a typing error in it".into());
    }
    Ok(secret)
}

/// The key of one file: the recovery key alone never encrypts anything twice.
fn file_key(secret: &[u8; SECRET], salt: &[u8]) -> Out<aead::LessSafeKey> {
    let failed = |_| "the key cannot be made".to_string();
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(secret);
    let okm = prk
        .expand(&[b"memb backup 1"], &aead::AES_256_GCM)
        .map_err(failed)?;
    Ok(aead::LessSafeKey::new(aead::UnboundKey::from(okm)))
}

/// Counts the pieces and marks the last one, so that none can be moved, repeated or left out.
fn nonce(piece: u64, is_last: bool) -> aead::Nonce {
    let mut n = [0u8; aead::NONCE_LEN];
    n[3..11].copy_from_slice(&piece.to_be_bytes());
    n[11] = u8::from(is_last);
    aead::Nonce::assume_unique_for_key(n)
}

/// Reads until `buf` is full or the end.
fn fill(from: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut have = 0;
    while have < buf.len() {
        match from.read(&mut buf[have..])? {
            0 => break,
            n => have += n,
        }
    }
    Ok(have)
}

/// Runs `piece` over the input in pieces of `size`, telling it which one is the last.
fn in_pieces(
    from: &mut dyn Read,
    size: usize,
    mut piece: impl FnMut(Vec<u8>, u64, bool) -> Out<()>,
) -> Out<()> {
    let read = say("the file cannot be read");
    let mut now = vec![0u8; size];
    let have = fill(from, &mut now).map_err(&read)?;
    now.truncate(have);
    let mut at = 0;
    loop {
        let mut next = vec![0u8; size];
        let have = if now.len() == size {
            fill(from, &mut next).map_err(&read)?
        } else {
            0
        };
        next.truncate(have);
        let is_last = next.is_empty();
        piece(now, at, is_last)?;
        if is_last {
            return Ok(());
        }
        now = next;
        at += 1;
    }
}

pub fn encrypt(secret: &[u8; SECRET], from: &mut dyn Read, to: &mut dyn Write) -> Out<()> {
    let salt = random::<SALT>()?;
    let key = file_key(secret, &salt)?;
    let write = say("the file cannot be written");
    to.write_all(MAGIC).map_err(&write)?;
    to.write_all(&salt).map_err(&write)?;
    in_pieces(from, CHUNK, |mut data, at, is_last| {
        key.seal_in_place_append_tag(nonce(at, is_last), aead::Aad::from(MAGIC), &mut data)
            .map_err(|_| "the file cannot be encrypted")?;
        to.write_all(&data).map_err(&write)
    })
}

pub fn decrypt(secret: &[u8; SECRET], from: &mut dyn Read, to: &mut dyn Write) -> Out<()> {
    let read = say("the file cannot be read");
    let mut head = [0u8; MAGIC.len() + SALT];
    if fill(from, &mut head).map_err(&read)? != head.len() || head[..MAGIC.len()] != MAGIC[..] {
        return Err("this is not an encrypted memb backup".into());
    }
    let key = file_key(secret, &head[MAGIC.len()..])?;
    in_pieces(from, CHUNK + TAG_LEN, |mut data, at, is_last| {
        let plain = key
            .open_in_place(nonce(at, is_last), aead::Aad::from(MAGIC), &mut data)
            .map_err(|_| WRONG_KEY)?;
        to.write_all(plain)
            .map_err(say("the file cannot be written"))
    })
}

/// What this machine keeps: the recovery key, and the name its backups go under. It lies beside the
/// memories it protects elsewhere, readable to whoever can read those; it is in no backup.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Keeper {
    key: String,
    machine: String,
}

impl Keeper {
    fn load(root: &Path) -> Out<Option<Keeper>> {
        let raw = match fs::read(root.join(KEY_FILE)) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{KEY_FILE} cannot be read: {e}")),
        };
        let found: Keeper = serde_json::from_slice(&raw)
            .map_err(|_| format!("{KEY_FILE} is damaged; if you have your recovery key written down, delete the file and run `memb backup github setup` with that key"))?;
        key_from_text(&found.key)?;
        if found.machine.len() != 16 || !found.machine.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{KEY_FILE} is damaged: it names no machine"));
        }
        Ok(Some(found))
    }

    fn save(&self, root: &Path) -> Out<()> {
        let temp = root.join(format!("{KEY_FILE}.tmp"));
        let raw = serde_json::to_vec(self).map_err(say("key"))?;
        fs::write(&temp, raw)
            .and_then(|()| fs::rename(&temp, root.join(KEY_FILE)))
            .map_err(say("backup.key cannot be written"))
    }

    fn secret(&self) -> Out<[u8; SECRET]> {
        key_from_text(&self.key)
    }

    /// Each machine has a release of its own, so that no machine removes the backups of another.
    /// The computer's name counts (as a hash), because a data folder may be copied, this file too.
    fn tag(&self) -> String {
        let computer = if cfg!(windows) {
            std::env::var("COMPUTERNAME").unwrap_or_default()
        } else {
            // The shell's HOSTNAME is not passed on to programs.
            ["/etc/machine-id", "/proc/sys/kernel/hostname"]
                .iter()
                .filter_map(|file| std::fs::read_to_string(file).ok())
                .map(|text| text.trim().to_owned())
                .find(|text| !text.is_empty())
                .unwrap_or_default()
        };
        self.tag_on(&computer)
    }

    fn tag_on(&self, computer: &str) -> String {
        let text = format!("{}/{}", self.machine, computer.to_lowercase());
        let hash = digest::digest(&digest::SHA256, text.as_bytes());
        let hex: String = hash.as_ref()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("{TAG}{hex}")
    }
}

// ---------------------------------------------------------------------------------------------
// GitHub.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub tag: String,
    /// The title of its release: the name of the machine it is from, since 0.66.1.
    pub device: Option<String>,
    pub name: String,
    pub bytes: u64,
    /// `sha256:<hex>`, as the server counted it.
    pub digest: Option<String>,
}

/// What memb needs of a place for backups; the tests have one in memory.
pub trait Remote {
    /// Only the owner and whom they invited can read it.
    fn is_private(&self) -> Out<bool>;
    fn assets(&self) -> Out<Vec<Asset>>;
    /// Uploads the file under its own name, making the release if there is none. `device` is what a
    /// person reads there: the title of the release and beside the name of the file.
    fn upload(&self, tag: &str, device: &str, file: &Path) -> Out<()>;
    fn delete(&self, asset: &Asset) -> Out<()>;
    fn download(&self, asset: &Asset, folder: &Path) -> Out<()>;
}

pub struct GitHub {
    repo: String,
}

/// `owner/repository`, in the letters GitHub allows; it becomes part of a command and a path.
pub fn check_repo(repo: &str) -> Out<()> {
    let good = |s: &str| {
        (1..=100).contains(&s.len())
            && !s.starts_with(['-', '.'])
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    match repo.split_once('/') {
        Some((owner, name)) if good(owner) && good(name) => Ok(()),
        _ => Err("a GitHub repository is written as owner/repository".into()),
    }
}

/// Runs `gh` without a window and without questions, and stops it when it takes too long.
fn gh(args: &[&str], limit: Duration) -> Out<String> {
    gh_in(None, args, limit)
}

/// The same, started in `folder`.
fn gh_in(folder: Option<&Path>, args: &[&str], limit: Duration) -> Out<String> {
    let mut command = Command::new("gh");
    if let Some(folder) = folder {
        command.current_dir(folder);
    }
    command
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => {
            "the GitHub program `gh` is not installed (https://cli.github.com), or a program started before it was".to_string()
        }
        _ => format!("gh cannot be started: {e}"),
    })?;
    fn all(from: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut from) = from {
                let _ = from.read_to_end(&mut out);
            }
            out
        })
    }
    let (stdout, stderr) = (all(child.stdout.take()), all(child.stderr.take()));
    let end = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("GitHub did not answer in time".into());
            }
        }
    };
    let text = |t: std::thread::JoinHandle<Vec<u8>>| {
        String::from_utf8_lossy(&t.join().unwrap_or_default()).into_owned()
    };
    let (out, err) = (text(stdout), text(stderr));
    if status.success() {
        return Ok(out);
    }
    let line = err
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("no reason given");
    Err(format!("GitHub: {}", line.trim()))
}

const SHORT: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(20 * 60);

impl GitHub {
    pub fn new(repo: &str) -> Out<Self> {
        check_repo(repo)?;
        Ok(GitHub {
            repo: repo.to_owned(),
        })
    }

    fn api(&self, path: &str, more: &[&str]) -> Out<String> {
        let path = format!("repos/{}{path}", self.repo);
        let mut args = vec!["api", path.as_str()];
        args.extend(more);
        gh(&args, SHORT)
    }
}

fn read_private(raw: &str) -> Out<bool> {
    let repo: Value = serde_json::from_str(raw).map_err(say("GitHub"))?;
    Ok(repo["private"] == Value::Bool(true))
}

/// The files of memb's releases, from the pages of the list of releases. `gh` writes the pages as
/// one list or one list after the other. Its `--slurp` would settle that, but the `gh` of Ubuntu
/// 24.04 and 26.04 is older than that option.
fn read_assets(raw: &str) -> Out<Vec<Asset>> {
    let pages: Vec<Vec<Value>> = serde_json::Deserializer::from_str(raw)
        .into_iter()
        .collect::<Result<_, _>>()
        .map_err(say("GitHub"))?;
    if pages.is_empty() {
        return Err("GitHub gave no answer".into());
    }
    let mut out = Vec::new();
    for release in pages.into_iter().flatten() {
        let tag = release["tag_name"].as_str().unwrap_or_default();
        if !tag.starts_with(TAG) {
            continue;
        }
        let title = release["name"].as_str().unwrap_or_default().trim();
        let device = (!title.is_empty() && title != tag).then(|| title.to_owned());
        for a in release["assets"].as_array().into_iter().flatten() {
            if a["state"] == "uploaded" {
                out.push(Asset {
                    tag: tag.to_owned(),
                    device: device.clone(),
                    name: a["name"].as_str().unwrap_or_default().to_owned(),
                    bytes: a["size"].as_u64().unwrap_or(0),
                    digest: a["digest"].as_str().map(str::to_owned),
                });
            }
        }
    }
    Ok(out)
}

/// The folder to start `gh` in and the file as it wants it: `<file>#<what people see>`. The file
/// keeps its name, by which every memb finds it. `gh` ends the path at the first `#`, and a folder
/// may have one in its name, so the path is not part of it.
fn to_upload<'a>(file: &'a Path, device: &str) -> (Option<&'a Path>, String) {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    (file.parent(), format!("{name}#{name} ({device})"))
}

impl Remote for GitHub {
    fn is_private(&self) -> Out<bool> {
        let raw = self.api("", &[])?;
        read_private(&raw)
    }

    fn assets(&self) -> Out<Vec<Asset>> {
        let raw = self.api("/releases?per_page=100", &["--paginate"])?;
        read_assets(&raw)
    }

    fn upload(&self, tag: &str, device: &str, file: &Path) -> Out<()> {
        let repo = self.repo.as_str();
        if let Ok(raw) = self.api(&format!("/releases/tags/{tag}"), &[]) {
            let release: Value = serde_json::from_str(&raw).map_err(say("GitHub"))?;
            if release["name"].as_str() != Some(device) {
                // Only for the eye: a title that cannot be changed now must not cost the backup.
                let _ = gh(
                    &["release", "edit", tag, "--repo", repo, "--title", device],
                    SHORT,
                );
            }
        } else {
            // A release needs a commit to stand on, and a new repository has none.
            if self.api("/commits?per_page=1", &[]).is_err() {
                let text = memb_embed::snowflake::base64_encode(b"# memb backups\n\nEncrypted backups of memberBerries, kept as files of the releases. They open only with the recovery key.\n", false);
                let content = format!("content={text}");
                self.api(
                    "/contents/README.md",
                    &["-X", "PUT", "-f", "message=memb backups", "-f", &content],
                )?;
            }
            let about = "Encrypted backups of one machine. memb adds and removes the files.";
            gh(
                &[
                    "release", "create", tag, "--repo", repo, "--title", device, "-n", about,
                ],
                SHORT,
            )?;
        }
        // An unfinished file of the same name, from an upload that was cut off, is written over.
        let (folder, what) = to_upload(file, device);
        gh_in(
            folder,
            &["release", "upload", tag, &what, "--repo", repo, "--clobber"],
            LONG,
        )
        .map(|_| ())
    }

    fn delete(&self, asset: &Asset) -> Out<()> {
        gh(
            &[
                "release",
                "delete-asset",
                &asset.tag,
                &asset.name,
                "--repo",
                &self.repo,
                "--yes",
            ],
            SHORT,
        )
        .map(|_| ())
    }

    fn download(&self, asset: &Asset, folder: &Path) -> Out<()> {
        let dir = folder.to_string_lossy();
        gh(
            &[
                "release",
                "download",
                &asset.tag,
                "--repo",
                &self.repo,
                "--pattern",
                &asset.name,
                "--dir",
                &dir,
            ],
            LONG,
        )
        .map(|_| ())
    }
}

// ---------------------------------------------------------------------------------------------
// Uploading, removing and getting back.

const NOT_PRIVATE: &str =
    "the repository is not private: anyone could download the backups. Nothing was uploaded";

fn file_digest(path: &Path) -> Out<(u64, String)> {
    let mut file = File::open(path).map_err(say("the file cannot be read"))?;
    let mut context = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0u8; 128 * 1024];
    let mut bytes = 0;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(say("the file cannot be read"))?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        context.update(&buf[..n]);
    }
    let hex: String = context
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((bytes, format!("sha256:{hex}")))
}

/// What a machine may be called on GitHub: `backup.device`.
pub fn check_device(name: &str) -> Out<()> {
    let ok = |c: char| c.is_alphanumeric() || " -_.".contains(c);
    if name.trim() != name || name.is_empty() || name.chars().count() > 64 || !name.chars().all(ok)
    {
        return Err("a device name is 1 to 64 letters, digits, spaces, `-`, `_` or `.`".into());
    }
    Ok(())
}

/// The name of this machine for a person to read: the one from the settings, or the computer's.
fn device(cfg: &Backup) -> String {
    let computer = || {
        if cfg!(windows) {
            std::env::var("COMPUTERNAME").unwrap_or_default()
        } else {
            fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default()
        }
    };
    let name = cfg.device.clone().unwrap_or_else(computer);
    let name = name.trim();
    match check_device(name) {
        Ok(()) => name.to_owned(),
        Err(_) => "unnamed computer".into(),
    }
}

/// Encrypts one backup, uploads it, and checks what the server has. Only then the oldest automatic
/// ones of this machine go, so that `keep` are left. Gives how many went.
fn upload(
    root: &Path,
    remote: &dyn Remote,
    keeper: &Keeper,
    from: &Entry,
    cfg: &Backup,
) -> Out<usize> {
    let keep = cfg.keep as usize;
    if !remote.is_private()? {
        return Err(NOT_PRIVATE.into());
    }
    let work = backup::Work::new(root)?;
    let name = format!("{}{ENC}", from.name);
    let file = work.path().join(&name);
    {
        let mut plain = File::open(&from.path).map_err(say("the backup cannot be read"))?;
        let mut out = File::create(&file).map_err(say("no work folder"))?;
        encrypt(&keeper.secret()?, &mut plain, &mut out)?;
        out.sync_all().map_err(say("no work folder"))?;
    }
    // What was written opens again and is the backup: a file nobody can open is worse than none.
    let copy = work.path().join("check");
    decrypt(
        &keeper.secret()?,
        &mut File::open(&file).map_err(say("no work folder"))?,
        &mut File::create(&copy).map_err(say("no work folder"))?,
    )?;
    if file_digest(&copy)? != file_digest(&from.path)? {
        return Err("the encrypted copy is not the backup; nothing was uploaded".into());
    }
    let (bytes, digest) = file_digest(&file)?;
    let tag = keeper.tag();
    remote.upload(&tag, &device(cfg), &file)?;
    let there = remote.assets()?;
    let arrived = there.iter().find(|a| a.tag == tag && a.name == name);
    if !arrived.is_some_and(|a| a.bytes == bytes && a.digest.as_ref() == Some(&digest)) {
        return Err("the upload did not arrive whole; no old backup was removed".into());
    }
    let mut autos: Vec<(u64, &Asset)> = there
        .iter()
        .filter(|a| a.tag == tag)
        .filter_map(|a| {
            let (reason, ms) = backup::read_name(a.name.strip_suffix(ENC)?)?;
            (reason == Reason::Auto).then_some((ms, a))
        })
        .collect();
    autos.sort_by_key(|(ms, _)| std::cmp::Reverse(*ms));
    let mut gone = 0;
    // One that was just asked for stays, even if it is older than all that are kept.
    for (_, old) in autos.into_iter().skip(keep).filter(|(_, a)| a.name != name) {
        remote.delete(old)?;
        gone += 1;
    }
    Ok(gone)
}

fn newest_auto(root: &Path, cfg: &Config) -> Out<Option<Entry>> {
    let all = backup::entries(&backup::folder(root, cfg)?)?;
    Ok(all.into_iter().find(|e| e.reason == Reason::Auto))
}

fn last_uploaded(root: &Path) -> String {
    let text = fs::read_to_string(root.join(DONE_FILE)).unwrap_or_default();
    text.trim().to_owned()
}

/// The daemon's step after its backup: the newest automatic one goes up once. `None`: switched off,
/// or it is up already (looked up here, not on the network).
pub fn auto(root: &Path, cfg: &Config) -> Option<Out<String>> {
    let repo = cfg.backup.github.as_deref()?;
    auto_with(root, cfg, || GitHub::new(repo)).transpose()
}

fn auto_with<R: Remote>(
    root: &Path,
    cfg: &Config,
    open: impl FnOnce() -> Out<R>,
) -> Out<Option<String>> {
    let Some(newest) = newest_auto(root, cfg)? else {
        return Ok(None);
    };
    if last_uploaded(root) == newest.name {
        return Ok(None);
    }
    let keeper = Keeper::load(root)?
        .ok_or("there is no recovery key here; run `memb backup github setup`")?;
    let gone = upload(root, &open()?, &keeper, &newest, &cfg.backup)?;
    fs::write(root.join(DONE_FILE), &newest.name)
        .map_err(say("backup.uploaded cannot be written"))?;
    let mut line = format!(
        "backup uploaded to GitHub, encrypted: {} KiB",
        newest.bytes / 1024
    );
    if gone > 0 {
        line.push_str(&format!("; {gone} old one(s) removed there"));
    }
    Ok(Some(line))
}

/// For `memb doctor`: the state without asking the network, and whether it is a warning.
pub fn state(root: &Path, cfg: &Config, now: u64) -> Option<(bool, String)> {
    let repo = cfg.backup.github.as_deref()?;
    Some(match (Keeper::load(root), newest_auto(root, cfg)) {
        (Err(e), _) | (_, Err(e)) => (true, e),
        (Ok(None), _) => (true, format!("backups should go to {repo}, but there is no recovery key here; run `memb backup github setup {repo}`")),
        (_, Ok(None)) => (false, format!("backups go to {repo}, encrypted; the first one is not made yet")),
        (_, Ok(Some(newest))) => {
            if last_uploaded(root) == newest.name {
                (false, format!("the newest automatic backup is on GitHub ({repo}), encrypted"))
            } else {
                let days = now.saturating_sub(newest.made_ms) / DAY_MS;
                let late = days >= 2;
                (late, format!("the newest automatic backup is not on GitHub ({repo}) yet; the daemon tries every hour{}", if late { "; `memb backup github upload` says why it fails" } else { "" }))
            }
        }
    })
}

fn wanted(cfg: &Config) -> Out<GitHub> {
    let repo = cfg.backup.github.as_deref();
    GitHub::new(
        repo.ok_or("no repository is set; run `memb backup github setup <owner/repository>`")?,
    )
}

fn find(all: &[Asset], name: &str) -> Out<Asset> {
    let bare = |n: &str| n.strip_suffix(ENC).unwrap_or(n).to_owned();
    all.iter()
        .find(|a| bare(&a.name) == bare(name) && backup::read_name(&bare(&a.name)).is_some())
        .cloned()
        .ok_or_else(|| {
            "there is no such backup on GitHub; `memb backup github list` shows them".into()
        })
}

/// Gets one backup back into the backup folder, decrypted, where `memb import <name>` finds it.
fn get(
    root: &Path,
    remote: &dyn Remote,
    secret: &[u8; SECRET],
    dir: &Path,
    name: &str,
) -> Out<PathBuf> {
    let asset = find(&remote.assets()?, name)?;
    let plain = asset
        .name
        .strip_suffix(ENC)
        .unwrap_or(&asset.name)
        .to_owned();
    let dest = dir.join(&plain);
    if dest.exists() {
        return Err(format!("{plain} is in the backup folder already"));
    }
    let work = backup::Work::new(root)?;
    remote.download(&asset, work.path())?;
    let file = work.path().join(&asset.name);
    if let Some(digest) = &asset.digest {
        if file_digest(&file)?.1 != *digest {
            return Err("the download did not arrive whole; try again".into());
        }
    }
    fs::create_dir_all(dir).map_err(say("the backup folder cannot be made"))?;
    let partial = dir.join(format!("{plain}.partial"));
    let opened = (|| {
        let mut out = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&partial)
            .map_err(say("the backup cannot be written"))?;
        decrypt(
            secret,
            &mut File::open(&file).map_err(say("the download cannot be read"))?,
            &mut out,
        )?;
        out.sync_all()
            .map_err(say("the backup cannot be written"))?;
        drop(out);
        fs::rename(&partial, &dest).map_err(say("the backup cannot be named"))
    })();
    if opened.is_err() {
        let _ = fs::remove_file(&partial);
    }
    opened.map(|()| dest)
}

fn ask(question: &str, input: &mut dyn BufRead) -> String {
    eprint!("{question}");
    let _ = io::stderr().flush();
    let mut line = String::new();
    let _ = input.read_line(&mut line);
    line.trim().to_owned()
}

/// Whether the key fits one of the newest backups there: better known now than when it is needed.
fn opens_one(
    root: &Path,
    remote: &dyn Remote,
    there: &[Asset],
    secret: &[u8; SECRET],
) -> Out<bool> {
    let made = |a: &Asset| backup::read_name(a.name.strip_suffix(ENC)?).map(|(_, ms)| ms);
    let mut all: Vec<&Asset> = there.iter().filter(|a| made(a).is_some()).collect();
    all.sort_by_key(|a| std::cmp::Reverse(made(a)));
    for asset in all.iter().take(5) {
        let work = backup::Work::new(root)?;
        remote.download(asset, work.path())?;
        let mut file = File::open(work.path().join(&asset.name))
            .map_err(say("the download cannot be read"))?;
        if decrypt(secret, &mut file, &mut io::sink()).is_ok() {
            return Ok(true);
        }
    }
    Ok(all.is_empty())
}

/// Shows a new recovery key once and makes sure it was written down, or takes the one there is.
/// Only for a person at a terminal: in a chat the key would be recorded, and be in every backup.
fn setup(
    root: &Path,
    remote: &dyn Remote,
    is_terminal: bool,
    input: &mut dyn BufRead,
    show: &mut dyn Write,
) -> Out<()> {
    if !is_terminal {
        return Err("setup shows your recovery key, so it only runs in a terminal window of your own, not through an assistant: a chat is recorded, and the key would be in it. Open a terminal (on Windows: PowerShell) and run it there".into());
    }
    if !remote.is_private()? {
        return Err(NOT_PRIVATE.into());
    }
    // A damaged file is an error here: it may hold the only copy of the key.
    if Keeper::load(root)?.is_some() {
        eprintln!("This machine has its recovery key already; it stays as it is.");
        return Ok(());
    }
    let there = remote.assets()?;
    let have = ask(
        if there.is_empty() {
            "If you have a memb recovery key already, type it. For a new one, just press Enter: "
        } else {
            "This repository holds memb backups. Type their recovery key, or press Enter for a new one (the old backups then still need the old key): "
        },
        input,
    );
    let secret = if have.is_empty() {
        let secret = random::<SECRET>()?;
        let text = key_text(&secret);
        let written = writeln!(
            show,
            "\nYour recovery key:\n\n    {text}\n\nWrite it down where you find it without this PC, for example in a password manager.\nWithout it nobody can open the backups on GitHub, memb and GitHub included. It is not shown again.\n"
        );
        written.map_err(say("the key cannot be shown"))?;
        let last = text.rsplit('-').next().unwrap_or_default().to_owned();
        if ask("To go on, type its last five characters: ", input).to_ascii_uppercase() != last {
            return Err("that is not the end of the key; nothing was set up".into());
        }
        secret
    } else {
        let secret = key_from_text(&have)?;
        if !there.is_empty() && !opens_one(root, remote, &there, &secret)? {
            return Err("that recovery key opens none of the newest backups in this repository; nothing was set up".into());
        }
        secret
    };
    let machine = random::<8>()?.iter().map(|b| format!("{b:02x}")).collect();
    Keeper {
        key: key_text(&secret),
        machine,
    }
    .save(root)
}

pub fn run(root: &Path, cfg: &Config, args: &[&str]) -> Option<Out<()>> {
    use std::io::IsTerminal;
    let input = &mut io::stdin().lock();
    Some(match args {
        ["setup", repo] => GitHub::new(repo).and_then(|remote| {
            let is_terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
            setup(root, &remote, is_terminal, input, &mut io::stdout())?;
            crate::setup::config_set(root, "backup.github", repo, true)?;
            println!("Done. The daemon uploads the newest backup within the hour once it is restarted, and each new one after that. `memb backup github upload` does it now.");
            Ok(())
        }),
        ["off"] => crate::setup::config_unset(root, "backup.github", true).map(|_| {
            println!("Backups stay on this machine once the daemon is restarted. What is on GitHub stays there.");
        }),
        ["upload"] | ["upload", _] => (|| {
            let remote = wanted(cfg)?;
            let keeper = Keeper::load(root)?.ok_or("there is no recovery key here; run `memb backup github setup`")?;
            let all = backup::entries(&backup::folder(root, cfg)?)?;
            let name = args.get(1).copied();
            let chosen = all.iter().find(|e| match name {
                Some(n) => e.name == n,
                None => e.reason == Reason::Auto,
            });
            let chosen = chosen.ok_or("there is no such backup here; `memb backup list` shows them")?;
            let gone = upload(root, &remote, &keeper, chosen, &cfg.backup)?;
            if newest_auto(root, cfg)?.is_some_and(|n| n.name == chosen.name) {
                fs::write(root.join(DONE_FILE), &chosen.name).map_err(say("backup.uploaded cannot be written"))?;
            }
            println!("Uploaded {} to {}, encrypted.{}", chosen.name, remote.repo, if gone > 0 { format!(" {gone} old one(s) removed there.") } else { String::new() });
            Ok(())
        })(),
        ["list"] => (|| {
            let remote = wanted(cfg)?;
            let mut all = remote.assets()?;
            all.sort_by(|a, b| b.name.cmp(&a.name));
            let own = Keeper::load(root)?.map(|k| k.tag());
            for a in &all {
                let from = match (&a.device, own.as_ref() == Some(&a.tag)) {
                    (Some(d), true) => format!("{d} (this machine)"),
                    (Some(d), false) => d.clone(),
                    (None, true) => "this machine".into(),
                    (None, false) => "another machine".into(),
                };
                println!("{}  {} KiB  {from}", a.name.strip_suffix(ENC).unwrap_or(&a.name), a.bytes / 1024);
            }
            println!("{} backup(s) in {}. `memb backup github get <name>` brings one here.", all.len(), remote.repo);
            Ok(())
        })(),
        ["get", name] => (|| {
            let remote = wanted(cfg)?;
            let keeper = Keeper::load(root)?.ok_or("there is no recovery key here; run `memb backup github setup` and type yours")?;
            let path = get(root, &remote, &keeper.secret()?, &backup::folder(root, cfg)?, name)?;
            let name = path.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned());
            println!("{name} is in the backup folder. `memb import {name}` brings back what is missing, with --replace you go back to it.");
            Ok(())
        })(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_store::{utc_stamp, Store};
    use std::cell::{Cell, RefCell};

    struct Root(PathBuf);

    impl Root {
        fn new(tag: &str) -> Self {
            let id = random::<8>()
                .unwrap()
                .iter()
                .map(|b| b.to_string())
                .collect::<String>();
            let dir = std::env::temp_dir().join(format!("memb-cloud-{tag}-{id}"));
            fs::create_dir_all(dir.join("data")).unwrap();
            fs::create_dir_all(dir.join("backups")).unwrap();
            Root(dir)
        }
        fn data(&self) -> PathBuf {
            self.0.join("data")
        }
        fn backups(&self) -> PathBuf {
            self.0.join("backups")
        }
        fn backup(&self, kind: &str, ms: u64) -> String {
            let name = format!("memb-{kind}-{}.tar.gz", utc_stamp(ms));
            fs::write(
                self.backups().join(&name),
                format!("private words of {name}"),
            )
            .unwrap();
            name
        }
        fn setup(&self, remote: &Fake) -> String {
            let key = key_text(&[7; SECRET]);
            let mut input = format!("{key}\n");
            setup(
                &self.data(),
                remote,
                true,
                &mut input.as_bytes(),
                &mut io::sink(),
            )
            .unwrap();
            input.truncate(key.len());
            input
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct Fake {
        is_public: Cell<bool>,
        breaks: Cell<bool>,
        files: RefCell<Vec<(Asset, Vec<u8>)>>,
    }

    impl Remote for &Fake {
        fn is_private(&self) -> Out<bool> {
            (*self).is_private()
        }
        fn assets(&self) -> Out<Vec<Asset>> {
            (*self).assets()
        }
        fn upload(&self, tag: &str, device: &str, file: &Path) -> Out<()> {
            (*self).upload(tag, device, file)
        }
        fn delete(&self, asset: &Asset) -> Out<()> {
            (*self).delete(asset)
        }
        fn download(&self, asset: &Asset, folder: &Path) -> Out<()> {
            (*self).download(asset, folder)
        }
    }

    impl Remote for Fake {
        fn is_private(&self) -> Out<bool> {
            Ok(!self.is_public.get())
        }
        fn assets(&self) -> Out<Vec<Asset>> {
            Ok(self.files.borrow().iter().map(|(a, _)| a.clone()).collect())
        }
        fn upload(&self, tag: &str, device: &str, file: &Path) -> Out<()> {
            let mut raw = fs::read(file).unwrap();
            let (_, digest) = file_digest(file)?;
            if self.breaks.get() {
                raw.pop();
            }
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            self.files
                .borrow_mut()
                .retain(|(a, _)| a.tag != tag || a.name != name);
            let asset = Asset {
                tag: tag.into(),
                device: Some(device.into()),
                name,
                bytes: raw.len() as u64,
                digest: Some(digest),
            };
            self.files.borrow_mut().push((asset, raw));
            Ok(())
        }
        fn delete(&self, asset: &Asset) -> Out<()> {
            self.files.borrow_mut().retain(|(a, _)| a != asset);
            Ok(())
        }
        fn download(&self, asset: &Asset, folder: &Path) -> Out<()> {
            let files = self.files.borrow();
            let (_, raw) = files.iter().find(|(a, _)| a == asset).unwrap();
            fs::write(folder.join(&asset.name), raw).map_err(|e| e.to_string())
        }
    }

    fn sealed(data: &[u8], secret: &[u8; SECRET]) -> Vec<u8> {
        let mut out = Vec::new();
        encrypt(secret, &mut &data[..], &mut out).unwrap();
        out
    }

    fn opened(file: &[u8], secret: &[u8; SECRET]) -> Out<Vec<u8>> {
        let mut out = Vec::new();
        decrypt(secret, &mut &file[..], &mut out).map(|()| out)
    }

    #[test]
    fn a_file_opens_only_whole_and_only_with_its_key() {
        let secret = random::<SECRET>().unwrap();
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 2 * CHUNK + 5] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let file = sealed(&data, &secret);
            assert_eq!(opened(&file, &secret).unwrap(), data, "{size}");
        }
        let data = vec![5u8; 2 * CHUNK + 9];
        let file = sealed(&data, &secret);
        assert_ne!(file, sealed(&data, &secret), "never the same file twice");
        assert!(!file.windows(16).any(|w| w == [5u8; 16]));
        let mut other = secret;
        other[0] ^= 1;
        assert_eq!(opened(&file, &other).unwrap_err(), WRONG_KEY);
        let head = MAGIC.len() + SALT;
        let piece = CHUNK + TAG_LEN;
        for at in [MAGIC.len(), head, head + piece + 3, file.len() - 1] {
            let mut bad = file.clone();
            bad[at] ^= 1;
            assert!(opened(&bad, &secret).is_err(), "changed at {at}");
        }
        // Cut off at the end of a piece, a piece left out, two pieces swapped, one more added.
        assert!(opened(&file[..head + piece], &secret).is_err());
        assert!(opened(&file[..head + 2 * piece], &secret).is_err());
        let (a, b) = (
            &file[head..head + piece],
            &file[head + piece..head + 2 * piece],
        );
        let last = &file[head + 2 * piece..];
        assert!(opened(&[&file[..head], a, last].concat(), &secret).is_err());
        assert!(opened(&[&file[..head], b, a, last].concat(), &secret).is_err());
        assert!(opened(&[&file[..], last].concat(), &secret).is_err());
        assert!(opened(b"MEMBENC1", &secret)
            .unwrap_err()
            .contains("not an encrypted"));
    }

    #[test]
    fn a_recovery_key_survives_being_typed() {
        let secret = random::<SECRET>().unwrap();
        let text = key_text(&secret);
        assert_eq!((text.len(), text.matches('-').count()), (47, 7));
        assert_eq!(key_from_text(&text).unwrap(), secret);
        let sloppy = text
            .to_lowercase()
            .replace('-', " ")
            .replace('0', "o")
            .replace('1', "l");
        assert_eq!(key_from_text(&sloppy).unwrap(), secret);
        let mut wrong = text.clone().into_bytes();
        wrong[3] = if wrong[3] == b'7' { b'8' } else { b'7' };
        let wrong = String::from_utf8(wrong).unwrap();
        assert!(key_from_text(&wrong).unwrap_err().contains("typing error"));
        for bad in ["", "abc", &text[..46], "U".repeat(40).as_str()] {
            assert!(
                key_from_text(bad)
                    .unwrap_err()
                    .contains("not a recovery key"),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_new_key_is_shown_only_to_a_person_and_must_be_written_down() {
        let (r, remote) = (Root::new("setup"), Fake::default());
        let mut screen = Vec::new();
        let e = setup(&r.data(), &remote, false, &mut &b"\n"[..], &mut screen).unwrap_err();
        assert!(e.contains("terminal window of your own") && screen.is_empty());
        remote.is_public.set(true);
        assert_eq!(
            setup(&r.data(), &remote, true, &mut &b"\n"[..], &mut screen).unwrap_err(),
            NOT_PRIVATE
        );
        remote.is_public.set(false);
        assert!(setup(
            &r.data(),
            &remote,
            true,
            &mut &b"\nwrong\n"[..],
            &mut screen
        )
        .is_err());
        assert!(String::from_utf8(screen)
            .unwrap()
            .contains("Your recovery key"));
        assert!(
            Keeper::load(&r.data()).unwrap().is_none(),
            "nothing is kept of it"
        );
        r.setup(&remote);
        let kept = Keeper::load(&r.data()).unwrap().unwrap();
        assert_eq!(kept.secret().unwrap(), [7; SECRET]);
        // A second setup keeps the key.
        setup(&r.data(), &remote, true, &mut &b"\n"[..], &mut io::sink()).unwrap();
        assert!(Keeper::load(&r.data()).unwrap().unwrap() == kept);
    }

    #[test]
    fn the_newest_backup_goes_up_once_and_old_ones_of_this_machine_go() {
        let (r, remote, day) = (Root::new("auto"), Fake::default(), DAY_MS);
        let (root, now) = (r.data(), 1_800_000_000_000);
        let mut cfg = Config::default();
        assert!(
            auto(&root, &cfg).is_none(),
            "off unless a repository is set"
        );
        cfg.backup.github = Some("me/box".into());
        cfg.backup.keep = 2;
        let go = || auto_with(&root, &cfg, || Ok(&remote));
        assert!(go().unwrap().is_none(), "no backup yet");
        r.backup("auto", now);
        assert!(go().unwrap_err().contains("no recovery key"));
        assert!(state(&root, &cfg, now).unwrap().0);
        r.setup(&remote);
        let tag = Keeper::load(&root).unwrap().unwrap().tag();
        // What others have there is not touched.
        let old = |tag: &str, name: String| {
            let asset = Asset {
                tag: tag.into(),
                device: None,
                name,
                bytes: 1,
                digest: None,
            };
            remote.files.borrow_mut().push((asset, vec![0]));
        };
        for n in 1..=3 {
            old(
                &tag,
                format!("memb-auto-{}.tar.gz.enc", utc_stamp(now - 7 * n * day)),
            );
        }
        old(
            "memb-0011223344556677",
            format!("memb-auto-{}.tar.gz.enc", utc_stamp(1)),
        );
        old(&tag, format!("memb-manual-{}.tar.gz.enc", utc_stamp(1)));
        old(&tag, "holiday.jpg".into());
        assert!(go().unwrap().unwrap().contains("2 old one(s) removed"));
        assert_eq!(remote.files.borrow().len(), 5);
        assert!(go().unwrap().is_none(), "once");
        assert!(!state(&root, &cfg, now).unwrap().0);
        // Nothing readable is up there, and the work folder is gone.
        let raw = remote
            .files
            .borrow()
            .iter()
            .find(|(_, raw)| raw.len() > 1)
            .unwrap()
            .1
            .clone();
        assert!(!String::from_utf8_lossy(&raw).contains("private"));
        assert!(!fs::read_dir(&root)
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().starts_with(".transfer")));
        // A repository made public, or an upload that breaks off: nothing goes, and it is tried again.
        r.backup("auto", now + 7 * day);
        remote.is_public.set(true);
        assert_eq!(go().unwrap_err(), NOT_PRIVATE);
        assert_eq!(remote.files.borrow().len(), 5);
        remote.is_public.set(false);
        remote.breaks.set(true);
        assert!(go().unwrap_err().contains("did not arrive whole"));
        assert_eq!(remote.files.borrow().len(), 6, "no old one was removed");
        let (late, line) = state(&root, &cfg, now + 9 * day).unwrap();
        assert!(late && line.contains("not on GitHub"), "{line}");
        remote.breaks.set(false);
        assert!(go().unwrap().unwrap().contains("1 old one(s) removed"));
        // An old one that is uploaded by name stays, although newer ones fill the places.
        let early = r.backup("auto", now - 30 * day);
        let all = backup::entries(&r.backups()).unwrap();
        let early = all.iter().find(|e| e.name == early).unwrap();
        let keeper = Keeper::load(&root).unwrap().unwrap();
        let one = Backup {
            keep: 1,
            device: Some("linux Büro".into()),
            ..Default::default()
        };
        upload(&root, &remote, &keeper, early, &one).unwrap();
        let shown = remote.assets().unwrap();
        let shown = shown.iter().find(|a| a.name.starts_with(&early.name));
        assert_eq!(shown.unwrap().device.as_deref(), Some("linux Büro"));
        assert!(check_device(&device(&Backup::default())).is_ok());
        for bad in ["", " a", "a#b", "a\nb", "a/b", &"x".repeat(65)] {
            assert!(check_device(bad).is_err(), "{bad:?}");
        }
        let names: Vec<String> = remote
            .assets()
            .unwrap()
            .into_iter()
            .filter(|a| a.tag == tag)
            .map(|a| a.name)
            .collect();
        assert!(names.contains(&format!("{}{ENC}", early.name)), "{names:?}");
        assert!(
            names.contains(&format!("{}{ENC}", all[0].name)),
            "the newest stays too"
        );
    }

    #[test]
    fn another_machine_gets_a_backup_back_with_the_key() {
        let (a, b, remote) = (Root::new("from"), Root::new("to"), Fake::default());
        let mut cfg = Config::default();
        cfg.backup.github = Some("me/box".into());
        let store = Store::open(&a.data()).unwrap();
        let made = backup::create(store.root(), &a.backups(), Reason::Auto).unwrap();
        let key = a.setup(&remote);
        auto_with(&a.data(), &cfg, || Ok(&remote)).unwrap();
        let name = made
            .path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let bring = |secret: &[u8; SECRET]| get(&b.data(), &remote, secret, &b.backups(), &name);
        assert_eq!(bring(&[1; SECRET]).unwrap_err(), WRONG_KEY);
        assert_eq!(
            fs::read_dir(b.backups()).unwrap().count(),
            0,
            "nothing half done"
        );
        let path = bring(&key_from_text(&key).unwrap()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), fs::read(&made.path).unwrap());
        assert!(bring(&[7; SECRET]).unwrap_err().contains("already"));
        for bad in ["memb-auto-1.tar.gz", "../x", ""] {
            assert!(get(&b.data(), &remote, &[7; SECRET], &b.backups(), bad).is_err());
        }
        // Its own backups go under a name of its own; setup takes the key only if it fits.
        let other = format!("{}\n", key_text(&[9; SECRET]));
        let e = setup(
            &b.data(),
            &remote,
            true,
            &mut other.as_bytes(),
            &mut io::sink(),
        );
        assert!(e.unwrap_err().contains("opens none"));
        assert!(Keeper::load(&b.data()).unwrap().is_none());
        b.setup(&remote);
        // A damaged key file is not written over: it may hold the only copy.
        let kept = fs::read(b.data().join(KEY_FILE)).unwrap();
        fs::write(b.data().join(KEY_FILE), "{").unwrap();
        let e = setup(&b.data(), &remote, true, &mut &b"\n"[..], &mut io::sink());
        assert!(e.unwrap_err().contains("damaged"));
        assert_eq!(fs::read(b.data().join(KEY_FILE)).unwrap(), b"{");
        fs::write(b.data().join(KEY_FILE), kept).unwrap();
        // Nor does a copied data folder share a release with the original.
        let keeper = Keeper::load(&a.data()).unwrap().unwrap();
        assert_ne!(keeper.tag_on("DESK"), keeper.tag_on("LAPTOP"));
        assert_eq!(keeper.tag_on("DESK"), keeper.tag_on("desk"));
        let tag = |r: &Root| Keeper::load(&r.data()).unwrap().unwrap().tag();
        assert_ne!(tag(&a), tag(&b));
    }

    #[test]
    fn what_github_really_answers_is_understood() {
        // Captured with `gh api` from a public repository of memb's own.
        let raw = include_str!("../tests/data/github.json");
        let all: Value = serde_json::from_str(raw).unwrap();
        let mut repo = all["repository"].clone();
        assert!(!read_private(&repo.to_string()).unwrap());
        repo["private"] = true.into();
        assert!(read_private(&repo.to_string()).unwrap());
        assert!(!read_private("{}").unwrap(), "not said is not private");
        assert!(read_private("<html>").is_err());
        // One page is one list.
        let list = all["releases"][0].to_string();
        assert!(
            read_assets(&list).unwrap().is_empty(),
            "a release that is not memb's"
        );
        let list = list.replace("\"v0.62.0\"", "\"memb-0011223344556677\"");
        let found = read_assets(&list).unwrap();
        assert_eq!(found[0].tag, "memb-0011223344556677");
        assert!(found[0].device.is_some(), "the title of the release");
        let plain =
            r#"[{"tag_name":"memb-1","name":"memb-1","assets":[{"state":"uploaded","name":"x"}]}]"#;
        assert_eq!(read_assets(plain).unwrap()[0].device, None, "before 0.66.1");
        assert_eq!(
            (found[0].name.as_str(), found[0].bytes),
            ("memb-0.62.0.zip", 23_703_394)
        );
        assert!(found[0]
            .digest
            .as_ref()
            .unwrap()
            .starts_with("sha256:d12b060f"));
        let cut = list.replace("\"uploaded\"", "\"starter\"");
        assert!(
            read_assets(&cut).unwrap().is_empty(),
            "an upload that was cut off"
        );
        assert!(read_assets("[]").unwrap().is_empty());
        assert!(read_assets("").is_err(), "nothing said is not no backups");
        let file = Path::new("data#2").join("memb-auto-1.tar.gz.enc");
        let (folder, what) = to_upload(&file, "desk");
        assert_eq!(folder, Some(Path::new("data#2")));
        assert_eq!(what, "memb-auto-1.tar.gz.enc#memb-auto-1.tar.gz.enc (desk)");
        // Two pages: one list after the other, as an older `gh` writes them.
        for between in ["", "\n"] {
            let both = read_assets(&format!("{list}{between}{list}")).unwrap();
            assert_eq!(both.len(), 2 * found.len());
        }
        assert!(read_assets(&format!("{list}[")).is_err(), "a page cut off");
    }

    #[test]
    fn a_repository_name_cannot_be_anything_else() {
        for good in ["me/box", "a-b/c.d_e"] {
            assert!(check_repo(good).is_ok(), "{good}");
        }
        for bad in [
            "box",
            "a/b/c",
            "/b",
            "a/",
            "-x/b",
            "a/..",
            "a/b c",
            "https://github.com/a/b",
        ] {
            assert!(check_repo(bad).is_err(), "{bad}");
        }
    }
}
