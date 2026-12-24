//! The Unix side of [`crate::spawn`]: a process in its own session, so neither the end of the
//! caller nor a signal to the caller's group or terminal reaches it, and with none of the caller's
//! standard streams, so a host that captures the caller's output never waits for it.
use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// Starts `exe args...` detached. `breakaway` only means something on Windows.
pub fn spawn_detached(exe: &Path, args: &[&str], _breakaway: bool) -> io::Result<()> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe and touches no memory of this process.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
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
}
