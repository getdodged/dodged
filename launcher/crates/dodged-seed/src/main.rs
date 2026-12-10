//! Headless CLI and daemon for selective DODGED P2P seeding (`dodged-seed`).
//!
//! Manages a `PackStore` and public iroh/Mainline DHT node without a GUI or
//! wallet keys. Selective releases are added by `GameKey` / `dodged://` link
//! (auto-tracking on-chain updates via proven TON reads) or pinned directly by
//! `manifestHash` / staged locally from a packaged folder.

mod control;
mod daemon;
mod service;
mod state;
mod ton;

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use anyhow::{bail, ensure, Context, Result};
use dodged_net::{
    package, ObjectState, PackStore, PublicPorts, DEFAULT_PUBLIC_SLOTS, STAGING_DIR,
};
use dodged_sdk_proto::whoami::is_global_unicast;
use dodged_ton::lite::config::Network;

use control::{ControlRequest, ControlResponse};
use daemon::ServeConfig;
use service::ServiceMode;
use state::{
    decode_hex32, default_state_dir, parse_target, parse_wallet_id, ParsedTarget, PinEntry,
    RecordEntry, ReleaseProgress, SeedSnapshot, SeedState,
};

const HELP: &str = "\
dodged-seed — headless DODGED seeder CLI and daemon

USAGE:
  dodged-seed serve [OPTIONS]                      Run the foreground seeder daemon
  dodged-seed status [--state DIR] [--json]        Show daemon & network reachability status
  dodged-seed list [--state DIR] [--json]          List tracked records and pinned manifests
  dodged-seed add <TARGET> [OPTIONS]               Track a TON record (GameKey / dodged:// / TON addr)
  dodged-seed add --manifest <HEX> [OPTIONS]       Pin a manifestHash directly
  dodged-seed remove [--manifest] <TARGET> [OPTS]  Stop seeding & delete unreferenced packs
  dodged-seed sync [--state DIR] [--json]          Check TON for updates & retry downloads
  dodged-seed stage package <args...>              Stage a packaged release and seed it immediately
  dodged-seed stage list <args...>                 Stage a curator list and seed it immediately
  dodged-seed package-native <args...>             Pack a game folder into blocks/1 release files
  dodged-seed inventory-files <root> <paths>       List declared files for original-assets.json
  dodged-seed service [--mode cron|systemd] [--install] [SERVE OPTIONS]
                                                   Print or install a background service helper
  dodged-seed stop [--state DIR] [--json]          Gracefully stop the running daemon

COMMON OPTIONS:
  --state <DIR>             State directory (env: DODGED_SEED_STATE)
  --testnet                 Use TON testnet instead of mainnet (env: DODGED_SEED_NETWORK=testnet)
  --mainnet                 Use TON mainnet explicitly
  --json                    Machine-readable JSON output

SERVE OPTIONS:
  --quic-port <PORT>        Fixed public QUIC UDP port (env: DODGED_SEED_QUIC_PORT, 0 = auto)
  --dht-port <PORT>         Fixed public DHT/DGWHO1 UDP port (env: DODGED_SEED_DHT_PORT, 0 = auto)
  --slots <N>               Concurrent upload slots (env: DODGED_SEED_SLOTS, default: 32)
  --upload-limit <B/s>      Upload rate limit in bytes/sec (env: DODGED_SEED_UPLOAD_LIMIT, 0 = off)
  --download-limit <B/s>    Download rate limit in bytes/sec (env: DODGED_SEED_DOWNLOAD_LIMIT, 0 = off)
  --max-bytes <BYTES>       Disk quota for stored packs (env: DODGED_SEED_MAX_BYTES, e.g. 1T, 0 = unlimited)
  --wallet <TON_ADDR>       Optional public TON payout address for DGWHO1 (env: DODGED_SEED_WALLET)
  --sync-interval <SECS>    TON release sync interval in seconds (env: DODGED_SEED_SYNC_INTERVAL, default: 900)
  --liteservers <FILE>      Extra liteserver config JSON (env: DODGED_SEED_LITESERVERS)
  --dht-bootstrap <HOST:P>  Additional DHT bootstrap node (repeatable)
  --relay <URL>             Custom relay URL (repeatable; defaults to built-in relays)
";

const STAGE_PACKAGE_USAGE: &str = "usage: dodged-seed stage package <manifest.json> <content.json> <payload-root> [original-assets.json] [--source <source.json> <source-root>] [--image <file>]...";

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print!("{HELP}");
        return Ok(());
    };
    if matches!(cmd, "-h" | "--help" | "help") {
        print!("{HELP}");
        return Ok(());
    }
    let rest = &args[1..];
    if rest.iter().any(|arg| matches!(arg.as_str(), "-h" | "--help")) {
        print!("{HELP}");
        return Ok(());
    }
    match cmd {
        "serve" => {
            let cfg = parse_serve_config(rest)?;
            daemon::run(cfg).await
        }
        "status" => cmd_status(rest).await,
        "list" => cmd_list(rest).await,
        "add" => cmd_add(rest).await,
        "remove" | "rm" => cmd_remove(rest).await,
        "sync" => cmd_sync(rest).await,
        "stop" => cmd_stop(rest).await,
        "stage" => cmd_stage(rest).await,
        "service" => cmd_service(rest),
        "package-native" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&package::package_native(rest)?)?
            );
            Ok(())
        }
        "inventory-files" => {
            let [root, paths] = rest else {
                bail!("usage: dodged-seed inventory-files <root> <paths.json>");
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&package::inventory_files(
                    Path::new(root),
                    Path::new(paths),
                )?)?
            );
            Ok(())
        }
        other => bail!("unknown command {other:?}; run `dodged-seed --help`"),
    }
}

fn env_parse<T: FromStr>(name: &str) -> Result<Option<T>>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => Ok(Some(
            v.trim()
                .parse::<T>()
                .with_context(|| format!("parse {name}"))?,
        )),
        _ => Ok(None),
    }
}

fn env_network_opt() -> Result<Option<Network>> {
    match std::env::var("DODGED_SEED_NETWORK") {
        Ok(v) if v.trim().is_empty() => Ok(None),
        Ok(v) if v.trim().eq_ignore_ascii_case("testnet") || v.trim() == "-3" => {
            Ok(Some(Network::Testnet))
        }
        Ok(v) if v.trim().eq_ignore_ascii_case("mainnet") || v.trim() == "-239" => {
            Ok(Some(Network::Mainnet))
        }
        Ok(other) => bail!("invalid DODGED_SEED_NETWORK: {other:?}"),
        Err(_) => Ok(None),
    }
}

fn resolve_expected_network(
    cli: Option<Network>,
    target: Option<Network>,
) -> Result<Option<Network>> {
    if let (Some(a), Some(b)) = (cli, target) {
        ensure!(
            a == b,
            "target belongs to {} but flag specifies {}",
            b.name(),
            a.name()
        );
    }
    let env = env_network_opt()?;
    if cli.is_none() {
        if let (Some(t), Some(e)) = (target, env) {
            ensure!(
                t == e,
                "target belongs to {} but DODGED_SEED_NETWORK specifies {}",
                t.name(),
                e.name()
            );
        }
    }
    Ok(cli.or(target).or(env))
}

fn parse_serve_config(args: &[String]) -> Result<ServeConfig> {
    let mut state_dir = default_state_dir()?;
    let mut network = env_network_opt()?.unwrap_or(Network::Mainnet);
    let mut quic = env_parse::<u16>("DODGED_SEED_QUIC_PORT")?.unwrap_or(0);
    let mut dht = env_parse::<u16>("DODGED_SEED_DHT_PORT")?.unwrap_or(0);
    let mut slots = env_parse::<u16>("DODGED_SEED_SLOTS")?.unwrap_or(DEFAULT_PUBLIC_SLOTS);
    let mut upload_limit = env_parse::<u64>("DODGED_SEED_UPLOAD_LIMIT")?.unwrap_or(0);
    let mut download_limit = env_parse::<u64>("DODGED_SEED_DOWNLOAD_LIMIT")?.unwrap_or(0);
    let mut max_bytes = match std::env::var("DODGED_SEED_MAX_BYTES") {
        Ok(v) if !v.trim().is_empty() => {
            parse_size_bytes(&v).context("parse DODGED_SEED_MAX_BYTES")?
        }
        _ => 0,
    };
    let mut sync_secs = env_parse::<u64>("DODGED_SEED_SYNC_INTERVAL")?.unwrap_or(900);
    let mut raw_wallet = std::env::var("DODGED_SEED_WALLET")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let mut liteservers = std::env::var_os("DODGED_SEED_LITESERVERS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut dht_bootstrap = Vec::new();
    let mut relays = Vec::new();
    let mut mainline = true;

    let mut i = 0;
    while i < args.len() {
        let take = |i: &mut usize, flag: &str| -> Result<String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .with_context(|| format!("missing value for {flag}"))
        };
        match args[i].as_str() {
            "--state" => state_dir = PathBuf::from(take(&mut i, "--state")?),
            "--testnet" => network = Network::Testnet,
            "--mainnet" => network = Network::Mainnet,
            "--quic-port" => quic = take(&mut i, "--quic-port")?.parse().context("--quic-port")?,
            "--dht-port" => dht = take(&mut i, "--dht-port")?.parse().context("--dht-port")?,
            "--slots" => slots = take(&mut i, "--slots")?.parse().context("--slots")?,
            "--upload-limit" => {
                upload_limit = take(&mut i, "--upload-limit")?
                    .parse()
                    .context("--upload-limit")?
            }
            "--download-limit" => {
                download_limit = take(&mut i, "--download-limit")?
                    .parse()
                    .context("--download-limit")?
            }
            "--max-bytes" => {
                max_bytes = parse_size_bytes(&take(&mut i, "--max-bytes")?)
                    .context("--max-bytes")?
            }
            "--wallet" => raw_wallet = Some(take(&mut i, "--wallet")?),
            "--sync-interval" => {
                sync_secs = take(&mut i, "--sync-interval")?
                    .parse()
                    .context("--sync-interval")?
            }
            "--liteservers" => liteservers = Some(PathBuf::from(take(&mut i, "--liteservers")?)),
            "--dht-bootstrap" => dht_bootstrap.push(take(&mut i, "--dht-bootstrap")?),
            "--relay" => relays.push(take(&mut i, "--relay")?),
            "--no-mainline" => mainline = false,
            other => bail!("unknown serve flag: {other}"),
        }
        i += 1;
    }

    let tip_wallet = raw_wallet
        .as_deref()
        .map(|w| parse_wallet_id(w, network))
        .transpose()?;

    Ok(ServeConfig {
        state_dir,
        network,
        ports: PublicPorts { quic, dht },
        slots,
        upload_bytes_per_second: upload_limit,
        download_bytes_per_second: download_limit,
        max_bytes,
        tip_wallet,
        sync_interval: Duration::from_secs(sync_secs.max(30)),
        liteservers,
        dht_bootstrap,
        relays,
        mainline,
    })
}

/// Parses either raw bytes (`1073741824`) or suffixed sizes (`500G`, `1T`, `200GiB`, `512M`).
fn parse_size_bytes(input: &str) -> Result<u64> {
    let s = input.trim();
    if let Ok(n) = s.parse::<u64>() {
        return Ok(n);
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit())
        .context("invalid byte size")?;
    let value: u64 = s[..split].parse().context("invalid byte size number")?;
    let unit = s[split..].trim().to_ascii_lowercase();
    let mult: u64 = match unit.as_str() {
        "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        "t" | "tb" | "tib" => 1024 * 1024 * 1024 * 1024,
        _ => bail!("unknown size suffix {unit:?}"),
    };
    value.checked_mul(mult).context("byte size overflow")
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum FlagMode {
    Simple,
    Target,
    PassUnknown,
}

struct CommonOpts {
    state_dir: PathBuf,
    json: bool,
    network: Option<Network>,
    positional: Vec<String>,
    manifest_flag: bool,
}

fn parse_common_flags(args: &[String], mode: FlagMode) -> Result<CommonOpts> {
    let mut state_dir = default_state_dir()?;
    let mut json = false;
    let mut network = None;
    let mut manifest_flag = false;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--state" => {
                i += 1;
                state_dir = PathBuf::from(args.get(i).context("missing value for --state")?);
            }
            "--json" => json = true,
            "--testnet" => network = Some(Network::Testnet),
            "--mainnet" => network = Some(Network::Mainnet),
            "--manifest" if mode == FlagMode::Target => manifest_flag = true,
            other if mode != FlagMode::PassUnknown && other.starts_with("--") => {
                bail!("unknown flag: {other}")
            }
            other => positional.push(other.to_owned()),
        }
        i += 1;
    }
    Ok(CommonOpts {
        state_dir,
        json,
        network,
        positional,
        manifest_flag,
    })
}

async fn cmd_status(args: &[String]) -> Result<()> {
    let opts = parse_common_flags(args, FlagMode::Simple)?;
    let Some(resp) = control::try_send(&opts.state_dir, &ControlRequest::Status).await? else {
        bail!(
            "dodged-seed daemon is not running (state: {})",
            opts.state_dir.display()
        );
    };
    match resp {
        ControlResponse::Status { status } => {
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!("network:      {}", status.network);
                println!("state:        {}", status.state_dir);
                println!("endpoint_id:  {}", status.node.endpoint_id);
                println!("addrs:        {}", summarize_addrs(&status.node.addrs));
                println!(
                    "dht_addr:     {}",
                    status.node.dht_addr.as_deref().unwrap_or("-")
                );
                println!("reachability: {:?}", status.node.reachability);
                println!(
                    "dht_table:    v4={} v6={} announced={}",
                    status.node.dht_routing_v4,
                    status.node.dht_routing_v6,
                    status.node.dht_announced
                );
                println!(
                    "seeding:      records={} pins={} roots={} active_downloads={}",
                    status.tracked_records,
                    status.pinned_manifests,
                    status.node.announced_roots,
                    status.active_downloads
                );
                let quota = if status.max_bytes > 0 {
                    format!(" / {}", format_bytes(status.max_bytes))
                } else {
                    String::new()
                };
                println!(
                    "storage:      {} ({} objects){quota}",
                    format_bytes(status.stored_bytes),
                    status.node.objects
                );
                println!(
                    "traffic:      peers={} uploaded={}",
                    status.node.peers,
                    format_bytes(status.node.bytes_sent)
                );
                if let Some(wallet) = &status.node.tip_wallet {
                    println!("tip_wallet:   0:{wallet}");
                }
            }
            Ok(())
        }
        ControlResponse::Error { error } => bail!("{error}"),
        other => bail!("unexpected response: {other:?}"),
    }
}

async fn cmd_list(args: &[String]) -> Result<()> {
    let opts = parse_common_flags(args, FlagMode::Simple)?;
    let expected_net = resolve_expected_network(opts.network, None)?;
    let (snapshot, online) = match control::try_send(&opts.state_dir, &ControlRequest::List).await?
    {
        Some(ControlResponse::List { snapshot }) => {
            if let Some(net) = expected_net {
                ensure!(
                    snapshot.network == net.name(),
                    "daemon runs on {}, not {}",
                    snapshot.network,
                    net.name()
                );
            }
            (snapshot, true)
        }
        Some(ControlResponse::Error { error }) => bail!("{error}"),
        Some(other) => bail!("unexpected response: {other:?}"),
        None => {
            let state = SeedState::load(&opts.state_dir, expected_net)?;
            (state.snapshot(None), false)
        }
    };
    if opts.json {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
        return Ok(());
    }
    print_snapshot(&snapshot, online);
    Ok(())
}

fn print_snapshot(snapshot: &SeedSnapshot, online: bool) {
    println!(
        "network={} daemon={} objects={} total={}",
        snapshot.network,
        if online { "running" } else { "stopped" },
        snapshot.total_objects,
        format_bytes(snapshot.total_bytes),
    );
    if snapshot.records.is_empty() && snapshot.pins.is_empty() {
        println!("(nothing tracked)");
        return;
    }
    for r in &snapshot.records {
        println!(
            "record  {}  v{}  {:?}  {}/{}  ({} obj)  {:?}{}",
            r.game_key,
            r.release_id,
            r.progress.status,
            format_bytes(r.progress.bytes_done),
            format_bytes(r.progress.bytes_total),
            r.progress.object_count,
            r.progress.title,
            r.progress
                .last_error
                .as_deref()
                .map(|e| format!("  err={e}"))
                .unwrap_or_default(),
        );
    }
    for p in &snapshot.pins {
        println!(
            "pin     {}  {:?}  {}/{}  ({} obj)  {:?}{}",
            p.manifest,
            p.progress.status,
            format_bytes(p.progress.bytes_done),
            format_bytes(p.progress.bytes_total),
            p.progress.object_count,
            p.progress.title,
            p.progress
                .last_error
                .as_deref()
                .map(|e| format!("  err={e}"))
                .unwrap_or_default(),
        );
    }
}

async fn cmd_add(args: &[String]) -> Result<()> {
    let opts = parse_common_flags(args, FlagMode::Target)?;
    let [raw_target] = opts.positional.as_slice() else {
        bail!("usage: dodged-seed add [--manifest] <GameKey | dodged://... | manifestHash> [--state DIR]");
    };
    let (request, expected_net) = if opts.manifest_flag {
        let hash = decode_hex32(raw_target)?;
        let expected_net = resolve_expected_network(opts.network, None)?;
        (
            ControlRequest::AddPin {
                manifest: hex::encode(hash),
                network: expected_net.map(|n| n.name().to_owned()),
            },
            expected_net,
        )
    } else {
        let (game_key, target_net) = match parse_target(raw_target)? {
            ParsedTarget::Record { game_key, network } => (game_key, network),
            ParsedTarget::Hex(hash) => (hash, None),
        };
        let expected_net = resolve_expected_network(opts.network, target_net)?;
        (
            ControlRequest::AddRecord {
                game_key: hex::encode(game_key),
                network: expected_net.map(|n| n.name().to_owned()),
            },
            expected_net,
        )
    };

    if let Some(resp) = control::try_send(&opts.state_dir, &request).await? {
        return print_simple_response(resp, opts.json);
    }

    // Daemon not running: record intent in seeds.json so `serve` picks it up on start.
    let mut state = SeedState::load(&opts.state_dir, expected_net)?;
    let msg = match request {
        ControlRequest::AddRecord { game_key, .. } => {
            state.records.entry(game_key.clone()).or_insert(RecordEntry {
                game_key: game_key.clone(),
                release_id: 0,
                manifest: None,
                progress: ReleaseProgress::pending_now(),
            });
            format!("queued record {game_key} (daemon not running; start with `dodged-seed serve`)")
        }
        ControlRequest::AddPin { manifest, .. } => {
            state.pins.entry(manifest.clone()).or_insert(PinEntry {
                manifest: manifest.clone(),
                progress: ReleaseProgress::pending_now(),
            });
            format!("queued pin {manifest} (daemon not running; start with `dodged-seed serve`)")
        }
        _ => unreachable!(),
    };
    state.save(&opts.state_dir)?;
    print_simple_response(ControlResponse::Ok { message: msg }, opts.json)
}

async fn cmd_remove(args: &[String]) -> Result<()> {
    let opts = parse_common_flags(args, FlagMode::Target)?;
    let [raw_target] = opts.positional.as_slice() else {
        bail!("usage: dodged-seed remove [--manifest] <GameKey | dodged://... | manifestHash> [--state DIR]");
    };
    let (hash, target_net) = if opts.manifest_flag {
        (decode_hex32(raw_target)?, None)
    } else {
        match parse_target(raw_target)? {
            ParsedTarget::Record { game_key, network } => (game_key, network),
            ParsedTarget::Hex(hash) => (hash, None),
        }
    };
    let expected_net = resolve_expected_network(opts.network, target_net)?;
    let req = ControlRequest::Remove {
        target: hex::encode(hash),
        pin_only: opts.manifest_flag,
        network: expected_net.map(|n| n.name().to_owned()),
    };
    if let Some(resp) = control::try_send(&opts.state_dir, &req).await? {
        return print_simple_response(resp, opts.json);
    }

    // Offline removal: update seeds.json and GC unreferenced objects on disk.
    let mut state = SeedState::load(&opts.state_dir, expected_net)?;
    let removed_entries = state.remove_target(&hash, opts.manifest_flag);
    state.save(&opts.state_dir)?;
    let (removed_objects, freed_bytes) = if opts.state_dir.join("packs").is_dir() {
        let store = PackStore::open(opts.state_dir.join("packs"))?;
        state.gc(&store, &BTreeSet::new())
    } else {
        (0, 0)
    };
    let resp = ControlResponse::Removed {
        removed_entries,
        removed_objects,
        freed_bytes,
        message: format!(
            "removed {removed_entries} entry(ies) offline, GC'd {removed_objects} object(s) ({})",
            format_bytes(freed_bytes)
        ),
    };
    print_simple_response(resp, opts.json)
}

async fn cmd_sync(args: &[String]) -> Result<()> {
    let opts = parse_common_flags(args, FlagMode::Simple)?;
    let Some(resp) = control::try_send(&opts.state_dir, &ControlRequest::Sync).await? else {
        bail!(
            "dodged-seed daemon is not running (state: {})",
            opts.state_dir.display()
        );
    };
    print_simple_response(resp, opts.json)
}

async fn cmd_stop(args: &[String]) -> Result<()> {
    let opts = parse_common_flags(args, FlagMode::Simple)?;
    let resp = control::try_send(&opts.state_dir, &ControlRequest::Stop)
        .await?
        .unwrap_or_else(|| ControlResponse::Ok {
            message: "dodged-seed daemon is not running".to_owned(),
        });
    print_simple_response(resp, opts.json)
}

async fn cmd_stage(args: &[String]) -> Result<()> {
    let opts = parse_common_flags(args, FlagMode::PassUnknown)?;
    let expected_net = resolve_expected_network(opts.network, None)?;
    let Some((kind, rest)) = opts.positional.split_first() else {
        bail!("usage: dodged-seed stage <package|list> <manifest.json> ... [--state DIR]");
    };
    if !matches!(
        kind.as_str(),
        "package" | "stage-package" | "list" | "stage-list"
    ) {
        bail!("unknown stage kind {kind:?}: expected `package` or `list`");
    }

    std::fs::create_dir_all(&opts.state_dir)?;
    let packs_root = opts.state_dir.join("packs");

    // Probe daemon liveness via lightweight `Status` (never `List`).
    let live_status = match control::try_send(&opts.state_dir, &ControlRequest::Status).await? {
        Some(ControlResponse::Status { status }) => Some(status),
        Some(ControlResponse::Error { error }) => bail!("{error}"),
        Some(other) => bail!("unexpected response: {other:?}"),
        None => None,
    };

    if let Some(status) = live_status {
        if let Some(net) = expected_net {
            ensure!(
                status.network == net.name(),
                "daemon runs on {}, not {}",
                status.network,
                net.name()
            );
        }
        let staging_dir = packs_root.join(STAGING_DIR);
        // Clean any leftover files from prior interrupted staging runs before staging.
        daemon::clean_staging_dir(&staging_dir);
        std::fs::create_dir_all(&staging_dir)?;
        let staged = (|| -> Result<(String, Vec<(String, u64)>)> {
            let staging_store = PackStore::open(&staging_dir)?;
            let manifest_hash = stage_into(&staging_store, kind, rest)?;
            let objects: Vec<(String, u64)> = staging_store
                .objects()
                .into_iter()
                .filter_map(|id| {
                    let st = staging_store.status(id).ok()?;
                    (st.state == ObjectState::Complete).then(|| (id.hex(), st.size))
                })
                .collect();
            Ok((hex::encode(manifest_hash), objects))
        })();
        let (manifest_hex, objects) = match staged {
            Ok(ok) => ok,
            Err(error) => {
                daemon::clean_staging_dir(&staging_dir);
                return Err(error);
            }
        };
        let resp = control::try_send(
            &opts.state_dir,
            &ControlRequest::Adopt {
                manifest: manifest_hex,
                objects,
                network: expected_net.map(|n| n.name().to_owned()),
            },
        )
        .await;
        daemon::clean_staging_dir(&staging_dir);
        let resp = resp?.context("daemon closed during adopt")?;
        return print_simple_response(resp, opts.json);
    }

    // Offline stage: validate seeds.json network upfront before touching PackStore.
    let mut state = SeedState::load(&opts.state_dir, expected_net)?;
    let store = PackStore::open(&packs_root)?;
    let manifest_hash = stage_into(&store, kind, rest)?;
    let (title, objects) = match daemon::inspect_complete_manifest(&store, manifest_hash) {
        Ok(ok) => ok,
        Err(error) => {
            let _ = state.gc(&store, &BTreeSet::new());
            return Err(error);
        }
    };
    let manifest_hex = hex::encode(manifest_hash);
    let progress = ReleaseProgress::seeding_now(title.clone(), objects);
    let total_bytes = progress.bytes_total;
    state.pins.insert(
        manifest_hex.clone(),
        PinEntry {
            manifest: manifest_hex.clone(),
            progress,
        },
    );
    state.save(&opts.state_dir)?;
    print_simple_response(
        ControlResponse::Ok {
            message: format!(
                "staged {manifest_hex} ({title:?}, {}); start `dodged-seed serve` to announce",
                format_bytes(total_bytes)
            ),
        },
        opts.json,
    )
}

/// Calls `package::stage_package` / `package::stage_list` directly without
/// printing to stdout so `stage --json` emits exactly one JSON object.
fn stage_into(store: &PackStore, kind: &str, rest: &[String]) -> Result<[u8; 32]> {
    match kind {
        "list" | "stage-list" => {
            let [manifest, list, images @ ..] = rest else {
                bail!("usage: dodged-seed stage list <manifest.json> <list.json> [image...]");
            };
            let manifest_bytes = std::fs::read(manifest)
                .with_context(|| format!("read manifest {manifest}"))?;
            let list_bytes =
                std::fs::read(list).with_context(|| format!("read list {list}"))?;
            let mut objects = Vec::with_capacity(images.len());
            for img_path in images {
                let bytes = read_picture(Path::new(img_path))?;
                objects.push(bytes);
            }
            let (hash, _) = package::stage_list(store, &manifest_bytes, &list_bytes, &objects)?;
            Ok(*hash.as_bytes())
        }
        "package" | "stage-package" => {
            let [manifest, content, root, tail @ ..] = rest else {
                bail!("{STAGE_PACKAGE_USAGE}");
            };
            let first_img = tail.iter().position(|arg| arg == "--image");
            let (tail, images_raw) = tail.split_at(first_img.unwrap_or(tail.len()));
            let images = images_raw
                .chunks(2)
                .map(|pair| match pair {
                    [flag, image] if flag == "--image" => Ok(PathBuf::from(image)),
                    _ => Err(anyhow::anyhow!("{STAGE_PACKAGE_USAGE}")),
                })
                .collect::<Result<Vec<_>>>()?;
            let (assets, source) = match tail {
                [] => (None, None),
                [assets] => (Some(assets), None),
                [flag, listing, folder] if flag == "--source" => (None, Some((listing, folder))),
                [assets, flag, listing, folder] if flag == "--source" => {
                    (Some(assets), Some((listing, folder)))
                }
                _ => bail!("{STAGE_PACKAGE_USAGE}"),
            };
            let (hash, _) = package::stage_package(
                store,
                Path::new(manifest),
                Path::new(content),
                Path::new(root),
                assets.map(Path::new),
                source.map(|(listing, folder)| (Path::new(listing), Path::new(folder))),
                &images,
            )?;
            Ok(*hash.as_bytes())
        }
        other => bail!("unknown stage kind {other:?}"),
    }
}

fn read_picture(path: &Path) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    ensure!(
        meta.len() <= dodged_package::MAX_IMAGE_BYTES,
        "{} exceeds maximum image size",
        path.display()
    );
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    ensure!(
        dodged_package::image_type(&bytes).is_some(),
        "{} is not a supported still PNG, JPEG or WebP image",
        path.display()
    );
    Ok(bytes)
}

fn absolutize_path(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()
            .context("resolve current working directory")?
            .join(path))
    }
}

fn cmd_service(args: &[String]) -> Result<()> {
    let mut mode = ServiceMode::Cron;
    let mut install = false;
    let mut json = false;
    let mut serve_args = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" => {
                i += 1;
                let value = args.get(i).context("missing value for --mode")?;
                mode = match value.as_str() {
                    "cron" => ServiceMode::Cron,
                    "systemd" => ServiceMode::Systemd,
                    other => bail!("unknown service mode {other:?}: expected `cron` or `systemd`"),
                };
            }
            "--install" => install = true,
            "--json" => json = true,
            other => serve_args.push(other.to_owned()),
        }
        i += 1;
    }

    // Parse & validate CLI + active DODGED_SEED_* env config upfront, absolutize
    // paths so cron/systemd do not depend on cwd, and emit canonical args.
    let mut cfg = parse_serve_config(&serve_args)?;
    cfg.state_dir = absolutize_path(&cfg.state_dir)?;
    if let Some(path) = cfg.liteservers.take() {
        cfg.liteservers = Some(absolutize_path(&path)?);
    }
    let canonical_args = cfg.to_cli_args();
    let output = service::run_service_command(mode, install, &cfg.state_dir, &canonical_args)?;
    if json {
        print_simple_response(ControlResponse::Ok { message: output }, true)
    } else {
        println!("{output}");
        Ok(())
    }
}

fn print_simple_response(resp: ControlResponse, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        if let ControlResponse::Error { error } = resp {
            bail!("{error}");
        }
        return Ok(());
    }
    match resp {
        ControlResponse::Ok { message } | ControlResponse::Removed { message, .. } => {
            println!("{message}");
            Ok(())
        }
        ControlResponse::Error { error } => bail!("{error}"),
        other => {
            println!("{}", serde_json::to_string_pretty(&other)?);
            Ok(())
        }
    }
}

pub(crate) fn summarize_addrs(addrs: &[String]) -> String {
    if addrs.is_empty() {
        return "-".into();
    }
    let mut public = Vec::new();
    let mut local = Vec::new();
    for raw in addrs {
        let is_public = raw
            .parse::<std::net::SocketAddr>()
            .map(|addr| is_global_unicast(addr.ip()))
            .unwrap_or(false);
        if is_public {
            public.push(raw.as_str());
        } else {
            local.push(raw.as_str());
        }
    }
    if !public.is_empty() {
        let head = public.join(", ");
        if local.is_empty() {
            head
        } else {
            format!("{head} (+{} local)", local.len())
        }
    } else if local.len() <= 4 {
        local.join(", ")
    } else {
        format!("{} (+{} more)", local[..4].join(", "), local.len() - 4)
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_and_raw_byte_sizes() -> Result<()> {
        assert_eq!(parse_size_bytes("0")?, 0);
        assert_eq!(parse_size_bytes("4096")?, 4096);
        assert_eq!(parse_size_bytes("512M")?, 512 * 1024 * 1024);
        assert_eq!(parse_size_bytes("200GiB")?, 200 * 1024 * 1024 * 1024);
        assert_eq!(parse_size_bytes("2T")?, 2 * 1024 * 1024 * 1024 * 1024);
        assert!(parse_size_bytes("10X").is_err());
        Ok(())
    }

    #[test]
    fn summarizes_public_addresses_ahead_of_local_interfaces() {
        let mixed = vec![
            "10.0.0.1:41500".into(),
            "198.18.0.1:41500".into(),
            "[2001:db8::1]:41500".into(),
            "93.184.216.34:41500".into(),
        ];
        assert_eq!(summarize_addrs(&mixed), "93.184.216.34:41500 (+3 local)");
        let local_only: Vec<String> = (1..=6).map(|n| format!("10.0.0.{n}:41500")).collect();
        assert_eq!(
            summarize_addrs(&local_only),
            "10.0.0.1:41500, 10.0.0.2:41500, 10.0.0.3:41500, 10.0.0.4:41500 (+2 more)"
        );
    }

    #[test]
    fn serve_config_round_trips_through_cli_args() -> Result<()> {
        let wallet = [0x33u8; 32];
        let wallet_raw = format!("0:{}", hex::encode(wallet));
        let args = vec![
            "--state".into(),
            "/var/lib/dodged-seed".into(),
            "--testnet".into(),
            "--quic-port".into(),
            "41500".into(),
            "--dht-port".into(),
            "41501".into(),
            "--slots".into(),
            "12".into(),
            "--upload-limit".into(),
            "1048576".into(),
            "--download-limit".into(),
            "2097152".into(),
            "--max-bytes".into(),
            "500G".into(),
            "--wallet".into(),
            wallet_raw,
            "--sync-interval".into(),
            "300".into(),
            "--liteservers".into(),
            "/etc/dodged/liteservers.json".into(),
            "--dht-bootstrap".into(),
            "127.0.0.1:6881".into(),
            "--relay".into(),
            "https://relay.example/".into(),
            "--no-mainline".into(),
        ];
        let parsed = parse_serve_config(&args)?;
        let rendered = parsed.to_cli_args();
        let reparsed = parse_serve_config(&rendered)?;
        assert_eq!(reparsed.state_dir, parsed.state_dir);
        assert_eq!(reparsed.network, Network::Testnet);
        assert_eq!(reparsed.ports.quic, 41500);
        assert_eq!(reparsed.ports.dht, 41501);
        assert_eq!(reparsed.slots, 12);
        assert_eq!(reparsed.upload_bytes_per_second, 1_048_576);
        assert_eq!(reparsed.download_bytes_per_second, 2_097_152);
        assert_eq!(reparsed.max_bytes, 500 * 1024 * 1024 * 1024);
        assert_eq!(reparsed.tip_wallet, Some(wallet));
        assert_eq!(reparsed.sync_interval, Duration::from_secs(300));
        assert_eq!(reparsed.liteservers, parsed.liteservers);
        assert_eq!(reparsed.dht_bootstrap, parsed.dht_bootstrap);
        assert_eq!(reparsed.relays, parsed.relays);
        assert!(!reparsed.mainline);
        Ok(())
    }
}
