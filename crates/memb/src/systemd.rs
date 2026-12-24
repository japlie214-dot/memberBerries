//! The daemon task on Linux: a systemd user service, which starts at sign-in and needs no root.
//! `setup` decides when to call this and has already checked the name (`valid_task_name`), so a
//! unit here is always one of memb's own.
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

/// The service. `path` is the caller's `PATH`: systemd's own is short and would hide a curation
/// program such as `~/.local/bin/codex` from the daemon.
fn unit_text(exe: &Path, path: &str) -> Result<String, String> {
    let exe = exe.to_str().ok_or("the program's path is not valid text")?;
    Ok(format!(
        "[Unit]\n\
         Description=memberBerries daemon (memb)\n\
         StartLimitIntervalSec=1h\n\
         StartLimitBurst=4\n\
         \n\
         [Service]\n\
         ExecStart={} daemon\n\
         Environment={}\n\
         Restart=on-failure\n\
         RestartSec=2min\n\
         MemoryMax=2G\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        // A `$` in the command line would be a variable; in Environment= it is only a letter.
        word(exe)?.replace('$', "$$"),
        word(&format!("PATH={path}"))?
    ))
}

pub fn exists(name: &str) -> bool {
    unit_path(name).is_ok_and(|p| p.is_file())
}

/// Writes and enables the service, or points it at `exe`. With `start` it runs from now on, and a
/// running one is started again when its program or its file changed.
pub fn install(name: &str, exe: &Path, exe_changed: bool, start: bool) -> Result<String, String> {
    let file = unit_path(name)?;
    let text = unit_text(exe, &std::env::var("PATH").unwrap_or_default())?;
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
        systemctl(&["daemon-reload"])?;
    }
    let unit = unit(name);
    systemctl(&["enable", &unit])?;
    let done = match before {
        None => "registered",
        Some(_) if changed => "re-pointed",
        Some(_) => "already registered",
    };
    if !start {
        return Ok(format!("{done}; starts at your next sign-in"));
    }
    let verb = if changed || exe_changed {
        "restart"
    } else {
        "start"
    };
    systemctl(&[verb, &unit])?;
    Ok(format!(
        "{done}; started now (its log: `journalctl --user -u {name}`)"
    ))
}

pub fn restart(name: &str) -> Result<(), String> {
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
    systemctl(&["daemon-reload"]).map(|_| ())
}

/// What systemd says about the service (`active`, `failed`, ...) and the program it runs.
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
        let text = unit_text(Path::new("/home/a b/100%/$x\"y/memb"), "/bin:/50%/$z").unwrap();
        assert!(
            text.contains("ExecStart=\"/home/a b/100%%/$$x\\\"y/memb\" daemon\n"),
            "{text}"
        );
        assert!(
            text.contains("Environment=\"PATH=/bin:/50%%/$z\"\n"),
            "{text}"
        );
        assert!(unit_text(Path::new("/a\nExecStartPre=/evil"), "").is_err());
        assert!(unit_text(Path::new("/a"), "/b\nExecStartPre=/evil").is_err());
    }
}
