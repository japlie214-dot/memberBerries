//! The daemon serves the inspector (0.52.0): on the configured port, with a key that survives a
//! restart, and not when `web.enabled` is false. Real binary, temporary data folder, a free port.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    l.local_addr().unwrap().port()
}

struct TestDaemon(Child);

impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &std::path::Path) -> TestDaemon {
    let child = Command::new(env!("CARGO_BIN_EXE_memb"))
        .arg("daemon")
        .current_dir(dir)
        .env_remove("MEMB_NO_WEB")
        .env("MEMB_DATA_DIR", dir)
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .env("MEMB_EMBED_DISABLE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    TestDaemon(child)
}

fn get(port: u16, path: &str, key: Option<&str>) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let header = key.map_or(String::new(), |k| format!("X-Memb-Viewer: {k}\r\n"));
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{header}\r\n"
    )
    .ok()?;
    let mut out = String::new();
    stream.read_to_string(&mut out).ok()?;
    Some(out)
}

fn wait_for_page(port: u16) -> bool {
    let end = Instant::now() + Duration::from_secs(90);
    while Instant::now() < end {
        if get(port, "/", None).is_some_and(|r| r.starts_with("HTTP/1.1 200 OK")) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

fn folder(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("memb-daemon-web-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_daemon_serves_the_inspector_with_a_key_that_survives_a_restart() {
    let dir = folder("on");
    let port = free_port();
    std::fs::write(dir.join("config.toml"), format!("[web]\nport = {port}\n")).unwrap();
    let first = start(&dir);
    assert!(wait_for_page(port), "the daemon did not serve the page");
    let key = std::fs::read_to_string(dir.join("web.key"))
        .unwrap()
        .trim()
        .to_string();
    assert!(key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()));
    // Reads are keyless by default on Windows only. A change of the setting applies without a restart.
    let without = get(port, "/api/pockets", None).unwrap();
    assert_eq!(
        without.starts_with("HTTP/1.1 200 OK"),
        cfg!(windows),
        "{without}"
    );
    std::fs::write(
        dir.join("config.toml"),
        format!("[web]\nport = {port}\nrequire_key = false\n"),
    )
    .unwrap();
    let without = get(port, "/api/pockets", None).unwrap();
    assert!(without.starts_with("HTTP/1.1 200 OK"), "{without}");
    std::fs::write(
        dir.join("config.toml"),
        format!("[web]\nport = {port}\nrequire_key = true\n"),
    )
    .unwrap();
    let without = get(port, "/api/pockets", None).unwrap();
    assert!(without.starts_with("HTTP/1.1 403 Forbidden"), "{without}");
    let wrong = get(port, "/api/pockets", Some(&"0".repeat(32))).unwrap();
    assert!(wrong.starts_with("HTTP/1.1 403 Forbidden"), "{wrong}");
    let with = get(port, "/api/pockets", Some(&key)).unwrap();
    assert!(with.starts_with("HTTP/1.1 200 OK"), "{with}");
    // `memb web url` prints the address with the same key.
    let out = Command::new(env!("CARGO_BIN_EXE_memb"))
        .args(["web", "url"])
        .env("MEMB_DATA_DIR", &dir)
        .env("MEMB_NO_FIRST_RUN", "1")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("http://127.0.0.1:{port}/#{key}")
    );
    // A second `memb web` on the same port says why it cannot start.
    let busy = Command::new(env!("CARGO_BIN_EXE_memb"))
        .arg("web")
        .env("MEMB_DATA_DIR", &dir)
        .env("MEMB_NO_FIRST_RUN", "1")
        .output()
        .unwrap();
    assert!(!busy.status.success());
    assert!(
        String::from_utf8_lossy(&busy.stderr).contains("is in use"),
        "{}",
        String::from_utf8_lossy(&busy.stderr)
    );
    // The daemon ends: the port is free. A new daemon serves again with the same key.
    drop(first);
    assert!(get(port, "/", None).is_none(), "the port is released");
    let _second = start(&dir);
    assert!(wait_for_page(port), "the restarted daemon did not serve");
    let again = get(port, "/api/pockets", Some(&key)).unwrap();
    assert!(
        again.starts_with("HTTP/1.1 200 OK"),
        "the old key still works: {again}"
    );
}

#[test]
fn the_inspector_is_off_when_the_setting_says_so() {
    let dir = folder("off");
    let port = free_port();
    std::fs::write(
        dir.join("config.toml"),
        format!("[web]\nenabled = false\nport = {port}\n"),
    )
    .unwrap();
    let _daemon = start(&dir);
    // The daemon is up (its lock is taken) but nothing listens on the port.
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end && !dir.join("daemon.lock").exists() {
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        get(port, "/", None).is_none(),
        "web.enabled = false serves nothing"
    );
}

#[test]
fn silent_connections_do_not_hold_up_the_page() {
    let dir = folder("silent");
    let port = free_port();
    std::fs::write(dir.join("config.toml"), format!("[web]\nport = {port}\n")).unwrap();
    let _daemon = start(&dir);
    assert!(wait_for_page(port), "the daemon did not serve the page");
    let key = std::fs::read_to_string(dir.join("web.key"))
        .unwrap()
        .trim()
        .to_string();
    // Twenty clients that connect and say nothing (each is held for up to 2 s by the server).
    let silent: Vec<TcpStream> = (0..20)
        .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
        .collect();
    let started = Instant::now();
    let page = get(port, "/api/pockets", Some(&key)).unwrap();
    assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "a real request waited {:?} behind silent ones",
        started.elapsed()
    );
    drop(silent);
}

#[test]
fn connections_beyond_the_limit_are_refused_at_once_and_the_page_recovers() {
    let dir = folder("cap");
    let port = free_port();
    std::fs::write(dir.join("config.toml"), format!("[web]\nport = {port}\n")).unwrap();
    let _daemon = start(&dir);
    assert!(wait_for_page(port), "the daemon did not serve the page");
    // Fifty clients that say nothing: the first 32 are held, the rest are turned away.
    let mut held: Vec<TcpStream> = (0..50)
        .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
        .collect();
    let mut refused = 0;
    for stream in held.iter_mut().skip(32) {
        stream
            .set_read_timeout(Some(Duration::from_millis(1500)))
            .unwrap();
        let mut said = String::new();
        let _ = stream.read_to_string(&mut said);
        if said.starts_with("HTTP/1.1 503") {
            refused += 1;
        }
    }
    assert!(
        refused >= 10,
        "{refused} of the connections past the limit were refused"
    );
    // Once the silent ones have timed out (2 s) a real request is served again.
    drop(held);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(
        get(port, "/", None).is_some_and(|r| r.starts_with("HTTP/1.1 200 OK")),
        "the page recovers"
    );
}
