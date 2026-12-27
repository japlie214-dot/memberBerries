use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("memb-hook-activity-{}-{tag}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(root: &Path, event: &str, capture: &str, body: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_memb"))
        .args(["hook", event, "--cli", "cc"])
        .current_dir(root)
        .env("MEMB_DATA_DIR", root)
        .env_remove("MEMB_IGNORE_DIRS")
        .env("MEMB_SCROLL_CAPTURE", capture)
        .env("MEMB_EMBED_DISABLE", "1")
        .env_remove("MEMB_NO_MEMORY")
        .env_remove("MEMB_OFF")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn outcomes_are_private_and_do_not_change_hook_output() {
    let root = Scratch::new("outcomes");
    // The lesson of the watch over long chats would come with the first message.
    let config = root.path().join("config.toml");
    fs::write(config, "[attention]\nenabled = false\n").unwrap();
    let prompt = serde_json::json!({
        "session_id": "private-session-marker",
        "prompt": "A synthetic prompt about checking where the quarterly stationery ledger stores adjustments and how to reconcile them against the previous reporting period",
        "cwd": root.path(),
    }).to_string();
    let reply = serde_json::json!({
        "session_id": "private-session-marker",
        "last_assistant_message": "private-reply-marker",
        "cwd": root.path(),
    })
    .to_string();
    for (event, body) in [
        ("prompt-submit", prompt.as_str()),
        ("assistant-stop", reply.as_str()),
        ("assistant-stop", reply.as_str()),
        ("prompt-submit", "not-json-private-marker"),
    ] {
        let out = run(root.path(), event, "1", body);
        assert!(out.status.success());
        assert!(out.stdout.is_empty());
    }
    let path = root.path().join("hooks.log");
    let before = fs::read_to_string(&path).unwrap();
    assert!(before.contains("event=prompt-submit outcome=recall-empty stage=recall captured=1 matched=0 injected=0 elapsed_ms="), "{before}");
    assert!(
        before.contains(" why=model-not-ready ids= lines=0 already=0 lessons=0 hints=0\n"),
        "{before}"
    );
    assert!(before.contains("event=assistant-stop outcome=captured stage=capture captured=1"));
    assert!(before.contains("event=prompt-submit outcome=failed stage=input captured=0"));
    for private in ["private-", "stationery ledger"] {
        assert!(!before.contains(private), "{before}");
    }
    assert!(!before.contains("memb-hook-activity-"));
    let disabled = run(root.path(), "prompt-submit", "0", &prompt);
    assert!(disabled.status.success());
    assert!(disabled.stdout.is_empty());
    assert_eq!(fs::read_to_string(path).unwrap(), before);
}

#[test]
fn rotation_keeps_one_bounded_history_file() {
    let root = Scratch::new("rotation");
    let cap = 256 * 1024;
    fs::write(root.path().join("hooks.log"), vec![b'x'; cap]).unwrap();
    fs::write(root.path().join("hooks.log.1"), b"old backup").unwrap();
    assert!(run(root.path(), "prompt-submit", "1", "not-json")
        .status
        .success());
    let active = fs::read_to_string(root.path().join("hooks.log")).unwrap();
    assert!(active.contains("outcome=failed stage=input"));
    assert!(active.len() < cap);
    assert_eq!(
        fs::metadata(root.path().join("hooks.log.1")).unwrap().len(),
        cap as u64
    );
}
