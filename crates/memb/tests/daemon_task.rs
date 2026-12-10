//! The stable daemon executable and the scheduled task that runs it (task T035).
//! `memb daemon install-exe` puts a copy of memb at the stable bin folder (`MEMB_BIN_DIR`), and
//! scripts/install-daemon-task.ps1 (-Repoint) points the task at it. The task test registers
//! a throwaway task (never the real MemberBerriesDaemon) and is opt-in:
//! `cargo test -p memb --test daemon_task -- --ignored`.
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const EXE_NAME: &str = if cfg!(windows) { "memb.exe" } else { "memb" };

/// The temp folder in its real long form. On a CI runner `temp_dir()` is an 8.3 short path
/// (`RUNNER~1`), which memb rightly refuses as an alias; that is not what these tests check.
fn long_temp_dir() -> std::path::PathBuf {
    let real = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    std::path::PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"))
}

struct Env {
    root: PathBuf,
    data: PathBuf,
    bin: PathBuf,
}

impl Env {
    fn new(name: &str) -> Self {
        let root = long_temp_dir().join(format!("memb-dtask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let bin = root.join("stable-bin");
        Self { root, data, bin }
    }

    /// A copy of the memb under test, in its own folder, standing in for "the running build".
    fn copy_of_memb(&self, folder: &str) -> PathBuf {
        let dir = self.root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join(EXE_NAME);
        std::fs::copy(env!("CARGO_BIN_EXE_memb"), &dest).unwrap();
        dest
    }

    fn run(&self, exe: &Path, args: &[&str], extra: &[(&str, &str)]) -> Output {
        let mut command = Command::new(exe);
        command
            .args(args)
            .current_dir(&self.root)
            .env_clear()
            .envs(std::env::vars().filter(|(k, _)| !k.starts_with("MEMB_")))
            .env("MEMB_DATA_DIR", &self.data)
            .env("MEMB_BIN_DIR", &self.bin)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in extra {
            command.env(k, v);
        }
        command.output().unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn install_exe_copies_replaces_an_older_copy_and_is_idempotent() {
    let env = Env::new("exe");
    let running = env.copy_of_memb("build");
    let stable = env.bin.join(EXE_NAME);

    let first = env.run(&running, &["daemon", "install-exe"], &[]);
    assert!(first.status.success(), "{}", text(&first));
    assert!(text(&first).contains("Installed"), "{}", text(&first));
    assert_eq!(
        std::fs::read(&stable).unwrap(),
        std::fs::read(&running).unwrap()
    );

    // An older (here: different) copy is replaced by the running one.
    std::fs::write(&stable, b"an older build").unwrap();
    let second = env.run(&running, &["daemon", "install-exe"], &[]);
    assert!(second.status.success(), "{}", text(&second));
    assert_eq!(
        std::fs::read(&stable).unwrap(),
        std::fs::read(&running).unwrap()
    );

    // Running the stable copy itself changes nothing.
    let third = env.run(&stable, &["daemon", "install-exe"], &[]);
    assert!(third.status.success(), "{}", text(&third));
    assert!(
        text(&third).contains("Already in place"),
        "{}",
        text(&third)
    );

    // No staging or backup file is left behind.
    let leftovers: Vec<String> = std::fs::read_dir(&env.bin)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != EXE_NAME)
        .collect();
    assert!(leftovers.is_empty(), "left behind: {leftovers:?}");
}

#[test]
fn install_exe_with_extra_arguments_is_a_usage_error() {
    let env = Env::new("usage");
    let running = env.copy_of_memb("build");
    let out = env.run(&running, &["daemon", "install-exe", "--bogus"], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(!env.bin.exists(), "a usage error must not create anything");
}

#[cfg(windows)]
struct TaskGuard(String);

#[cfg(windows)]
impl Drop for TaskGuard {
    fn drop(&mut self) {
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-Command", &format!("Unregister-ScheduledTask -TaskName '{}' -Confirm:$false -ErrorAction SilentlyContinue", self.0)])
            .output();
    }
}

#[cfg(windows)]
fn ps(env: &Env, args: &[&str]) -> Output {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-daemon-task.ps1");
    Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .args(args)
        .env("MEMB_DATA_DIR", &env.data)
        .env("MEMB_BIN_DIR", &env.bin)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Registered against one executable, the executable gone (doctor warns), a newer copy put in the
/// stable place, the task re-pointed (doctor reports ok). Uses a throwaway task name.
#[cfg(windows)]
#[test]
#[ignore = "registers and removes a throwaway Windows scheduled task"]
fn the_task_can_be_repointed_at_a_replaced_executable() {
    let env = Env::new("task");
    let name = format!("MemberBerriesDaemon-test-{}", std::process::id());
    let _guard = TaskGuard(name.clone());
    let doctor_env = [("MEMB_DAEMON_TASK_NAME", name.as_str())];

    let first = env.copy_of_memb("first");
    let reg = ps(
        &env,
        &["-ExePath", first.to_str().unwrap(), "-TaskName", &name],
    );
    assert!(reg.status.success(), "{}", text(&reg));
    let doctor = text(&env.run(&first, &["doctor"], &doctor_env));
    assert!(doctor.contains("ok   scheduled task:"), "{doctor}");

    // The program goes away: the failure of 2026-11-30 (the task ran at logon, file not found).
    std::fs::remove_file(&first).unwrap();
    let probe = env.copy_of_memb("probe");
    let doctor = text(&env.run(&probe, &["doctor"], &doctor_env));
    assert!(
        doctor.contains("warn scheduled task:") && doctor.contains("does not exist"),
        "{doctor}"
    );
    assert!(
        doctor.contains("daemon install-exe") && doctor.contains("-Repoint"),
        "the warning names the fix: {doctor}"
    );

    // Fix: stable copy, then re-point (the default -ExePath is the stable copy).
    let installed = env.run(&probe, &["daemon", "install-exe"], &[]);
    assert!(installed.status.success(), "{}", text(&installed));
    let stable = env.bin.join(EXE_NAME);
    let repoint = ps(&env, &["-Repoint", "-TaskName", &name]);
    assert!(repoint.status.success(), "{}", text(&repoint));
    let doctor = text(&env.run(&stable, &["doctor"], &doctor_env));
    assert!(doctor.contains("ok   scheduled task:"), "{doctor}");
    assert!(
        doctor
            .to_lowercase()
            .contains(&stable.to_string_lossy().to_lowercase()),
        "{doctor}"
    );

    // -Repoint refuses a task that does not exist.
    let none = ps(&env, &["-Repoint", "-TaskName", &format!("{name}Missing")]);
    assert!(!none.status.success());
}
