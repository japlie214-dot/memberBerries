//! The Unix side of [`crate::pipe`]: a Unix socket in a folder only the current user can enter.
//!
//! The same promises as the Windows pipe: no network port, no other account can connect, and the
//! first process to bind a name owns it. Ownership is a lock on a file beside the socket, which the
//! system releases when its process ends however that happens, so a socket file left behind by a
//! killed service never blocks the next one.
use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

fn uid() -> u32 {
    unsafe { libc::geteuid() }
}

/// A real folder (not a link) of this user that nobody else can enter.
fn is_private(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir)
        .is_ok_and(|m| m.is_dir() && m.uid() == uid() && m.mode() & 0o077 == 0)
}

/// `/run/user/<uid>`, else a private folder in `/tmp`. The environment is not asked: a host may
/// start memb with other variables than a terminal does, and both must meet at one socket.
fn socket_dir() -> io::Result<PathBuf> {
    let run = PathBuf::from(format!("/run/user/{}", uid()));
    if is_private(&run) {
        return Ok(run);
    }
    let own = PathBuf::from(format!("/tmp/memb-{}", uid()));
    match DirBuilder::new().mode(0o700).create(&own) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    if is_private(&own) {
        Ok(own)
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the socket folder is not private to this user",
        ))
    }
}

/// The socket's path. The name is limited to letters, digits, `-` and `_`, so it cannot point
/// anywhere else.
pub fn pipe_path(name: &str) -> io::Result<PathBuf> {
    if !crate::valid_pipe_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pipe names hold only letters, digits, - and _",
        ));
    }
    Ok(socket_dir()?.join(format!("{name}.sock")))
}

pub struct PipeListener {
    path: PathBuf,
    listener: UnixListener,
    /// Held for as long as the listener lives: whoever has it owns the name.
    _owner: File,
}

impl PipeListener {
    /// Creates the socket. Fails if another process already owns this name.
    pub fn bind(name: &str) -> io::Result<Self> {
        let path = pipe_path(name)?;
        let owner = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path.with_extension("lock"))?;
        owner.try_lock().map_err(|_| {
            io::Error::new(io::ErrorKind::AddrInUse, "another process owns this name")
        })?;
        // The lock is ours, so a socket that is still there belongs to a process that has ended.
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        Ok(Self {
            listener: UnixListener::bind(&path)?,
            path,
            _owner: owner,
        })
    }

    /// Waits for the next client and returns its end of the connection.
    pub fn accept(&mut self) -> io::Result<UnixStream> {
        self.listener.accept().map(|(stream, _)| stream)
    }
}

impl Drop for PipeListener {
    fn drop(&mut self) {
        // Still under the lock, so this is never the socket of a successor. The lock file stays:
        // removing it could split its ownership between two processes.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Opens the client end. `NotFound` means no process owns the socket (the service is not running).
pub fn connect(name: &str) -> io::Result<UnixStream> {
    UnixStream::connect(pipe_path(name)?).map_err(|e| match e.kind() {
        // The file of a service that was killed: nobody listens.
        io::ErrorKind::ConnectionRefused => io::Error::from(io::ErrorKind::NotFound),
        _ => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn unique(tag: &str) -> String {
        format!("memb-test-{tag}-{}", std::process::id())
    }

    #[test]
    fn a_client_and_a_server_talk_and_a_second_owner_of_the_name_is_refused() {
        let name = unique("echo");
        assert_eq!(connect(&name).unwrap_err().kind(), io::ErrorKind::NotFound);
        let mut listener = PipeListener::bind(&name).unwrap();
        assert!(PipeListener::bind(&name).is_err());
        let server = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap();
            let mut buf = [0u8; 5];
            stream.read_exact(&mut buf).unwrap();
            stream
                .write_all(&buf.map(|b| b.to_ascii_uppercase()))
                .unwrap();
        });
        let mut client = connect(&name).unwrap();
        client.write_all(b"hello").unwrap();
        let mut answer = [0u8; 5];
        client.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"HELLO");
        server.join().unwrap();
        assert_eq!(connect(&name).unwrap_err().kind(), io::ErrorKind::NotFound);
        let _ = std::fs::remove_file(pipe_path(&name).unwrap().with_extension("lock"));
    }

    #[test]
    fn a_socket_left_by_a_killed_owner_counts_as_not_running_and_is_replaced() {
        let name = unique("stale");
        let path = pipe_path(&name).unwrap();
        drop(UnixListener::bind(&path).unwrap()); // the standard library leaves the file
        assert!(path.exists());
        assert_eq!(connect(&name).unwrap_err().kind(), io::ErrorKind::NotFound);
        let listener = PipeListener::bind(&name).unwrap();
        assert!(connect(&name).is_ok());
        drop(listener);
        assert!(!path.exists());
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[test]
    fn names_that_could_reach_other_files_are_refused_and_the_folder_is_private() {
        for bad in ["", "a\\b", "..", "x/y", "a b", &"n".repeat(101)] {
            assert!(pipe_path(bad).is_err(), "{bad}");
        }
        assert!(is_private(&socket_dir().unwrap()));
        assert!(!is_private(Path::new("/tmp")));
    }
}
