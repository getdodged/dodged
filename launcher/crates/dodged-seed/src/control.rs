//! Cross-platform local control channel between the `dodged-seed serve` daemon
//! and CLI invocations (`status`, `list`, `add`, `remove`, `sync`, `stage`, `stop`).
//!
//! - Single-instance exclusion on both Unix and Windows via `fs2` exclusive
//!   locking on `<state>/daemon.lock`.
//! - On Unix: `<state>` is created/tightened to `0700` before binding
//!   `<state>/control.sock` (`0600`), and every connection verifies
//!   `peer_cred().uid() == geteuid()`.
//! - On Windows: `<state>` gets an owner-only protected DACL before writing
//!   the random 32-byte hex bearer token into `<state>/control.addr` for
//!   loopback TCP `127.0.0.1:0`.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use dodged_net::PublicNodeStatus;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::state::SeedSnapshot;

/// Maximum JSON control line length (16 MiB).
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// Per-operation I/O timeout so a stalled peer can never hang the daemon or CLI.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "cmd", rename_all = "camelCase")]
pub enum ControlRequest {
    Status,
    List,
    AddRecord {
        game_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    AddPin {
        manifest: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    Remove {
        target: String,
        #[serde(default)]
        pin_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    Sync,
    Adopt {
        manifest: String,
        objects: Vec<(String, u64)>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        network: Option<String>,
    },
    Stop,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonStatus {
    pub network: String,
    pub state_dir: String,
    pub max_bytes: u64,
    pub stored_bytes: u64,
    pub active_downloads: usize,
    pub tracked_records: usize,
    pub pinned_manifests: usize,
    pub node: PublicNodeStatus,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ControlResponse {
    Status {
        status: DaemonStatus,
    },
    List {
        snapshot: SeedSnapshot,
    },
    Ok {
        message: String,
    },
    Removed {
        removed_entries: usize,
        removed_objects: usize,
        freed_bytes: u64,
        message: String,
    },
    Error {
        error: String,
    },
}

#[derive(Deserialize, Serialize)]
struct WireRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    request: ControlRequest,
}

fn lock_path(state_dir: &Path) -> PathBuf {
    state_dir.join("daemon.lock")
}

fn acquire_daemon_lock(state_dir: &Path) -> Result<std::fs::File> {
    let path = lock_path(state_dir);
    dodged_package::link_free(&path)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    file.try_lock_exclusive().map_err(|_| {
        anyhow::anyhow!(
            "dodged-seed daemon is already running for {}",
            state_dir.display()
        )
    })?;
    Ok(file)
}

#[cfg(windows)]
fn daemon_lock_held(state_dir: &Path) -> bool {
    let path = lock_path(state_dir);
    let Ok(file) = std::fs::OpenOptions::new().read(true).open(&path) else {
        return false;
    };
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(_) => true,
    }
}

#[cfg(unix)]
fn ensure_private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("chmod 0700 {}", dir.display()))?;
        }
        Err(error) => return Err(error).with_context(|| format!("create {}", dir.display())),
    }
    Ok(())
}

#[cfg(windows)]
fn ensure_private_dir(path: &Path) -> Result<()> {
    use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, LocalFree},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SetNamedSecurityInfoW, SE_FILE_OBJECT,
            },
            GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, DACL_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    std::fs::create_dir_all(path)?;
    unsafe {
        let mut token = ptr::null_mut();
        ensure!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0,
            "cannot identify current process owner"
        );
        let mut length = 0;
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut length);
        let mut data = vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            data.as_mut_ptr().cast(),
            length,
            &mut length,
        );
        CloseHandle(token);
        ensure!(ok != 0, "cannot read current process owner");
        let user = &*(data.as_ptr() as *const TOKEN_USER);
        let mut string_sid = ptr::null_mut();
        ensure!(
            ConvertSidToStringSidW(user.User.Sid, &mut string_sid) != 0,
            "cannot encode process owner SID"
        );
        let mut sid_length = 0;
        while *string_sid.add(sid_length) != 0 {
            sid_length += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(string_sid, sid_length));
        LocalFree(string_sid.cast());
        let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;{sid})");
        let sddl: Vec<u16> = OsStr::new(&sddl).encode_wide().chain(Some(0)).collect();
        let mut descriptor = ptr::null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                ptr::null_mut()
            ) != 0,
            "cannot build private state directory ACL"
        );
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl = ptr::null_mut();
        let dacl_ok =
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted);
        if dacl_ok == 0 || present == 0 {
            LocalFree(descriptor);
            anyhow::bail!("cannot extract private state directory DACL");
        }
        let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let result = SetNamedSecurityInfoW(
            path_wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        );
        LocalFree(descriptor);
        ensure!(
            result == 0,
            "cannot set owner-only ACL on {} (Windows error {result})",
            path.display()
        );
    }
    Ok(())
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::{unix::uid_t, UnixListener, UnixStream};

    pub type Stream = UnixStream;

    pub struct Listener {
        inner: UnixListener,
        socket_path: PathBuf,
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }

    fn current_euid() -> uid_t {
        extern "C" {
            fn geteuid() -> uid_t;
        }
        // SAFETY: POSIX `geteuid()` has no preconditions and always succeeds.
        unsafe { geteuid() }
    }

    fn socket_path(state_dir: &Path) -> PathBuf {
        state_dir.join("control.sock")
    }

    pub async fn bind_listener(state_dir: &Path) -> Result<(Listener, Option<String>)> {
        let path = socket_path(state_dir);
        // Safe to unlink stale socket or broken symlink because `daemon.lock` is held.
        if std::fs::symlink_metadata(&path).is_ok() {
            let _ = std::fs::remove_file(&path);
        }
        let inner = UnixListener::bind(&path)
            .with_context(|| format!("bind control socket {}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod 0600 {}", path.display()))?;
        Ok((
            Listener {
                inner,
                socket_path: path,
            },
            None,
        ))
    }

    pub async fn accept_stream(listener: &Listener) -> Result<Stream> {
        let (stream, _) = listener.inner.accept().await?;
        let cred = stream.peer_cred().context("read peer credentials")?;
        ensure!(
            cred.uid() == current_euid(),
            "refused control connection from uid {}",
            cred.uid()
        );
        Ok(stream)
    }

    pub async fn connect_client(state_dir: &Path) -> Result<Option<(Stream, Option<String>)>> {
        let path = socket_path(state_dir);
        let connect = tokio::time::timeout(IO_TIMEOUT, UnixStream::connect(&path))
            .await
            .context("control socket connect timed out")?;
        match connect {
            Ok(stream) => Ok(Some((stream, None))),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error).with_context(|| format!("connect {}", path.display())),
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use tokio::net::{TcpListener, TcpStream};

    pub type Stream = TcpStream;

    #[derive(Deserialize, Serialize)]
    struct AddrFile {
        port: u16,
        token: String,
    }

    pub struct Listener {
        inner: TcpListener,
        addr_path: PathBuf,
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.addr_path);
        }
    }

    fn addr_path(state_dir: &Path) -> PathBuf {
        state_dir.join("control.addr")
    }

    pub async fn bind_listener(state_dir: &Path) -> Result<(Listener, Option<String>)> {
        let path = addr_path(state_dir);
        if std::fs::symlink_metadata(&path).is_ok() {
            let _ = std::fs::remove_file(&path);
        }
        let inner = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = inner.local_addr()?.port();
        let mut raw = [0u8; 32];
        getrandom::getrandom(&mut raw).map_err(|e| anyhow::anyhow!("random token: {e}"))?;
        let token = hex::encode(raw);
        let meta = AddrFile {
            port,
            token: token.clone(),
        };
        dodged_package::replace_file(&path, &serde_json::to_vec(&meta)?)?;
        Ok((
            Listener {
                inner,
                addr_path: path,
            },
            Some(token),
        ))
    }

    pub async fn accept_stream(listener: &Listener) -> Result<Stream> {
        let (stream, _) = listener.inner.accept().await?;
        Ok(stream)
    }

    pub async fn connect_client(state_dir: &Path) -> Result<Option<(Stream, Option<String>)>> {
        // Never dial a stale port or send a stale token when no daemon holds `daemon.lock`.
        if !daemon_lock_held(state_dir) {
            return Ok(None);
        }
        let path = addr_path(state_dir);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let meta: AddrFile = serde_json::from_slice(&bytes)
            .with_context(|| format!("parse {}", path.display()))?;
        let connect = tokio::time::timeout(IO_TIMEOUT, TcpStream::connect(("127.0.0.1", meta.port)))
            .await;
        match connect {
            Ok(Ok(stream)) => Ok(Some((stream, Some(meta.token)))),
            Ok(Err(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Ok(Err(error)) => Err(error.into()),
            Err(_) => Ok(None),
        }
    }
}

pub struct ControlServer {
    listener: imp::Listener,
    expected_token: Option<String>,
    _lock: std::fs::File,
}

impl ControlServer {
    pub async fn bind(state_dir: &Path) -> Result<Self> {
        ensure_private_dir(state_dir)?;
        let lock = acquire_daemon_lock(state_dir)?;
        let (listener, expected_token) = imp::bind_listener(state_dir).await?;
        Ok(Self {
            listener,
            expected_token,
            _lock: lock,
        })
    }

    pub async fn accept(&self) -> Result<ControlConn> {
        let stream = imp::accept_stream(&self.listener).await?;
        Ok(ControlConn {
            stream,
            expected_token: self.expected_token.clone(),
        })
    }
}

pub struct ControlConn<S = imp::Stream> {
    stream: S,
    expected_token: Option<String>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> ControlConn<S> {
    pub async fn read_request(&mut self) -> Result<ControlRequest> {
        tokio::time::timeout(
            IO_TIMEOUT,
            read_wire(&mut self.stream, self.expected_token.as_deref()),
        )
        .await
        .context("control request timed out")?
    }

    pub async fn write_response(&mut self, response: &ControlResponse) -> Result<()> {
        tokio::time::timeout(IO_TIMEOUT, write_json_line(&mut self.stream, response))
            .await
            .context("control response write timed out")?
    }
}

pub async fn try_send(
    state_dir: &Path,
    request: &ControlRequest,
) -> Result<Option<ControlResponse>> {
    let Some((mut stream, token)) = imp::connect_client(state_dir).await? else {
        return Ok(None);
    };
    let wire = WireRequest {
        token,
        request: request.clone(),
    };
    tokio::time::timeout(IO_TIMEOUT, write_json_line(&mut stream, &wire))
        .await
        .context("control request write timed out")??;
    let resp: ControlResponse = tokio::time::timeout(IO_TIMEOUT, read_json_line(&mut stream))
        .await
        .context("control response timed out")??;
    Ok(Some(resp))
}

async fn write_json_line<W: AsyncWrite + Unpin, T: Serialize>(
    stream: &mut W,
    value: &T,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() < MAX_LINE_BYTES, "control message too large");
    bytes.push(b'\n');
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

async fn read_json_line<R: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(
    stream: &mut R,
) -> Result<T> {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    let mut total = 0usize;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            break;
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            ensure!(total + pos < MAX_LINE_BYTES, "control message too large");
            line.extend_from_slice(&chunk[..pos]);
            reader.consume(pos + 1);
            break;
        }
        total += chunk.len();
        ensure!(total < MAX_LINE_BYTES, "control message too large");
        line.extend_from_slice(chunk);
        let n = chunk.len();
        reader.consume(n);
    }
    ensure!(!line.is_empty(), "empty control message");
    Ok(serde_json::from_slice(&line)?)
}

async fn read_wire<R: AsyncRead + Unpin>(
    stream: &mut R,
    expected_token: Option<&str>,
) -> Result<ControlRequest> {
    let wire: WireRequest = read_json_line(stream).await?;
    if let Some(expected) = expected_token {
        let got = wire.token.as_deref().unwrap_or("");
        ensure!(
            constant_time_eq(expected.as_bytes(), got.as_bytes()),
            "invalid control token"
        );
    }
    Ok(wire.request)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn control_roundtrip_and_duplicate_bind_rejection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(try_send(dir.path(), &ControlRequest::Status).await?.is_none());

        let server = ControlServer::bind(dir.path()).await?;
        assert!(
            ControlServer::bind(dir.path()).await.is_err(),
            "second daemon on the same state dir must be refused via daemon.lock"
        );

        let handle = tokio::spawn(async move {
            let mut conn = server.accept().await?;
            let req = conn.read_request().await?;
            assert!(matches!(req, ControlRequest::Sync));
            conn.write_response(&ControlResponse::Ok {
                message: "synced".into(),
            })
            .await?;
            drop(server);
            anyhow::Ok(())
        });

        let reply = try_send(dir.path(), &ControlRequest::Sync).await?;
        assert!(matches!(
            reply,
            Some(ControlResponse::Ok { message }) if message == "synced"
        ));
        handle.await??;

        // After server drops (releasing `daemon.lock`), a new bind succeeds cleanly.
        let rebound = ControlServer::bind(dir.path()).await?;
        drop(rebound);
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn stale_addr_file_without_lock_is_ignored() -> Result<()> {
        // Bind a foreign listener on loopback and write a stale control.addr pointing to it.
        let foreign = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = foreign.local_addr()?.port();
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("control.addr"),
            format!(r#"{{"port":{port},"token":"deadbeef"}}"#),
        )?;
        // Without `daemon.lock` held, `try_send` must return `Ok(None)` without contacting `foreign`,
        // and `ControlServer::bind` must succeed cleanly.
        assert!(try_send(dir.path(), &ControlRequest::Status).await?.is_none());
        let server = ControlServer::bind(dir.path()).await?;
        drop(server);
        drop(foreign);
        Ok(())
    }
}
