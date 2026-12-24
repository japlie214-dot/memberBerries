//! The Unix answers to what `lib.rs` asks the operating system.
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicI32, Ordering};

/// The number after `key` in a `/proc` file of `Key:   123 kB` lines.
fn kib(text: &str, key: &str) -> Option<usize> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Memory of this process that no file backs, in RAM or swapped out.
pub fn private_mib() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    Some((kib(&status, "RssAnon")? + kib(&status, "VmSwap").unwrap_or(0)) / 1024)
}

pub fn total_ram_mib() -> Option<usize> {
    Some(kib(&std::fs::read_to_string("/proc/meminfo").ok()?, "MemTotal")? / 1024)
}

/// Processors that share a core name the same siblings, so the distinct lists are the cores.
pub fn physical_cores() -> Option<usize> {
    let cores: std::collections::BTreeSet<String> = std::fs::read_dir("/sys/devices/system/cpu")
        .ok()?
        .flatten()
        .filter_map(|cpu| {
            std::fs::read_to_string(cpu.path().join("topology/thread_siblings_list")).ok()
        })
        .collect();
    (!cores.is_empty()).then_some(cores.len())
}

pub fn utc_offset_minutes() -> i32 {
    // SAFETY: both calls only write to the values passed to them.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut local: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut local).is_null() {
            return 0;
        }
        (local.tm_gmtoff / 60) as i32
    }
}

/// The counterpart of the Windows job object: the command leads a process group of its own, and
/// the whole group is killed on `terminate` or when this is dropped. A program that moves itself to
/// another group escapes it; one that is merely left running (`cmd &`) does not.
///
/// When memb itself is killed or interrupted nothing is dropped; then the system kills the command
/// (on Linux), but not what the command had started in turn.
pub struct KillOnCloseJob(AtomicI32);

impl KillOnCloseJob {
    pub fn new() -> Result<Self, String> {
        Ok(Self(AtomicI32::new(0)))
    }

    /// Starts `command` as the leader of this group. The flag says that it is confined.
    ///
    /// Call it on the thread that waits for the command: the system ties the command's life to
    /// that thread, not to the whole process.
    pub fn spawn(&self, command: &mut Command) -> std::io::Result<(Child, bool)> {
        #[cfg(target_os = "linux")]
        {
            let parent = std::process::id() as i32;
            // SAFETY: only async-signal-safe system calls, and no memory is allocated.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // memb ended before the line above: nobody would send the signal any more.
                    if libc::getppid() != parent {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
        }
        let child = command.process_group(0).spawn()?;
        self.0.store(child.id() as i32, Ordering::SeqCst);
        Ok((child, true))
    }

    /// Kills every process in the group now.
    pub fn terminate(&self) {
        let group = self.0.swap(0, Ordering::SeqCst);
        if group > 1 {
            // SAFETY: a plain system call; the group is the one `spawn` made.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_can_be_read() {
        assert!(private_mib().is_some());
        assert!(total_ram_mib().unwrap() > 256);
        let cores = physical_cores().unwrap();
        assert!(cores >= 1);
        assert!(utc_offset_minutes().abs() <= 14 * 60);
        assert_eq!(
            kib("VmRSS:\t 12 kB\nRssAnon:\t  2048 kB\n", "RssAnon"),
            Some(2048)
        );
        assert_eq!(kib("MemTotalX: 5 kB", "MemTotal"), None);
    }

    #[test]
    fn what_a_command_leaves_running_dies_with_the_job() {
        let job = KillOnCloseJob::new().unwrap();
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 60 & echo $!"])
            .stdout(std::process::Stdio::piped());
        let (mut child, confined) = job.spawn(&mut command).unwrap();
        assert!(confined && child.wait().unwrap().success());
        let mut line = String::new();
        let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
        std::io::BufRead::read_line(&mut out, &mut line).unwrap();
        let pid: i32 = line.trim().parse().unwrap();
        let running = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
        };
        assert!(running());
        drop(job);
        for _ in 0..100 {
            if !running() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("still running after the job was closed");
    }

    /// Not a test by itself: the memb stand-in that the next test starts and kills.
    #[cfg(target_os = "linux")]
    #[test]
    fn helper_that_runs_a_command_until_it_is_killed() {
        if std::env::var_os("MEMB_TEST_JOB_HELPER").is_none() {
            return;
        }
        let job = KillOnCloseJob::new().unwrap();
        let (mut child, _) = job.spawn(Command::new("sleep").arg("60")).unwrap();
        eprintln!("started {}", child.id());
        let _ = child.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_command_dies_with_a_memb_that_is_killed() {
        let mut memb = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture"])
            .arg("unix::tests::helper_that_runs_a_command_until_it_is_killed")
            .env("MEMB_TEST_JOB_HELPER", "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let said = std::io::BufReader::new(memb.stderr.take().unwrap());
        let pid: i32 = std::io::BufRead::lines(said)
            .map_while(Result::ok)
            .find_map(|l| l.split_once("started ")?.1.trim().parse().ok())
            .unwrap();
        let running = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
        };
        assert!(running());
        memb.kill().unwrap();
        memb.wait().unwrap();
        for _ in 0..100 {
            if !running() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the command outlived the killed process");
    }
}
