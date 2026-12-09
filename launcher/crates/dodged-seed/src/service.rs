//! Portable Linux/Unix service setup helpers: prints or installs either a
//! user `systemd` unit or a rootless `crontab` watchdog using `flock`.

use std::path::Path;

use anyhow::{ensure, Context, Result};
#[cfg(not(unix))]
use anyhow::bail;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceMode {
    Cron,
    Systemd,
}

fn validate_arg(value: &str) -> Result<()> {
    ensure!(
        !value.chars().any(|c| c.is_control()),
        "service argument contains control character or newline: {value:?}"
    );
    Ok(())
}

/// Shell-safe single-quoted argument for POSIX `/bin/sh` inside `crontab(5)`:
/// rejects control characters/newlines and escapes `%` as `\%` (cron treats
/// unescaped `%` as a newline even inside single quotes).
fn cron_quote(value: &str) -> Result<String> {
    validate_arg(value)?;
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        match ch {
            '\'' => out.push_str("'\\''"),
            '%' => out.push_str("\\%"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    Ok(out)
}

/// Double-quoted argument for systemd `ExecStart=` (`systemd.syntax(7)`):
/// rejects control characters/newlines and escapes `\`, `"`, `%` (`%%`), and `$` (`$$`).
fn systemd_quote(value: &str) -> Result<String> {
    validate_arg(value)?;
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            '$' => out.push_str("$$"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    Ok(out)
}

/// Stable per-state-dir comment tag so multiple `dodged-seed` instances
/// (e.g. mainnet + testnet) can coexist in one crontab without overwriting each other.
pub fn cron_tag(state_dir: &Path) -> String {
    let normalized = state_dir.to_string_lossy().replace('\\', "/");
    let normalized = normalized.trim_end_matches('/');
    let hash = blake3::hash(normalized.as_bytes()).to_hex();
    format!("# dodged-seed:{}", &hash[..12])
}

/// Renders a standard `systemd --user` unit file for `dodged-seed serve`.
pub fn render_systemd_unit(exe: &Path, serve_args: &[String]) -> Result<String> {
    let mut cmd = vec![systemd_quote(&exe.to_string_lossy())?, "serve".to_owned()];
    for arg in serve_args {
        cmd.push(systemd_quote(arg)?);
    }
    Ok(format!(
        "[Unit]\n\
         Description=DODGED headless seeder\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={}\n\
         Restart=on-failure\n\
         RestartSec=10\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        cmd.join(" ")
    ))
}

/// Renders a portable rootless `crontab` line using `flock -n -E 0` that starts
/// `dodged-seed serve` if it is not already running (checked every 5 minutes).
pub fn render_cron_line(exe: &Path, state_dir: &Path, serve_args: &[String]) -> Result<String> {
    let raw_state = state_dir.to_string_lossy();
    validate_arg(&raw_state)?;
    let base = raw_state.replace('\\', "/");
    let base = base.trim_end_matches('/');
    let lock = format!("{base}/serve.lock");
    let log = format!("{base}/daemon.log");
    let mut cmd = vec![cron_quote(&exe.to_string_lossy())?, "serve".to_owned()];
    for arg in serve_args {
        cmd.push(cron_quote(arg)?);
    }
    let tag = cron_tag(state_dir);
    Ok(format!(
        "*/5 * * * * flock -n -E 0 {} {} >> {} 2>&1 {}",
        cron_quote(&lock)?,
        cmd.join(" "),
        cron_quote(&log)?,
        tag,
    ))
}

/// Installs the generated unit or crontab entry on Unix; prints guidance on non-Unix.
pub fn run_service_command(
    mode: ServiceMode,
    install: bool,
    state_dir: &Path,
    serve_args: &[String],
) -> Result<String> {
    let exe = std::env::current_exe().context("resolve current executable path")?;
    let rendered = match mode {
        ServiceMode::Systemd => render_systemd_unit(&exe, serve_args)?,
        ServiceMode::Cron => render_cron_line(&exe, state_dir, serve_args)?,
    };
    if !install {
        return Ok(rendered);
    }
    #[cfg(not(unix))]
    {
        let _ = rendered;
        bail!("--install is only supported on Unix systems; omit --install to print the template");
    }
    #[cfg(unix)]
    {
        std::fs::create_dir_all(state_dir)?;
        match mode {
            ServiceMode::Systemd => {
                let home = std::env::var_os("HOME").context("HOME is not set")?;
                let dir = Path::new(&home).join(".config/systemd/user");
                std::fs::create_dir_all(&dir)?;
                let unit_path = dir.join("dodged-seed.service");
                dodged_package::replace_file(&unit_path, rendered.as_bytes())?;
                Ok(format!(
                    "Installed {}\nEnable with: systemctl --user daemon-reload && systemctl --user enable --now dodged-seed.service",
                    unit_path.display()
                ))
            }
            ServiceMode::Cron => {
                use std::io::Write;
                use std::process::{Command, Stdio};
                let tag = cron_tag(state_dir);
                let existing = Command::new("crontab")
                    .arg("-l")
                    .output()
                    .context("run crontab -l")?;
                let mut lines: Vec<String> = if existing.status.success() {
                    String::from_utf8_lossy(&existing.stdout)
                        .lines()
                        .filter(|line| {
                            let trimmed = line.trim_end();
                            !trimmed.ends_with(&tag) && !trimmed.ends_with("# dodged-seed")
                        })
                        .map(str::to_owned)
                        .collect()
                } else {
                    let stderr = String::from_utf8_lossy(&existing.stderr);
                    ensure!(
                        stderr.to_ascii_lowercase().contains("no crontab"),
                        "crontab -l failed ({}): {}",
                        existing.status,
                        stderr.trim()
                    );
                    Vec::new()
                };
                lines.push(rendered.clone());
                let body = format!("{}\n", lines.join("\n"));
                let mut child = Command::new("crontab")
                    .arg("-")
                    .stdin(Stdio::piped())
                    .spawn()
                    .context("spawn crontab")?;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(body.as_bytes())?;
                }
                let status = child.wait()?;
                ensure!(status.success(), "crontab exited with {status}");
                Ok(format!("Installed crontab entry:\n{rendered}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_escaped_systemd_and_cron_configs() -> Result<()> {
        let exe = Path::new("/home/user/bin/dodged-seed");
        let state = Path::new("/home/user/.dodged-seed");
        let args = vec![
            "--state".to_owned(),
            "/home/user/.dodged-seed".to_owned(),
            "--quic-port".to_owned(),
            "41500".to_owned(),
        ];
        let unit = render_systemd_unit(exe, &args)?;
        assert!(unit.contains("ExecStart=\"/home/user/bin/dodged-seed\" serve \"--state\""));
        assert!(unit.contains("Restart=on-failure"));

        let cron = render_cron_line(exe, state, &args)?;
        assert!(cron.starts_with("*/5 * * * * flock -n -E 0 '/home/user/.dodged-seed/serve.lock'"));
        assert!(cron.ends_with(&cron_tag(state)));

        // Different state dirs get distinct cron tags so multiple instances coexist.
        let state_b = Path::new("/home/user/.dodged-seed-testnet");
        assert_ne!(cron_tag(state), cron_tag(state_b));

        // Escaping special characters in cron (%) and systemd (%, $, \, ").
        let special = vec![
            "--relay".to_owned(),
            "https://relay.example/a%20$HOME\\q\"x".to_owned(),
        ];
        let unit_special = render_systemd_unit(exe, &special)?;
        assert!(unit_special.contains("\"https://relay.example/a%%20$$HOME\\\\q\\\"x\""));
        let cron_special = render_cron_line(exe, state, &special)?;
        assert!(cron_special.contains("'https://relay.example/a\\%20$HOME\\q\"x'"));

        // Control characters / newlines are rejected.
        assert!(render_systemd_unit(exe, &["bad\narg".to_owned()]).is_err());
        assert!(render_cron_line(exe, state, &["bad\rarg".to_owned()]).is_err());
        assert!(render_cron_line(exe, Path::new("/tmp/a\nb"), &args).is_err());
        Ok(())
    }
}
