//! Scheduled outcomes from the actual daemon, with a scratch store and no inspector or models.
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TestDaemon(Child);

impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn scheduled_outcome(fail_mirror: bool, prefix: &str) -> String {
    let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let dir = Scratch(std::env::temp_dir().join(format!(
        "memb-daemon-maintenance-{}-{fail_mirror}-{}",
        std::process::id(),
        unique.as_nanos()
    )));
    fs::create_dir(&dir.0).unwrap();
    fs::write(
        dir.0.join("config.toml"),
        "[embeddings]\nenabled = false\n[curator]\ndaemon_enabled = false\n[scheduler]\nroutine_wib_hour = 0\nroutine_wib_minute = 0\n[web]\nenabled = false\n",
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_memb"));
    cmd.arg("daemon");
    if fail_mirror {
        // A mirror inside the data folder is refused by the snapshot writer.
        cmd.arg("--mirror-out").arg(&dir.0);
    }
    let mut daemon = TestDaemon(
        cmd.current_dir(&dir.0)
            .env_remove("MEMB_OFF")
            .env("MEMB_DATA_DIR", &dir.0)
            .env("MEMB_NO_FIRST_RUN", "1")
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_NO_TASK_START", "1")
            .env("MEMB_NO_WEB", "1")
            .env("MEMB_EMBED_DISABLE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = daemon.0.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let end = Instant::now() + Duration::from_secs(90);
    // The first backup is due at once and comes before the routine; its line is kept as well.
    let mut backup_line = String::new();
    let console_line = loop {
        let line = rx
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .expect("daemon did not report a scheduled outcome");
        if line.contains("memb: backup made: 0 node(s) of 1 pocket(s), ") {
            backup_line = format!("{line}\n");
        }
        if line.contains("memb: routine ") {
            break line;
        }
    };
    let (timestamp, message) = console_line.split_once(" memb: ").unwrap();
    assert!(timestamp.ends_with('Z'));
    assert!(message.starts_with(prefix), "{message}");

    let path = dir.0.join("daemon.log");
    assert!(!backup_line.is_empty());
    let expected = format!("{backup_line}{console_line}\n");
    let end = Instant::now() + Duration::from_secs(5);
    // The console line comes just before the best-effort file append.
    while fs::read_to_string(&path).ok().as_deref() != Some(expected.as_str()) {
        assert!(Instant::now() < end, "scheduled outcome not persisted");
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(daemon);
    reader.join().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    assert!(!expected.contains(&dir.0.file_name().unwrap().to_string_lossy().into_owned()));
    assert!(!dir.0.join("daemon.log.1").exists());
    message.to_owned()
}

#[test]
fn successful_scheduled_outcome_survives_daemon_exit() {
    scheduled_outcome(
        false,
        "routine done; swept 0, staged 0, pruned 0 thin scroll(s), proposed 0 merge(s)",
    );
}

#[test]
fn failed_scheduled_outcome_is_private_and_survives_daemon_exit() {
    let expected = "routine failed at mirror: could not write the snapshot; retrying in 15 minutes";
    assert_eq!(scheduled_outcome(true, expected), expected);
}
