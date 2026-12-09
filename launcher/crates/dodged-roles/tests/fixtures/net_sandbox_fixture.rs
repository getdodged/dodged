//! Own synthetic network-role fixture. No game data, wallet or external pack.

use dodged_ipc::{read_frame, write_frame, Event, Message, Request};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufReader, Write},
    net::UdpSocket,
    path::Path,
    time::Duration,
};

/// The fixture speaks to its test in the one event of the role that
/// carries a text: the end of download 200, which no test starts.
fn acknowledge(message: &str) -> Result<(), String> {
    let mut output = io::stdout().lock();
    write_frame(
        &mut output,
        &Message::Event(Event::DownloadFailed {
            request_id: 200,
            hash: [0; 32],
            reason: message.into(),
        }),
    )
    .map_err(|error| error.to_string())?;
    output.flush().map_err(|error| error.to_string())
}

fn read_path<'a>(context: &'a serde_json::Value, name: &str) -> Result<&'a Path, String> {
    context[name]
        .as_str()
        .map(Path::new)
        .ok_or_else(|| format!("missing {name}"))
}

#[cfg(windows)]
fn assert_data_not_executable(path: &Path) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_EXECUTE;
    if OpenOptions::new()
        .access_mode(FILE_EXECUTE)
        .open(path)
        .is_ok()
    {
        return Err("data grants permit executable access".into());
    }
    Ok(())
}

fn check_private_and_owned(context: &serde_json::Value) -> Result<(), String> {
    for path in context["private"].as_array().ok_or("private paths")? {
        let path = path.as_str().ok_or("private path")?;
        if fs::read(path).is_ok() || OpenOptions::new().write(true).open(path).is_ok() {
            return Err("network role can access private sibling".into());
        }
    }
    for name in ["cache", "state", "temp"] {
        let path = read_path(context, name)?.join("owned.txt");
        fs::write(&path, b"own network fixture").map_err(|e| format!("write {name}: {e}"))?;
        if fs::read(&path).map_err(|e| e.to_string())? != b"own network fixture" {
            return Err("owned data mismatch".into());
        }
        #[cfg(windows)]
        assert_data_not_executable(&path)?;
    }
    let pack = read_path(context, "library")?.join("existing.pack");
    if fs::read(&pack).map_err(|e| format!("read library: {e}"))? != b"existing fixture" {
        return Err("library fixture mismatch".into());
    }
    if OpenOptions::new().write(true).open(&pack).is_ok() {
        return Err("library data writable".into());
    }
    #[cfg(windows)]
    assert_data_not_executable(&pack)?;
    if std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
        .arg("--unexpected-child")
        .spawn()
        .is_ok()
    {
        return Err("child process escaped job limit".into());
    }
    Ok(())
}

fn check_installed(context: &serde_json::Value) -> Result<(), String> {
    let pack = read_path(context, "installed")?;
    if fs::read(pack).map_err(|e| format!("read newly installed pack: {e}"))?
        != b"live handoff fixture"
    {
        return Err("installed fixture mismatch".into());
    }
    if OpenOptions::new().write(true).open(pack).is_ok() {
        return Err("newly installed pack is still writable by network role".into());
    }
    #[cfg(windows)]
    assert_data_not_executable(pack)?;
    if read_path(context, "library")?
        .join("removable.pack")
        .exists()
    {
        return Err("main could not remove shared pack".into());
    }
    Ok(())
}

// Explicit Internet capability smoke, independent of loopback exemptions.
// This sends an ordinary DNS query for example.com and checks the reply header.
// It is not a QUIC transfer, NAT benchmark or evidence of private-network access.
fn dns_smoke() -> Result<(), String> {
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("UDP bind: {e}"))?;
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    socket
        .connect("1.1.1.1:53")
        .map_err(|e| format!("Internet UDP connect: {e}"))?;
    let query =
        b"\x47\x50\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01";
    socket
        .send(query)
        .map_err(|e| format!("Internet UDP send: {e}"))?;
    let mut reply = [0u8; 4096];
    let bytes = socket
        .recv(&mut reply)
        .map_err(|e| format!("Internet UDP receive: {e}"))?;
    if bytes < 12 || reply[..2] != query[..2] || reply[2] & 0x80 == 0 || reply[3] & 0xf != 0 {
        return Err("invalid Internet DNS reply".into());
    }
    Ok(())
}

fn main() -> Result<(), String> {
    let context_path = std::env::args_os()
        .nth(1)
        .ok_or("missing own fixture context")?;
    let context: serde_json::Value = serde_json::from_slice(
        &fs::read(context_path).map_err(|e| format!("fixture context: {e}"))?,
    )
    .map_err(|e| e.to_string())?;
    let mut input = BufReader::new(io::stdin().lock());
    let mut writer = None;
    while let Some(message) = read_frame(&mut input).map_err(|e| format!("IPC read: {e}"))? {
        match message {
            Message::Request(Request::Start { .. }) => {
                check_private_and_owned(&context)?;
                let source = read_path(&context, "source")?;
                if source.exists() {
                    writer = Some(
                        OpenOptions::new()
                            .write(true)
                            .open(source)
                            .map_err(|e| format!("cache writer: {e}"))?,
                    );
                }
                acknowledge("fixture-ready")?;
            }
            Message::Request(Request::Download(_)) => {
                drop(writer.take());
                acknowledge("writer-closed")?;
            }
            Message::Request(Request::Validate { .. }) => {
                if OpenOptions::new()
                    .write(true)
                    .open(read_path(&context, "source")?)
                    .is_ok()
                {
                    return Err("writer reopened during main verification".into());
                }
                acknowledge("writer-denied")?;
            }
            Message::Request(Request::GameRunning(_)) => {
                check_installed(&context)?;
                acknowledge("handoff-readonly")?;
            }
            Message::Request(Request::SetMode(_)) => {
                dns_smoke()?;
                acknowledge("internet-udp-ok")?;
            }
            Message::Request(Request::SetLimits(_)) => std::process::exit(23),
            Message::Request(Request::Shutdown) => return Ok(()),
            _ => return Err("unexpected own-fixture request".into()),
        }
    }
    drop(writer);
    Ok(())
}
