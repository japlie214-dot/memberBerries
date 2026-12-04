//! Opt-in timing of the prompt-submit hook with a local model installed (T040): the hook must
//! never spend seconds loading the model in its own process, and must still return the
//! lexical hits while the shared embedding service starts and loads. Needs an installed model:
//!
//!   MEMB_BENCH_GEMMA_DIR=<model dir> cargo test --release -p memb --test hook_latency -- --ignored --nocapture
//!
//! It uses its own data directory, so the embedding service it starts is its own (the pipe name
//! follows the data directory) and is stopped at the end.
use memb_core::{Draft, Form};
use memb_store::Store;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROMPT: &str = "how does the nightly quarantine ledger reconciliation job compare against the payments table, and what should a person do when it files differences that nobody expected";

fn memb(data: &Path, model: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
    c.env("MEMB_DATA_DIR", data)
        .env("MEMB_GEMMA_MODEL_DIR", model)
        .env("MEMB_SCROLL_CAPTURE", "1")
        .env_remove("MEMB_EMBED_SERVICE")
        .env_remove("MEMB_EMBED_DISABLE");
    c
}

fn hook(data: &Path, model: &Path, session: &str, prompt: &str) -> (Duration, String) {
    let body = serde_json::json!({
        "hook_event_name": "UserPromptSubmit",
        "prompt": prompt,
        "session_id": session,
        "cwd": env!("CARGO_MANIFEST_DIR"),
    })
    .to_string();
    let started = Instant::now();
    let mut child = memb(data, model)
        .args(["hook", "prompt-submit", "--cli", "cc"])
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
    let out = child.wait_with_output().unwrap();
    (
        started.elapsed(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

struct StopService(PathBuf, PathBuf);
impl Drop for StopService {
    fn drop(&mut self) {
        let _ = memb(&self.0, &self.1)
            .args(["embed-service", "stop"])
            .output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "needs MEMB_BENCH_GEMMA_DIR with an installed model"]
fn a_hook_never_waits_for_the_model_and_still_returns_lexical_hits() {
    let model =
        PathBuf::from(std::env::var_os("MEMB_BENCH_GEMMA_DIR").expect("MEMB_BENCH_GEMMA_DIR"));
    let data = std::env::temp_dir().join(format!("memb-hooklat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let _stop = StopService(data.clone(), model.clone());
    {
        let store = Store::open(&data).unwrap();
        let topic = store
            .remember(Draft {
                title: "Finance".into(),
                desc: "Money topics".into(),
                form: Form::Topic,
                edges: vec![],
                properties: BTreeMap::new(),
            })
            .unwrap()
            .id;
        for (title, desc) in [
            ("Quarantine ledger reconciliation", "A nightly job compares the quarantine ledger against the payments table and files the differences."),
            ("Invoice numbering", "Invoices are numbered per fiscal year and never reused."),
            ("Refund approvals", "Refunds above a limit need a second approver."),
        ] {
            store.remember(Draft { title: title.into(), desc: desc.into(), form: Form::Fact, edges: memb_core::edges_to(&[topic]), properties: BTreeMap::new() }).unwrap();
        }
    }
    let _ = memb(&data, &model).args(["embed-service", "stop"]).output();
    std::thread::sleep(Duration::from_secs(2));

    // Each hook uses a different session so no injection is skipped as a repeat.
    let mut rows = Vec::new();
    for (label, pause) in [
        ("1: no service running (starts it for next time)", 0),
        ("2: service up, model still loading", 0),
        ("3: service up, model loaded", 8),
        ("4: model loaded, right after", 0),
    ] {
        std::thread::sleep(Duration::from_secs(pause));
        let (took, out) = hook(&data, &model, &format!("t040-{}", rows.len()), PROMPT);
        println!(
            "hook {label}: {:.2} s, injected the ledger node: {}",
            took.as_secs_f64(),
            out.contains("Quarantine ledger")
        );
        rows.push((label, took, out));
    }
    for (label, took, out) in &rows {
        assert!(*took < Duration::from_millis(3500), "hook {label} took {took:?}: it must never wait for a model load (about 2.5 s here) or the 2 s service deadline plus start-up");
        assert!(
            out.contains("Quarantine ledger"),
            "hook {label} returned no lexical hit: {out}"
        );
    }
}
