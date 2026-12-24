//! The daemon task on Linux: a systemd user service, which starts at sign-in and needs no root.
//! `setup` decides when to call this and has already checked the name (`valid_task_name`), so a
//! unit here is always one of memb's own.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Runs `systemctl --user`; an error is its own first line.
fn systemctl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("systemd is needed for the daemon service and systemctl cannot be started ({e}); without it, start `memb daemon` yourself"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(said.lines().find(|l| !l.trim().is_empty()).map_or_else(
        || format!("systemctl {} failed", args[0]),
        |l| l.trim().to_owned(),
    ))
}

fn unit(name: &str) -> String {
    format!("{name}.service")
}

/// `~/.config/systemd/user/<name>.service`, where systemd looks for a user's own services.
fn unit_path(name: &str) -> Result<PathBuf, String> {
    let absolute = |var: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let config = absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".config")))
        .ok_or("HOME is not set to an absolute folder")?;
    Ok(config.join("systemd").join("user").join(unit(name)))
}

/// One quoted word of a unit file: a path with a space, a quote or a `%` stays that path.
fn word(text: &str) -> Result<String, String> {
    if text.chars().any(char::is_control) {
        return Err(
            "a path with a line break or control character cannot go into a service".into(),
        );
    }
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    Ok(format!("\"{escaped}\""))
}

/// The folders of `path` the service may look for programs in, and those left out because someone
/// else could put a program there. Folders that are relative, missing, named twice or part of
/// `project` (the folder memb was called in: a `node_modules/.bin`, a venv) go without a word.
fn safe_path(path: &OsStr, project: Option<&Path>) -> (Vec<String>, Vec<String>) {
    let (mut kept, mut unsafe_ones) = (Vec::new(), Vec::new());
    let me = Me::ask();
    for dir in std::env::split_paths(path) {
        let Some(text) = dir.to_str().filter(|t| !t.chars().any(char::is_control)) else {
            continue;
        };
        let (Ok(real), Ok(meta)) = (dir.canonicalize(), dir.metadata()) else {
            continue;
        };
        let text = text.to_owned();
        if !dir.is_absolute()
            || !meta.is_dir()
            || kept.contains(&text)
            || unsafe_ones.contains(&text)
            || project.is_some_and(|p| dir.starts_with(p) || real.starts_with(p))
        {
            continue;
        }
        if me.alone_writes(&meta) {
            kept.push(text);
        } else {
            unsafe_ones.push(text);
        }
    }
    (kept, unsafe_ones)
}

/// Who runs memb, as far as the owner and the mode of a folder matter.
struct Me {
    uid: Option<u32>,
    /// The group that belongs to this user alone, if there is one.
    own_group: Option<u32>,
}

impl Me {
    fn ask() -> Self {
        let read = |file| std::fs::read_to_string(file).unwrap_or_default();
        #[cfg(unix)]
        let uid = std::fs::metadata("/proc/self")
            .ok()
            .map(|m| std::os::unix::fs::MetadataExt::uid(&m));
        #[cfg(not(unix))]
        let uid = None;
        Self {
            uid,
            own_group: uid.and_then(|u| own_group(u, &read("/etc/passwd"), &read("/etc/group"))),
        }
    }

    #[cfg(not(unix))]
    fn alone_writes(&self, _meta: &std::fs::Metadata) -> bool {
        self.uid.is_some() && self.own_group.is_some()
    }

    #[cfg(unix)]
    fn alone_writes(&self, meta: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        let group_is_me = Some(meta.gid()) == self.own_group;
        (meta.uid() == 0 || Some(meta.uid()) == self.uid)
            && meta.mode() & 0o002 == 0
            && (meta.mode() & 0o020 == 0 || group_is_me)
    }
}

/// Ubuntu, Debian and Fedora give each user a group of the same name with nobody else in it, and
/// `~/.local/bin` is then often writable by that group. That is still only the user.
fn own_group(uid: u32, passwd: &str, group: &str) -> Option<u32> {
    let users: Vec<Vec<&str>> = passwd.lines().map(|l| l.split(':').collect()).collect();
    let me = users
        .iter()
        .find(|u| u.get(2).is_some_and(|id| *id == uid.to_string()))?;
    let (name, gid) = (*me.first()?, *me.get(3)?);
    let shared = users
        .iter()
        .any(|u| u.get(3) == Some(&gid) && u.first() != Some(&name));
    let private = group.lines().any(|l| {
        let g: Vec<&str> = l.split(':').collect();
        g.len() == 4 && g[0] == name && g[2] == gid && (g[3].is_empty() || g[3] == name)
    });
    (private && !shared).then(|| gid.parse().ok())?
}

/// The service. `env` holds what the daemon needs from the caller: systemd starts it with an
/// environment of its own, not with that of the user's shell.
fn unit_text(exe: &Path, env: &[(&str, String)]) -> Result<String, String> {
    let exe = exe.to_str().ok_or("the program's path is not valid text")?;
    let mut lines = String::new();
    for (name, value) in env {
        lines += &format!("Environment={}\n", word(&format!("{name}={value}"))?);
    }
    Ok(format!(
        "[Unit]\n\
         Description=memberBerries daemon (memb)\n\
         StartLimitIntervalSec=1h\n\
         StartLimitBurst=4\n\
         \n\
         [Service]\n\
         ExecStart={} daemon\n\
         {lines}\
         Restart=on-failure\n\
         RestartSec=2min\n\
         MemoryMax=2G\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        // A `$` stays as it is: systemd puts variables into the arguments, never into the program.
        word(exe)?
    ))
}

/// What `unit_text` wrote for the variable `name`, if anything.
fn unit_value(text: &str, name: &str) -> Option<String> {
    let start = format!("Environment=\"{name}=");
    let quoted = text
        .lines()
        .find_map(|l| l.strip_prefix(&start)?.strip_suffix('"'))?;
    let mut value = String::new();
    let mut letters = quoted.chars();
    while let Some(c) = letters.next() {
        // `word` puts one letter before each `\`, `"` and `%`.
        value.push(if c == '\\' || c == '%' {
            letters.next()?
        } else {
            c
        });
    }
    Some(value)
}

/// The home folder and the `MEMB_DATA_DIR` the installed service gives the daemon.
pub fn folders(name: &str) -> (Option<PathBuf>, Option<PathBuf>) {
    let text = unit_path(name)
        .and_then(|p| std::fs::read_to_string(p).map_err(|e| e.to_string()))
        .unwrap_or_default();
    let folder = |var| unit_value(&text, var).map(PathBuf::from);
    (folder("HOME"), folder("MEMB_DATA_DIR"))
}

pub fn exists(name: &str) -> bool {
    unit_path(name).is_ok_and(|p| p.is_file())
}

/// Writes and enables the service, or points it at `exe`. With `start` it runs from now on, and a
/// running one is started again when its program or its file changed. The daemon gets the caller's
/// home folder, so it serves the memb folder its program lies in even when systemd knows another
/// home, and `data_dir`, the `MEMB_DATA_DIR` of the caller.
pub fn install(
    name: &str,
    exe: &Path,
    exe_changed: bool,
    start: bool,
    home: &Path,
    data_dir: Option<&Path>,
) -> Result<String, String> {
    let file = unit_path(name)?;
    let folder = |p: &Path| {
        p.to_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{} is not valid text", p.display()))
    };
    // Called from the home folder or above it, "the current project" would be everything.
    let project = std::env::current_dir()
        .ok()
        .filter(|c| !home.starts_with(c) && !home.canonicalize().is_ok_and(|h| h.starts_with(c)));
    let (path, left_out) = safe_path(
        &std::env::var_os("PATH").unwrap_or_default(),
        project.as_deref(),
    );
    let mut env = vec![("HOME", folder(home)?)];
    // systemd's own PATH is short and would hide a curation program such as `~/.local/bin/codex`.
    if !path.is_empty() {
        env.push(("PATH", path.join(":")));
    }
    if let Some(dir) = data_dir {
        env.push(("MEMB_DATA_DIR", folder(dir)?));
    }
    let text = unit_text(exe, &env)?;
    // Asked first, so a machine without a user systemd gets no file that nothing reads.
    systemctl(&["show", "--property=Version"])?;
    let before = std::fs::read_to_string(&file).ok();
    let changed = before.as_deref() != Some(text.as_str());
    if changed {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        std::fs::write(&file, &text)
            .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    let unit = unit(name);
    let enabled = if changed {
        systemctl(&["daemon-reload"]).and_then(|_| systemctl(&["enable", &unit]))
    } else {
        systemctl(&["enable", &unit])
    };
    if let Err(e) = enabled {
        // systemd may look in another folder than this environment names: leave nothing there.
        if before.is_none() {
            let _ = std::fs::remove_file(&file);
        }
        return Err(e);
    }
    let mut done = match before {
        None => "registered",
        Some(_) if changed => "re-pointed",
        Some(_) => "already registered",
    }
    .to_owned();
    if !left_out.is_empty() {
        done += &format!(
            "; not in its PATH, because others can write there: {}",
            left_out.join(", ")
        );
    }
    if !start {
        return Ok(format!("{done}; starts at your next sign-in"));
    }
    let (verb, now) = if changed || exe_changed {
        ("restart", "started")
    } else {
        // This starts only one that is not running yet.
        ("start", "running")
    };
    forget_failures(&unit);
    systemctl(&[verb, &unit])?;
    Ok(format!(
        "{done}; {now} now (its log: `journalctl --user -u {name}`)"
    ))
}

/// systemd refuses a service that was started 4 times within the hour, a start by hand included.
/// It is no error when there is nothing to forget.
fn forget_failures(unit: &str) {
    let _ = systemctl(&["reset-failed", unit]);
}

pub fn restart(name: &str) -> Result<(), String> {
    forget_failures(&unit(name));
    systemctl(&["restart", &unit(name)]).map(|_| ())
}

/// Stops the service and takes it away.
pub fn remove(name: &str) -> Result<(), String> {
    let file = unit_path(name)?;
    let stopped = systemctl(&["disable", "--now", &unit(name)]);
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("cannot remove {}: {e}", file.display()))
        }
        _ => {}
    }
    stopped?;
    systemctl(&["daemon-reload"])?;
    forget_failures(&unit(name));
    Ok(())
}

/// What systemd says about the service (`active`, `failed`, ...) and the program it runs.
#[cfg_attr(windows, allow(dead_code))]
pub fn state(name: &str) -> Result<(String, PathBuf), String> {
    let said = systemctl(&["show", &unit(name), "--property=ActiveState,ExecStart"])?;
    let field = |key: &str| said.lines().find_map(|l| l.strip_prefix(key));
    let exe = field("ExecStart=")
        .and_then(|v| v.split_once("path=")?.1.split(" ; ").next())
        .unwrap_or_default();
    Ok((
        field("ActiveState=").unwrap_or("unknown").to_owned(),
        PathBuf::from(exe),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_with_special_letters_stays_one_word_of_the_service() {
        let env = |v: &str| vec![("PATH", v.to_owned())];
        let odd = "/bin:/50%/$z/\"q\"/b\\";
        let text = unit_text(Path::new("/home/a b/100%/$x\"y/memb"), &env(odd)).unwrap();
        assert!(
            text.contains("ExecStart=\"/home/a b/100%%/$x\\\"y/memb\" daemon\n"),
            "{text}"
        );
        assert!(
            text.contains("Environment=\"PATH=/bin:/50%%/$z/\\\"q\\\"/b\\\\\"\n"),
            "{text}"
        );
        assert_eq!(unit_value(&text, "PATH").as_deref(), Some(odd));
        assert_eq!(unit_value(&text, "MEMB_DATA_DIR"), None);
        assert!(unit_text(Path::new("/a\nExecStartPre=/evil"), &[]).is_err());
        assert!(unit_text(Path::new("/a"), &env("/b\nExecStartPre=/evil")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn the_service_looks_for_programs_only_where_nobody_else_can_put_one() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().canonicalize().unwrap();
        let root = root.join(format!("memb_safe_path_{}", std::process::id()));
        let dir = |name: &str, mode: u32| {
            let d = root.join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(mode)).unwrap();
            d.to_str().unwrap().to_owned()
        };
        let (mine, open) = (dir("mine", 0o755), dir("open", 0o757));
        let venv = dir("project/venv/bin", 0o755);
        let gone = root.join("gone").to_str().unwrap().to_owned();
        let path = [
            &mine, "relative", "", &open, &venv, &gone, &mine, "/usr/bin",
        ]
        .join(":");
        let (kept, left_out) = safe_path(OsStr::new(&path), Some(&root.join("project")));
        assert_eq!(kept, [mine.as_str(), "/usr/bin"]);
        assert_eq!(left_out, [open]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_a_group_with_nobody_else_in_it_counts_as_the_user() {
        let passwd = "root:x:0:0::/root:/bin/sh\nann:x:1000:1000::/home/ann:/bin/sh\nbob:x:1001:100::/home/bob:/bin/sh\n";
        assert_eq!(own_group(1000, passwd, "ann:x:1000:\n"), Some(1000));
        assert_eq!(own_group(1000, passwd, "ann:x:1000:bob\n"), None);
        assert_eq!(own_group(1001, passwd, "users:x:100:\n"), None);
        let joined = format!("{passwd}eve:x:1002:1000::/home/eve:/bin/sh\n");
        assert_eq!(own_group(1000, &joined, "ann:x:1000:\n"), None);
        assert_eq!(own_group(7, passwd, "ann:x:1000:\n"), None);
    }
}
