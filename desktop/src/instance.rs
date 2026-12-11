//! A single Postline process per OS user, independent of the number of accounts.
//!
//! A file lock elects the primary process. A short-lived authenticated loopback
//! message tells it to show its existing window or preview an invitation. The primary's listener lives
//! in the Tokio runtime and still accepts requests while GPUI has no windows.
//!
//! The command protocol carries only a short public invitation identifier,
//! never account credentials, tokens, or arbitrary URLs.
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
    runtime::{Builder, Handle, Runtime},
    sync::mpsc,
    time::timeout,
};

const ENDPOINT_FILE: &str = "instance.json";
const LOCK_FILE: &str = "instance.lock";
const PROTOCOL_VERSION: u8 = 2;
const SECRET_BYTES: usize = 32;
const HEADER_LEN: usize = SECRET_BYTES * 2 + 3; // token + command + BE u16 length
const MAX_INVITE_LEN: usize = 32;
const SHOW_COMMAND: u8 = b'S';
const INVITE_COMMAND: u8 = b'I';
const ACK: &[u8; 2] = b"OK";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstanceCommand {
    Show,
    OpenInvite(String),
}

pub(crate) enum StartResult {
    Primary {
        runtime: Runtime,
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
pub(crate) fn start(invite: Option<&str>) -> Result<StartResult> {
    let folder = dirs::data_local_dir()
        .context("Cannot determine the per-user data directory")?
        .join("postline")
        .join("instance");
    start_in(&folder, invite)
}

fn start_in(folder: &Path, invite: Option<&str>) -> Result<StartResult> {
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
        Ok(()) => {
            let runtime = Builder::new_multi_thread().enable_all().build()?;
            gpui::postline_perf::mark("startup.runtime_ready");
            let (guard, commands) = start_primary(runtime.handle(), lock, endpoint_path, folder)?;
            Ok(StartResult::Primary { runtime, guard, commands })
        }
        Err(TryLockError::WouldBlock) => {
            // The primary may still be initializing its listener. Wait briefly
            // for its discovery file, but never start a second process if IPC
            // cannot be reached: that would duplicate logins and notifications.
            wake_existing(&endpoint_path, invite)?;
            gpui::postline_perf::mark("startup.existing_instance_ack");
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
) -> Result<(PrimaryInstance, mpsc::UnboundedReceiver<InstanceCommand>)> {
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
                let mut header = [0u8; HEADER_LEN];
                if !timeout(Duration::from_secs(2), stream.read_exact(&mut header))
                    .await.is_ok_and(|read| read.is_ok()) {
                    return;
                }
                let Some((command, len)) = validate_header(&header, &secret) else { return; };
                let message = if command == SHOW_COMMAND {
                    Some(InstanceCommand::Show)
                } else {
                    let mut payload = [0u8; MAX_INVITE_LEN];
                    if !timeout(Duration::from_secs(2), stream.read_exact(&mut payload[..len]))
                        .await.is_ok_and(|read| read.is_ok()) {
                        return;
                    }
                    std::str::from_utf8(&payload[..len]).ok()
                        .filter(|identifier| postline_core::invite_identifier(identifier)
                            .is_ok_and(|validated| validated == *identifier))
                        .map(|identifier| InstanceCommand::OpenInvite(identifier.to_owned()))
                };
                if let Some(message) = message {
                    if sender.send(message).is_ok() {
                        let _ = stream.write_all(ACK).await;
                    }
                }
            });
        }
    });

    Ok((PrimaryInstance { _lock: lock, endpoint_path }, commands))
}

fn wake_existing(endpoint_path: &Path, invite: Option<&str>) -> Result<()> {
    // Bounded startup race: a newly launched primary may hold the lock before
    // it has finished binding and publishing its endpoint.
    let mut last_error = String::new();
    for _ in 0..40 {
        match try_wake_existing(endpoint_path, invite) {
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

fn try_wake_existing(endpoint_path: &Path, invite: Option<&str>) -> Result<()> {
    let endpoint: Endpoint = serde_json::from_slice(&fs::read(endpoint_path)?)?;
    if endpoint.version != PROTOCOL_VERSION || !valid_secret(&endpoint.secret) {
        bail!("Unsupported or malformed Postline IPC endpoint");
    }
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, endpoint.port);
    let mut stream = TcpStream::connect_timeout(&address.into(), Duration::from_millis(150))?;
    stream.set_read_timeout(Some(Duration::from_millis(200)))?;
    stream.set_write_timeout(Some(Duration::from_millis(200)))?;
    let (command, payload) = match invite {
        Some(identifier) => {
            anyhow::ensure!(postline_core::invite_identifier(identifier)
                .is_ok_and(|validated| validated == identifier), "Invalid invite identifier");
            (INVITE_COMMAND, identifier.as_bytes())
        },
        None => (SHOW_COMMAND, &[][..]),
    };
    let length = u16::try_from(payload.len())?;
    stream.write_all(endpoint.secret.as_bytes())?;
    stream.write_all(&[command])?;
    stream.write_all(&length.to_be_bytes())?;
    stream.write_all(payload)?;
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

fn validate_header(header: &[u8; HEADER_LEN], secret: &str) -> Option<(u8, usize)> {
    // Both commands are authenticated with the per-user 256-bit secret.
    if !valid_secret(secret) || header[..SECRET_BYTES * 2] != secret.as_bytes()[..] {
        return None;
    }
    let command = header[SECRET_BYTES * 2];
    let len = u16::from_be_bytes([header[SECRET_BYTES * 2 + 1], header[SECRET_BYTES * 2 + 2]]) as usize;
    match command {
        SHOW_COMMAND if len == 0 => Some((command, 0)),
        INVITE_COMMAND if (4..=MAX_INVITE_LEN).contains(&len) => Some((command, len)),
        _ => None,
    }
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
    fn ipc_header_authenticates_and_bounds_invites() {
        let secret = hex_secret(&[0xa7; SECRET_BYTES]);
        let mut header = [0u8; HEADER_LEN];
        header[..64].copy_from_slice(secret.as_bytes());
        header[64] = SHOW_COMMAND;
        assert_eq!(validate_header(&header, &secret), Some((SHOW_COMMAND, 0)));
        header[64] = INVITE_COMMAND;
        header[65..67].copy_from_slice(&9u16.to_be_bytes());
        assert_eq!(validate_header(&header, &secret), Some((INVITE_COMMAND, 9)));
        header[65..67].copy_from_slice(&33u16.to_be_bytes());
        assert!(validate_header(&header, &secret).is_none());
        header[65..67].copy_from_slice(&0u16.to_be_bytes());
        assert!(validate_header(&header, &secret).is_none());
        header[64] = SHOW_COMMAND;
        header[0] ^= 1;
        assert!(validate_header(&header, &secret).is_none());
    }

    #[test]
    fn second_launch_forwards_invite_to_existing_process() {
        let directory = tempfile::tempdir().expect("private directory");
        let (_runtime, guard, mut commands) = match start_in(directory.path(), None)
            .expect("first launch") {
            StartResult::Primary { runtime, guard, commands } => (runtime, guard, commands),
            StartResult::Existing => panic!("unexpected existing process"),
        };
        assert!(matches!(
            start_in(directory.path(), None).expect("second launch"),
            StartResult::Existing
        ));
        assert_eq!(commands.try_recv().unwrap(), InstanceCommand::Show);
        assert!(matches!(
            start_in(directory.path(), Some("Community"))
                .expect("invite launch"), StartResult::Existing
        ));
        assert_eq!(commands.try_recv().unwrap(),
            InstanceCommand::OpenInvite("Community".to_owned()));
        drop(guard);
    }

    #[test]
    fn invalid_endpoint_secret_is_rejected() {
        assert!(!valid_secret("abcdef"));
        assert!(!valid_secret(&"z".repeat(64)));
        assert!(valid_secret(&"a".repeat(64)));
    }
}
