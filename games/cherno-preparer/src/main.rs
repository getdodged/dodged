//! The preparer of one native game (Dzmp originals), run in the sandbox.
//! `--dodged-context` replays the recipe of a bundle over the player's own
//! original files; `--build-bundle` is the author's side that writes it.

mod bundle;
mod decompression;
mod inputs;
mod paa;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bundle::build_bundle;
use inputs::{compute_pbo_key, xor_keystream, MmapView};
use paa::{build_terrain_dza, decode_paa_to_dztx};

/// The preparer's `context.json` (protocol §7.2, prepare ABI 1): the same
/// fields as `dodged_sdk_proto::context::PrepareContext`. Own types because
/// this crate is a workspace of its own and depends on no launcher crate;
/// samples — `store/spec/vectors/sdk/context.json`.
#[derive(Deserialize)]
struct AbiContext {
    schema: u32,
    inputs: Vec<AbiInput>,
    #[serde(rename = "outputDir")]
    output_dir: PathBuf,
}

#[derive(Deserialize)]
struct AbiInput {
    index: usize,
    #[allow(dead_code)]
    #[serde(rename = "sourceId")]
    source_id: String,
    path: String,
    size: u64,
    #[allow(dead_code)]
    blake3: String,
}

#[derive(Serialize, Deserialize)]
struct RecipeManifest {
    schema: u32,
    input_sizes: Vec<u64>,
    directories: Vec<String>,
    pbo_tasks: Vec<PboTask>,
    terrain_tasks: Vec<TerrainTask>,
    chunk_tasks: Vec<ChunkTask>,
}

#[derive(Serialize, Deserialize)]
enum PboOp {
    Raw,
    PaaDztx { first_mip: u8 },
}

#[derive(Serialize, Deserialize)]
struct PboTask {
    pbo_idx: u16,
    offset: u64,
    size: u32,
    op: PboOp,
    expected_size: u64,
    expected_blake3: [u8; 32],
    targets: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct TerrainTask {
    pbo_idx: u16,
    tiles_x: u32,
    tiles_z: u32,
    mip_count: u32,
    fmt_code: u32,
    tiles: Vec<(u64, u32)>,
    expected_size: u64,
    expected_blake3: [u8; 32],
    targets: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct ChunkItem {
    offset: u32,
    size: u32,
    expected_blake3: [u8; 32],
    targets: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct ChunkTask {
    chunk_idx: u32,
    file_name: String,
    uncompressed_size: u32,
    items: Vec<ChunkItem>,
}

fn write_targets(output_dir: &Path, bytes: &[u8], targets: &[String]) -> Result<()> {
    for rel in targets {
        let path = output_dir.join(rel);
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .with_context(|| format!("create output file {}", path.display()))?;
        f.write_all(bytes)?;
    }
    Ok(())
}

static PROGRESS_LOCK: AtomicBool = AtomicBool::new(false);

fn write_progress(temp_dir: &Path, completed: usize, total: usize) {
    if PROGRESS_LOCK
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let pct = if total > 0 {
        (completed * 100) / total
    } else {
        0
    };
    let doc = serde_json::json!({
        "phase": "placing",
        "label": format!("Сборка и размещение игровых ресурсов ({pct}%)"),
        "completed": completed,
        "total": total,
    });
    if let Ok(bytes) = serde_json::to_vec(&doc) {
        let tmp = temp_dir.join("progress.json.tmp");
        let dst = temp_dir.join("progress.json");
        if fs::write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, &dst);
        }
    }
    PROGRESS_LOCK.store(false, Ordering::Release);
}

fn run_prepare(context_path: &Path) -> Result<()> {
    let t0 = Instant::now();
    let ctx_bytes = fs::read(context_path)
        .with_context(|| format!("read ABI context {}", context_path.display()))?;
    let ctx: AbiContext = serde_json::from_slice(&ctx_bytes).context("parse ABI context")?;
    ensure!(
        ctx.schema == 1,
        "unsupported ABI context schema {}",
        ctx.schema
    );
    ensure!(ctx.output_dir.is_absolute(), "outputDir must be absolute");

    let temp_dir =
        PathBuf::from(std::env::var("DODGED_TEMP_DIR").context("missing DODGED_TEMP_DIR")?);
    let handles_str =
        std::env::var("DODGED_INPUT_HANDLES").context("missing DODGED_INPUT_HANDLES")?;
    let handle_nums: Vec<usize> = if handles_str.trim().is_empty() {
        Vec::new()
    } else {
        handles_str
            .split(';')
            .map(|s| s.trim().parse::<usize>().context("invalid handle integer"))
            .collect::<Result<Vec<_>>>()?
    };
    ensure!(
        handle_nums.len() == ctx.inputs.len(),
        "handle count ({}) != context input count ({})",
        handle_nums.len(),
        ctx.inputs.len()
    );

    let exe_dir = std::env::current_exe()?
        .parent()
        .context("missing exe parent")?
        .to_path_buf();
    let recipe_zst = fs::read(exe_dir.join("recipe.bin")).context("read recipe.bin")?;
    let recipe_json =
        zstd::decode_all(Cursor::new(&recipe_zst)).context("decompress recipe.bin")?;
    let recipe: RecipeManifest =
        serde_json::from_slice(&recipe_json).context("parse recipe.bin")?;
    ensure!(recipe.schema == 1, "unsupported recipe schema");
    ensure!(
        recipe.input_sizes.len() == ctx.inputs.len(),
        "recipe input count mismatch"
    );

    let mut mmaps = Vec::with_capacity(handle_nums.len());
    for (i, (&h, input)) in handle_nums.iter().zip(&ctx.inputs).enumerate() {
        ensure!(input.index == i, "input index out of order");
        ensure!(
            input.size == recipe.input_sizes[i],
            "input {} ({}) size mismatch",
            i,
            input.path
        );
        mmaps.push(MmapView::from_handle(h as _, input.size)?);
    }
    let pbo_key = compute_pbo_key(&mmaps);

    // Pre-create all target directories in outputDir
    for dir in &recipe.directories {
        fs::create_dir_all(ctx.output_dir.join(dir))?;
    }

    let total_units =
        recipe.pbo_tasks.len() + recipe.terrain_tasks.len() + recipe.chunk_tasks.len();
    let completed = AtomicUsize::new(0);
    write_progress(&temp_dir, 0, total_units);

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8)
        .clamp(4, 16);

    let pbo_next = AtomicUsize::new(0);
    let chunk_next = AtomicUsize::new(0);
    let terrain_next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);

    std::thread::scope(|scope| -> Result<()> {
        let mut threads = Vec::with_capacity(workers);
        for _ in 0..workers {
            threads.push(scope.spawn(|| -> Result<()> {
                let mut last_report = Instant::now();
                // 1. Terrain tasks first (512 MiB total, takes ~1.5s)
                loop {
                    if failed.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let idx = terrain_next.fetch_add(1, Ordering::Relaxed);
                    if idx >= recipe.terrain_tasks.len() {
                        break;
                    }
                    let task = &recipe.terrain_tasks[idx];
                    let bytes = build_terrain_dza(mmaps[task.pbo_idx as usize].as_slice(), task)?;
                    ensure!(
                        bytes.len() as u64 == task.expected_size
                            && blake3::hash(&bytes).as_bytes() == &task.expected_blake3,
                        "terrain task verification failed for {:?}",
                        task.targets.first()
                    );
                    write_targets(&ctx.output_dir, &bytes, &task.targets)?;
                    let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                    if last_report.elapsed() >= Duration::from_millis(400) {
                        write_progress(&temp_dir, done, total_units);
                        last_report = Instant::now();
                    }
                }

                // 2. Chunk tasks (Zstd solid blocks)
                loop {
                    if failed.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let idx = chunk_next.fetch_add(1, Ordering::Relaxed);
                    if idx >= recipe.chunk_tasks.len() {
                        break;
                    }
                    let task = &recipe.chunk_tasks[idx];
                    let mut raw = fs::read(exe_dir.join("chunks").join(&task.file_name))
                        .with_context(|| format!("read chunk {}", task.file_name))?;
                    xor_keystream(&pbo_key, task.chunk_idx, &mut raw);
                    let decompressed = zstd::decode_all(Cursor::new(&raw))
                        .with_context(|| format!("decompress chunk {}", task.file_name))?;
                    ensure!(
                        decompressed.len() == task.uncompressed_size as usize,
                        "chunk {} size mismatch",
                        task.file_name
                    );
                    for item in &task.items {
                        let start = item.offset as usize;
                        let end = start + item.size as usize;
                        let slice = &decompressed[start..end];
                        write_targets(&ctx.output_dir, slice, &item.targets)?;
                    }
                    let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                    if last_report.elapsed() >= Duration::from_millis(400) {
                        write_progress(&temp_dir, done, total_units);
                        last_report = Instant::now();
                    }
                }

                // 3. PBO tasks (OP_RAW_PBO + OP_PAA_DZTX)
                loop {
                    if failed.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let idx = pbo_next.fetch_add(1, Ordering::Relaxed);
                    if idx >= recipe.pbo_tasks.len() {
                        break;
                    }
                    let task = &recipe.pbo_tasks[idx];
                    let pbo_slice = mmaps[task.pbo_idx as usize].as_slice();
                    let start = task.offset as usize;
                    let end = start + task.size as usize;
                    ensure!(end <= pbo_slice.len(), "PBO slice out of bounds");
                    let entry_slice = &pbo_slice[start..end];
                    match task.op {
                        PboOp::Raw => {
                            write_targets(&ctx.output_dir, entry_slice, &task.targets)?;
                        }
                        PboOp::PaaDztx { first_mip } => {
                            let bytes = decode_paa_to_dztx(entry_slice, first_mip)?;
                            ensure!(
                                bytes.len() as u64 == task.expected_size,
                                "PAA DZTX size mismatch for {:?}",
                                task.targets.first()
                            );
                            write_targets(&ctx.output_dir, &bytes, &task.targets)?;
                        }
                    }
                    let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                    if last_report.elapsed() >= Duration::from_millis(400) {
                        write_progress(&temp_dir, done, total_units);
                        last_report = Instant::now();
                    }
                }
                Ok(())
            }));
        }
        for t in threads {
            match t.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    failed.store(true, Ordering::Release);
                    return Err(e);
                }
                Err(_) => {
                    failed.store(true, Ordering::Release);
                    bail!("prepare worker panicked");
                }
            }
        }
        Ok(())
    })?;

    write_progress(&temp_dir, total_units, total_units);
    println!(
        "Prepared {} tasks into {} in {:.2}s",
        total_units,
        ctx.output_dir.display(),
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--dodged-context" {
        return run_prepare(Path::new(&args[2]));
    }
    if args.len() >= 2 && args[1] == "--build-bundle" {
        let mut oa = None;
        let mut dzmp = None;
        let mut out = None;
        let mut bundle = None;
        let mut i = 2;
        while i + 1 < args.len() {
            match args[i].as_str() {
                "--original-assets" => oa = Some(PathBuf::from(&args[i + 1])),
                "--dzmp-root" => dzmp = Some(PathBuf::from(&args[i + 1])),
                "--out-root" => out = Some(PathBuf::from(&args[i + 1])),
                "--bundle-out" => bundle = Some(PathBuf::from(&args[i + 1])),
                other => bail!("unknown flag {other}"),
            }
            i += 2;
        }
        return build_bundle(
            &oa.context("missing --original-assets")?,
            &dzmp.context("missing --dzmp-root")?,
            &out.context("missing --out-root")?,
            &bundle.context("missing --bundle-out")?,
        );
    }
    bail!("usage: prepare.exe --dodged-context <context.json>")
}
