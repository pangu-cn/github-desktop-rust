//! Single-instance coordination for the desktop app.
//!
//! The first process binds a loopback TCP listener on an ephemeral port and
//! publishes the endpoint in a small lock file inside the per-user app-data
//! directory. A second process reads that file, sends a small authenticated
//! message (an optional repository path) and exits without touching the
//! registry or Git. The existing process later receives the queued message on
//! its UI thread, raises its window, and opens the requested path.
//!
//! Only loopback is used. The lock file carries the port and a per-process
//! token so another local process cannot blindly drive the instance. If the
//! owner dies, the next start notices the endpoint is unreachable, removes the
//! stale lock, and becomes primary. This module has no GUI dependencies and is
//! exercised directly by unit tests.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const LOCK_FILE_NAME: &str = "single-instance.lock";
const MAX_MESSAGE_BYTES: u64 = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(700);
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(15);
const LOCK_READ_ATTEMPTS: usize = 40;
const ACQUIRE_ATTEMPTS: usize = 5;

/// What a second process asks the primary instance to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceMessage {
    /// Repository path requested on the second process's command line;
    /// `None` means "just raise the existing window".
    pub path: Option<PathBuf>,
}

impl InstanceMessage {
    /// Builds a message from the same CLI argument the primary process would
    /// have opened. Relative paths are resolved against the second process's
    /// current directory because the primary may be running elsewhere.
    pub fn from_cli(path: Option<&str>) -> Self {
        let path = path.map(|raw| absolutize(Path::new(raw)));
        Self { path }
    }

    #[cfg(test)]
    pub fn focus_only() -> Self {
        Self { path: None }
    }
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Result of the startup handshake.
pub enum Startup {
    /// This process owns the listener and should run the UI.
    Primary(PrimaryInstance),
    /// Another process owns the instance; the message was delivered and this
    /// process should exit without creating a window.
    Secondary,
}

/// Handle owned by the primary process. Dropping it stops the accept thread
/// and removes the lock file; a killed process leaves a lock that the next
/// start detects as stale.
pub struct PrimaryInstance {
    messages: Arc<Mutex<Vec<InstanceMessage>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    lock_path: PathBuf,
    lock_contents: String,
}

impl PrimaryInstance {
    /// Drains messages queued by second processes. Called from the UI thread's
    /// polling task; this never blocks on I/O.
    pub fn take_messages(&self) -> Vec<InstanceMessage> {
        let mut messages = self
            .messages
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *messages)
    }
}

impl Drop for PrimaryInstance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Only remove our own endpoint. If the file was replaced by a newer
        // primary, leaving it alone keeps that instance's lock intact.
        if fs::read_to_string(&self.lock_path).ok().as_deref() == Some(self.lock_contents.as_str())
        {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

/// Tries to become the primary instance, otherwise forwards `message` to the
/// existing one. A stale lock (dead owner, unreadable/partial file) is removed
/// and acquisition is retried a bounded number of times.
pub fn acquire(app_data_dir: &Path, message: InstanceMessage) -> io::Result<Startup> {
    fs::create_dir_all(app_data_dir)?;
    let lock_path = app_data_dir.join(LOCK_FILE_NAME);

    for _ in 0..ACQUIRE_ATTEMPTS {
        match try_create_primary(&lock_path) {
            Ok(Some(primary)) => return Ok(Startup::Primary(primary)),
            Ok(None) => {
                let seen = fs::read(&lock_path).ok();
                match send_to_existing(&lock_path, &message) {
                    Ok(()) => return Ok(Startup::Secondary),
                    Err(error) => {
                        // Only a positively identified dead or corrupt endpoint
                        // may be reclaimed. Timeouts and other transient I/O
                        // errors leave a live owner's lock in place; deleting it
                        // here would let a second primary start.
                        let stale = matches!(
                            error.kind(),
                            io::ErrorKind::ConnectionRefused
                                | io::ErrorKind::InvalidData
                                | io::ErrorKind::PermissionDenied
                        );
                        if stale {
                            remove_stale_lock(&lock_path, seen.as_deref());
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            }
            Err(error) => return Err(error),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AddrInUse,
        "could not acquire the single-instance endpoint",
    ))
}

fn lock_contents(port: u16, token: &str) -> String {
    format!("{port}\n{token}\n")
}

fn new_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

fn parse_lock(contents: &str) -> Option<(u16, String)> {
    let mut lines = contents.lines();
    let port: u16 = lines.next()?.trim().parse().ok()?;
    let token = lines.next()?.trim().to_owned();
    if port == 0 || token.is_empty() {
        return None;
    }
    Some((port, token))
}

fn try_create_primary(lock_path: &Path) -> io::Result<Option<PrimaryInstance>> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    let token = new_token();

    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
        Err(error) => return Err(error),
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(lock_path, fs::Permissions::from_mode(0o600));
    }

    let contents = lock_contents(port, &token);
    if let Err(error) = file
        .write_all(contents.as_bytes())
        .and_then(|_| file.flush())
    {
        let _ = fs::remove_file(lock_path);
        return Err(error);
    }
    drop(file);

    listener.set_nonblocking(true)?;
    let messages = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let messages = messages.clone();
        let stop = stop.clone();
        let token = token.clone();
        match thread::Builder::new()
            .name("ghd-single-instance".into())
            .spawn(move || accept_loop(listener, messages, stop, token))
        {
            Ok(thread) => thread,
            Err(error) => {
                let _ = fs::remove_file(lock_path);
                return Err(error);
            }
        }
    };

    Ok(Some(PrimaryInstance {
        messages,
        stop,
        thread: Some(thread),
        lock_path: lock_path.to_path_buf(),
        lock_contents: contents,
    }))
}

fn accept_loop(
    listener: TcpListener,
    messages: Arc<Mutex<Vec<InstanceMessage>>>,
    stop: Arc<AtomicBool>,
    token: String,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => handle_connection(stream, &messages, &token),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => thread::sleep(ACCEPT_POLL_INTERVAL),
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    messages: &Arc<Mutex<Vec<InstanceMessage>>>,
    token: &str,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));

    let mut raw = String::new();
    let mut reader = (&stream).take(MAX_MESSAGE_BYTES);
    if reader.read_to_string(&mut raw).is_err() {
        return;
    }
    match decode_message(&raw, token) {
        Some(message) => {
            let mut queue = messages
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.push(message);
            drop(queue);
            let _ = stream.write_all(b"ok\n");
            let _ = stream.flush();
        }
        None => {
            let _ = stream.write_all(b"denied\n");
            let _ = stream.flush();
        }
    }
}

fn encode_message(token: &str, message: &InstanceMessage) -> String {
    let path = message
        .path
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    format!("{}\n", serde_json::json!({ "token": token, "path": path }))
}

fn decode_message(raw: &str, expected_token: &str) -> Option<InstanceMessage> {
    let value: serde_json::Value = serde_json::from_str(raw.trim()).ok()?;
    let token = value.get("token")?.as_str()?;
    if token != expected_token {
        return None;
    }
    let path = match value.get("path") {
        Some(serde_json::Value::String(path)) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => None,
    };
    Some(InstanceMessage { path })
}

fn read_lock(lock_path: &Path) -> Option<(u16, String)> {
    let contents = fs::read_to_string(lock_path).ok()?;
    parse_lock(&contents)
}

fn send_to_existing(lock_path: &Path, message: &InstanceMessage) -> io::Result<()> {
    // The creator writes the endpoint immediately after creating the file; in
    // the tiny window where it is still empty, wait for a parseable lock.
    let mut endpoint = read_lock(lock_path);
    for _ in 0..LOCK_READ_ATTEMPTS {
        if endpoint.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(25));
        endpoint = read_lock(lock_path);
    }
    let (port, token) = endpoint.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "single-instance lock is not readable",
        )
    })?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(encode_message(&token, message).as_bytes())?;
    stream.flush()?;
    stream.shutdown(Shutdown::Write)?;

    let mut response = String::new();
    (&stream).take(64).read_to_string(&mut response)?;
    if response.trim() == "ok" {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "existing instance rejected the single-instance message",
        ))
    }
}

fn remove_stale_lock(lock_path: &Path, seen: Option<&[u8]>) {
    let current = fs::read(lock_path).ok();
    if current.as_deref() == seen {
        let _ = fs::remove_file(lock_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temporary single-instance directory")
    }

    fn wait_for_messages(primary: &PrimaryInstance) -> Vec<InstanceMessage> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let messages = primary.take_messages();
            if !messages.is_empty() {
                return messages;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a forwarded message"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn second_process_forwards_path_and_primary_is_released_on_drop() {
        let dir = temp_dir();
        let path = dir.path().join("repo");
        let Startup::Primary(primary) =
            acquire(dir.path(), InstanceMessage::focus_only()).expect("become primary")
        else {
            panic!("first acquisition should be primary");
        };
        assert!(dir.path().join(LOCK_FILE_NAME).is_file());

        let Startup::Secondary = acquire(
            dir.path(),
            InstanceMessage::from_cli(Some(path.to_string_lossy().as_ref())),
        )
        .expect("second acquisition is secondary") else {
            panic!("second acquisition should forward and exit");
        };
        let messages = wait_for_messages(&primary);
        assert_eq!(messages, vec![InstanceMessage { path: Some(path) }]);
        assert!(primary.take_messages().is_empty());

        drop(primary);
        assert!(!dir.path().join(LOCK_FILE_NAME).exists());
        let Startup::Primary(primary_again) =
            acquire(dir.path(), InstanceMessage::focus_only()).expect("reacquire")
        else {
            panic!("lock should be reusable after the primary exits");
        };
        drop(primary_again);
    }

    #[test]
    fn focus_only_message_keeps_path_empty() {
        let dir = temp_dir();
        let Startup::Primary(primary) =
            acquire(dir.path(), InstanceMessage::focus_only()).expect("become primary")
        else {
            panic!("first acquisition should be primary");
        };
        let Startup::Secondary = acquire(dir.path(), InstanceMessage::focus_only())
            .expect("second acquisition is secondary")
        else {
            panic!("second acquisition should forward and exit");
        };
        assert_eq!(
            wait_for_messages(&primary),
            vec![InstanceMessage::focus_only()]
        );
    }

    #[test]
    fn stale_unreadable_lock_is_replaced() {
        let dir = temp_dir();
        let lock_path = dir.path().join(LOCK_FILE_NAME);
        fs::write(&lock_path, "not a port\n").expect("write stale lock");
        let Startup::Primary(primary) =
            acquire(dir.path(), InstanceMessage::focus_only()).expect("replace stale lock")
        else {
            panic!("stale lock should allow primary acquisition");
        };
        assert_ne!(
            fs::read_to_string(&lock_path).expect("read new lock"),
            "not a port\n"
        );
        drop(primary);
    }

    #[test]
    fn dropping_primary_leaves_a_replaced_lock_alone() {
        let dir = temp_dir();
        let lock_path = dir.path().join(LOCK_FILE_NAME);
        let Startup::Primary(primary) =
            acquire(dir.path(), InstanceMessage::focus_only()).expect("become primary")
        else {
            panic!("first acquisition should be primary");
        };
        fs::write(&lock_path, "replacement\n").expect("replace lock");
        drop(primary);
        assert_eq!(
            fs::read_to_string(&lock_path).expect("replacement lock remains"),
            "replacement\n"
        );
    }

    #[test]
    fn wrong_token_is_rejected_and_not_queued() {
        let dir = temp_dir();
        let Startup::Primary(primary) =
            acquire(dir.path(), InstanceMessage::focus_only()).expect("become primary")
        else {
            panic!("first acquisition should be primary");
        };
        let lock = fs::read_to_string(dir.path().join(LOCK_FILE_NAME)).expect("read lock");
        let (port, _token) = parse_lock(&lock).expect("parse lock");
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT)
            .expect("connect to primary listener");
        stream
            .write_all(encode_message("wrong-token", &InstanceMessage::focus_only()).as_bytes())
            .expect("write rejected message");
        stream.shutdown(Shutdown::Write).expect("finish request");
        let mut response = String::new();
        (&stream)
            .take(64)
            .read_to_string(&mut response)
            .expect("read reply");
        assert_eq!(response.trim(), "denied");
        thread::sleep(Duration::from_millis(30));
        assert!(primary.take_messages().is_empty());
        drop(primary);
    }

    #[test]
    fn relative_cli_path_is_made_absolute_against_the_secondary_cwd() {
        let message = InstanceMessage::from_cli(Some("some/relative/repo"));
        let path = message.path.expect("path is kept");
        assert!(path.is_absolute());
        assert!(path.ends_with(Path::new("some").join("relative").join("repo")));
    }
}
