//! The blocking work of a command and its error as the window gets it: the
//! one place of both. A command passes its arguments here and answers what
//! comes back; the interface thread and the async runtime never read a disk
//! or wait for the network.

use std::fmt::Display;
use std::sync::OnceLock;
use std::time::Duration;

/// Random delay in `0..=max_secs` to spread background passes and avoid
/// synchronized bursts against public TON liteservers.
pub(crate) fn jitter(max_secs: u64) -> Duration {
    if max_secs == 0 {
        return Duration::ZERO;
    }
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    let span = u128::from(max_secs) + 1;
    Duration::from_secs((u128::from(u64::from_le_bytes(b)) % span) as u64)
}

/// Shared blocking HTTPS client (TLS via rustls, no proxy env overrides):
/// avoids re-creating a Tokio runtime thread, pool and root store per call.
pub(crate) fn http() -> anyhow::Result<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .https_only(true)
                .no_proxy()
                .user_agent("dodged-launcher")
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))
}

/// Blocking HTTPS client that refuses HTTP redirects: used for signed-BoC POST
/// gateways so a 307/308 can never forward a transaction + client IP to another host.
pub(crate) fn http_no_redirect() -> anyhow::Result<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .https_only(true)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("dodged-launcher")
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))
}

/// An error as the window shows it: its whole chain in one line (an
/// `anyhow::Error` with its causes, a text as it is).
pub(crate) fn text(error: impl Display) -> String {
    format!("{error:#}")
}

/// Runs the blocking `work` of a command on the pool of blocking threads and
/// answers its result, the error as [`text`]. A work that panicked is an
/// error the player can read, not the name of a lock or of a thread.
pub(crate) async fn blocking<T, E>(
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, String>
where
    T: Send + 'static,
    E: Display + Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(result) => result.map_err(text),
        Err(error) => {
            eprintln!("command work: {error}");
            Err("Действие прервано внутренней ошибкой лаунчера. Повторите его; если не помогло, перезапустите DODGED.".to_owned())
        }
    }
}
