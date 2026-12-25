use std::process::Command;

fn memb(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_memb"))
        .args(args)
        .env("MEMB_DATA_DIR", dir)
        .env_remove("MEMB_GEMMA_MODEL_DIR")
        .env_remove("MEMB_EMBED_PORT")
        .env("MEMB_EMBED_SERVICE", "0")
        .output()
        .unwrap()
}

#[test]
fn status_and_stop_report_a_service_that_is_not_running_and_a_service_needs_a_model() {
    let dir = std::env::temp_dir().join(format!("memb-embsvc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = memb(&dir, &["embed-service", "status"]);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("not running"));
    let out = memb(&dir, &["embed-service", "stop"]);
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("not running"));
    let out = memb(&dir, &["embed-service"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "no model configured, nothing to serve"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("memb models install"));
    assert_eq!(
        memb(&dir, &["embed-service", "bogus"]).status.code(),
        Some(2)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The daemon starts the service when it starts itself, keeps it past the time after which it would
/// leave, and starts it again when something ended it. The model here is a stand-in that cannot be
/// loaded: the service answers all the same.
#[test]
fn the_daemon_keeps_the_service_running_from_its_own_start() {
    use std::time::{Duration, Instant};
    let dir = std::env::temp_dir().join(format!("memb-embkeep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let model = dir.join("stand-in");
    std::fs::create_dir_all(model.join("onnx")).unwrap();
    for file in [
        "tokenizer.json",
        "onnx/model_q4.onnx",
        "onnx/model_q4.onnx_data",
    ] {
        std::fs::write(model.join(file), "{}").unwrap();
    }
    std::fs::write(
        dir.join("config.toml"),
        "[curator]\ndaemon_enabled = false\n[web]\nenabled = false\n[backup]\nauto = false\n",
    )
    .unwrap();
    let command = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
        c.args(args)
            .current_dir(&dir)
            .env("MEMB_DATA_DIR", &dir)
            .env("MEMB_GEMMA_MODEL_DIR", &model)
            .env("MEMB_EMBED_SERVICE_IDLE_SECS", "2")
            .env("MEMB_NO_FIRST_RUN", "1")
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_NO_TASK_START", "1")
            .env_remove("MEMB_EMBED_SERVICE")
            .env_remove("MEMB_EMBED_DISABLE")
            .env_remove("MEMB_EMBED_PORT")
            .stdin(std::process::Stdio::null());
        c
    };
    let status = || {
        let out = command(&["embed-service", "status"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let comes_up = || {
        let end = Instant::now() + Duration::from_secs(40);
        while Instant::now() < end {
            if status().starts_with("running") {
                return true;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        false
    };
    let mut daemon = command(&["daemon"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = comes_up();
    let first = status();
    std::thread::sleep(Duration::from_secs(5));
    let kept = status();
    let _ = command(&["embed-service", "stop"]).output();
    let again = comes_up();
    let _ = daemon.kill();
    let _ = daemon.wait();
    let _ = command(&["embed-service", "stop"]).output();
    std::thread::sleep(Duration::from_millis(400));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(started, "it starts with the daemon");
    assert_eq!(first, kept, "the same one, long after its idle time");
    assert!(again, "it comes back");
}
