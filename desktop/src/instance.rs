//! A single Postline process per OS user, independent of the number of accounts.
//!
//! A file lock elects the primary process. A short-lived authenticated loopback
//! message tells it to show its existing window. The primary's listener lives
//! in the Tokio runtime and still accepts requests while GPUI has no windows.
//!
//! The command protocol intentionally does not carry credentials or user data.
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener as StdTcpListener, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    runtime::Handle,
    sync::mpsc,
    time::timeout,
};

const ENDPOINT_FILE: &str = "instance.json";
const LOCK_FILE: &str = "instance.lock";
const PROTOCOL_VERSION: u8 = 1;
const SECRET_BYTES: usize = 32;
const REQUEST_LEN: usize = SECRET_BYTES * 2 + 1;
const SHOW_COMMAND: u8 = b'S';
const ACK: &[u8; 2] = b"OK";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstanceCommand {
    Show,
}

pub(crate) enum StartResult {
    Primary {
        guard: PrimaryInstance,
        commands: mpsc::UnboundedReceiver<InstanceCommand>,
    },
    /// The running Postline instance accepted our Show request. Exit now.
    Existing,
}

/// Lives in a GPUI task, not in a window or a Workspace entity.
/// Drop removes only our own discovery file; the OS releases the file lock.
pub(crate) struct PrimaryInstance {
    _lock: File,
    endpoint_path: PathBuf,
}

impl Drop for PrimaryInstance {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.endpoint_path);
    }
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    version: u8,
    port: u16,
    secret: String,
}

/// Must run before `Application::run`, so a second launch never initializes a
/// second GPUI application, gateway, or tray icon.
pub(crate) fn start(runtime: &Handle) -> Result<StartResult> {
    let folder = dirs::data_local_dir()
        .context("Cannot determine the per-user data directory")?
        .join("postline")
        .join("instance");
    start_in(runtime, &folder)
}

fn start_in(runtime: &Handle, folder: &Path) -> Result<StartResult> {
    fs::create_dir_all(folder).context("Cannot create Postline's IPC directory")?;
    secure_directory(folder)?;

    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(folder.join(LOCK_FILE))
        .context("Cannot open Postline's instance lock")?;

    let endpoint_path = folder.join(ENDPOINT_FILE);
    match lock.try_lock() {
        Ok(()) => start_primary(runtime, lock, endpoint_path, &folder),
        Err(TryLockError::WouldBlock) => {
            // The primary may still be initializing its listener. Wait briefly
            // for its discovery file, but never start a second process if IPC
            // cannot be reached: that would duplicate logins and notifications.
            wake_existing(&endpoint_path)?;
            Ok(StartResult::Existing)
        }
        Err(TryLockError::Error(error)) => Err(error).context("Cannot lock Postline instance"),
    }
}

fn start_primary(
    runtime: &Handle,
    lock: File,
    endpoint_path: PathBuf,
    folder: &Path,
) -> Result<StartResult> {
    // The port is OS-selected, never hard-coded. Only a client with the random
    // secret from this user's private directory may issue a command.
    let listener = StdTcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .context("Cannot bind Postline's local IPC listener")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();

    let mut secret_bytes = [0u8; SECRET_BYTES];
    getrandom::fill(&mut secret_bytes)
        .map_err(|error| anyhow!("Cannot generate secure IPC secret: {error}"))?;
    let secret = hex_secret(&secret_bytes);

    // Publish discovery information atomically only after the socket exists.
    // tempfile creates a private file; the directory is private on Unix.
    let endpoint = Endpoint {
        version: PROTOCOL_VERSION,
        port,
        secret: secret.clone(),
    };
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut staged, &endpoint)?;
    staged.flush()?;
    if endpoint_path.exists() {
        fs::remove_file(&endpoint_path)
            .context("Cannot replace the stale Postline IPC endpoint")?;
    }
    staged
        .persist(&endpoint_path)
        .map_err(|error| anyhow!("Cannot publish Postline IPC endpoint: {}", error.error))?;

    // Convert std listener in a Tokio runtime context, before running GPUI.
    let listener = {
        let _enter = runtime.enter();
        TcpListener::from_std(listener)?
    };
    let (sender, commands) = mpsc::unbounded_channel();
    runtime.spawn(async move {
        loop {
            let (mut stream, remote) = match listener.accept().await {
                Ok(connection) => connection,
                Err(error) => {
                    eprintln!("Postline IPC listener stopped: {error}");
                    break;
                }
            };
            if !remote.ip().is_loopback() {
                continue;
            }
            let sender = sender.clone();
            let secret = secret.clone();
            tokio::spawn(async move {
                let mut request = [0u8; REQUEST_LEN];
                if timeout(Duration::from_secs(2), stream.read_exact(&mut request))
                    .await
                    .is_ok_and(|read| read.is_ok())
                    && is_show_request(&request, &secret)
                    && sender.send(InstanceCommand::Show).is_ok()
                {
                    let _ = stream.write_all(ACK).await;
                }
            });
        }
    });

    Ok(StartResult::Primary {
        guard: PrimaryInstance {
            _lock: lock,
            endpoint_path,
        },
        commands,
    })
}

fn wake_existing(endpoint_path: &Path) -> Result<()> {
    // Bounded startup race: a newly launched primary may hold the lock before
    // it has finished binding and publishing its endpoint.
    let mut last_error = String::new();
    for _ in 0..40 {
        match try_wake_existing(endpoint_path) {
            Ok(()) => return Ok(()),
            Err(error) => last_error = format!("{error:#}"),
        }
        std::thread::sleep(Duration::from_millis(75));
    }
    bail!(
        "Postline is already running, but it could not be activated: {last_error}. \
         The second process was not started."
    )
}

fn try_wake_existing(endpoint_path: &Path) -> Result<()> {
    let endpoint: Endpoint = serde_json::from_slice(&fs::read(endpoint_path)?)?;
    if endpoint.version != PROTOCOL_VERSION || !valid_secret(&endpoint.secret) {
        bail!("Unsupported or malformed Postline IPC endpoint");
    }
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.port);
    let mut stream = TcpStream::connect_timeout(&address.into(), Duration::from_millis(150))?;
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_millis(200)))?;
    stream.write_all(endpoint.secret.as_bytes())?;
    stream.write_all(&[SHOW_COMMAND])?;
    let mut ack = [0; 2];
    stream.read_exact(&mut ack)?;
    if &ack != ACK {
        bail!("Unexpected Postline IPC reply");
    }
    Ok(())
}

fn hex_secret(bytes: &[u8; SECRET_BYTES]) -> String {
    use std::fmt::Write as _;
    let mut result = String::with_capacity(SECRET_BYTES * 2);
    for byte in bytes {
        // Formatting cannot fail when writing to a String.
        let _ = write!(result, "{byte:02x}");
    }
    result
}

fn valid_secret(secret: &str) -> bool {
    secret.len() == SECRET_BYTES * 2 && secret.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_show_request(request: &[u8; REQUEST_LEN], secret: &str) -> bool {
    // Same-user local command, not a remotely reachable API. A random 256-bit
    // secret also prevents unrelated processes from triggering the IPC endpoint.
    request[REQUEST_LEN - 1] == SHOW_COMMAND
        && valid_secret(secret)
        && request[..REQUEST_LEN - 1] == secret.as_bytes()[..]
}

#[cfg(unix)]
fn secure_directory(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(not(unix))]
fn secure_directory(_path: &Path) -> Result<()> {
    // Windows uses the user's local application-data directory and its ACL.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_command_requires_correct_token_and_command() {
        let secret = hex_secret(&[0xa7; SECRET_BYTES]);
        assert_eq!(secret.len(), 64);
        let mut request = [0u8; REQUEST_LEN];
        request[..64].copy_from_slice(secret.as_bytes());
        request[64] = SHOW_COMMAND;
        assert!(is_show_request(&request, &secret));
        request[64] = b'Q';
        assert!(!is_show_request(&request, &secret));
        request[64] = SHOW_COMMAND;
        request[0] ^= 1;
        assert!(!is_show_request(&request, &secret));
    }

    #[test]
    fn second_launch_wakes_existing_process() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Tokio runtime");
        let directory = tempfile::tempdir().expect("private directory");
        let (guard, mut commands) = match start_in(runtime.handle(), directory.path())
            .expect("first launch")
        {
            StartResult::Primary { guard, commands } => (guard, commands),
            StartResult::Existing => panic!("unexpected existing process"),
        };
        assert!(matches!(
            start_in(runtime.handle(), directory.path()).expect("second launch"),
            StartResult::Existing
        ));
        assert_eq!(commands.try_recv().unwrap(), InstanceCommand::Show);
        drop(guard);
    }

    #[test]
    fn invalid_endpoint_secret_is_rejected() {
        assert!(!valid_secret("abcdef"));
        assert!(!valid_secret(&"z".repeat(64)));
        assert!(valid_secret(&"a".repeat(64)));
    }
}
