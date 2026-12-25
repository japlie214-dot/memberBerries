//! First run, `memb config`, `memb setup` and `memb uninstall`, always against a temporary
//! profile: a fake USERPROFILE and LOCALAPPDATA, a file standing in for the user environment
//! variables, and (in the one ignored test that needs it) a throwaway scheduled task. Nothing
//! here can reach the real data folder, the real task or the real environment variables.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

/// The temp folder in its real long form. On a CI runner `temp_dir()` is an 8.3 short path
/// (`RUNNER~1`), which memb rightly refuses as an alias; that is not what these tests check.
fn long_temp_dir() -> std::path::PathBuf {
    let real = std::fs::canonicalize(std::env::temp_dir()).unwrap();
    std::path::PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"))
}

const PROFILE_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
const EXE: &str = if cfg!(windows) { "memb.exe" } else { "memb" };
const SEP: char = std::path::MAIN_SEPARATOR;

struct Profile {
    root: PathBuf,
    task: String,
    scheduler: bool,
}

impl Profile {
    fn new(name: &str, scheduler: bool) -> Self {
        let root = long_temp_dir().join(format!("memb_setup_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("profile")).unwrap();
        std::fs::create_dir_all(root.join("local")).unwrap();
        // A throwaway name that is valid under memb's task-name rule and can never be the real task.
        let short: String = name
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(14)
            .collect();
        let task = format!("MemberBerriesDaemon-test-{short}{}", std::process::id());
        assert_ne!(task, "MemberBerriesDaemon");
        Self {
            root,
            task,
            scheduler,
        }
    }

    fn profile(&self) -> PathBuf {
        self.root.join("profile")
    }

    fn local(&self) -> PathBuf {
        self.root.join("local")
    }

    fn home(&self) -> PathBuf {
        self.profile().join(".memberBerries")
    }

    fn data(&self) -> PathBuf {
        self.home().join("data")
    }

    fn fake_env(&self) -> PathBuf {
        self.root.join("user_env.txt")
    }

    fn run(&self, args: &[&str], stdin: &str) -> Output {
        self.run_with(args, stdin, &[], None, None)
    }

    /// Like `run`, with extra environment (applied last, so it can override), a working
    /// folder, and optionally another copy of the program to run.
    fn run_with(
        &self,
        args: &[&str],
        stdin: &str,
        envs: &[(&str, &str)],
        cwd: Option<&Path>,
        program: Option<&Path>,
    ) -> Output {
        let mut command = match program {
            Some(p) => Command::new(p),
            None => Command::new(env!("CARGO_BIN_EXE_memb")),
        };
        command
            .args(args)
            .env_remove("MEMB_DATA_DIR")
            .env_remove("MEMB_SCROLL_CAPTURE")
            .env_remove("MEMB_NO_MEMORY")
            .env(PROFILE_VAR, self.profile())
            .env("LOCALAPPDATA", self.local())
            .env("MEMB_FAKE_USER_ENV", self.fake_env())
            .env("MEMB_DAEMON_TASK_NAME", &self.task)
            .env("MEMB_NO_TASK_START", "1")
            .env("MEMB_EMBED_SERVICE", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !self.scheduler {
            command.env("MEMB_NO_TASK_SETUP", "1");
        } else {
            command.env_remove("MEMB_NO_TASK_SETUP");
            if let Some(config) = unit_file("x").and_then(|u| Some(u.ancestors().nth(3)?.into())) {
                let config: PathBuf = config;
                command.env("XDG_CONFIG_HOME", config);
            }
        }
        for (k, v) in envs {
            command.env(k, v);
        }
        if let Some(dir) = cwd {
            command.current_dir(dir);
        }
        // Another test that starts a program at this moment holds a program just copied open for
        // writing until its own has begun, and Linux does not run a file that is open for writing.
        let mut child = loop {
            match command.spawn() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                started => break started.unwrap(),
            }
        };
        // A refusal can end memb before it reads its input, and then the pipe is gone: that is no
        // failure here, the caller checks what memb said and its exit code.
        match child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
            written => written.unwrap(),
        }
        child.wait_with_output().unwrap()
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        if self.scheduler && !cfg!(windows) {
            let _ = Command::new("systemctl")
                .args(["--user", "disable", "--now", &self.task])
                .stderr(Stdio::null())
                .status();
            if let Some(unit) = unit_file(&self.task) {
                let _ = std::fs::remove_file(unit);
            }
            for args in [&["daemon-reload"][..], &["reset-failed", &self.task]] {
                let _ = Command::new("systemctl")
                    .arg("--user")
                    .args(args)
                    .stderr(Stdio::null())
                    .status();
            }
        }
        if self.scheduler && cfg!(windows) {
            let _ = Command::new("schtasks")
                .args(["/Delete", "/TN", &self.task, "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(out: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Where the running systemd really looks, whatever `HOME` a test sets for memb.
fn unit_file(task: &str) -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(config.join("systemd/user").join(format!("{task}.service")))
}

fn task_exists(name: &str) -> bool {
    if !cfg!(windows) {
        return Command::new("systemctl")
            .args(["--user", "is-enabled", "--quiet", name])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    }
    Command::new("schtasks")
        .args(["/Query", "/TN", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[test]
fn first_run_sets_up_the_per_user_folder_and_prints_its_notice_once() {
    let p = Profile::new("first", false);
    let out = p.run(&["doctor"], "");
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stderr.contains("memb first run: set up"), "{stderr}");
    for needle in [
        "session capture is ON",
        "embeddings.keep_loaded false",
        "embeddings.auto_download false",
        "curation is ON",
        "memb config set scroll.capture false",
        "memb uninstall",
    ] {
        assert!(stderr.contains(needle), "{needle}: {stderr}");
    }
    assert!(
        stdout.contains(&p.data().display().to_string()),
        "doctor reports the per-user folder: {stdout}"
    );
    assert!(p.data().join("config.toml").is_file() && p.data().join(".first-run-done").is_file());
    let config = std::fs::read_to_string(p.data().join("config.toml")).unwrap();
    assert!(
        config.contains("auto_download = true")
            && config.contains("capture = true")
            && config.contains("daemon_enabled = true"),
        "{config}"
    );
    // The old %LOCALAPPDATA% folder is not created and the second run is silent.
    assert!(!p.local().join("memberBerries").exists());
    let again = p.run(&["doctor"], "");
    assert!(!text(&again).1.contains("first run"), "{}", text(&again).1);
}

#[test]
fn a_chosen_data_folder_and_an_old_store_are_left_alone() {
    // MEMB_DATA_DIR set: no bootstrap, no config written, no marker.
    let p = Profile::new("env", false);
    let chosen = p.root.join("chosen");
    std::fs::create_dir_all(&chosen).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
    let out = command
        .arg("doctor")
        .env("MEMB_DATA_DIR", &chosen)
        .env(PROFILE_VAR, p.profile())
        .env("LOCALAPPDATA", p.local())
        .env("MEMB_NO_TASK_SETUP", "1")
        .env("MEMB_EMBED_SERVICE", "0")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (_, stderr) = text(&out);
    assert!(!stderr.contains("first run"), "{stderr}");
    assert!(!chosen.join("config.toml").exists() && !chosen.join(".first-run-done").exists());
    assert!(
        !p.home().exists(),
        "no per-user folder is created when MEMB_DATA_DIR is set"
    );

    if !cfg!(windows) {
        return; // there is no older data folder anywhere else
    }
    // An old store and no per-user folder: it keeps being used, with an offer to migrate.
    let q = Profile::new("legacy", false);
    let old = q.local().join("memberBerries");
    std::fs::create_dir_all(&old).unwrap();
    {
        // Create a real database in the old folder through a normal memb command.
        let mut c = Command::new(env!("CARGO_BIN_EXE_memb"));
        let made = c
            .arg("doctor")
            .env("MEMB_DATA_DIR", &old)
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_EMBED_SERVICE", "0")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(made.status.code(), Some(0));
    }
    assert!(old.join("memory.redb").is_file());
    let out = q.run(&["doctor"], "");
    let (stdout, stderr) = text(&out);
    assert!(!stderr.contains("first run"), "{stderr}");
    assert!(stdout.contains(&old.display().to_string()), "{stdout}");
    if cfg!(windows) {
        assert!(stdout.contains("memb setup migrate"), "{stdout}");
    }
    assert!(!q.home().exists());
    // `memb setup migrate` copies it and never overwrites.
    let moved = q.run(&["setup", "migrate"], "");
    assert_eq!(moved.status.code(), Some(0), "{:?}", text(&moved));
    assert!(
        q.data().join("memory.redb").is_file() && old.join("memory.redb").is_file(),
        "copied, the old store is untouched"
    );
    assert_eq!(
        q.run(&["setup", "migrate"], "").status.code(),
        Some(1),
        "a second migrate refuses to overwrite"
    );
}

#[test]
fn config_commands_edit_the_file_with_validation() {
    let p = Profile::new("config", false);
    let get = |key: &str| {
        text(&p.run(&["config", "get", key], ""))
            .0
            .trim()
            .to_owned()
    };
    assert_eq!(get("scroll.capture"), "true", "capture is on by default");
    assert_eq!(get("curator.daemon_enabled"), "true");
    assert_eq!(
        get("curator.auto_apply"),
        "false",
        "auto-apply stays off by default"
    );
    assert_eq!(
        p.run(&["config", "set", "scroll.capture", "false"], "")
            .status
            .code(),
        Some(0)
    );
    assert_eq!(get("scroll.capture"), "false");
    let bad = p.run(&["config", "set", "scroll.max_messages", "5"], "");
    assert_eq!(bad.status.code(), Some(1));
    assert!(
        text(&bad).1.contains("scroll.max_messages"),
        "{}",
        text(&bad).1
    );
    assert_eq!(
        p.run(&["config", "set", "scroll.capture", "maybe"], "")
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        p.run(&["config", "set", "scroll.captrue", "true"], "")
            .status
            .code(),
        Some(1)
    );
    assert_eq!(
        p.run(&["config", "unset", "scroll.capture"], "")
            .status
            .code(),
        Some(0)
    );
    assert_eq!(get("scroll.capture"), "true", "unset restores the default");
    let list = text(&p.run(&["config", "list"], "")).0;
    assert!(
        list.contains("scroll.capture = true") && list.contains("curator.daemon_enabled = true"),
        "{list}"
    );
    // The comments of the shipped file survive every edit.
    let file = std::fs::read_to_string(p.data().join("config.toml")).unwrap();
    assert!(
        file.contains("# memb config.toml") && file.contains("[scroll]"),
        "{file}"
    );
}

fn seed_install(p: &Profile) -> (PathBuf, PathBuf, PathBuf) {
    // A per-user folder from a first run, plus the things an uninstall must treat with care.
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let secrets = p.data().join("secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    std::fs::write(secrets.join("key.p8"), "not a real key").unwrap();
    std::fs::create_dir_all(p.home().join("bin")).unwrap();
    std::fs::write(p.home().join("bin").join(EXE), "x").unwrap();
    let old = p.local().join("memberBerries");
    std::fs::create_dir_all(old.join("models")).unwrap();
    std::fs::write(old.join("models").join("m.bin"), "x").unwrap();
    let old_secrets = old.join("secrets");
    std::fs::create_dir_all(&old_secrets).unwrap();
    std::fs::write(old_secrets.join("snowflake.p8"), "not a real key").unwrap();
    std::fs::write(
        p.fake_env(),
        format!(
            "MEMB_DATA_DIR={}\nMEMB_SCROLL_CAPTURE=1\nUNRELATED=keep\nMEMB_OTHER=keep\n",
            p.data().display()
        ),
    )
    .unwrap();
    (secrets, old, old_secrets)
}

#[test]
fn uninstall_lists_first_and_removes_everything_only_after_a_typed_word() {
    let p = Profile::new("un", false);
    let (secrets, old, old_secrets) = seed_install(&p);
    // Dry run: lists, removes nothing.
    let dry = p.run(&["uninstall"], "");
    let (stdout, _) = text(&dry);
    assert_eq!(dry.status.code(), Some(0), "{stdout}");
    for needle in [
        "dry run",
        &p.home().display().to_string(),
        &secrets.display().to_string(),
        "MEMB_DATA_DIR",
        "Found, not set by memb, not removed: MEMB_SCROLL_CAPTURE=1",
    ] {
        assert!(stdout.contains(needle), "{needle}: {stdout}");
    }
    assert!(
        !stdout.contains("UNRELATED") && !stdout.contains("MEMB_OTHER"),
        "only the variables memb asks for: {stdout}"
    );
    assert!(
        !stdout.contains("user environment variable MEMB_SCROLL_CAPTURE"),
        "memb never set it, so it is not on the removal list: {stdout}"
    );
    for there_only in [&old, &old_secrets] {
        let shown = stdout.contains(&there_only.display().to_string());
        assert_eq!(shown, cfg!(windows), "{stdout}");
    }
    assert!(p.home().is_dir() && old.is_dir());

    // The wrong word, or no word: nothing is removed.
    let nope = p.run(&["uninstall", "--yes"], "delete\n");
    assert_eq!(nope.status.code(), Some(1), "{:?}", text(&nope));
    assert!(
        p.home().is_dir()
            && old.is_dir()
            && std::fs::read_to_string(p.fake_env())
                .unwrap()
                .contains("MEMB_DATA_DIR=")
    );
    assert_eq!(p.run(&["uninstall", "--yes"], "").status.code(), Some(1));
    assert!(p.home().is_dir());

    // Confirmed, secrets kept: everything else goes, the secrets folders stay, other variables stay.
    let kept = p.run(&["uninstall", "--yes"], "DELETE\nno\n");
    let (stdout, stderr) = text(&kept);
    assert_eq!(kept.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(
        secrets.join("key.p8").is_file() && old_secrets.join("snowflake.p8").is_file(),
        "secrets kept: {stdout}"
    );
    assert!(!p.data().join("config.toml").exists() && !p.data().join("memory.redb").exists());
    assert!(!p.home().join("bin").exists());
    // A folder of that name elsewhere than on Windows is not memb's.
    assert_eq!(old.join("models").exists(), !cfg!(windows));
    let env_left = std::fs::read_to_string(p.fake_env()).unwrap();
    assert!(
        !env_left.contains("MEMB_DATA_DIR"),
        "MEMB_DATA_DIR pointed into the removed folder: {env_left}"
    );
    assert!(
        env_left.contains("MEMB_SCROLL_CAPTURE=1"),
        "a variable memb never set stays: {env_left}"
    );
    assert!(
        env_left.contains("UNRELATED=keep") && env_left.contains("MEMB_OTHER=keep"),
        "{env_left}"
    );

    // A second uninstall with the separate confirmation removes the secrets folders too, and
    // --also-env removes the two switches memb reads (and nothing else).
    let all = p.run(
        &["uninstall", "--yes", "--also-env"],
        "DELETE\nDELETE-SECRETS\n",
    );
    assert_eq!(all.status.code(), Some(0), "{:?}", text(&all));
    assert!(!p.home().exists(), "nothing of memb is left");
    assert_eq!(old.exists(), !cfg!(windows));
    let env_left = std::fs::read_to_string(p.fake_env()).unwrap();
    assert!(
        !env_left.contains("MEMB_SCROLL_CAPTURE")
            && env_left.contains("UNRELATED=keep")
            && env_left.contains("MEMB_OTHER=keep"),
        "{env_left}"
    );
    // And with nothing left it says so.
    assert!(text(&p.run(&["uninstall"], "")).0.contains("nothing"));
}

#[test]
fn a_custom_data_folder_is_reported_not_removed() {
    let p = Profile::new("custom", false);
    let custom = p.root.join("custom_data");
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::write(custom.join("memory.redb"), "x").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_memb"));
    let out = command
        .args(["uninstall"])
        .env("MEMB_DATA_DIR", &custom)
        .env(PROFILE_VAR, p.profile())
        .env("LOCALAPPDATA", p.local())
        .env("MEMB_FAKE_USER_ENV", p.fake_env())
        .env("MEMB_NO_TASK_SETUP", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (stdout, _) = text(&out);
    assert!(
        stdout.contains("Not removed") && stdout.contains(&custom.display().to_string()),
        "{stdout}"
    );
    assert!(custom.join("memory.redb").is_file());
}

// ---------------------------------------------------------------------------------------------
// Safety of `memb uninstall` (kb-qa rejection of T056): each test is one defect, temp profiles only.

fn junction(link: &Path, target: &Path) {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    windows_junction(link, target);
}

#[cfg(windows)]
fn windows_junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(
        status.success(),
        "mklink /J {} {}",
        link.display(),
        target.display()
    );
}

/// A folder outside the profile with files that must survive: `other.txt` and a `secrets` folder
/// (a kept `secrets` path used to make the walk read through a junction).
fn victim(p: &Profile) -> PathBuf {
    let v = p.root.join("victim");
    std::fs::create_dir_all(v.join("secrets")).unwrap();
    std::fs::write(v.join("other.txt"), "must survive").unwrap();
    std::fs::write(v.join("secrets").join("k.p8"), "must survive").unwrap();
    v
}

#[test]
fn uninstall_never_follows_a_junction_even_when_it_runs_from_inside_the_folder() {
    for from_inside in [false, true] {
        let p = Profile::new(if from_inside { "junc_in" } else { "junc_out" }, false);
        assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
        let v = victim(&p);
        // home\data becomes a junction to the victim folder (the probe from the rejection).
        std::fs::remove_dir_all(p.data()).unwrap();
        junction(&p.data(), &v);
        std::fs::create_dir_all(p.home().join("bin")).unwrap();
        let exe = if from_inside {
            let copy = p.home().join("bin").join(EXE);
            std::fs::copy(env!("CARGO_BIN_EXE_memb"), &copy).unwrap();
            Some(copy)
        } else {
            None
        };
        let cwd = p.root.clone();
        // The dry run must not list a secrets folder that is only reachable through the link.
        let dry = p.run_with(&["uninstall"], "", &[], Some(&cwd), exe.as_deref());
        let (stdout, _) = text(&dry);
        assert!(
            !stdout.contains(&v.join("secrets").display().to_string()),
            "{stdout}"
        );
        assert!(
            !stdout.contains(&p.data().join("secrets").display().to_string()),
            "{stdout}"
        );
        assert!(
            !stdout.contains("MEMB_DATA_DIR"),
            "the variable is not set, so the text must not blame it: {stdout}"
        );
        let out = p.run_with(
            &["uninstall", "--yes"],
            "DELETE\nno\n",
            &[],
            Some(&cwd),
            exe.as_deref(),
        );
        assert!(out.status.success(), "{:?}", text(&out));
        assert!(
            v.join("other.txt").is_file(),
            "from_inside={from_inside}: the file behind the junction was deleted"
        );
        assert!(
            v.join("secrets").join("k.p8").is_file(),
            "from_inside={from_inside}: the secrets behind the junction were deleted"
        );
        assert!(!p.data().exists(), "the junction itself is removed");
    }
}

#[test]
fn a_junction_as_the_memb_folder_itself_is_removed_as_a_link() {
    let p = Profile::new("junc_home", false);
    let v = victim(&p);
    std::fs::create_dir_all(p.profile()).unwrap();
    junction(&p.home(), &v);
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &[],
        Some(&p.root),
        None,
    );
    assert!(out.status.success(), "{:?}", text(&out));
    assert!(
        v.join("other.txt").is_file() && v.join("secrets").join("k.p8").is_file(),
        "the target of the link survives"
    );
    assert!(!p.home().exists(), "only the link is gone");
}

#[test]
fn uninstall_refuses_empty_or_relative_profile_variables() {
    let p = Profile::new("relenv", false);
    // A folder named memberBerries in the current folder: an empty LOCALAPPDATA used to make the
    // legacy folder the relative path "memberBerries" and delete this.
    let cwd = p.root.join("cwd");
    std::fs::create_dir_all(cwd.join("memberBerries")).unwrap();
    std::fs::write(cwd.join("memberBerries").join("keep.txt"), "x").unwrap();
    let relative_profile = p.root.join("rel_profile");
    std::fs::create_dir_all(relative_profile.join(".memberBerries")).unwrap();
    for envs in [
        vec![("LOCALAPPDATA", "")],
        vec![("LOCALAPPDATA", "memberBerries_rel")],
        vec![(PROFILE_VAR, "")],
        vec![(PROFILE_VAR, "profile_rel")],
        vec![("LOCALAPPDATA", ""), (PROFILE_VAR, "")],
    ] {
        if !cfg!(windows) && !envs.iter().any(|(k, _)| *k == PROFILE_VAR) {
            continue; // means nothing there
        }
        for args in [vec!["uninstall"], vec!["uninstall", "--yes"]] {
            let out = p.run_with(&args, "DELETE\nDELETE-SECRETS\n", &envs, Some(&cwd), None);
            assert_eq!(
                out.status.code(),
                Some(1),
                "{envs:?} {args:?}: {:?}",
                text(&out)
            );
            let (stdout, stderr) = text(&out);
            assert!(
                stderr.contains("refused") && stderr.contains("absolute"),
                "{envs:?}: {stderr}"
            );
            assert!(!stdout.contains("removed"), "{envs:?}: {stdout}");
            assert!(
                cwd.join("memberBerries").join("keep.txt").is_file(),
                "{envs:?}: the current folder's memberBerries was touched"
            );
        }
    }
}

#[test]
fn uninstall_refuses_the_profile_the_current_folder_and_their_ancestors() {
    if cfg!(windows) {
        uninstall_refuses_a_legacy_folder_around_the_profile();
    }
    // A normal profile, but the current folder is inside the memb folder (or is the old folder).
    let q = Profile::new("danger2", false);
    assert_eq!(q.run(&["doctor"], "").status.code(), Some(0));
    for cwd in [q.data(), q.home()] {
        let out = q.run_with(&["uninstall", "--yes"], "DELETE\n", &[], Some(&cwd), None);
        assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
        assert!(text(&out).1.contains("current folder"), "{}", text(&out).1);
        assert!(
            q.data().join("config.toml").is_file(),
            "nothing was removed"
        );
    }
}

fn uninstall_refuses_a_legacy_folder_around_the_profile() {
    // The legacy folder is <LOCALAPPDATA>\memberBerries. Point it at the profile folder itself...
    let p = Profile::new("danger", false);
    let outer = p.root.join("outer");
    let profile_is_target = outer.join("memberBerries");
    std::fs::create_dir_all(&profile_is_target).unwrap();
    std::fs::write(profile_is_target.join("keep.txt"), "x").unwrap();
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &[
            ("LOCALAPPDATA", outer.to_str().unwrap()),
            (PROFILE_VAR, profile_is_target.to_str().unwrap()),
        ],
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(text(&out).1.contains("profile folder"), "{}", text(&out).1);
    assert!(profile_is_target.join("keep.txt").is_file());
    // ...or at a folder that contains the profile folder.
    let inner_profile = profile_is_target.join("sub");
    std::fs::create_dir_all(&inner_profile).unwrap();
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &[
            ("LOCALAPPDATA", outer.to_str().unwrap()),
            (PROFILE_VAR, inner_profile.to_str().unwrap()),
        ],
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(
        text(&out).1.contains("contains your profile folder"),
        "{}",
        text(&out).1
    );
    assert!(profile_is_target.join("keep.txt").is_file());
}

#[test]
fn only_a_variable_pointing_into_the_removed_folders_is_removed_and_also_env_adds_the_two_switches()
{
    let p = Profile::new("vars", false);
    let outside = p.root.join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(
        p.fake_env(),
        format!(
            "MEMB_DATA_DIR={}\nMEMB_SCROLL_CAPTURE=1\nMEMB_NO_MEMORY=1\nUNRELATED=keep\n",
            outside.display()
        ),
    )
    .unwrap();
    let dry = text(&p.run(&["uninstall"], "")).0;
    for needle in [
        &format!(
            "Found, not set by memb, not removed: MEMB_DATA_DIR={}",
            outside.display()
        ),
        "Found, not set by memb, not removed: MEMB_SCROLL_CAPTURE=1",
        "Found, not set by memb, not removed: MEMB_NO_MEMORY=1",
        "--also-env",
    ] {
        assert!(dry.contains(needle), "{needle}: {dry}");
    }
    assert!(
        !dry.contains("user environment variable"),
        "nothing is on the removal list: {dry}"
    );
    let kept = std::fs::read_to_string(p.fake_env()).unwrap();
    // Confirmed without --also-env: nothing changes (there is nothing else to remove either).
    assert_eq!(
        p.run(&["uninstall", "--yes"], "DELETE\n").status.code(),
        Some(0)
    );
    assert_eq!(std::fs::read_to_string(p.fake_env()).unwrap(), kept);
    // --also-env removes the two switches memb reads, never MEMB_DATA_DIR outside memb's folders.
    assert_eq!(
        p.run(&["uninstall", "--yes", "--also-env"], "DELETE\n")
            .status
            .code(),
        Some(0)
    );
    let left = std::fs::read_to_string(p.fake_env()).unwrap();
    assert!(
        !left.contains("MEMB_SCROLL_CAPTURE") && !left.contains("MEMB_NO_MEMORY"),
        "{left}"
    );
    assert!(
        left.contains("MEMB_DATA_DIR=") && left.contains("UNRELATED=keep"),
        "{left}"
    );
}

#[test]
fn a_data_folder_outside_memb_folders_needs_its_own_flag_holds_memb_files_and_loses_only_those() {
    let p = Profile::new("owned", false);
    let custom = p.root.join("custom");
    std::fs::create_dir_all(custom.join("models")).unwrap();
    for f in ["memory.redb", "config.toml", "other.txt"] {
        std::fs::write(custom.join(f), "x").unwrap();
    }
    std::fs::write(custom.join("models").join("m.bin"), "x").unwrap();
    let env = [("MEMB_DATA_DIR", custom.to_str().unwrap())];
    // Dry run and plain --yes: not removed, and the dry run names the flag.
    let dry = text(&p.run_with(&["uninstall"], "", &env, None, None)).0;
    assert!(
        dry.contains("--data-dir-too") && dry.contains("holds memb's own files"),
        "{dry}"
    );
    assert_eq!(
        p.run_with(&["uninstall", "--yes"], "DELETE\n", &env, None, None)
            .status
            .code(),
        Some(0)
    );
    assert!(custom.join("memory.redb").is_file() && custom.join("other.txt").is_file());
    // The dry run with the flag lists exactly what would go.
    let dry = text(&p.run_with(&["uninstall", "--data-dir-too"], "", &env, None, None)).0;
    assert!(
        dry.contains("memb's own files in") && dry.contains("nothing else in it"),
        "{dry}"
    );
    assert!(custom.join("memory.redb").is_file());
    // With the flag: memb's own files go, nothing else.
    let out = p.run_with(
        &["uninstall", "--yes", "--data-dir-too"],
        "DELETE\n",
        &env,
        None,
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(
        !custom.join("memory.redb").exists()
            && !custom.join("config.toml").exists()
            && !custom.join("models").exists()
    );
    assert!(
        custom.join("other.txt").is_file(),
        "a file memb did not create stays"
    );
    // A folder without memb's files is refused even with the flag, and nothing in it is touched.
    let foreign = p.root.join("foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("other.txt"), "x").unwrap();
    let env = [("MEMB_DATA_DIR", foreign.to_str().unwrap())];
    let dry = text(&p.run_with(&["uninstall"], "", &env, None, None)).0;
    assert!(
        dry.contains("holds none of memb's files") && dry.contains("will not delete it"),
        "{dry}"
    );
    let out = p.run_with(
        &["uninstall", "--yes", "--data-dir-too"],
        "DELETE\n",
        &env,
        None,
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(text(&out).1.contains("refused"), "{}", text(&out).1);
    assert!(foreign.join("other.txt").is_file());
}

/// A data folder with memb's files plus a file memb did not create.
fn data_folder(at: &Path) {
    std::fs::create_dir_all(at.join("models")).unwrap();
    for f in ["memory.redb", "nodes.txt"] {
        std::fs::write(at.join(f), "must survive").unwrap();
    }
    std::fs::write(at.join("models").join("m.bin"), "must survive").unwrap();
}

fn intact(at: &Path) -> bool {
    ["memory.redb", "nodes.txt"]
        .iter()
        .all(|f| at.join(f).is_file())
        && at.join("models").join("m.bin").is_file()
}

#[test]
fn h4_a_data_dir_with_dotdot_that_leaves_memb_folders_is_not_removed_and_one_that_stays_inside_is()
{
    let p = Profile::new("dotdot", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let work = p.profile().join("Documents").join("Work");
    data_folder(&work);
    // <profile>\.memberBerries\..\Documents\Work: lexically "inside" the memb folder, really not.
    let escaping = format!("{}{SEP}..{SEP}Documents{SEP}Work", p.home().display());
    std::fs::write(
        p.fake_env(),
        format!("MEMB_DATA_DIR={escaping}\nUNRELATED=keep\n"),
    )
    .unwrap();
    let dry = text(&p.run(&["uninstall"], "")).0;
    assert!(
        dry.contains(&format!(
            "Found, not set by memb, not removed: MEMB_DATA_DIR={escaping}"
        )),
        "{dry}"
    );
    assert!(
        !dry.contains("user environment variable MEMB_DATA_DIR"),
        "{dry}"
    );
    let out = p.run(&["uninstall", "--yes"], "DELETE\n");
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(
        std::fs::read_to_string(p.fake_env())
            .unwrap()
            .contains(&format!("MEMB_DATA_DIR={escaping}")),
        "the variable stays"
    );
    assert!(intact(&work), "the folder it points at is untouched");
    assert!(!p.home().exists());

    // Mixed case, a trailing separator and a `..` that stays inside the memb folder: removed with it.
    let q = Profile::new("dotdot_in", false);
    assert_eq!(q.run(&["doctor"], "").status.code(), Some(0));
    let inside = if cfg!(windows) {
        let upper = q.profile().display().to_string().to_uppercase();
        format!("{upper}\\.MEMBERBERRIES\\data\\..\\DATA\\")
    } else {
        format!("{}/data/../data/", q.home().display())
    };
    std::fs::write(
        q.fake_env(),
        format!("MEMB_DATA_DIR={inside}\nUNRELATED=keep\n"),
    )
    .unwrap();
    let out = q.run(&["uninstall", "--yes"], "DELETE\n");
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    let left = std::fs::read_to_string(q.fake_env()).unwrap();
    assert!(
        !left.contains("MEMB_DATA_DIR") && left.contains("UNRELATED=keep"),
        "{left}"
    );
    assert!(!q.home().exists());
}

#[test]
fn h4_dotdot_in_the_profile_variables_is_refused() {
    let p = Profile::new("dotdot_env", false);
    let cwd = p.root.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let profile = format!("{}{SEP}..{SEP}profile", p.profile().display());
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &[(PROFILE_VAR, &profile)],
        Some(&cwd),
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(
        text(&out).1.contains(PROFILE_VAR) && text(&out).1.contains(".."),
        "{}",
        text(&out).1
    );
}

#[test]
fn h5_a_custom_data_folder_that_is_a_junction_or_behind_one_is_never_written_through() {
    let p = Profile::new("junc_custom", false);
    // (1) MEMB_DATA_DIR is a junction to a folder that holds memb's files and another file.
    let target = p.root.join("target");
    data_folder(&target);
    let link = p.root.join("link");
    junction(&link, &target);
    let env = [("MEMB_DATA_DIR", link.to_str().unwrap())];
    let dry = text(&p.run_with(&["uninstall"], "", &env, Some(&p.root), None));
    assert!(
        dry.0.contains("is a link") && dry.0.contains("will not delete anything"),
        "{dry:?}"
    );
    assert!(!dry.0.contains("memb's own files in"), "{dry:?}");
    let flagged = p.run_with(
        &["uninstall", "--data-dir-too"],
        "",
        &env,
        Some(&p.root),
        None,
    );
    assert_eq!(
        flagged.status.code(),
        Some(1),
        "even the dry run with the flag refuses a link: {:?}",
        text(&flagged)
    );
    let out = p.run_with(
        &["uninstall", "--yes", "--data-dir-too"],
        "DELETE\n",
        &env,
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(
        text(&out).1.contains("refused") && text(&out).1.contains("link"),
        "{}",
        text(&out).1
    );
    assert!(
        intact(&target),
        "memory.redb and the rest behind the junction survive"
    );
    // Without the flag it is only reported.
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &env,
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(intact(&target));

    // (2) A junction as an ANCESTOR of the data folder: parentlink\sub -> real_parent\sub.
    let real_parent = p.root.join("real_parent");
    data_folder(&real_parent.join("sub"));
    let ancestor = p.root.join("ancestor");
    junction(&ancestor, &real_parent);
    let via = ancestor.join("sub");
    let env = [("MEMB_DATA_DIR", via.to_str().unwrap())];
    let out = p.run_with(
        &["uninstall", "--yes", "--data-dir-too"],
        "DELETE\n",
        &env,
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(
        intact(&real_parent.join("sub")),
        "nothing was removed through the ancestor junction"
    );

    // (3) `..` after a junction: Windows resolves it in the text (link\..\plain is root\plain),
    // so memb acts on exactly that folder and never on the junction's target.
    let plain = p.root.join("plain");
    data_folder(&plain);
    let sneaky = format!("{}{SEP}..{SEP}plain", link.display());
    let env = [("MEMB_DATA_DIR", sneaky.as_str())];
    let out = p.run_with(
        &["uninstall", "--yes", "--data-dir-too"],
        "DELETE\n",
        &env,
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(intact(&target), "the junction's target is untouched");
    assert!(!plain.join("memory.redb").exists() && plain.join("nodes.txt").is_file());
    data_folder(&plain);

    // (4) The same folder reached by a plain path (trailing slash, mixed case, `.` and `..`
    // that stay in plain folders) is a normal custom folder: only memb's files go.
    let direct = if cfg!(windows) {
        format!(
            "{}\\.\\x\\..\\\\",
            plain.display().to_string().to_uppercase()
        )
    } else {
        std::fs::create_dir(plain.join("x")).unwrap();
        format!("{}/./x/..//", plain.display())
    };
    let env = [("MEMB_DATA_DIR", direct.as_str())];
    let out = p.run_with(
        &["uninstall", "--yes", "--data-dir-too"],
        "DELETE\n",
        &env,
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(!plain.join("memory.redb").exists() && !plain.join("models").exists());
    assert!(
        plain.join("nodes.txt").is_file(),
        "a file memb did not create stays"
    );
}

/// Off Windows `link/../plain` is the `plain` beside what the link points to, and that is where memb
/// keeps its data then. The `plain` beside the link only looks like it and loses nothing.
#[cfg(unix)]
#[test]
fn a_dotdot_behind_a_link_never_leads_to_the_folder_beside_the_link() {
    let p = Profile::new("dotdot_link", false);
    let real = p.root.join("elsewhere").join("target");
    std::fs::create_dir_all(&real).unwrap();
    let link = p.root.join("link");
    junction(&link, &real);
    let (beside, used) = (p.root.join("plain"), p.root.join("elsewhere/plain"));
    data_folder(&beside);
    data_folder(&used);
    let env = [("MEMB_DATA_DIR", &*format!("{}/../plain", link.display()))];
    let args = ["uninstall", "--yes", "--data-dir-too"];
    let out = p.run_with(&args, "DELETE\n", &env, Some(&p.root), None);
    assert_eq!(out.status.code(), Some(1), "{:?}", text(&out));
    assert!(text(&out).1.contains("behind a link"), "{:?}", text(&out));
    assert!(intact(&beside) && intact(&used));
}

#[test]
fn h5_a_junction_between_the_memb_folder_and_what_is_deleted_inside_it_is_removed_as_a_link() {
    // home\data\models is a junction to a folder outside; home\bin is a plain folder holding a
    // second junction. Neither target may be touched.
    let p = Profile::new("junc_deep", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let v = victim(&p);
    std::fs::create_dir_all(p.data().join("sub")).unwrap();
    junction(&p.data().join("models"), &v);
    junction(&p.data().join("sub").join("deeper"), &v);
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\nno\n",
        &[],
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(v.join("other.txt").is_file() && v.join("secrets").join("k.p8").is_file());
    assert!(!p.home().exists());
}

#[cfg(windows)]
#[test]
fn the_folder_holding_the_program_is_removed_a_few_seconds_after_it_exits_even_with_spaces_in_the_path(
) {
    let p = Profile::new("deferred with spaces", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let bin = p.home().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let copy = bin.join(EXE);
    std::fs::copy(env!("CARGO_BIN_EXE_memb"), &copy).unwrap();
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &[],
        Some(&p.root),
        Some(&copy),
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(
        text(&out)
            .0
            .contains("removed a few seconds after it exits"),
        "{}",
        text(&out).0
    );
    let started = std::time::Instant::now();
    while p.home().exists() && started.elapsed().as_secs() < 30 {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(
        !p.home().exists(),
        "the helper removed the folder after the program exited (waited {:?})",
        started.elapsed()
    );
}

/// The file standing in for the user variables is a test seam of DEBUG builds only. In a debug
/// build it is honoured; a release build must leave a file named by `MEMB_FAKE_USER_ENV`
/// byte for byte as it was (this test runs under `cargo test --release` too, and was run so).
#[test]
fn the_user_environment_stand_in_file_is_a_debug_build_seam_only() {
    let p = Profile::new("seam", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let important = p.root.join("important.txt");
    let content = format!(
        "MEMB_DATA_DIR={}
important=keep-me
",
        p.home().display()
    );
    std::fs::write(&important, &content).unwrap();
    let out = p.run_with(
        &["uninstall", "--yes"],
        "DELETE
",
        &[("MEMB_FAKE_USER_ENV", important.to_str().unwrap())],
        Some(&p.root),
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    let after = std::fs::read_to_string(&important).unwrap();
    if cfg!(debug_assertions) {
        assert!(
            !after.contains("MEMB_DATA_DIR") && after.contains("important=keep-me"),
            "debug builds honour the stand-in: {after}"
        );
    } else {
        assert_eq!(
            after, content,
            "a release build must not read or rewrite the file named by MEMB_FAKE_USER_ENV"
        );
    }
}

/// Names that are NOT memb's: someone else's task, near misses, and values that would be unsafe
/// to hand to a shell or Task Scheduler.
const BAD_TASK_NAMES: [&str; 14] = [
    "MembershipQA_T056",
    "MembSetupTest1",
    "SomeoneElsesBackup",
    "MemberBerriesDaemonX",
    "MemberBerriesDaemon-",
    "memberberriesdaemon",
    "MemberBerriesDaemon-a b",
    "MemberBerriesDaemon-*",
    "MemberBerries*",
    "MemberBerriesDaemon-..\\x",
    "MemberBerriesDaemon-a\"b",
    "MemberBerriesDaemon-\u{13a0}\u{13a1}",
    "MemberBerriesDaemon-0123456789012345678901234567890123456789X",
    "\\Microsoft\\Windows\\MemberBerriesDaemon",
];

#[test]
fn only_memberberriesdaemon_task_names_are_ever_used() {
    let p = Profile::new("taskname", false);
    for bad in BAD_TASK_NAMES {
        let envs = [("MEMB_DAEMON_TASK_NAME", bad)];
        let un = p.run_with(
            &["uninstall", "--yes"],
            "DELETE\n",
            &envs,
            Some(&p.root),
            None,
        );
        let (_, err) = text(&un);
        assert!(
            err.contains("not touching any scheduled task") && err.contains("is refused"),
            "{bad:?}: {err}"
        );
        let setup = p.run_with(
            &["setup", "task", "--no-start"],
            "",
            &envs,
            Some(&p.root),
            None,
        );
        assert_ne!(setup.status.code(), Some(0), "{bad:?}: {:?}", text(&setup));
        assert!(
            text(&setup).1.contains("is refused"),
            "{bad:?}: {:?}",
            text(&setup)
        );
        let status = text(&p.run_with(&["setup", "status"], "", &envs, Some(&p.root), None)).0;
        assert!(status.contains("is refused"), "{bad:?}: {status}");
        let doc = text(&p.run_with(&["doctor"], "", &envs, Some(&p.root), None));
        assert!(
            doc.0.contains("not queried") || doc.1.contains("is refused"),
            "{bad:?}: {doc:?}"
        );
    }
    // The exact default and the suffix form are memb's (no scheduler is used in this profile).
    for good in [
        "MemberBerriesDaemon",
        "MemberBerriesDaemon-test-x",
        "MemberBerriesDaemon-A_b-9",
    ] {
        let envs = [("MEMB_DAEMON_TASK_NAME", good)];
        let out = p.run_with(
            &["setup", "task", "--no-start"],
            "",
            &envs,
            Some(&p.root),
            None,
        );
        assert_eq!(out.status.code(), Some(0), "{good}: {:?}", text(&out));
        assert!(text(&out).0.contains("skipped"), "{good}: {:?}", text(&out));
    }
}

/// The two PowerShell scripts validate -TaskName with the same rule, before anything else
/// (a bad name fails even with -WhatIf; a good one is accepted with -WhatIf).
#[cfg(windows)]
#[test]
fn the_task_scripts_refuse_a_name_that_is_not_memberberries_daemon() {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("scripts");
    let run = |script: &str, name: &str| {
        let mut command = Command::new("powershell.exe");
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(scripts.join(script))
            .args(["-TaskName", name, "-WhatIf"]);
        if script.starts_with("install") {
            command.args(["-ExePath", env!("CARGO_BIN_EXE_memb")]);
        }
        command.stdin(Stdio::null()).output().unwrap()
    };
    for script in ["install-daemon-task.ps1", "uninstall-daemon-task.ps1"] {
        for bad in [
            "MembershipQA_T056",
            "MemberBerriesDaemonX",
            "MemberBerriesDaemon-",
            "MemberBerriesDaemon-a b",
            "MemberBerriesDaemon-*",
            "memberberriesdaemon",
            "MemberBerriesDaemon-\u{212a}",
        ] {
            let out = run(script, bad);
            assert_ne!(
                out.status.code(),
                Some(0),
                "{script} {bad:?}: {:?}",
                text(&out)
            );
            assert!(
                text(&out).1.contains("TaskName"),
                "{script} {bad:?}: {:?}",
                text(&out)
            );
        }
        let good = run(
            script,
            &format!("MemberBerriesDaemon-test-whatif{}", std::process::id()),
        );
        assert_eq!(good.status.code(), Some(0), "{script}: {:?}", text(&good));
    }
}

/// A real throwaway task that is NOT memb's (`MembershipXYZ...`) survives uninstall and is not
/// re-pointed by `memb setup task`. Run with `--ignored`; it removes the task afterwards.
#[cfg(windows)]
#[test]
#[ignore = "registers a throwaway scheduled task that is not memb's"]
fn a_foreign_task_with_a_memb_like_name_survives_uninstall_and_setup() {
    struct Guard(String);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = Command::new("schtasks")
                .args(["/Delete", "/TN", &self.0, "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    let p = Profile::new("foreign", true);
    let name = format!("MembershipXYZ{}", std::process::id());
    let _guard = Guard(name.clone());
    let created = Command::new("schtasks")
        .args([
            "/Create",
            "/TN",
            &name,
            "/TR",
            "cmd.exe /c exit 0",
            "/SC",
            "ONCE",
            "/ST",
            "23:59",
            "/F",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(created.success());
    let xml_before = Command::new("schtasks")
        .args(["/Query", "/TN", &name, "/XML"])
        .output()
        .unwrap()
        .stdout;
    let envs = [("MEMB_DAEMON_TASK_NAME", name.as_str())];
    let un = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &envs,
        Some(&p.root),
        None,
    );
    assert!(text(&un).1.contains("is refused"), "{:?}", text(&un));
    assert!(task_exists(&name), "uninstall must not unregister it");
    let setup = p.run_with(
        &["setup", "task", "--no-start"],
        "",
        &envs,
        Some(&p.root),
        None,
    );
    assert_ne!(setup.status.code(), Some(0), "{:?}", text(&setup));
    let first = p.run_with(&["doctor"], "", &envs, Some(&p.root), None);
    assert!(
        text(&first).1.contains("is refused"),
        "first run must not register or re-point it: {:?}",
        text(&first)
    );
    assert!(
        !p.home().join("bin").join(EXE).exists(),
        "nothing was copied for a refused name"
    );
    let xml_after = Command::new("schtasks")
        .args(["/Query", "/TN", &name, "/XML"])
        .output()
        .unwrap()
        .stdout;
    assert_eq!(
        xml_before, xml_after,
        "the foreign task is exactly as it was"
    );
}

/// Registers a real throwaway scheduled task (never the real one) and removes it again.
/// Run with `cargo test -p memb --test setup -- --ignored`.
#[test]
#[ignore = "registers a throwaway scheduled task"]
fn first_run_registers_the_task_and_uninstall_removes_it() {
    let p = Profile::new("task", true);
    assert!(!task_exists(&p.task));
    let out = p.run(&["doctor"], "");
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(&format!("daemon task: {} registered", p.task)),
        "{stderr}"
    );
    assert!(task_exists(&p.task), "the throwaway task is registered");
    assert!(
        p.home().join("bin").join(EXE).is_file(),
        "the stable copy was installed under the fake profile"
    );
    assert!(
        stdout.contains("scheduled task") && stdout.contains(&p.task),
        "doctor sees it: {stdout}"
    );
    // A second bootstrap would re-point rather than fail; `memb setup task --no-start` is that path.
    // The Linux service is compared first and is the same here.
    let again = p.run(&["setup", "task", "--no-start"], "");
    assert_eq!(again.status.code(), Some(0), "{:?}", text(&again));
    let done = if cfg!(windows) {
        "re-pointed"
    } else {
        "already registered"
    };
    assert!(text(&again).0.contains(done), "{}", text(&again).0);
    let gone = p.run(&["uninstall", "--yes"], "DELETE\n");
    assert_eq!(gone.status.code(), Some(0), "{:?}", text(&gone));
    assert!(
        !task_exists(&p.task),
        "uninstall removed the throwaway task"
    );
    assert!(!p.home().exists());
}

/// The real service of a throwaway name, started: it works in the test's own home folder, is
/// started again for another program, serves `MEMB_DATA_DIR` when that is set, and uninstall ends
/// it and any other memb that runs from the program folder. Run with `--ignored`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "starts a throwaway systemd user service"]
fn the_real_service_runs_in_this_home_and_uninstall_ends_everything() {
    let p = Profile::new("service", true);
    let unit = unit_file(&p.task).unwrap();
    // No model download, no curation, no inspector page, and no first run.
    let quiet = "[embeddings]\nenabled = false\nauto_download = false\n[curator]\ndaemon_enabled = false\n[web]\nenabled = false\n";
    let other = p.root.join("other data");
    for data in [p.data(), other.clone()] {
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("config.toml"), quiet).unwrap();
        std::fs::write(data.join(".first-run-done"), "1").unwrap();
    }
    let show = |what: &str| {
        let out = Command::new("systemctl")
            .args(["--user", "show", "--value", "-p", what, &p.task])
            .output()
            .unwrap();
        text(&out).0.trim().to_owned()
    };
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        for _ in 0..100 {
            if done() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("{what}: {} {}", show("ActiveState"), show("Result"));
    };
    let start = |envs: &[(&str, &str)], program: Option<&Path>| {
        let mut all = vec![("MEMB_NO_TASK_START", "0")];
        all.extend(envs);
        let out = p.run_with(&["setup", "task"], "", &all, Some(&p.root), program);
        assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
        text(&out).0
    };

    // Looked at before anything is started: a service without this HOME would use the real one.
    let out = p.run_with(&["setup", "task", "--no-start"], "", &[], None, None);
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    let written = std::fs::read_to_string(&unit).unwrap();
    let home = format!("Environment=\"HOME={}\"\n", p.profile().display());
    assert!(written.contains(&home), "{written}");

    let said = start(&[], None);
    assert!(said.contains(&p.data().display().to_string()), "{said}");
    wait_for("the daemon opens its store", &|| {
        p.data().join("memory.redb").is_file()
    });
    assert_eq!(show("ActiveState"), "active");
    assert_eq!(show("MemoryMax"), (2u64 << 30).to_string());
    let first = show("MainPID");
    assert!(start(&[], None).contains("already registered"));
    assert_eq!(show("MainPID"), first, "nothing changed: it keeps running");

    // Another program, more often than systemd would start a service within the hour.
    let newer = p.root.join("newer-memb");
    std::fs::copy(env!("CARGO_BIN_EXE_memb"), &newer).unwrap();
    let mut before = first;
    for _ in 0..5 {
        std::fs::OpenOptions::new()
            .append(true)
            .open(&newer)
            .unwrap()
            .write_all(b"\0")
            .unwrap();
        start(&[], Some(&newer));
        let now = show("MainPID");
        assert!(now != before && now != "0", "{before} -> {now}");
        before = now;
    }

    let envs = [("MEMB_DATA_DIR", other.to_str().unwrap())];
    let said = start(&envs, Some(&newer));
    assert!(said.contains(&other.display().to_string()), "{said}");
    wait_for("the daemon opens the other store", &|| {
        other.join("memory.redb").is_file()
    });
    let doctor = text(&p.run(&["doctor"], "")).0;
    assert!(
        doctor.contains(&format!("on the data folder {}", other.display())),
        "{doctor}"
    );

    // A memb of its own from the program folder is ended too; a program of another name is not.
    let bin = p.home().join("bin");
    let sleep = bin.join("sleep");
    std::fs::copy("/bin/sleep", &sleep).unwrap();
    let third = p.root.join("third");
    std::fs::create_dir_all(&third).unwrap();
    std::fs::write(third.join("config.toml"), quiet).unwrap();
    let mut memb = Command::new(bin.join(EXE))
        .arg("daemon")
        .env("MEMB_DATA_DIR", &third)
        .env(PROFILE_VAR, p.profile())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut foreign = Command::new(&sleep).arg("60").spawn().unwrap();
    wait_for("the second memb runs", &|| {
        third.join("memory.redb").is_file()
    });
    let gone = p.run_with(
        &["uninstall", "--yes"],
        "DELETE\n",
        &[],
        Some(&p.root),
        None,
    );
    let foreign_lives = foreign.try_wait().unwrap().is_none();
    let _ = foreign.kill();
    let _ = foreign.wait();
    let ended = memb.try_wait().unwrap().is_some();
    let _ = memb.kill();
    let _ = memb.wait();
    assert_eq!(gone.status.code(), Some(0), "{:?}", text(&gone));
    assert!(
        ended && foreign_lives,
        "memb ended: {ended}, sleep lives: {foreign_lives}"
    );
    assert!(
        text(&gone).0.contains(&other.display().to_string()),
        "{:?}",
        text(&gone)
    );
    assert!(!unit.exists() && !task_exists(&p.task) && !p.home().exists());
    assert_eq!(show("LoadState"), "not-found");
    assert_eq!(show("MainPID"), "0");
    assert!(other.join("memory.redb").is_file());
}

/// A folder mounted inside memb's folder is somebody's data: nothing at all is removed. The mount
/// is made in a namespace of its own; a machine that does not allow that skips the test.
#[cfg(target_os = "linux")]
#[test]
fn uninstall_refuses_while_something_is_mounted_inside_memb_s_folder() {
    let p = Profile::new("mounted", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let v = victim(&p);
    let custom = p.root.join("custom");
    data_folder(&custom);
    let (inside, models) = (p.data().join("my notes"), custom.join("models/deep"));
    for dir in [&inside, &models] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let run = |at: &Path, args: &str, data_dir: Option<&Path>| {
        let mut command = Command::new("unshare");
        command
            .args(["-Urm", "sh", "-c"])
            .arg(format!(
                "mount --bind \"$1\" \"$2\" || exit 77; echo DELETE | \"$3\" {args}"
            ))
            .arg("sh")
            .args([&v, at, Path::new(env!("CARGO_BIN_EXE_memb"))])
            .current_dir(&p.root)
            .env_remove("MEMB_DATA_DIR")
            .env(PROFILE_VAR, p.profile())
            .env("MEMB_NO_TASK_SETUP", "1")
            .env("MEMB_FAKE_USER_ENV", p.fake_env());
        if let Some(dir) = data_dir {
            command.env("MEMB_DATA_DIR", dir);
        }
        command.output().ok()
    };
    let calls = [
        (&inside, "uninstall", None),
        (&inside, "uninstall --yes", None),
        (
            &models,
            "uninstall --yes --data-dir-too",
            Some(custom.as_path()),
        ),
    ];
    for (at, args, data_dir) in calls {
        let Some(out) = run(at, args, data_dir)
            .filter(|o| o.status.code() != Some(77) && !text(o).1.starts_with("unshare:"))
        else {
            eprintln!("skipped: this machine allows no mount in a namespace of its own");
            return;
        };
        let (_, err) = text(&out);
        assert_eq!(out.status.code(), Some(1), "{args}: {err}");
        assert!(
            err.contains("refused: something is mounted at") && err.contains(at.to_str().unwrap()),
            "{args}: {err}"
        );
        assert!(v.join("other.txt").is_file() && v.join("secrets/k.p8").is_file());
        assert!(p.data().join("config.toml").is_file() && intact(&custom));
    }
}

/// `umask` covers new files only: memb's own folder is closed to others also when it was there
/// before, the program copy is not writable by others, and a folder the user chose is only spoken of.
#[cfg(unix)]
#[test]
fn others_cannot_look_into_memb_s_folder_or_change_its_program() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |f: &Path| std::fs::metadata(f).unwrap().permissions().mode() & 0o7777;
    let set =
        |f: &Path, m: u32| std::fs::set_permissions(f, std::fs::Permissions::from_mode(m)).unwrap();
    let p = Profile::new("private", false);
    std::fs::create_dir_all(p.data()).unwrap();
    set(&p.home(), 0o775);
    let out = p.run(&["doctor"], "");
    assert_eq!(mode(&p.home()), 0o700);
    assert!(
        !text(&out).0.contains("data dir access"),
        "{:?}",
        text(&out)
    );

    let open = p.root.join("memb-open");
    std::fs::copy(env!("CARGO_BIN_EXE_memb"), &open).unwrap();
    set(&open, 0o777);
    let program = p.home().join("bin").join(EXE);
    for _ in 0..2 {
        let out = p.run_with(&["daemon", "install-exe"], "", &[], None, Some(&open));
        assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
        assert_eq!(mode(&program), 0o755);
        set(&program, 0o777); // as an older memb left it
    }

    // The way to a temp folder may be closed to others, and then nothing in it is readable.
    let chosen = p.root.join("chosen");
    std::fs::create_dir_all(&chosen).unwrap();
    set(&chosen, 0o755);
    let way_open = chosen.ancestors().all(|a| mode(a) & 0o001 != 0);
    let envs = [("MEMB_DATA_DIR", chosen.to_str().unwrap())];
    let said = || text(&p.run_with(&["doctor"], "", &envs, None, None)).0;
    if way_open {
        assert!(said().contains("can be read by every user"), "{}", said());
    }
    assert_eq!(mode(&chosen), 0o755, "a chosen folder stays as it is");
    set(&chosen, 0o700);
    assert!(!said().contains("data dir access"), "{}", said());
}

/// Every file under `dir` as (relative path, bytes), sorted: a snapshot to compare before and after.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.push((
                    path.strip_prefix(base).unwrap().display().to_string(),
                    std::fs::read(&path).unwrap(),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// T058: a data folder that already holds memb data (here a stand-in database and a hand-made
/// config, no marker: how every install made before the bootstrap looks) must not be
/// bootstrapped, even when a host starts memb without MEMB_DATA_DIR.
#[test]
fn an_existing_install_without_the_marker_is_not_bootstrapped() {
    let p = Profile::new("existing", false);
    std::fs::create_dir_all(p.data()).unwrap();
    std::fs::write(
        p.data().join("memory.redb"),
        b"stand-in for an existing database",
    )
    .unwrap();
    std::fs::write(
        p.data().join("config.toml"),
        "[curator]\ndaemon_enabled = false\n",
    )
    .unwrap();
    let before = snapshot(&p.home());
    // `doctor` is a command that bootstraps a fresh folder; here it must only print the short notice.
    let out = p.run(&["doctor"], "");
    let (_, stderr) = text(&out);
    assert!(
        stderr.contains("already holds memb data")
            && stderr.contains("Nothing was changed there except a marker file"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("first run: set up") && !stderr.contains("daemon task:"),
        "{stderr}"
    );
    let mut after = snapshot(&p.home());
    let marker = after
        .iter()
        .position(|(n, _)| n == "data\\.first-run-done" || n == "data/.first-run-done")
        .expect("the marker was written");
    after.remove(marker);
    // `doctor` itself takes the store lock when it checks the database; its empty files are not a bootstrap step.
    after.retain(|(n, b)| {
        !(b.is_empty() && (n.ends_with("store.lock") || n.ends_with("store.queue")))
    });
    let names = |s: &[(String, Vec<u8>)]| {
        s.iter()
            .map(|(n, b)| format!("{n}:{}", b.len()))
            .collect::<Vec<_>>()
    };
    assert_eq!(before, after, "no file in the existing install changed or appeared apart from the marker: before {:?}, after {:?}", names(&before), names(&after));
    assert!(
        !p.home().join("bin").exists(),
        "no stable program copy was made"
    );
    // The notice is shown once.
    assert!(
        !text(&p.run(&["doctor"], ""))
            .1
            .contains("already holds memb data"),
        "once only"
    );
    assert!(
        !p.data().join(".first-run-lock").exists() && !p.data().join(".first-run-started").exists(),
        "no lock left, and an existing install never gets the started marker"
    );
}

/// T058: a byte-identical stable program is never replaced or moved aside (it may be the one the
/// daemon runs from); a different one is replaced as before.
#[test]
fn an_identical_stable_program_is_left_alone_and_a_different_one_is_replaced() {
    let p = Profile::new("identical", false);
    let bin = p.root.join("stablebin");
    let envs = [("MEMB_BIN_DIR", bin.to_str().unwrap())];
    let name = EXE;
    let dest = bin.join(name);
    let first = p.run_with(&["daemon", "install-exe"], "", &envs, None, None);
    assert_eq!(first.status.code(), Some(0), "{:?}", text(&first));
    assert!(
        text(&first).0.starts_with("Installed"),
        "{}",
        text(&first).0
    );
    let installed = std::fs::metadata(&dest).unwrap();
    let (len, modified) = (installed.len(), installed.modified().unwrap());
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let second = p.run_with(&["daemon", "install-exe"], "", &envs, None, None);
    assert_eq!(second.status.code(), Some(0), "{:?}", text(&second));
    assert!(
        text(&second).0.starts_with("Already in place"),
        "{}",
        text(&second).0
    );
    let after = std::fs::metadata(&dest).unwrap();
    assert_eq!(
        (after.len(), after.modified().unwrap()),
        (len, modified),
        "the identical program was not rewritten"
    );
    let names: Vec<String> = std::fs::read_dir(&bin)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec![name.to_string()],
        "no .new or .old left behind: {names:?}"
    );
    // A different program (the same one with one byte appended after the executable image).
    let other = p.root.join("other").join(name);
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_memb"), &other).unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&other)
        .unwrap()
        .write_all(b"\0")
        .unwrap();
    let third = p.run_with(&["daemon", "install-exe"], "", &envs, None, Some(&other));
    assert_eq!(third.status.code(), Some(0), "{:?}", text(&third));
    assert!(
        text(&third).0.starts_with("Installed"),
        "{}",
        text(&third).0
    );
    assert_eq!(
        std::fs::metadata(&dest).unwrap().len(),
        len + 1,
        "the different program replaced the old one"
    );
}

/// With the real Task Scheduler (throwaway name): an existing install is not given a task and no
/// program is copied. Run with `cargo test -p memb --test setup -- --ignored`.
#[test]
#[ignore = "touches the Task Scheduler with a throwaway name"]
fn an_existing_install_gets_no_task_and_no_copy_even_with_the_scheduler_on() {
    let p = Profile::new("existtask", true);
    std::fs::create_dir_all(p.data()).unwrap();
    std::fs::write(
        p.data().join("config.toml"),
        "[curator]\ndaemon_enabled = false\n",
    )
    .unwrap();
    assert!(!task_exists(&p.task));
    let out = p.run(&["doctor"], "");
    assert!(
        text(&out).1.contains("Nothing was changed there"),
        "{}",
        text(&out).1
    );
    assert!(
        !task_exists(&p.task),
        "no task was registered for an existing install"
    );
    assert!(!p.home().join("bin").exists(), "no program was copied");
}

/// T059: a first run that died after it started (config written or not, nothing else done) is
/// finished by the next run, not mistaken for an existing install.
#[test]
fn an_interrupted_first_run_is_finished_by_the_next_run() {
    // Interrupted after config.toml was written: the started marker is there, the done marker is not.
    let p = Profile::new("interrupted", false);
    std::fs::create_dir_all(p.data()).unwrap();
    let config = "[curator]\ndaemon_enabled = true\n";
    std::fs::write(p.data().join("config.toml"), config).unwrap();
    std::fs::write(p.data().join(".first-run-started"), "1").unwrap();
    let out = p.run(&["doctor"], "");
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("finished the set-up of") && stderr.contains("did not complete"),
        "{stderr}"
    );
    assert!(
        stderr.contains("config.toml was already there, is valid and is kept"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("already holds memb data"),
        "not treated as an existing install: {stderr}"
    );
    assert!(
        p.data().join(".first-run-done").is_file(),
        "the done marker is written last"
    );
    assert_eq!(
        std::fs::read_to_string(p.data().join("config.toml")).unwrap(),
        config,
        "the config that was there is kept as it was"
    );
    assert!(
        !p.data().join(".first-run-lock").exists(),
        "the lock is released"
    );
    assert!(
        !text(&p.run(&["doctor"], "")).1.contains("first run"),
        "once only"
    );

    // Interrupted before anything but the started marker: the config is written now.
    let q = Profile::new("startedonly", false);
    std::fs::create_dir_all(q.data()).unwrap();
    std::fs::write(q.data().join(".first-run-started"), "1").unwrap();
    let out = q.run(&["doctor"], "");
    let (_, stderr) = text(&out);
    assert!(
        stderr.contains("finished the set-up of") && stderr.contains("wrote config.toml"),
        "{stderr}"
    );
    assert!(q.data().join("config.toml").is_file() && q.data().join(".first-run-done").is_file());
}

/// T059: a finished first run leaves the started and done markers and no lock, and a fresh
/// folder's notice says it set the folder up (not that it was an existing install).
#[test]
fn a_fresh_first_run_leaves_both_markers_and_no_lock() {
    let p = Profile::new("freshmarkers", false);
    let out = p.run(&["doctor"], "");
    let (_, stderr) = text(&out);
    assert!(stderr.contains("memb first run: set up"), "{stderr}");
    assert!(
        !stderr.contains("already holds memb data") && !stderr.contains("finished the set-up of"),
        "{stderr}"
    );
    for name in [".first-run-started", ".first-run-done", "config.toml"] {
        assert!(p.data().join(name).is_file(), "{name}");
    }
    assert!(!p.data().join(".first-run-lock").exists());
}

/// T059: four memb processes starting at once on a fresh profile: exactly one bootstraps and
/// prints the notice, none prints the wrong one, the markers and config are there once, and no
/// lock is left. (The scheduler is off here; the ignored test below uses a throwaway task.)
#[test]
fn four_parallel_first_runs_give_one_bootstrap_and_one_notice() {
    for round in 0..3 {
        let p = Profile::new(&format!("parallel{round}"), false);
        let outputs: Vec<(Option<i32>, String)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        let o = p.run(&["doctor"], "");
                        let t = text(&o);
                        (
                            o.status.code(),
                            format!(
                                "{}
{}",
                                t.0, t.1
                            ),
                        )
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (code, stderr) in &outputs {
            assert_eq!(*code, Some(0), "{stderr}");
            assert!(
                !stderr.contains("already holds memb data"),
                "a later starter must not claim an existing install: {stderr}"
            );
        }
        let notices = outputs
            .iter()
            .filter(|(_, e)| e.contains("memb first run: set up"))
            .count();
        assert_eq!(
            notices, 1,
            "exactly one process prints the notice: {outputs:?}"
        );
        assert!(
            p.data().join(".first-run-done").is_file() && p.data().join("config.toml").is_file()
        );
        assert!(!p.data().join(".first-run-lock").exists(), "no lock left");
    }
}

/// T059: four processes installing the stable program at once into an empty folder all succeed
/// and leave one byte-identical program and no temporary files.
#[test]
fn four_parallel_installs_of_the_stable_program_leave_one_identical_copy() {
    // Several rounds: the race (one installer moving the program aside while another looks at
    // it) shows up in a minority of rounds, so one round hid it (T063).
    for round in 0..5 {
        let p = Profile::new(&format!("parinstall{round}"), false);
        let bin = p.root.join("stablebin");
        let envs = [("MEMB_BIN_DIR", bin.to_str().unwrap())];
        let name = EXE;
        let codes: Vec<(Option<i32>, String)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        let o = p.run_with(&["daemon", "install-exe"], "", &envs, None, None);
                        (o.status.code(), format!("{:?}", text(&o)))
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (code, out) in &codes {
            assert_eq!(*code, Some(0), "round {round}: {out}");
        }
        assert_eq!(
            std::fs::read(bin.join(name)).unwrap(),
            std::fs::read(env!("CARGO_BIN_EXE_memb")).unwrap(),
            "the installed program is byte-identical to the source"
        );
        let names: Vec<String> = std::fs::read_dir(&bin)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![name.to_string()],
            "round {round}: no temporary file left: {names:?}"
        );
    }
}

/// With the real Task Scheduler (throwaway name): four first runs at once register the task
/// once, copy one identical program and print one notice. Run with
/// `cargo test -p memb --test setup -- --ignored`.
#[test]
#[ignore = "touches the Task Scheduler with a throwaway name"]
fn four_parallel_first_runs_register_one_task_and_copy_one_program() {
    let p = Profile::new("parsched", true);
    assert!(!task_exists(&p.task));
    let outputs: Vec<(Option<i32>, String)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    let o = p.run(&["doctor"], "");
                    (o.status.code(), text(&o).1)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for (code, stderr) in &outputs {
        assert_eq!(*code, Some(0), "{stderr}");
    }
    assert_eq!(
        outputs
            .iter()
            .filter(|(_, e)| e.contains("memb first run: set up"))
            .count(),
        1,
        "{outputs:?}"
    );
    assert!(task_exists(&p.task), "the throwaway task was registered");
    let names: Vec<String> = std::fs::read_dir(p.home().join("bin"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec![EXE.to_string()],
        "one program and no temporary file: {names:?}"
    );
    assert_eq!(
        std::fs::read(p.home().join("bin").join(EXE)).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_memb")).unwrap()
    );
}

/// T059 / kb-qa F1: a lock whose modification time lies in the future is left behind, not live:
/// the next start takes it over at once instead of waiting for it (and never getting it).
#[test]
fn a_future_dated_lock_is_taken_over_at_once() {
    let p = Profile::new("futurelock", false);
    std::fs::create_dir_all(p.data()).unwrap();
    let lock = std::fs::File::create(p.data().join(".first-run-lock")).unwrap();
    lock.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(86_400))
        .unwrap();
    drop(lock);
    // The same first run without a lock, timed on this machine right now: the take-over must
    // cost about the same, never the 20 s wait for a live lock. (A fixed 15 s bound failed on a
    // loaded machine where one debug doctor alone took that long; T063.)
    let control = Profile::new("futurelockctl", false);
    let began = std::time::Instant::now();
    assert_eq!(control.run(&["doctor"], "").status.code(), Some(0));
    let baseline = began.elapsed();
    let began = std::time::Instant::now();
    let out = p.run(&["doctor"], "");
    let (_, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        !stderr.contains("another memb process has been setting up"),
        "it did not wait for the lock: {stderr}"
    );
    assert!(
        began.elapsed() < baseline + std::time::Duration::from_secs(10),
        "no 20 second wait: {:?} (a first run without a lock took {baseline:?})",
        began.elapsed()
    );
    assert!(stderr.contains("memb first run: set up"), "{stderr}");
    assert!(
        p.data().join(".first-run-done").is_file() && !p.data().join(".first-run-lock").exists()
    );
}

/// T059 / kb-qa F1: a folder where the lock file should be is a loud, accurate message, and the
/// folder is not walked into or removed.
#[test]
fn a_lock_that_is_a_folder_is_reported_loudly_and_left_alone() {
    let p = Profile::new("folderlock", false);
    std::fs::create_dir_all(p.data().join(".first-run-lock").join("inner")).unwrap();
    std::fs::write(
        p.data().join(".first-run-lock").join("inner").join("x.txt"),
        "keep",
    )
    .unwrap();
    let out = p.run(&["doctor"], "");
    let (_, stderr) = text(&out);
    assert!(
        stderr.contains("is a folder or a link, not a lock file"),
        "{stderr}"
    );
    assert!(p
        .data()
        .join(".first-run-lock")
        .join("inner")
        .join("x.txt")
        .is_file());
    assert!(
        !p.data().join(".first-run-done").exists(),
        "no bootstrap under a lock it cannot take"
    );
}

/// T059 / kb-qa F2: look-alike names in the stable program folder: a folder, junctions and names
/// that are not exactly `<name>.old.<digits>` are never walked into, followed or removed; only an
/// ordinary leftover file with an exact name goes; the install still works.
#[test]
fn look_alike_folders_and_links_in_the_program_folder_are_never_touched() {
    let p = Profile::new("binlookalike", false);
    let bin = p.root.join("stablebin");
    std::fs::create_dir_all(&bin).unwrap();
    let v1 = victim(&p);
    let v2 = p.root.join("victim2");
    std::fs::create_dir_all(v2.join("deep")).unwrap();
    std::fs::write(v2.join("deep").join("other2.txt"), "must survive too").unwrap();
    std::fs::create_dir_all(bin.join(format!("{EXE}.old.123"))).unwrap();
    std::fs::write(bin.join(format!("{EXE}.old.123")).join("inner.txt"), "keep").unwrap();
    junction(&bin.join(format!("{EXE}.old.456")), &v1);
    junction(&bin.join(format!("{EXE}.new.789")), &v2);
    std::fs::write(bin.join(format!("{EXE}.old.55")), "an old copy").unwrap();
    std::fs::write(
        bin.join(format!("{EXE}.new.66")),
        "a copy another process may be making",
    )
    .unwrap();
    for keep in [
        &format!("{EXE}.old.abc"),
        &format!("{EXE}.oldx.1"),
        &format!("{EXE}.old."),
        &format!("{EXE}.old.7.bak"),
    ] {
        std::fs::write(bin.join(keep), "not ours").unwrap();
    }
    let before_v1 = snapshot(&v1);
    let before_v2 = snapshot(&v2);
    let envs = [("MEMB_BIN_DIR", bin.to_str().unwrap())];
    let out = p.run_with(&["daemon", "install-exe"], "", &envs, None, None);
    let (stdout, stderr) = text(&out);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.starts_with("Installed"), "{stdout}");
    assert_eq!(
        snapshot(&v1),
        before_v1,
        "the first junction target is untouched"
    );
    assert_eq!(
        snapshot(&v2),
        before_v2,
        "the second junction target is untouched"
    );
    assert!(
        bin.join(format!("{EXE}.old.123"))
            .join("inner.txt")
            .is_file(),
        "a look-alike folder is not walked into or removed"
    );
    assert!(
        std::fs::symlink_metadata(bin.join(format!("{EXE}.old.456"))).is_ok()
            && std::fs::symlink_metadata(bin.join(format!("{EXE}.new.789"))).is_ok(),
        "look-alike links are left as they are"
    );
    assert!(
        !bin.join(format!("{EXE}.old.55")).exists(),
        "an ordinary leftover with an exact name is removed"
    );
    assert!(
        bin.join(format!("{EXE}.new.66")).exists(),
        "a fresh half-copy may belong to another process: kept"
    );
    for keep in [
        &format!("{EXE}.old.abc"),
        &format!("{EXE}.oldx.1"),
        &format!("{EXE}.old."),
        &format!("{EXE}.old.7.bak"),
    ] {
        assert!(
            bin.join(keep).exists(),
            "{keep} is not an exact leftover name and stays"
        );
    }
    assert_eq!(
        std::fs::read(bin.join(EXE)).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_memb")).unwrap()
    );
    // Take the junctions away as links (the targets are not touched) before the profile is removed.
    for link in [&format!("{EXE}.old.456"), &format!("{EXE}.new.789")] {
        let _ = std::fs::remove_dir(bin.join(link));
    }
}

/// T059 / kb-qa F2: a program folder that is a link, or that lies behind one, is refused and
/// nothing is created or written through the link.
#[test]
fn a_program_folder_that_is_a_link_or_behind_one_is_refused() {
    let p = Profile::new("binlink", false);
    let v = victim(&p);
    let before = snapshot(&v);
    let name = EXE;
    let link_bin = p.root.join("linkbin");
    junction(&link_bin, &v);
    let out = p.run_with(
        &["daemon", "install-exe"],
        "",
        &[("MEMB_BIN_DIR", link_bin.to_str().unwrap())],
        None,
        None,
    );
    assert_ne!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(text(&out).1.contains("is a link"), "{}", text(&out).1);
    let behind = p.root.join("behind");
    junction(&behind, &v);
    let deep = behind.join("bin");
    let out = p.run_with(
        &["daemon", "install-exe"],
        "",
        &[("MEMB_BIN_DIR", deep.to_str().unwrap())],
        None,
        None,
    );
    assert_ne!(out.status.code(), Some(0), "{:?}", text(&out));
    assert_eq!(
        snapshot(&v),
        before,
        "nothing was written through either link"
    );
    assert!(!v.join(name).exists() && !v.join("bin").exists());
    for link in [&link_bin, &behind] {
        let _ = std::fs::remove_dir(link);
    }
}

fn example_config() -> String {
    std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config.example.toml"
    ))
    .unwrap()
}

/// T059 / kb-qa F3: what a resumed first run does with a config.toml it finds. A cut-off beginning
/// of the generated file (an interrupted write by an older memb) is saved as `config.toml.bad-*`
/// and replaced; an empty one is rewritten; anything else that is not valid (a user's own typo) is
/// left exactly as it is and the notice says so, loudly, instead of claiming it was kept.
#[test]
fn a_resumed_first_run_checks_the_config_it_finds() {
    // (a) cut short in the middle of a table header
    let p = Profile::new("cfgcut", false);
    std::fs::create_dir_all(p.data()).unwrap();
    // The text an older memb would have been writing: the generated config (the shipped example with
    // the model download switched on), which a fresh profile's first run writes.
    let generated = {
        let g = Profile::new("cfggen", false);
        let _ = g.run(&["doctor"], "");
        std::fs::read_to_string(g.data().join("config.toml")).unwrap()
    };
    let example = example_config();
    assert!(!example.is_empty());
    let cut = &generated[..generated.find("[scroll]").unwrap() + 3];
    std::fs::write(p.data().join("config.toml"), cut).unwrap();
    std::fs::write(p.data().join(".first-run-started"), "1").unwrap();
    let out = p.run(&["doctor"], "");
    let (stdout, stderr) = text(&out);
    assert!(
        stderr.contains("was cut short by an interrupted write")
            && stderr.contains("config.toml.bad-"),
        "{stderr}"
    );
    assert!(!stderr.contains("is valid and is kept"), "{stderr}");
    let copies: Vec<PathBuf> = std::fs::read_dir(p.data())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|f| {
            f.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("config.toml.bad-")
        })
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(
        std::fs::read_to_string(&copies[0]).unwrap(),
        cut,
        "the cut-off text is kept"
    );
    assert!(
        stdout.contains("config: config.toml is valid"),
        "doctor is happy with the new file: {stdout}"
    );
    assert!(std::fs::read_to_string(p.data().join("config.toml"))
        .unwrap()
        .contains("[scroll]"));
    assert!(
        !p.data().join("config.toml.tmp").exists(),
        "written through a temporary file that is renamed"
    );

    // (b) empty
    let q = Profile::new("cfgempty", false);
    std::fs::create_dir_all(q.data()).unwrap();
    std::fs::write(q.data().join("config.toml"), "").unwrap();
    std::fs::write(q.data().join(".first-run-started"), "1").unwrap();
    let (_, stderr) = text(&q.run(&["doctor"], ""));
    assert!(
        stderr.contains("config.toml was empty: wrote a complete one"),
        "{stderr}"
    );
    assert!(std::fs::read_to_string(q.data().join("config.toml"))
        .unwrap()
        .contains("[curator]"));

    // (c) not valid, and not a cut-off of the generated file: the user's own text is never replaced
    let r = Profile::new("cfguser", false);
    std::fs::create_dir_all(r.data()).unwrap();
    let mine = "[curator]\nno_such_setting = 1\n";
    std::fs::write(r.data().join("config.toml"), mine).unwrap();
    std::fs::write(r.data().join(".first-run-started"), "1").unwrap();
    let (_, stderr) = text(&r.run(&["doctor"], ""));
    assert!(
        stderr.contains("config.toml is NOT valid and was left as it is"),
        "{stderr}"
    );
    assert!(!stderr.contains("is valid and is kept"), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(r.data().join("config.toml")).unwrap(),
        mine
    );
    assert!(
        std::fs::read_dir(r.data()).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("config.toml.bad-")),
        "no copy when nothing was replaced"
    );
    assert!(
        r.data().join(".first-run-done").is_file(),
        "the set-up still finishes: the notice names the problem"
    );
}

#[allow(dead_code)]
fn unused(_: &Path) {}

// ---- T062 P5: pockets and forms in the config, the plan and the removal ----------------------

/// An active `[pockets]` table header (a commented one does not count).
fn has_active_pockets_table(config: &str) -> bool {
    config
        .lines()
        .any(|l| l.trim_start().starts_with("[pockets]"))
}

fn essay_file(dir: &Path) -> String {
    let path = dir.join("essay.json");
    std::fs::write(&path, r#"{"schema":1,"name":"essay","title":{"max_bytes":80},"desc":{"mode":"optional","max_bytes":400},"fields":[{"name":"stance","type":"string","required":false,"max_bytes":80}]}"#).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn the_first_run_config_keeps_the_pockets_table_commented_out_so_an_older_memb_still_reads_it() {
    let p = Profile::new("pktcfg", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let config = std::fs::read_to_string(p.data().join("config.toml")).unwrap();
    assert!(
        !has_active_pockets_table(&config),
        "an older memb refuses a config.toml with a [pockets] table:\n{config}"
    );
    assert!(
        config.contains("# [pockets]") && config.contains("# trash_days = 30"),
        "the keys are documented, commented out:\n{config}"
    );
    // The example file the generated one comes from says the same.
    assert!(!has_active_pockets_table(&example_config()));
    // Reading it still gives every default: memb config list shows the pockets keys at their defaults.
    let listed = text(&p.run(&["config", "list"], "")).0;
    assert!(
        listed.contains("pockets.enabled = true") && listed.contains("pockets.trash_days = 30"),
        "{listed}"
    );
}

#[test]
fn uninstall_lists_the_pockets_forms_and_trash_that_go_with_the_data_folder_and_follows_no_link() {
    let p = Profile::new("pktgone", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    for args in [
        &["pocket", "create", "lab"][..],
        &["pocket", "create", "old"][..],
    ] {
        assert_eq!(p.run(args, "").status.code(), Some(0), "{args:?}");
    }
    assert_eq!(
        p.run(&["pocket", "delete", "old", "--yes"], "")
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        p.run(&["form", "define", &essay_file(&p.root)], "")
            .status
            .code(),
        Some(0)
    );
    // A link inside the pockets folder that leads out of the memb folders.
    let v = victim(&p);
    junction(&p.data().join("pockets").join("linked-out"), &v);
    let before = snapshot(&p.data());
    let dry = p.run(&["uninstall"], "");
    let (stdout, stderr) = text(&dry);
    assert_eq!(dry.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(
        stdout.contains(
            "with the data folder: 1 custom pocket, 1 in the pocket trash, 1 custom form"
        ),
        "{stdout}"
    );
    assert!(
        !stdout.contains("lab") && !stdout.contains("essay"),
        "the plan gives counts, not names: {stdout}"
    );
    assert_eq!(snapshot(&p.data()), before, "the dry run changes nothing");
    let before_victim = snapshot(&v);

    let out = p.run(&["uninstall", "--yes"], "DELETE\n");
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    assert!(
        !p.home().exists(),
        "the pockets, the trash and the form registry went with the data folder"
    );
    assert_eq!(
        snapshot(&v),
        before_victim,
        "the link was removed as a link; what it pointed to is untouched"
    );
    assert!(v.join("other.txt").is_file() && v.join("secrets").join("k.p8").is_file());
}

#[test]
fn a_data_folder_outside_memb_folders_loses_its_pockets_and_forms_with_the_flag_and_keeps_other_files(
) {
    let p = Profile::new("pktcustom", false);
    let custom = p.root.join("custom");
    std::fs::create_dir_all(&custom).unwrap();
    std::fs::write(custom.join("other.txt"), "mine").unwrap();
    std::fs::create_dir_all(custom.join("mine")).unwrap();
    std::fs::write(custom.join("mine").join("keep.txt"), "mine").unwrap();
    let env = [("MEMB_DATA_DIR", custom.to_str().unwrap())];
    for args in [
        &["pocket", "create", "lab"][..],
        &["pocket", "create", "old"][..],
    ] {
        assert_eq!(
            p.run_with(args, "", &env, None, None).status.code(),
            Some(0),
            "{args:?}"
        );
    }
    assert_eq!(
        p.run_with(&["pocket", "delete", "old", "--yes"], "", &env, None, None)
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        p.run_with(
            &["form", "define", &essay_file(&p.root)],
            "",
            &env,
            None,
            None
        )
        .status
        .code(),
        Some(0)
    );
    assert!(custom.join("pockets").is_dir() && custom.join("forms").is_dir());
    // Without the flag nothing is listed as removed and nothing goes.
    let dry = text(&p.run_with(&["uninstall"], "", &env, None, None)).0;
    assert!(
        !dry.contains("with the data folder"),
        "not removed without --data-dir-too: {dry}"
    );
    // With the flag the plan says what goes with it.
    let dry = text(&p.run_with(&["uninstall", "--data-dir-too"], "", &env, None, None)).0;
    assert!(
        dry.contains("with the data folder: 1 custom pocket, 1 in the pocket trash, 1 custom form"),
        "{dry}"
    );
    assert!(custom.join("pockets").is_dir());
    let out = p.run_with(
        &["uninstall", "--yes", "--data-dir-too"],
        "DELETE\n",
        &env,
        None,
        None,
    );
    assert_eq!(out.status.code(), Some(0), "{:?}", text(&out));
    for gone in ["pockets", "forms", "memory.redb"] {
        assert!(!custom.join(gone).exists(), "{gone} should be gone");
    }
    assert!(
        custom.join("other.txt").is_file() && custom.join("mine").join("keep.txt").is_file(),
        "what memb did not create stays"
    );
}

#[test]
fn also_env_removes_the_switch_variables_memb_reads_and_the_plan_names_all_five() {
    let p = Profile::new("pktenv", false);
    std::fs::write(p.fake_env(), "MEMB_OFF=1\nMEMB_POCKETS=0\nMEMB_POCKET_OFF=lab\nMEMB_NO_MEMORY=1\nMEMB_SCROLL_CAPTURE=1\nUNRELATED=keep\nMEMB_OTHER=keep\n").unwrap();
    let dry = text(&p.run(&["uninstall"], "")).0;
    for needle in [
        "Found, not set by memb, not removed: MEMB_OFF=1",
        "Found, not set by memb, not removed: MEMB_POCKETS=0",
        "Found, not set by memb, not removed: MEMB_POCKET_OFF=lab",
        "MEMB_SCROLL_CAPTURE, MEMB_NO_MEMORY, MEMB_OFF, MEMB_POCKETS and MEMB_POCKET_OFF only",
    ] {
        assert!(dry.contains(needle), "{needle}: {dry}");
    }
    let kept = std::fs::read_to_string(p.fake_env()).unwrap();
    assert_eq!(
        p.run(&["uninstall", "--yes"], "DELETE\n").status.code(),
        Some(0)
    );
    assert_eq!(
        std::fs::read_to_string(p.fake_env()).unwrap(),
        kept,
        "without --also-env nothing changes"
    );
    assert_eq!(
        p.run(&["uninstall", "--yes", "--also-env"], "DELETE\n")
            .status
            .code(),
        Some(0)
    );
    let left = std::fs::read_to_string(p.fake_env()).unwrap();
    for gone in [
        "MEMB_OFF",
        "MEMB_POCKETS",
        "MEMB_POCKET_OFF",
        "MEMB_NO_MEMORY",
        "MEMB_SCROLL_CAPTURE",
    ] {
        assert!(!left.contains(gone), "{gone} should be removed: {left}");
    }
    assert!(
        left.contains("UNRELATED=keep") && left.contains("MEMB_OTHER=keep"),
        "{left}"
    );
}

/// With `MEMB_OLD_MEMB` set to a memb.exe from before pockets, that program reads the config.toml a
/// fresh first run of this build writes (it refuses one with a `[pockets]` table, which is why the
/// generated file keeps the table commented out).
#[test]
#[ignore = "needs MEMB_OLD_MEMB: the path of a memb.exe from before pockets"]
fn a_real_older_memb_reads_the_config_a_fresh_first_run_writes() {
    let old = std::path::PathBuf::from(
        std::env::var("MEMB_OLD_MEMB").expect("set MEMB_OLD_MEMB to an older memb.exe"),
    );
    let p = Profile::new("pktold", false);
    assert_eq!(p.run(&["doctor"], "").status.code(), Some(0));
    let config = std::fs::read_to_string(p.data().join("config.toml")).unwrap();
    assert!(
        !has_active_pockets_table(&config) && config.contains("auto_download = true"),
        "{config}"
    );
    let listed = p.run_with(&["config", "list"], "", &[], None, Some(&old));
    let (stdout, stderr) = text(&listed);
    assert_eq!(
        listed.status.code(),
        Some(0),
        "an older memb reads the generated config: {stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("embeddings.auto_download = true"),
        "{stdout}"
    );
    // The Memory Pocket the new build created is read by the older one as well.
    let doctor = p.run_with(&["doctor"], "", &[], None, Some(&old));
    assert_eq!(doctor.status.code(), Some(0), "{:?}", text(&doctor));
}
