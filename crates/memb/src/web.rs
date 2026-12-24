//! Loopback-only HTTP transport for the shared inspector. It reads; the only things it changes
//! (0.51.0) are a `config.toml` setting and the daemon, and each takes a preview and then a
//! confirmation of exactly that preview.

use super::{monitor, viewer};
use crate::switches::Switches;
use memb_store::Store;
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    time::{Duration, Instant},
};

const MAX_HEADERS: usize = 8 * 1024;
const SOCKET_BUDGET: Duration = Duration::from_secs(2);
const HTML: &str = "text/html; charset=utf-8";
const JSON: &str = "application/json";
const TEXT: &str = "text/plain; charset=utf-8";

/// The key the page sends (0.52.0): made once and kept in the data folder, so a bookmarked URL
/// keeps working when the daemon restarts. `web.key` is deleted to change it. The key is written
/// whole to a file of its own and then linked to `web.key` (0.52.2): the link fails if the name is
/// taken, so of two starters that meet at the first start one wins and the other reads the winner's
/// key, and no one ever sees a half-written file or has to wait for one. A file that is not a key
/// is replaced in one step (a rename), never removed first, and what is on disk after the step is
/// what is returned. Of two starters that meet over such a file the later wins, and the earlier
/// one's page needs the next restart; that takes a damaged `web.key` and the same moment.
pub fn access_key(root: &std::path::Path) -> io::Result<String> {
    use std::io::ErrorKind;
    let path = root.join("web.key");
    let valid = |text: &str| {
        let t = text.trim();
        (t.len() == 32 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| t.to_string())
    };
    let on_disk = || {
        std::fs::read_to_string(&path)
            .ok()
            .as_deref()
            .and_then(valid)
    };
    std::fs::create_dir_all(root)?;
    // Temporary files a crashed starter left (older than a minute) go.
    if let Ok(dir) = std::fs::read_dir(root) {
        for entry in dir.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(60));
            if name.starts_with("web.key.") && name.ends_with(".tmp") && old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    for _ in 0..5 {
        if let Some(key) = on_disk() {
            return Ok(key);
        }
        let key = page_nonce()?;
        let temp = root.join(format!("web.key.{}.{}.tmp", std::process::id(), &key[..8]));
        std::fs::write(&temp, format!("{key}\n"))?;
        let linked = std::fs::hard_link(&temp, &path);
        match linked {
            Ok(()) => {
                let _ = std::fs::remove_file(&temp);
                return Ok(on_disk().unwrap_or(key));
            }
            // Taken: if it is a key, it is the answer; if not, it is junk and is replaced.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if let Some(found) = on_disk() {
                    let _ = std::fs::remove_file(&temp);
                    return Ok(found);
                }
                let replaced = std::fs::rename(&temp, &path);
                let _ = std::fs::remove_file(&temp);
                replaced?;
                return Ok(on_disk().unwrap_or(key));
            }
            // A folder that cannot hold a link (some network and FAT drives): make the file
            // exclusively and write it at once; if someone else made it first, read theirs.
            Err(_) => {
                let _ = std::fs::remove_file(&temp);
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(mut file) => {
                        file.write_all(format!("{key}\n").as_bytes())?;
                        return Ok(key);
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(e) => return Err(e),
                }
            }
        }
    }
    Err(io::Error::other("web.key cannot be made"))
}

/// The private address of the inspector: the page and the key it needs.
pub fn private_url(root: &std::path::Path, port: u16) -> io::Result<String> {
    Ok(format!("http://127.0.0.1:{port}/#{}", access_key(root)?))
}

pub fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
}

/// `memb web`: serves in the foreground and prints the private URL.
pub fn serve(store: Store, sw: Switches, port: u16) -> io::Result<()> {
    let listener = bind(port)?;
    let access_key = access_key(store.root())?;
    {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "http://{}/#{access_key}", listener.local_addr()?)?;
        stdout.flush()?;
    }
    run(listener, store, sw, access_key, |m| eprintln!("{m}"))
}

/// The most requests served at once (0.52.1). A request over the limit is answered with a
/// 503 at once and closed, so a flood of connections costs the page a refusal, never the daemon.
const MAX_WORKERS: usize = 32;

/// How many API requests may work on the stores at once (0.52.1). A store file lets one opener
/// in at a time and a waiter gives up after about three seconds, so a page that asks for a dozen
/// things at once must queue them here, not at the file.
const MAX_STORE_USERS: usize = 4;

struct Gate {
    inside: std::sync::Mutex<usize>,
    freed: std::sync::Condvar,
}

static STORE_GATE: Gate = Gate {
    inside: std::sync::Mutex::new(0),
    freed: std::sync::Condvar::new(),
};

/// A place in the gate, held while a request works on the stores.
struct Place;

impl Place {
    fn take() -> Self {
        let mut inside = STORE_GATE.inside.lock().unwrap_or_else(|e| e.into_inner());
        while *inside >= MAX_STORE_USERS {
            inside = STORE_GATE
                .freed
                .wait(inside)
                .unwrap_or_else(|e| e.into_inner());
        }
        *inside += 1;
        Place
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut inside = STORE_GATE.inside.lock().unwrap_or_else(|e| e.into_inner());
        *inside -= 1;
        STORE_GATE.freed.notify_one();
    }
}

/// What the server shares between its request threads (0.52.2).
struct Ctx {
    host: String,
    origin: String,
    store: Store,
    access_key: String,
    /// The change the page has offered and not yet had confirmed.
    pending: std::sync::Mutex<Option<Pending>>,
    /// Answers to reads, reused while what they were made from has not changed.
    cache: std::sync::Mutex<BTreeMap<String, Cached>>,
}

struct Cached {
    made: Instant,
    /// What the stores, the forms and the config looked like then.
    print: String,
    body: String,
}

/// How long a read may be reused, if it may be at all. Answers that are a function of the data of
/// the Memory Pocket and the config (checked by `fingerprint` on every request) may live 45
/// seconds; answers that also look at the machine (the daemon, the processes, the curator's
/// files) or at the pocket records ten seconds. The vector counts in the Memory Pocket's detail
/// may lag by up to the 45, as embeddings are written without moving the data version.
fn cache_life(path: &str, query: &str) -> Option<Duration> {
    match path {
        // The Memory Pocket's detail follows the data version of its store.
        "/api/pockets" if query == "id=memory" => Some(Duration::from_secs(45)),
        "/api/graph" | "/api/graphcheck" | "/api/history" | "/api/snapshot" => {
            Some(Duration::from_secs(45))
        }
        // A pocket's title, description and attached forms are kept in its record, which a
        // change from outside (`memb pocket update`) writes without moving the data version, so
        // these are kept for a short time only.
        "/api/pockets" | "/api/forms" | "/api/health" | "/api/monitor" | "/api/evidence"
        | "/api/proposals" | "/api/report" => Some(Duration::from_secs(10)),
        // The page's fragments look at the machine and the pocket records too. Checks, settings
        // and logs are read every time: whoever opens them asks for the state now.
        "/ui/status" | "/ui/pockets" | "/ui/pocket" | "/ui/forms" | "/ui/form" | "/ui/pulse"
        | "/ui/activity" | "/ui/curator" | "/ui/scrolls" | "/ui/history" | "/ui/health" => {
            Some(Duration::from_secs(10))
        }
        _ => None,
    }
}

const CACHE_ENTRIES: usize = 32;
/// An answer larger than this is not kept: 32 of them are at most 32 MiB.
const CACHE_BODY_MAX: usize = 1024 * 1024;

/// A short text that changes when any store, the forms or the config changes: the data version of
/// each store (the first two words of its `kb.version`, which move on a write and not on a read:
/// opening a store, even to read, rewrites its file and so its size and time, which therefore are
/// not looked at), the config, the form files and the pocket folders. Reading it is a few small
/// files and some `stat` calls, nothing like the work it saves.
fn fingerprint(root: &std::path::Path) -> String {
    use std::fmt::Write as _;
    fn file(out: &mut String, path: &std::path::Path) {
        match std::fs::metadata(path) {
            Ok(m) => {
                let t = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                let _ = write!(out, "{}:{t};", m.len());
            }
            Err(_) => out.push_str("-;"),
        }
    }
    let mut out = String::new();
    for store in
        [root.to_path_buf()]
            .into_iter()
            .chain(match std::fs::read_dir(root.join("pockets")) {
                Ok(dir) => {
                    let mut names: Vec<_> = dir.flatten().map(|e| e.path()).collect();
                    names.sort();
                    names
                }
                Err(_) => Vec::new(),
            })
    {
        let _ = write!(
            out,
            "{}|",
            store.file_name().and_then(|n| n.to_str()).unwrap_or("")
        );
        let version = std::fs::read_to_string(store.join("kb.version")).unwrap_or_default();
        for word in version.split_whitespace().take(2) {
            out.push_str(&word.chars().take(24).collect::<String>());
            out.push(' ');
        }
        out.push(';');
    }
    file(&mut out, &root.join("config.toml"));
    // The form registry is a store file too: reading it rewrites its time, so only its size is
    // looked at (a change of a form is also bounded by the short life of the answers that use it).
    if let Ok(dir) = std::fs::read_dir(root.join("forms")) {
        let mut files: Vec<_> = dir.flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            let _ = write!(
                out,
                "{}:{};",
                f.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                std::fs::metadata(&f).map_or(0, |m| m.len())
            );
        }
    }
    out
}

/// One request being served: counted while it lives, whatever way its thread ends.
struct Worker(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Worker {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The accept loop, used by `memb web` and by the daemon (on a thread of its own). Every
/// connection is served on a thread of its own (0.52.1), so one slow or silent client holds up
/// nobody else, and a panic in one request ends that request only. The switches are read again for
/// every request, so a change made on the page or in config.toml shows at once. `log` hears what
/// went wrong, in fixed words.
pub fn run(
    listener: TcpListener,
    store: Store,
    sw: Switches,
    access_key: String,
    log: fn(&str),
) -> io::Result<()> {
    use std::sync::{atomic::AtomicUsize, atomic::Ordering, Arc, Mutex};
    let host = listener.local_addr()?.to_string();
    let origin = format!("http://{host}");
    let shared = Arc::new(Ctx {
        host,
        origin,
        store,
        access_key,
        pending: Mutex::new(None),
        cache: Mutex::new(BTreeMap::new()),
    });
    let sw = Arc::new(sw);
    let busy = Arc::new(AtomicUsize::new(0));
    let mut failures = 0u32;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                failures = 0;
                if busy.fetch_add(1, Ordering::SeqCst) >= MAX_WORKERS {
                    busy.fetch_sub(1, Ordering::SeqCst);
                    let _ = reject(&mut stream, "503 Service Unavailable");
                    continue;
                }
                let guard = Worker(busy.clone());
                let (shared, sw) = (shared.clone(), sw.clone());
                let spawned = std::thread::Builder::new()
                    .name("inspector-request".into())
                    .spawn(move || {
                        let _guard = guard;
                        let now = sw.refresh(shared.store.root());
                        // Read again for every request, like the switches. A config that cannot be
                        // read keeps the key required.
                        let need_key = crate::config::Config::load(shared.store.root())
                            .map_or(true, |c| c.web.require_key);
                        let outcome =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                // Client disconnects and timeouts end the request, nothing more.
                                let _ = handle(&mut stream, &shared, &now, need_key);
                            }));
                        if outcome.is_err() {
                            log("memb: an inspector request stopped unexpectedly");
                        }
                    });
                if spawned.is_err() {
                    log("memb: the inspector could not start a thread for a request");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            // A connection that fell over between the queue and us, or a moment of no resources:
            // wait and go on. Only a listener that fails over and over is given up.
            Err(err) => {
                failures += 1;
                if failures > 100 {
                    return Err(err);
                }
                if failures == 1 {
                    log("memb: the inspector could not accept a connection; trying again");
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

type Status = &'static str;

/// The one change the page has asked to make and not yet confirmed: what it is, the token that
/// confirms it, and when the offer lapses.
struct Pending {
    what: String,
    token: String,
    expires: Instant,
}

const CONFIRM_WINDOW: Duration = Duration::from_secs(60);
/// The paths that change something. Everything else is read only.
const WRITE_PATHS: [&str; 4] = [
    "/api/config/set",
    "/api/config/unset",
    "/api/daemon/restart",
    "/api/scroll/title",
];

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(left)
    }
}

fn read_headers(stream: &mut TcpStream, buf: &mut [u8]) -> Result<usize, Status> {
    let deadline = Instant::now() + SOCKET_BUDGET;
    let mut used = 0;
    while used < buf.len() {
        let timeout = remaining(deadline).map_err(|_| "408 Request Timeout")?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|_| "400 Bad Request")?;
        match stream.read(&mut buf[used..]) {
            Ok(0) => return Err("400 Bad Request"),
            Ok(n) => {
                // Only the last three previous bytes could start a new terminator.
                if let Some(end) = buf[used.saturating_sub(3)..used + n]
                    .windows(4)
                    .position(|part| part == b"\r\n\r\n")
                {
                    return Ok(used.saturating_sub(3) + end);
                }
                used += n;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Err("408 Request Timeout");
            }
            Err(_) => return Err("400 Bad Request"),
        }
    }
    Err("431 Request Header Fields Too Large")
}

struct Request<'a> {
    method: &'a str,
    target: &'a str,
    headers: BTreeMap<String, &'a str>,
}

impl<'a> Request<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        let mut lines = std::str::from_utf8(bytes).ok()?.split("\r\n");
        let mut request_line = lines.next()?.split(' ');
        let method = request_line.next()?;
        let target = request_line.next()?;
        let version = request_line.next()?;
        if !token(method)
            || !target.starts_with('/')
            || target.starts_with("//")
            || !target.bytes().all(|b| b.is_ascii_graphic() && b != b'#')
            || !matches!(version, "HTTP/1.0" | "HTTP/1.1")
            || request_line.next().is_some()
        {
            return None;
        }
        let mut headers = BTreeMap::new();
        for line in lines {
            let (name, value) = line.split_once(':')?;
            if !token(name)
                || value.bytes().any(|b| b != b'\t' && (b < b' ' || b == 127))
                || headers
                    .insert(name.to_ascii_lowercase(), value.trim_matches([' ', '\t']))
                    .is_some()
            {
                return None;
            }
        }
        Some(Self {
            method,
            target,
            headers,
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).copied()
    }

    fn authorize(&self, host: &str, origin: &str) -> Result<(), Status> {
        if self.header("host") != Some(host)
            || self.header("origin").is_some_and(|value| value != origin)
            || !matches!(
                self.header("sec-fetch-site"),
                None | Some("same-origin" | "none")
            )
        {
            return Err("403 Forbidden");
        }
        let path = self.target.split('?').next().unwrap_or("");
        if self.method == "POST" && WRITE_PATHS.contains(&path) {
            // A change must come from this page: the browser names it in Origin.
            if self.header("origin") != Some(origin) {
                return Err("403 Forbidden");
            }
        } else if self.method != "GET" {
            return Err("405 Method Not Allowed");
        }
        if self.header("transfer-encoding").is_some()
            || !matches!(self.header("content-length"), None | Some("0"))
            || self.header("expect").is_some()
        {
            return Err("400 Bad Request");
        }
        Ok(())
    }
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn args(query: &str) -> Result<Value, &'static str> {
    let mut args = Map::new();
    if !query.is_empty() {
        for field in query.split('&') {
            let (name, value) = field.split_once('=').ok_or("invalid query parameter")?;
            let name = decode(name)?;
            if !matches!(
                name.as_str(),
                "after"
                    | "query"
                    | "pocket"
                    | "retired"
                    | "id"
                    | "form"
                    | "where"
                    | "node"
                    | "since"
                    | "key"
                    | "value"
                    | "confirm"
                    | "status"
                    | "offset"
                    | "limit"
                    | "session"
                    | "chunk"
                    | "from"
                    | "to"
                    | "tz"
                    | "source"
                    | "problems"
                    | "title"
            ) {
                return Err("unexpected query parameter");
            }
            if args.insert(name, Value::String(decode(value)?)).is_some() {
                return Err("duplicate query parameter");
            }
        }
    }
    Ok(Value::Object(args))
}

fn decode(value: &str) -> Result<String, &'static str> {
    fn hex(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let mut bytes = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'+' => b' ',
            b'%' => {
                let high = bytes.next().and_then(hex).ok_or("invalid URL encoding")?;
                let low = bytes.next().and_then(hex).ok_or("invalid URL encoding")?;
                (high << 4) | low
            }
            _ => byte,
        });
    }
    String::from_utf8(decoded).map_err(|_| "invalid UTF-8 in query parameter")
}

/// A kept answer to this exact request, while it is young enough and nothing it was made from has
/// changed.
fn cached(ctx: &Ctx, target: &str, life: Option<Duration>, print: Option<&str>) -> Option<String> {
    let (life, print) = (life?, print?);
    let cache = ctx.cache.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .get(target)
        .filter(|c| c.made.elapsed() < life && c.print == print)
        .map(|c| c.body.clone())
}

/// Keeps an answer; without a `print` it is one that may not be kept.
fn keep(ctx: &Ctx, target: &str, print: Option<String>, body: &str) {
    let Some(print) = print.filter(|_| body.len() <= CACHE_BODY_MAX) else {
        return;
    };
    let mut cache = ctx.cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= CACHE_ENTRIES {
        cache.clear();
    }
    cache.insert(
        target.to_string(),
        Cached {
            made: Instant::now(),
            print,
            body: body.to_string(),
        },
    );
}

/// `need_key` is `web.require_key`: when it is off a read needs no key, but a change always does, and
/// Host and Origin are checked either way (a web page cannot read this server).
fn handle(stream: &mut TcpStream, ctx: &Ctx, sw: &Switches, need_key: bool) -> io::Result<()> {
    let (host, origin, store, access_key) = (
        ctx.host.as_str(),
        ctx.origin.as_str(),
        &ctx.store,
        ctx.access_key.as_str(),
    );
    let mut buf = [0; MAX_HEADERS];
    let request = read_headers(stream, &mut buf).and_then(|end| {
        let request = Request::parse(&buf[..end]).ok_or("400 Bad Request")?;
        request.authorize(host, origin)?;
        Ok(request)
    });
    let request = match request {
        Ok(request) => request,
        Err(status) => return reject(stream, status),
    };
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((request.target, ""));
    match path {
        "/" => {
            let nonce = match page_nonce() {
                Ok(nonce) => nonce,
                Err(_) => return reject(stream, "500 Internal Server Error"),
            };
            let Ok(page) = crate::inspector::page(&nonce) else {
                return reject(stream, "500 Internal Server Error");
            };
            let policy = format!(
                "; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; connect-src 'self'; img-src 'self'"
            );
            respond(stream, "200 OK", HTML, page.as_bytes(), &policy)
        }
        "/favicon.svg" => respond(
            stream,
            "200 OK",
            "image/svg+xml",
            include_bytes!("inspector_views/favicon.svg"),
            "; style-src 'unsafe-inline'",
        ),
        "/api/config/set" | "/api/config/unset" | "/api/daemon/restart" | "/api/scroll/title" => {
            // A change is a POST, never a GET.
            if request.method != "POST" {
                return reject(stream, "405 Method Not Allowed");
            }
            if request.header("x-memb-viewer") != Some(access_key) {
                return reject(stream, "403 Forbidden");
            }
            // A restart waits for the old daemon to let go and may take a while: it holds no
            // place at the stores. The others change config.toml and read the stores.
            let _place = (path != "/api/daemon/restart").then(Place::take);
            let (status, value) = match args(query).map_err(String::from).and_then(|args| {
                // One change at a time; a second one is told so, not queued (0.52.2).
                let mut offer = match ctx.pending.try_lock() {
                    Ok(guard) => guard,
                    Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        return Err("another change is being made; try again in a moment".into())
                    }
                };
                let done = change(store, path, &args, &mut offer);
                // Whatever was changed, nothing read before it is kept.
                ctx.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
                done
            }) {
                Ok(value) => ("200 OK", value),
                // A failure may name a folder (a config write); the page is never told where.
                Err(message) => (
                    "400 Bad Request",
                    json!({"error": viewer::scrub_paths(&message, store.root())}),
                ),
            };
            respond(stream, status, JSON, value.to_string().as_bytes(), "")
        }
        "/api/snapshot" | "/api/graph" | "/api/monitor" | "/api/pockets" | "/api/forms"
        | "/api/evidence" | "/api/health" | "/api/search" | "/api/proposals" | "/api/proposal"
        | "/api/run" | "/api/versions" | "/api/chunk" | "/api/scroll" | "/api/history"
        | "/api/graphcheck" | "/api/report" | "/api/models" | "/api/config"
        | "/api/scrolltitles" => {
            if need_key && request.header("x-memb-viewer") != Some(access_key) {
                return reject(stream, "403 Forbidden");
            }
            let life = cache_life(path, query);
            let print = life.map(|_| fingerprint(store.root()));
            if let Some(body) = cached(ctx, request.target, life, print.as_deref()) {
                return respond(stream, "200 OK", JSON, body.as_bytes(), "");
            }
            let _place = Place::take();
            let (status, value) =
                match args(query)
                    .map_err(String::from)
                    .and_then(|args| match path {
                        "/api/graph" => viewer::graph(store, sw, &args),
                        "/api/pockets" => viewer::pockets(store, sw, &args),
                        "/api/forms" => viewer::forms(store, sw, &args),
                        "/api/search" => viewer::search(store, sw, &args),
                        "/api/proposals" => viewer::proposals(store, &args),
                        "/api/proposal" => viewer::proposal(store, &args),
                        "/api/run" => viewer::run(store, &args),
                        "/api/versions" => viewer::versions(store, sw, &args),
                        "/api/chunk" => viewer::chunk(store, &args),
                        "/api/scroll" => viewer::scroll(store, &args),
                        "/api/history" => viewer::history(store, &args),
                        "/api/graphcheck" => viewer::graph_check(store, &args),
                        "/api/report" => viewer::report(store, &args),
                        "/api/models" => viewer::models(store, &args),
                        "/api/config" => viewer::config(store, sw, &args),
                        "/api/evidence" => viewer::evidence(store, &args),
                        "/api/scrolltitles" => viewer::scroll_titles(store, &args),
                        "/api/health" => viewer::health(store, &args),
                        "/api/monitor" => monitor::snapshot(store).map_err(String::from),
                        _ => viewer::snapshot(store, &args).map_err(String::from),
                    }) {
                    Ok(value) => ("200 OK", value),
                    Err(message) => ("400 Bad Request", json!({"error":message})),
                };
            let body = value.to_string();
            if status == "200 OK" {
                keep(ctx, request.target, print, &body);
            }
            respond(stream, status, JSON, body.as_bytes(), "")
        }
        _ if crate::inspector::screen_of(path).is_some() => {
            if need_key && request.header("x-memb-viewer") != Some(access_key) {
                return reject(stream, "403 Forbidden");
            }
            let name = crate::inspector::screen_of(path).unwrap_or("");
            let life = cache_life(path, query);
            let print = life.map(|_| fingerprint(store.root()));
            if let Some(html) = cached(ctx, request.target, life, print.as_deref()) {
                return respond(stream, "200 OK", HTML, html.as_bytes(), "");
            }
            let _place = Place::take();
            match args(query)
                .map_err(String::from)
                .and_then(|args| crate::inspector::screen(store, sw, name, &args))
            {
                Ok(html) => {
                    keep(ctx, request.target, print, &html);
                    respond(stream, "200 OK", HTML, html.as_bytes(), "")
                }
                Err(message) => {
                    let body = json!({"error": message}).to_string();
                    respond(stream, "400 Bad Request", JSON, body.as_bytes(), "")
                }
            }
        }
        _ => reject(stream, "404 Not Found"),
    }
}

/// A change the page asks for. Asked once it changes nothing: the answer says what would change
/// and gives a token; asked again with `confirm=<token>` and the same parameters it is done. One
/// offer stands at a time and lapses after a minute.
fn change(
    store: &Store,
    path: &str,
    args: &Value,
    pending: &mut Option<Pending>,
) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    let allowed: &[&str] = match path {
        "/api/config/set" => &["key", "value", "confirm"],
        "/api/config/unset" => &["key", "confirm"],
        "/api/scroll/title" => &["session", "title", "confirm"],
        _ => &["confirm"],
    };
    if args.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("unexpected argument".into());
    }
    // Whoever takes the port while the daemon is down could read the key a browser remembers. It
    // must not be worth a program of their choice, so off Windows that takes a terminal.
    let key = args.get("key").and_then(Value::as_str).unwrap_or("");
    if !cfg!(windows) && key.starts_with("curator.") && key.contains("command") {
        return Err(format!(
            "{key} names a program that memb runs; change it in a terminal: memb config set {key} <value>"
        ));
    }
    let text = |name: &str, max: usize| -> Result<Option<String>, String> {
        match args.get(name).and_then(Value::as_str) {
            None => Ok(None),
            Some(v) if v.len() <= max && !v.contains(['\n', '\r']) => Ok(Some(v.to_string())),
            Some(_) => Err(format!("{name} is at most {max} bytes on one line")),
        }
    };
    let root = store.root();
    let key = text("key", 64)?;
    let value = text("value", 400)?;
    let confirm = text("confirm", 64)?;
    let session = text("session", 160)?.unwrap_or_default();
    let title = text("title", 4 * memb_scroll::MAX_SESSION_TITLE_CHARS)?;
    if path == "/api/scroll/title" && (session.is_empty() || title.is_none()) {
        return Err("session and title are required; an empty title takes the name away".into());
    }
    let title = title.unwrap_or_default();
    if path.starts_with("/api/config/") && key.as_deref().is_none_or(str::is_empty) {
        return Err("key is a setting name such as scroll.capture".into());
    }
    if path == "/api/config/set" && value.is_none() {
        return Err("value is required".into());
    }
    // What this request is, so a confirmation only ever confirms the same request.
    let what = format!(
        "{path}\u{1f}{}\u{1f}{}\u{1f}{session}\u{1f}{title}",
        key.as_deref().unwrap_or(""),
        value.as_deref().unwrap_or("")
    );
    let preview = match path {
        "/api/config/set" => {
            let key = key.as_deref().unwrap_or("");
            let (canon, from) = crate::setup::config_value(root, key)?;
            let (_, to, older) =
                crate::setup::config_set(root, key, value.as_deref().unwrap_or(""), false)?;
            json!({"action": "set", "key": canon, "from": from, "to": to, "older_memb_refuses": older})
        }
        "/api/config/unset" => {
            let key = key.as_deref().unwrap_or("");
            let (canon, from) = crate::setup::config_value(root, key)?;
            let (message, older) = crate::setup::config_unset(root, key, false)?;
            json!({"action": "unset", "key": canon, "from": from, "message": message, "older_memb_refuses": older})
        }
        "/api/scroll/title" => {
            let (from, to) = viewer::name_scroll(store, &session, &title, false)?;
            json!({"action": "title", "from": from, "to": to})
        }
        _ => {
            crate::setup::daemon_serves(root)?;
            json!({
                "action": "restart the daemon",
                "detail": "ends the daemon task, stops the daemon process by its id and starts the task again"
            })
        }
    };
    let Some(token) = confirm else {
        let token = page_nonce().map_err(|_| "no random source".to_string())?;
        *pending = Some(Pending {
            what,
            token: token.clone(),
            expires: Instant::now() + CONFIRM_WINDOW,
        });
        return Ok(json!({"preview": scrub_json(preview, root), "confirm": token}));
    };
    let offer = pending.take();
    match offer {
        Some(p) if p.token == token && p.what == what && Instant::now() < p.expires => {}
        _ => {
            return Err(
                "the confirmation does not match the last preview or has lapsed; ask again".into(),
            )
        }
    }
    let done = match path {
        "/api/config/set" => {
            let (key, shown, older) = crate::setup::config_set(
                root,
                key.as_deref().unwrap_or(""),
                value.as_deref().unwrap_or(""),
                true,
            )?;
            json!({"key": key, "value": shown, "older_memb_refuses": older})
        }
        "/api/config/unset" => {
            let (message, older) =
                crate::setup::config_unset(root, key.as_deref().unwrap_or(""), true)?;
            json!({"message": message, "older_memb_refuses": older})
        }
        "/api/scroll/title" => {
            let (_, to) = viewer::name_scroll(store, &session, &title, true)?;
            json!({"title": to})
        }
        _ => json!({"message": crate::setup::restart_daemon(root)?}),
    };
    Ok(json!({"done": scrub_json(done, root)}))
}

/// Every text in `value` with the folders taken out, so a setting that holds a path never shows it.
fn scrub_json(value: Value, root: &std::path::Path) -> Value {
    match value {
        Value::String(s) => Value::String(viewer::scrub_paths(&s, root)),
        Value::Array(a) => Value::Array(a.into_iter().map(|v| scrub_json(v, root)).collect()),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, v)| (k, scrub_json(v, root)))
                .collect(),
        ),
        other => other,
    }
}

fn reject(stream: &mut TcpStream, status: Status) -> io::Result<()> {
    respond(stream, status, TEXT, status.as_bytes(), "")
}

fn respond(
    stream: &mut TcpStream,
    status: Status,
    content_type: &str,
    body: &[u8],
    policy: &str,
) -> io::Result<()> {
    let allow = if status == "405 Method Not Allowed" {
        "Allow: GET, POST\r\n"
    } else {
        ""
    };
    let headers = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\n{allow}\
         Content-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n\
         Content-Security-Policy: default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'{policy}\r\n\r\n",
        body.len(),
    );
    let deadline = Instant::now() + SOCKET_BUDGET;
    for mut part in [headers.as_bytes(), body] {
        while !part.is_empty() {
            stream.set_write_timeout(Some(remaining(deadline)?))?;
            match stream.write(part) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => part = &part[n..],
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }
    Ok(())
}

pub(crate) fn page_nonce() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    random_bytes(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(unix)]
fn random_bytes(bytes: &mut [u8; 16]) -> io::Result<()> {
    std::fs::File::open("/dev/urandom")?.read_exact(bytes)
}

#[cfg(windows)]
fn random_bytes(bytes: &mut [u8; 16]) -> io::Result<()> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: *mut (), buffer: *mut u8, len: u32, flags: u32) -> i32;
    }
    const USE_SYSTEM_PREFERRED_RNG: u32 = 2;
    // SAFETY: The system RNG accepts a null algorithm handle with this flag;
    // the output pointer is valid for the supplied length.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        Err(io::Error::other("system random generator failed"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = "127.0.0.1:45123";
    const ORIGIN: &str = "http://127.0.0.1:45123";

    #[test]
    fn serves_html_and_protects_snapshots_over_loopback() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let host = address.to_string();
        let origin = format!("http://{host}");
        let store = Store::open(&std::env::temp_dir().join(format!(
            "memb-web-test-{}-{}",
            std::process::id(),
            address.port()
        )))
        .unwrap();
        let sw = Switches::from_config(&crate::config::Config::default());
        Store::create_pocket(store.root(), "orchard", "Orchard", "Synthetic", &["fact"]).unwrap();
        let ctx = Ctx {
            host: host.clone(),
            origin: origin.clone(),
            store: store.clone(),
            access_key: "1".to_string(),
            pending: std::sync::Mutex::new(None),
            cache: std::sync::Mutex::new(BTreeMap::new()),
        };
        let need_key = std::cell::Cell::new(true);
        let send = |method: &str, target: &str, extra_headers: &str| {
            let mut client = TcpStream::connect(address).unwrap();
            client.set_read_timeout(Some(SOCKET_BUDGET)).unwrap();
            write!(
                client,
                "{method} {target} HTTP/1.1\r\nHost: {host}\r\n{extra_headers}\r\n"
            )
            .unwrap();
            let (mut server, _) = listener.accept().unwrap();
            handle(&mut server, &ctx, &sw, need_key.get()).unwrap();
            drop(server);
            let mut response = String::new();
            client.read_to_string(&mut response).unwrap();
            assert!(response.contains("\r\nCache-Control: no-store\r\n"));
            assert!(!response.contains("\r\nAccess-Control-Allow-"));
            response
        };
        let exchange = |target: &str, extra_headers: &str| send("GET", target, extra_headers);

        let page = exchange("/", "");
        let (headers, html) = page.split_once("\r\n\r\n").unwrap();
        assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"));
        let nonce = headers
            .split_once("script-src 'nonce-")
            .unwrap()
            .1
            .split('\'')
            .next()
            .unwrap();
        assert!(html.contains(&format!("<script nonce=\"{nonce}\">")));
        assert!(html.contains(&format!("<style nonce=\"{nonce}\">")));

        for path in ["/api/snapshot", "/api/graph"] {
            assert!(exchange(path, "").starts_with("HTTP/1.1 403 Forbidden\r\n"));
        }
        assert!(exchange("/api/projects", "X-Memb-Viewer: 1\r\n")
            .starts_with("HTTP/1.1 404 Not Found\r\n"));
        assert!(
            exchange("/api/graph?project=example", "X-Memb-Viewer: 1\r\n")
                .starts_with("HTTP/1.1 400 Bad Request\r\n")
        );
        assert!(exchange("/api/graph", "X-Memb-Viewer: 1\r\n").starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(exchange("/api/snapshot?after=0", "X-Memb-Viewer: 1\r\n")
            .starts_with("HTTP/1.1 200 OK\r\n"));

        // Pockets: the list, one pocket, its own graph; a missing one and a bad flag are refused.
        for path in ["/api/pockets", "/api/forms"] {
            assert!(exchange(path, "").starts_with("HTTP/1.1 403 Forbidden\r\n"));
        }
        let list = exchange("/api/pockets", "X-Memb-Viewer: 1\r\n");
        assert!(list.starts_with("HTTP/1.1 200 OK\r\n"), "{list}");
        assert!(list.contains("\"orchard\"") && list.contains("Memory Pocket"));
        assert!(
            !list.contains("memb-web-test-"),
            "no folder name in the list"
        );
        assert!(exchange("/api/pockets?id=orchard", "X-Memb-Viewer: 1\r\n")
            .starts_with("HTTP/1.1 200 OK\r\n"));
        let own = exchange("/api/graph?pocket=orchard", "X-Memb-Viewer: 1\r\n");
        assert!(own.starts_with("HTTP/1.1 200 OK\r\n"), "{own}");
        assert!(own.contains("\"pocket\":\"orchard\""));
        assert!(exchange("/api/graph?pocket=nope", "X-Memb-Viewer: 1\r\n")
            .starts_with("HTTP/1.1 400 Bad Request\r\n"));
        assert!(exchange("/api/graph?retired=2", "X-Memb-Viewer: 1\r\n")
            .starts_with("HTTP/1.1 400 Bad Request\r\n"));
        assert!(exchange("/api/graph?retired=1", "X-Memb-Viewer: 1\r\n")
            .starts_with("HTTP/1.1 200 OK\r\n"));
        let forms = exchange("/api/forms", "X-Memb-Viewer: 1\r\n");
        assert!(
            forms.contains("\"fact\"") && forms.contains("\"attached_to\""),
            "{forms}"
        );
        let one = exchange("/api/forms?form=fact", "X-Memb-Viewer: 1\r\n");
        assert!(one.contains("\"definition\"") && one.contains("\"instruction\""));
        assert!(
            !one.contains("\"template\""),
            "the template is not sent: {one}"
        );
        assert!(!one.contains("memb-web-test-"), "no folder name in a form");

        // Search and the curator's records: 403 without the key; refusals for bad input.
        for path in [
            "/api/search?query=x",
            "/api/proposals",
            "/api/proposal?id=1",
            "/api/run?id=r1",
        ] {
            assert!(
                exchange(path, "").starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "{path}"
            );
        }
        let hdr = "X-Memb-Viewer: 1\r\n";
        assert!(
            exchange("/api/search", hdr).starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "a query is required"
        );
        assert!(exchange("/api/search?query=x&pocket=nope", hdr)
            .starts_with("HTTP/1.1 400 Bad Request\r\n"));
        let found = exchange("/api/search?query=Orchard", hdr);
        assert!(found.starts_with("HTTP/1.1 200 OK\r\n"), "{found}");
        assert!(
            found.contains("\"hits\"") && found.contains("\"summary\""),
            "{found}"
        );
        assert!(exchange("/api/search?query=Soup&pocket=orchard", hdr)
            .starts_with("HTTP/1.1 200 OK\r\n"));
        // The filters of `search` (0.50.0): a form name and a JSON object of properties.
        let by_form = exchange("/api/search?query=Orchard&form=claim", hdr);
        assert!(
            by_form.starts_with("HTTP/1.1 200 OK\r\n") && by_form.contains("\"hits\":[]"),
            "{by_form}"
        );
        let by_old_name = exchange("/api/search?query=Orchard&form=knowledge", hdr);
        assert!(
            by_old_name.starts_with("HTTP/1.1 200 OK\r\n"),
            "{by_old_name}"
        );
        let by_prop = exchange(
            "/api/search?query=Orchard&where=%7B%22status%22%3A%22accepted%22%7D",
            hdr,
        );
        assert!(
            by_prop.starts_with("HTTP/1.1 200 OK\r\n") && by_prop.contains("\"hits\":[]"),
            "{by_prop}"
        );
        for bad in [
            "form=Not%20A%20Form",
            "where=%7B%7D",
            "where=not-json",
            "where=%5B1%5D",
            "where=%7B%22k%22%3A%5B1%5D%7D",
        ] {
            let path = format!("/api/search?query=Orchard&{bad}");
            assert!(
                exchange(&path, hdr).starts_with("HTTP/1.1 400 Bad Request\r\n"),
                "{path}"
            );
        }
        let list = exchange("/api/proposals", hdr);
        assert!(
            list.starts_with("HTTP/1.1 200 OK\r\n") && list.contains("\"proposals\":[]"),
            "{list}"
        );
        assert!(exchange("/api/proposals?status=bogus", hdr)
            .starts_with("HTTP/1.1 400 Bad Request\r\n"));
        assert!(exchange("/api/proposals?status=pending", hdr).starts_with("HTTP/1.1 200 OK\r\n"));
        let missing = exchange("/api/proposal?id=999", hdr);
        assert!(
            missing.starts_with("HTTP/1.1 400 Bad Request\r\n")
                && missing.contains("proposal not found"),
            "{missing}"
        );
        assert!(exchange("/api/proposal?id=abc", hdr).starts_with("HTTP/1.1 400 Bad Request\r\n"));
        for bad in [
            "/api/run?id=..%5Cmemory",
            "/api/run?id=x1",
            "/api/run?id=r1-0-aaaaaaaa",
            "/api/run",
        ] {
            assert!(
                exchange(bad, hdr).starts_with("HTTP/1.1 400 Bad Request\r\n"),
                "{bad}"
            );
        }

        // Evidence and health: counts and states only, no path, no conversation text.
        for path in ["/api/evidence", "/api/health"] {
            assert!(exchange(path, "").starts_with("HTTP/1.1 403 Forbidden\r\n"));
            assert!(exchange(&format!("{path}?query=x"), "X-Memb-Viewer: 1\r\n")
                .starts_with("HTTP/1.1 400 Bad Request\r\n"));
        }
        let evidence = exchange("/api/evidence", "X-Memb-Viewer: 1\r\n");
        assert!(evidence.starts_with("HTTP/1.1 200 OK\r\n"), "{evidence}");
        assert!(evidence.contains("\"totals\"") && evidence.contains("\"sessions\""));
        let health = exchange("/api/health", "X-Memb-Viewer: 1\r\n");
        assert!(health.starts_with("HTTP/1.1 200 OK\r\n"), "{health}");
        assert!(health.contains("\"database\"") && health.contains("\"scheduled task\""));
        assert!(
            !health.contains("memb-web-test-")
                && !health.contains("Users")
                && !health.contains(":\\\\"),
            "no path in the health reply: {health}"
        );

        // Versions of a node and the words of a chunk: key first, then the same argument rules.
        const DENIED: &str = "HTTP/1.1 403 Forbidden\r\n";
        const BAD: &str = "HTTP/1.1 400 Bad Request\r\n";
        const KEYED: &str = "X-Memb-Viewer: 1\r\n";
        for path in ["/api/versions?id=1", "/api/chunk?id=chk_a_0000"] {
            assert!(exchange(path, "").starts_with(DENIED));
        }
        for bad in [
            "/api/versions",
            "/api/versions?id=x",
            "/api/versions?id=1&pocket=nope",
            "/api/chunk",
            "/api/chunk?id=..%5Cx",
            "/api/chunk?id=chk_a_0000&limit=99",
            "/api/chunk?id=chk_a_0000&offset=-1",
            "/api/chunk?id=chk_a_0000&after=1",
            "/api/chunk?id=chk_nope_0000",
        ] {
            assert!(exchange(bad, KEYED).starts_with(BAD), "{bad}");
        }
        assert!(exchange("/api/versions?id=1", KEYED).starts_with("HTTP/1.1 200 OK\r\n"));

        // There is one page (the memory graph with the monitor data in it); /monitor is gone.
        assert!(exchange("/monitor", "").starts_with("HTTP/1.1 404 Not Found\r\n"));
        assert!(exchange("/api/monitor", "").starts_with("HTTP/1.1 403 Forbidden\r\n"));
        let api = exchange("/api/monitor", "X-Memb-Viewer: 1\r\n");
        assert!(api.starts_with("HTTP/1.1 200 OK\r\n"), "{api}");
        let body: Value = serde_json::from_str(api.split_once("\r\n\r\n").unwrap().1).unwrap();
        for key in [
            "version",
            "daemon",
            "curator",
            "nodes",
            "evidence",
            "proposals",
            "runs",
            "report",
            "versions",
        ] {
            assert!(body.get(key).is_some(), "{key}");
        }
        assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(body["curator"]["max_auto_edits"], 0);
        // No folder name and no command line in the answer.
        assert!(!api.contains("memb-web-test-") && !api.contains("--format"));

        // The reads added in 0.51.0: key required, bad input refused, nothing echoed.
        let keyed = "X-Memb-Viewer: 1\r\n";
        for path in [
            "/api/scroll?id=sess",
            "/api/scrolltitles",
            "/api/history",
            "/api/graphcheck",
            "/api/report",
            "/api/models",
            "/api/config",
        ] {
            assert!(
                exchange(path, "").starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "{path} needs the key"
            );
        }
        for path in [
            "/api/history",
            "/api/history?limit=5",
            "/api/graphcheck",
            "/api/report?since=7d",
            "/api/models",
            "/api/config",
        ] {
            let got = exchange(path, keyed);
            assert!(got.starts_with("HTTP/1.1 200 OK\r\n"), "{path}: {got}");
        }
        let config = exchange("/api/config", keyed);
        assert!(
            config.contains("\"entries\"")
                && config.contains("scroll.capture")
                && config.contains("\"switches\""),
            "{config}"
        );
        assert!(
            !config.contains("memb-web-test-"),
            "no folder name in the config"
        );
        for path in [
            "/api/history?limit=0",
            "/api/history?limit=201",
            "/api/history?node=x",
            "/api/report?since=soon",
            "/api/graphcheck?x=1",
            "/api/models?x=1",
            "/api/config?x=1",
            "/api/scroll",
            "/api/scroll?id=..%5Cx",
            "/api/scroll?id=nobody",
            "/api/scroll?id=nobody&limit=51",
        ] {
            assert!(
                exchange(path, keyed).starts_with("HTTP/1.1 400 Bad Request\r\n"),
                "{path}"
            );
        }
        // A scroll is read a page at a time, from the same capture gate as a chunk. (Capture
        // itself refuses credential-looking text, so a stored scroll cannot hold one.)
        {
            let limits = memb_scroll::ScrollLimits::default();
            for text in ["first words of the scroll", "second words of the scroll"] {
                store
                    .with_db(|db| {
                        memb_scroll::append_message_with(
                            db,
                            "cc_webtest",
                            "cc",
                            memb_scroll::Role::User,
                            text.to_string(),
                            true,
                            &limits,
                        )
                    })
                    .unwrap();
            }
            let page = exchange("/api/scroll?id=cc_webtest&limit=1", keyed);
            if page.starts_with("HTTP/1.1 200 OK\r\n") {
                assert!(
                    page.contains("first words of the scroll")
                        && !page.contains("second words")
                        && page.contains("\"total_messages\":2")
                        && page.contains("\"state\""),
                    "{page}"
                );
                let second = exchange("/api/scroll?id=cc_webtest&offset=1&limit=1", keyed);
                assert!(second.contains("second words of the scroll"), "{second}");
                // The list names the session by its first words, one line, behind the same gate.
                let titles = exchange("/api/scrolltitles", keyed);
                assert!(
                    titles.starts_with("HTTP/1.1 200 OK\r\n")
                        && titles.contains("\"opens_with\":\"first words of the scroll\""),
                    "{titles}"
                );
                assert_eq!(
                    exchange("/api/scrolltitles?x=1", keyed)
                        .lines()
                        .next()
                        .unwrap_or(""),
                    "HTTP/1.1 400 Bad Request"
                );
            } else {
                // Capture is switched off in this environment: the gate answers, nothing leaks.
                assert!(
                    page.contains("scroll access is disabled") && !page.contains("first words"),
                    "{page}"
                );
                let titles = exchange("/api/scrolltitles", keyed);
                assert!(
                    titles.contains("scroll access is disabled") && !titles.contains("first words"),
                    "{titles}"
                );
            }
        }
        // With web.require_key off (the default in the daemon) a read needs no key, but Host and
        // Origin are still checked, and a change still needs the key.
        {
            need_key.set(false);
            for path in ["/api/graph", "/api/pockets", "/api/evidence", "/api/health"] {
                assert!(
                    exchange(path, "").starts_with("HTTP/1.1 200 OK\r\n"),
                    "{path} reads without a key when the setting is off"
                );
            }
            assert!(
                exchange("/api/graph", "Origin: http://evil.example\r\n")
                    .starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "another site is still refused"
            );
            assert!(
                exchange("/api/graph", "Sec-Fetch-Site: cross-site\r\n")
                    .starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "a cross-site fetch is still refused"
            );
            let cfg = "/api/config/set?key=curator.staging_ttl_days&value=14";
            let with_origin = format!("Origin: {origin}\r\n");
            assert!(
                send("POST", cfg, &with_origin).starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "a change still needs the key"
            );
            need_key.set(true);
            assert!(
                exchange("/api/graph", "").starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "with the setting on a read needs the key again"
            );
        }
        // A change: POST only, from this page (Origin), with the key, previewed then confirmed.
        let origin_header = format!("Origin: {origin}\r\n");
        let post = |path: &str, headers: &str| send("POST", path, headers);
        let set = "/api/config/set?key=curator.staging_ttl_days&value=14";
        assert!(
            post(set, keyed).starts_with("HTTP/1.1 403 Forbidden\r\n"),
            "no Origin"
        );
        assert!(
            post(set, &origin_header).starts_with("HTTP/1.1 403 Forbidden\r\n"),
            "no key"
        );
        assert!(
            exchange(set, keyed).starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
            "GET does not change anything"
        );
        let both = format!("{keyed}{origin_header}");
        let preview = post(set, &both);
        assert!(preview.starts_with("HTTP/1.1 200 OK\r\n"), "{preview}");
        assert!(
            preview.contains("\"preview\"")
                && preview.contains("\"from\":\"30\"")
                && preview.contains("\"to\":\"14\""),
            "{preview}"
        );
        let token = preview
            .split("\"confirm\":\"")
            .nth(1)
            .and_then(|t| t.split('"').next())
            .unwrap()
            .to_string();
        assert!(
            !store.root().join("config.toml").exists()
                || !std::fs::read_to_string(store.root().join("config.toml"))
                    .unwrap()
                    .contains("staging_ttl_days = 14"),
            "a preview changes nothing"
        );
        // A wrong token, another key, or a missing preview is refused.
        let wrong = post(&format!("{set}&confirm=00"), &both);
        assert!(
            wrong.starts_with("HTTP/1.1 400 Bad Request\r\n") && wrong.contains("does not match"),
            "{wrong}"
        );
        let again = post(set, &both);
        let token2 = again
            .split("\"confirm\":\"")
            .nth(1)
            .and_then(|t| t.split('"').next())
            .unwrap()
            .to_string();
        let other = post(
            &format!("/api/config/set?key=curator.staging_ttl_days&value=15&confirm={token2}"),
            &both,
        );
        assert!(other.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{other}");
        let stale = post(&format!("{set}&confirm={token}"), &both);
        assert!(
            stale.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "an old token is refused: {stale}"
        );
        // The right token for the same request does it.
        let again = post(set, &both);
        let token3 = again
            .split("\"confirm\":\"")
            .nth(1)
            .and_then(|t| t.split('"').next())
            .unwrap()
            .to_string();
        let done = post(&format!("{set}&confirm={token3}"), &both);
        assert!(
            done.starts_with("HTTP/1.1 200 OK\r\n") && done.contains("\"done\""),
            "{done}"
        );
        assert!(
            std::fs::read_to_string(store.root().join("config.toml"))
                .unwrap()
                .contains("staging_ttl_days = 14"),
            "the setting was written"
        );
        // A program that memb runs is not set from a browser, except on Windows.
        for change in [
            "set?key=curator.cli_command&value=evil",
            "unset?key=curator.fallback_command",
        ] {
            let said = post(&format!("/api/config/{change}"), &both);
            assert_eq!(said.contains("in a terminal"), !cfg!(windows), "{said}");
        }
        let unset = "/api/config/unset?key=curator.staging_ttl_days";
        let p = post(unset, &both);
        let t = p
            .split("\"confirm\":\"")
            .nth(1)
            .and_then(|t| t.split('"').next())
            .unwrap()
            .to_string();
        let done = post(&format!("{unset}&confirm={t}"), &both);
        assert!(done.contains("back to the default"), "{done}");
        // A setting that holds a folder never shows it in a preview or in the answer.
        {
            let dir = std::env::temp_dir().to_string_lossy().to_string();
            let enc: String = dir
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect();
            let path = format!("/api/config/set?key=scheduler.obsidian_mirror_dir&value={enc}");
            let shown = post(&path, &both);
            assert!(
                !shown.contains(&dir) && !shown.contains(&dir.replace('\\', "\\\\")),
                "a preview never names a folder: {shown}"
            );
        }
        // A title is a change like the others, and only for a session that exists.
        for (path, headers, status) in [
            ("/api/scroll/title?session=nobody&title=x", keyed, "403"),
            ("/api/scroll/title?session=nobody&title=x", &both, "400"),
        ] {
            let got = post(path, headers);
            assert!(got.starts_with(&format!("HTTP/1.1 {status} ")), "{got}");
        }
        assert!(exchange("/api/scroll/title?session=nobody&title=x", keyed)
            .starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
        // Bad keys and values are refused with the rule, nothing offered.
        for bad in [
            "/api/scroll/title?session=nobody",
            "/api/scroll/title?title=x",
            "/api/config/set?key=curator.staging_ttl_days&value=14&title=x",
            "/api/config/set?key=nope.nothing&value=1",
            "/api/config/set?key=curator.staging_ttl_days&value=999",
            "/api/config/set?key=curator.staging_ttl_days",
            "/api/config/set?value=1",
            "/api/config/unset?key=nope.nothing",
            "/api/config/set?key=a&value=b&extra=1",
            "/api/daemon/restart?key=x",
        ] {
            let got = post(bad, &both);
            assert!(
                got.starts_with("HTTP/1.1 400 Bad Request\r\n") && !got.contains("\"confirm\""),
                "{bad}: {got}"
            );
        }
        // The daemon is only previewed here; a wrong token does nothing.
        let restart = post("/api/daemon/restart", &both);
        assert!(
            restart.starts_with("HTTP/1.1 400 Bad Request\r\n")
                && restart.contains("another data folder")
                && !restart.contains("\"confirm\""),
            "a page on another folder cannot restart the daemon: {restart}"
        );
        let refused = post("/api/daemon/restart?confirm=00", &both);
        assert!(
            refused.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "{refused}"
        );
        // 0.52.2: a read is kept while nothing it was made from changes, and made again when a
        // pocket appears.
        let body = |r: &str| {
            r.split_once("\r\n\r\n")
                .map(|(_, b)| b.to_string())
                .unwrap()
        };
        let first = body(&exchange("/api/pockets", hdr));
        let again = body(&exchange("/api/pockets", hdr));
        assert_eq!(first, again);
        assert!(!first.contains("cedar"));
        assert!(ctx.cache.lock().unwrap().contains_key("/api/pockets"));
        Store::create_pocket(store.root(), "cedar", "Cedar", "Synthetic", &["fact"]).unwrap();
        let after = body(&exchange("/api/pockets", hdr));
        assert!(
            after.contains("cedar"),
            "a new pocket shows at once: {after}"
        );
        // Reads that look at the call itself are never kept.
        assert!(!ctx.cache.lock().unwrap().contains_key("/api/search?q=x"));
    }

    #[test]
    fn the_fingerprint_moves_with_the_stores_the_forms_and_the_config() {
        let dir = std::env::temp_dir().join(format!("memb-web-print-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::open(&dir).unwrap();
        let rest = fingerprint(store.root());
        assert_eq!(
            fingerprint(store.root()),
            rest,
            "nothing changed, nothing moved"
        );
        // Reading a store opens it, which rewrites its file; that is not a change.
        let _ = store.load_all_nodes().unwrap();
        let _ = store.kb_version().unwrap();
        assert_eq!(
            fingerprint(store.root()),
            rest,
            "a read does not move the fingerprint"
        );
        // The same for the form registry: reading it is not a change.
        let _ = memb_forms::Registry::at(store.root()).unwrap().list();
        let registry_first = fingerprint(store.root());
        let _ = memb_forms::Registry::at(store.root()).unwrap().list();
        assert_eq!(
            fingerprint(store.root()),
            registry_first,
            "reading the form registry does not move the fingerprint"
        );
        std::fs::write(dir.join("config.toml"), "[web]\nport = 7742\n").unwrap();
        let after_config = fingerprint(store.root());
        assert_ne!(after_config, rest);
        Store::create_pocket(store.root(), "elm", "Elm", "Synthetic", &["fact"]).unwrap();
        let after_pocket = fingerprint(store.root());
        assert_ne!(after_pocket, after_config);
        std::fs::write(dir.join("config.toml"), "[web]\nport = 7743\n").unwrap();
        assert_ne!(fingerprint(store.root()), after_pocket);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_access_key_is_made_once_and_kept() {
        let dir = std::env::temp_dir().join(format!("memb-web-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = access_key(&dir).unwrap();
        assert!(first.len() == 32 && first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(access_key(&dir).unwrap(), first, "the same key every time");
        assert_eq!(
            private_url(&dir, 7741).unwrap(),
            format!("http://127.0.0.1:7741/#{first}")
        );
        // A file that is not a key is replaced, not trusted.
        let long = "a".repeat(40);
        let capital = "G".repeat(32);
        for junk in ["", "short", capital.as_str(), long.as_str()] {
            std::fs::write(dir.join("web.key"), junk).unwrap();
            let fresh = access_key(&dir).unwrap();
            assert!(
                fresh.len() == 32 && fresh.bytes().all(|b| b.is_ascii_hexdigit()),
                "{junk}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_temporary_file_a_crashed_starter_left_goes_and_a_fresh_one_stays() {
        let dir = std::env::temp_dir().join(format!("memb-web-tmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("web.key.1.deadbeef.tmp");
        let fresh = dir.join("web.key.2.cafebabe.tmp");
        std::fs::write(&old, "x").unwrap();
        std::fs::write(&fresh, "x").unwrap();
        let file = std::fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(300))
            .unwrap();
        drop(file);
        let key = access_key(&dir).unwrap();
        assert_eq!(key.len(), 32);
        assert!(!old.exists(), "a stale temporary file is removed");
        assert!(
            fresh.exists(),
            "a recent one may belong to a starter at work"
        );
        // A key file of someone else's is never taken for a temporary file.
        assert!(dir.join("web.key").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn starters_that_meet_at_the_first_start_all_get_the_same_key() {
        let dir = std::env::temp_dir().join(format!("memb-web-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let keys: Vec<String> = (0..12)
            .map(|_| {
                let dir = dir.clone();
                std::thread::spawn(move || access_key(&dir).unwrap())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        assert!(keys.iter().all(|k| k == &keys[0]), "{keys:?}");
        assert_eq!(
            std::fs::read_to_string(dir.join("web.key")).unwrap().trim(),
            keys[0]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_query_parameters_as_text() {
        assert_eq!(
            args("after=18446744073709551615&query=a%2Bb+%C3%A9").unwrap(),
            json!({"after":"18446744073709551615", "query":"a+b é"})
        );
        assert_eq!(args("").unwrap(), json!({}));
        for query in [
            "after=1&%61fter=2",
            "query=%FF",
            "query=%A",
            "other=x",
            "project",
        ] {
            assert!(args(query).is_err(), "{query}");
        }
    }

    #[test]
    fn authorizes_only_exact_local_requests_and_get() {
        fn check(method: &str, headers: &str) -> Result<(), Status> {
            let request = format!("{method} / HTTP/1.1\r\n{headers}");
            Request::parse(request.as_bytes())
                .ok_or("400 Bad Request")?
                .authorize(HOST, ORIGIN)
        }
        assert_eq!(
            check("GET", "hOsT: 127.0.0.1:45123\r\nSec-Fetch-Site: none"),
            Ok(())
        );
        for headers in [
            "Host: localhost:45123",
            "Host: 127.0.0.1:45123\r\nOrigin: null",
            "Host: 127.0.0.1:45123\r\nOrigin: http://127.0.0.1:45124",
            "Host: 127.0.0.1:45123\r\nSec-Fetch-Site: same-site",
            "Host: 127.0.0.1:45123\r\nSec-Fetch-Site: cross-site",
        ] {
            assert_eq!(check("GET", headers), Err("403 Forbidden"));
        }
        assert_eq!(
            check("GET", "Host: 127.0.0.1:45123\r\nHOST: other"),
            Err("400 Bad Request")
        );
        assert_eq!(
            check("GET", "Host: 127.0.0.1:45123\r\nContent-Length: 1"),
            Err("400 Bad Request")
        );
        for method in ["HEAD", "POST", "PATCH", "DELETE", "OPTIONS"] {
            assert_eq!(
                check(method, "Host: 127.0.0.1:45123"),
                Err("405 Method Not Allowed")
            );
        }
    }
}
