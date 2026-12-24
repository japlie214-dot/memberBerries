//! The Unix side of [`crate::spawn`]: a process in its own session, so neither the end of the
//! caller nor a signal to the caller's group or terminal reaches it, and with none of the caller's
//! open files, so a host that captures the caller's output, or a script that holds a lock on a file
//! it passed on, never waits for it.
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// The systemd service in a `/proc/<pid>/cgroup` text, if the process belongs to one. A login, a
/// terminal and a desktop program are scopes or slices instead.
fn service_of(cgroup: &str) -> Option<&str> {
    let path = cgroup.lines().find_map(|l| l.strip_prefix("0::"))?;
    let unit = path.rsplit('/').next()?;
    (unit.ends_with(".service") && !unit.starts_with("user@")).then_some(unit)
}

/// `systemd-run`, when this process is part of a service of the user's own systemd.
fn way_out_of_a_service() -> Option<Command> {
    let program = Path::new("/usr/bin/systemd-run");
    // SAFETY: a plain system call.
    let run = format!("/run/user/{}", unsafe { libc::geteuid() });
    let inside = std::fs::read_to_string("/proc/self/cgroup")
        .is_ok_and(|text| text.contains("/user@") && service_of(&text).is_some());
    if !inside || !program.is_file() || !Path::new(&run).join("systemd/private").exists() {
        return None;
    }
    let mut command = Command::new(program);
    command
        .args(["--user", "--scope", "--quiet", "--collect", "--"])
        .env("XDG_RUNTIME_DIR", run);
    Some(command)
}

/// Starts `exe args...` detached. `breakaway` asks to leave the service this process is part of:
/// memb's daemon has a memory limit that is meant for itself, and what stays inside is also stopped
/// whenever the daemon is. `systemd-run --scope` becomes the program, so nothing else keeps running.
pub fn spawn_detached(exe: &Path, args: &[&str], breakaway: bool) -> io::Result<()> {
    let mut command = match breakaway.then(way_out_of_a_service).flatten() {
        Some(mut command) => {
            command.arg(exe);
            command
        }
        None => Command::new(exe),
    };
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: both system calls are async-signal-safe and touch no memory of this process.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            // Whatever else the caller was given is closed when the program starts; not before,
            // because the standard library still reports a failed start through such a file.
            // Best effort: a kernel before 5.11 does not know the call.
            #[cfg(target_os = "linux")]
            libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_uint,
                libc::c_uint::MAX,
                libc::CLOSE_RANGE_CLOEXEC as libc::c_uint,
            );
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    // A long-lived caller has to collect the child when it ends, or it stays as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_program_is_an_error_not_a_panic() {
        assert!(spawn_detached(Path::new("/no/such/memb-xyz"), &["embed-service"], false).is_err());
    }

    #[test]
    fn only_a_process_inside_a_service_leaves_it() {
        let user = "0::/user.slice/user-1000.slice/user@1000.service";
        let daemon = format!("{user}/app.slice/MemberBerriesDaemon.service\n");
        assert_eq!(service_of(&daemon), Some("MemberBerriesDaemon.service"));
        for other in [
            format!("{user}/app.slice/app-code-1.scope\n"),
            format!("{user}\n"),
            "0::/user.slice/user-1000.slice/session-3.scope\n".into(),
            "0::/\n".into(),
            "12:cpu:/x.service\n".into(),
            String::new(),
        ] {
            assert_eq!(service_of(&other), None, "{other}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_the_caller_was_given_is_not_passed_on() {
        use std::os::fd::AsRawFd;
        let dir = std::env::temp_dir().join(format!("memb-spawn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (held, list) = (dir.join("held-by-the-caller"), dir.join("list"));
        let file = std::fs::File::create(&held).unwrap();
        // As if a script had opened it and started this process: it survives an exec.
        assert_ne!(
            unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) },
            -1
        );
        let script = format!(
            "ls -l /proc/$$/fd > '{0}.new'; mv '{0}.new' '{0}'",
            list.display()
        );
        spawn_detached(Path::new("/bin/sh"), &["-c", &script], false).unwrap();
        let shown = (0..200)
            .find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                std::fs::read_to_string(&list).ok()
            })
            .expect("the script ran");
        assert!(shown.contains("/dev/null"), "{shown}");
        assert!(!shown.contains("held-by-the-caller"), "{shown}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
