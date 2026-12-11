//! Only one `memb daemon` may live on a data folder (0.36.1).
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn start(dir: &std::path::Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_memb"))
        .arg("daemon")
        .current_dir(dir)
        .env("MEMB_DATA_DIR", dir)
        .env("MEMB_NO_FIRST_RUN", "1")
        .env("MEMB_NO_WEB", "1")
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_NO_TASK_START", "1")
        .env("MEMB_EMBED_DISABLE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// The first stderr line of a daemon (its banner or its refusal), read on a thread so a daemon
/// that says nothing cannot hang the test.
fn first_line(child: &mut Child) -> String {
    let err = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(err);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let _ = tx.send(line);
        // Keep reading to the end: a daemon that writes again after the first line must not meet
        // a closed pipe (a write to one stops it, and under load that raced the test).
        let mut rest = String::new();
        while reader.read_line(&mut rest).is_ok_and(|n| n > 0) {
            rest.clear();
        }
    });
    rx.recv_timeout(Duration::from_secs(60)).unwrap_or_default()
}

fn exits_within(child: &mut Child, secs: u64) -> Option<bool> {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status.success());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

#[test]
fn a_second_daemon_on_the_same_folder_does_not_start_and_the_lock_is_released_when_the_first_ends()
{
    let dir = std::env::temp_dir().join(format!("memb-daemon-single-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut first = start(&dir);
    let banner = first_line(&mut first);
    assert!(banner.contains("started; data dir"), "{banner}");
    // The second one refuses and exits with a failure.
    let mut second = start(&dir);
    let said = first_line(&mut second);
    assert!(said.contains("daemon did not start or stopped"), "{said}");
    assert!(
        said.contains("another memb daemon already runs on this data folder"),
        "{said}"
    );
    assert_eq!(exits_within(&mut second, 20), Some(false));
    // The first is still alive.
    assert!(first.try_wait().unwrap().is_none());
    // After the first ends, the lock is free and a new daemon starts.
    first.kill().unwrap();
    let _ = first.wait();
    let mut third = start(&dir);
    let banner = first_line(&mut third);
    assert!(banner.contains("started; data dir"), "{banner}");
    // A daemon on another folder is not affected by the first one's lock.
    let other = std::env::temp_dir().join(format!("memb-daemon-single-b-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&other);
    std::fs::create_dir_all(&other).unwrap();
    let mut fourth = start(&other);
    let banner = first_line(&mut fourth);
    assert!(banner.contains("started; data dir"), "{banner}");
    for c in [&mut third, &mut fourth] {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other);
}
