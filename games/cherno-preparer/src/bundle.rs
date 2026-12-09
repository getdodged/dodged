//! Authoring mode (`--build-bundle`): reads the PBO tables of an installed
//! original, matches them with the declared outputs and writes the recipe
//! and the chunks of a bundle. The prepare mode replays that recipe.

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use super::inputs::{compute_pbo_key, xor_keystream, MmapView};
use super::paa::{build_terrain_dza, decode_paa_to_dztx};
use super::{ChunkItem, ChunkTask, PboOp, PboTask, RecipeManifest, TerrainTask};

// ---------------- Authoring Mode (--build-bundle) ----------------

fn read_asciiz(data: &[u8], pos: &mut usize) -> Result<String> {
    let start = *pos;
    while *pos < data.len() && data[*pos] != 0 {
        *pos += 1;
    }
    ensure!(*pos < data.len(), "unterminated PBO header string");
    let s = String::from_utf8_lossy(&data[start..*pos]).into_owned();
    *pos += 1;
    Ok(s)
}

#[derive(Clone)]
struct PboEntryLoc {
    pbo_idx: u16,
    name: String,
    offset: u64,
    size: u32,
}

fn parse_pbo_entries(pbo_idx: u16, data: &[u8]) -> Result<(String, Vec<PboEntryLoc>)> {
    let mut pos = 0usize;
    let mut prefix = String::new();
    let mut headers = Vec::new();
    loop {
        let name = read_asciiz(data, &mut pos)?;
        ensure!(pos + 20 <= data.len(), "truncated PBO entry header");
        let mime = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        let size = u32::from_le_bytes(data[pos + 16..pos + 20].try_into().unwrap());
        pos += 20;
        if name.is_empty() && mime == 0x5665_7273 {
            loop {
                let k = read_asciiz(data, &mut pos)?;
                if k.is_empty() {
                    break;
                }
                let v = read_asciiz(data, &mut pos)?;
                if k.eq_ignore_ascii_case("prefix") {
                    prefix = v;
                }
            }
            continue;
        }
        if name.is_empty() && mime == 0 {
            break;
        }
        headers.push((name, mime, size));
    }
    let mut offset = pos as u64;
    let mut entries = Vec::with_capacity(headers.len());
    for (name, mime, size) in headers {
        if mime == 0 {
            entries.push(PboEntryLoc {
                pbo_idx,
                name: name.to_ascii_lowercase().replace('/', "\\"),
                offset,
                size,
            });
        }
        offset += size as u64;
    }
    Ok((prefix.to_ascii_lowercase().replace('/', "\\"), entries))
}

#[derive(Deserialize)]
struct OrigAssetsDoc {
    sources: Vec<OrigSource>,
    outputs: Vec<OrigOutput>,
}

#[derive(Deserialize)]
struct OrigSource {
    id: String,
    variants: Vec<OrigVariant>,
}

#[derive(Deserialize)]
struct OrigVariant {
    files: Vec<OrigOutput>,
}

#[derive(Deserialize)]
struct OrigOutput {
    path: String,
    size: u64,
    blake3: String,
}

fn decode_hex32(s: &str) -> Result<[u8; 32]> {
    let bytes = hex::decode(s)?;
    ensure!(bytes.len() == 32, "expected 32-byte hex hash");
    Ok(bytes.try_into().unwrap())
}

pub(super) fn build_bundle(
    original_assets_path: &Path,
    dzmp_root: &Path,
    out_root: &Path,
    bundle_out: &Path,
) -> Result<()> {
    let t0 = Instant::now();
    let oa_bytes = fs::read(original_assets_path)?;
    let oa: OrigAssetsDoc = serde_json::from_slice(&oa_bytes)?;
    let dzmp_source = oa
        .sources
        .iter()
        .find(|s| s.id == "dzmp")
        .context("missing dzmp source")?;
    let live_files = &dzmp_source.variants[0].files;

    println!(
        "Mapping {} Dzmp PBOs from {}...",
        live_files.len(),
        dzmp_root.display()
    );
    let mut files = Vec::with_capacity(live_files.len());
    let mut mmaps = Vec::with_capacity(live_files.len());
    let mut input_sizes = Vec::with_capacity(live_files.len());
    for item in live_files {
        let p = dzmp_root.join(item.path.replace('/', "\\"));
        let f = File::open(&p).with_context(|| format!("open {}", p.display()))?;
        let mmap = MmapView::from_file(&f, item.size)?;
        files.push(f);
        mmaps.push(mmap);
        input_sizes.push(item.size);
    }
    let pbo_key = compute_pbo_key(&mmaps);

    // Group outputs by blake3 hash
    let mut directories = BTreeSet::new();
    let mut groups: HashMap<[u8; 32], (u64, Vec<String>)> = HashMap::new();
    for out in &oa.outputs {
        if let Some((parent, _)) = out.path.rsplit_once('/') {
            directories.insert(parent.to_string());
        }
        let hash = decode_hex32(&out.blake3)?;
        let entry = groups.entry(hash).or_insert_with(|| (out.size, Vec::new()));
        entry.1.push(out.path.clone());
    }
    println!(
        "Total outputs: {}, unique blake3 objects: {}, directories: {}",
        oa.outputs.len(),
        groups.len(),
        directories.len()
    );

    // Index all .ogg and .paa entries across the 126 PBOs
    let mut ogg_entries = Vec::new();
    let mut paa_entries = Vec::new();
    let mut cherno_data_pbo_idx = None;
    let mut sat_tiles = Vec::new();
    let mut mask_tiles = Vec::new();

    for (idx, (item, mmap)) in live_files.iter().zip(&mmaps).enumerate() {
        if !item.path.to_ascii_lowercase().ends_with(".pbo") {
            continue;
        }
        let is_world_data = item
            .path
            .eq_ignore_ascii_case("Addons/worlds_chernoplus_data.pbo");
        if is_world_data {
            cherno_data_pbo_idx = Some(idx as u16);
        }
        let (_prefix, entries) = parse_pbo_entries(idx as u16, mmap.as_slice())?;
        for e in entries {
            if e.name.ends_with(".ogg") {
                ogg_entries.push(e);
            } else if e.name.ends_with(".paa") {
                if is_world_data && e.name.starts_with("layers\\") {
                    let rest = &e.name["layers\\".len()..];
                    if let Some(parts) = rest.strip_prefix("s_") {
                        if let Some(nums) = parts.strip_suffix("_lco.paa") {
                            if let Some((a_s, b_s)) = nums.split_once('_') {
                                if let (Ok(a), Ok(b)) = (a_s.parse::<u32>(), b_s.parse::<u32>()) {
                                    sat_tiles.push((a, b, e.offset, e.size));
                                    continue;
                                }
                            }
                        }
                    } else if let Some(parts) = rest.strip_prefix("m_") {
                        if let Some(nums) = parts.strip_suffix("_lca.paa") {
                            if let Some((a_s, b_s)) = nums.split_once('_') {
                                if let (Ok(a), Ok(b)) = (a_s.parse::<u32>(), b_s.parse::<u32>()) {
                                    mask_tiles.push((a, b, e.offset, e.size));
                                    continue;
                                }
                            }
                        }
                    }
                }
                paa_entries.push(e);
            }
        }
    }
    println!(
        "Indexed {} .ogg entries, {} non-layer .paa entries, {} sat tiles, {} mask tiles",
        ogg_entries.len(),
        paa_entries.len(),
        sat_tiles.len(),
        mask_tiles.len()
    );

    let mut matched_hashes: HashMap<[u8; 32], PboTask> = HashMap::new();

    // 1. Match .ogg raw entries in parallel
    let ogg_matches: Vec<(PboEntryLoc, [u8; 32])> = std::thread::scope(|scope| {
        let workers = 16usize;
        let chunk_sz = ogg_entries.len().div_ceil(workers).max(1);
        let mut handles = Vec::new();
        for chunk in ogg_entries.chunks(chunk_sz) {
            let mmaps = &mmaps;
            let groups = &groups;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                for e in chunk {
                    let slice = &mmaps[e.pbo_idx as usize].as_slice()
                        [e.offset as usize..(e.offset + e.size as u64) as usize];
                    let h = *blake3::hash(slice).as_bytes();
                    if groups.contains_key(&h) {
                        local.push((e.clone(), h));
                    }
                }
                local
            }));
        }
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    for (e, h) in ogg_matches {
        if let Some((sz, targets)) = groups.get(&h) {
            matched_hashes.entry(h).or_insert_with(|| PboTask {
                pbo_idx: e.pbo_idx,
                offset: e.offset,
                size: e.size,
                op: PboOp::Raw,
                expected_size: *sz,
                expected_blake3: h,
                targets: targets.clone(),
            });
        }
    }
    println!("Matched {} unique .ogg raw PBO tasks", matched_hashes.len());

    // 2. Match .paa -> .dztx in parallel across all PBOs
    // Notice we check if any wanted .dztx exists; we can check first_mip = 0..4
    let paa_matches: Vec<(PboEntryLoc, u8, u64, [u8; 32])> = std::thread::scope(|scope| {
        let workers = 16usize;
        let chunk_sz = paa_entries.len().div_ceil(workers).max(1);
        let mut handles = Vec::new();
        for chunk in paa_entries.chunks(chunk_sz) {
            let mmaps = &mmaps;
            let groups = &groups;
            handles.push(scope.spawn(move || {
                let mut local = Vec::new();
                for e in chunk {
                    let slice = &mmaps[e.pbo_idx as usize].as_slice()
                        [e.offset as usize..(e.offset + e.size as u64) as usize];
                    if let Ok(full_dztx) = decode_paa_to_dztx(slice, 0) {
                        let h0 = *blake3::hash(&full_dztx).as_bytes();
                        if groups.contains_key(&h0) {
                            local.push((e.clone(), 0u8, full_dztx.len() as u64, h0));
                        }
                        // Also check mip offsets 1..=3 for downsampled LOD textures (e.g. max_side=512/1024)
                        for mip in 1..=3u8 {
                            if let Ok(sub_dztx) = decode_paa_to_dztx(slice, mip) {
                                if sub_dztx.len() != full_dztx.len() {
                                    let hm = *blake3::hash(&sub_dztx).as_bytes();
                                    if groups.contains_key(&hm) {
                                        local.push((e.clone(), mip, sub_dztx.len() as u64, hm));
                                    }
                                }
                            }
                        }
                    }
                }
                local
            }));
        }
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    for (e, first_mip, sz, h) in paa_matches {
        if let Some((_, targets)) = groups.get(&h) {
            matched_hashes.entry(h).or_insert_with(|| PboTask {
                pbo_idx: e.pbo_idx,
                offset: e.offset,
                size: e.size,
                op: PboOp::PaaDztx { first_mip },
                expected_size: sz,
                expected_blake3: h,
                targets: targets.clone(),
            });
        }
    }
    println!(
        "Total matched PBO tasks (Raw + PaaDztx): {} unique hashes",
        matched_hashes.len()
    );

    // 3. Check Terrain DZA tasks (sat_array.dza and mask_array.dza)
    let mut terrain_tasks = Vec::new();
    let mut terrain_matched_hashes = BTreeSet::new();
    if let Some(pbo_idx) = cherno_data_pbo_idx {
        sat_tiles.sort_by_key(|&(a, b, _, _)| (a, b));
        mask_tiles.sort_by_key(|&(a, b, _, _)| (a, b));
        for (fmt_code, tiles_raw) in [(0u32, &sat_tiles), (1u32, &mask_tiles)] {
            if tiles_raw.is_empty() {
                continue;
            }
            let tx = tiles_raw.iter().map(|t| t.0).max().unwrap() + 1;
            let tz = tiles_raw.iter().map(|t| t.1).max().unwrap() + 1;
            let tiles: Vec<(u64, u32)> =
                tiles_raw.iter().map(|&(_, _, off, sz)| (off, sz)).collect();
            let candidate = TerrainTask {
                pbo_idx,
                tiles_x: tx,
                tiles_z: tz,
                mip_count: 8,
                fmt_code,
                tiles,
                expected_size: 0,
                expected_blake3: [0u8; 32],
                targets: Vec::new(),
            };
            if let Ok(dza_bytes) = build_terrain_dza(mmaps[pbo_idx as usize].as_slice(), &candidate)
            {
                let h = *blake3::hash(&dza_bytes).as_bytes();
                if let Some(&(sz, ref targets)) = groups.get(&h) {
                    println!(
                        "Matched terrain DZA (fmt={}): {} bytes -> {:?}",
                        fmt_code, sz, targets
                    );
                    terrain_matched_hashes.insert(h);
                    terrain_tasks.push(TerrainTask {
                        expected_size: sz,
                        expected_blake3: h,
                        targets: targets.clone(),
                        ..candidate
                    });
                }
            }
        }
    }

    // 4. Pack remaining unique objects into Zstd solid chunks (chunks/chunk_XXX.zst)
    fs::create_dir_all(bundle_out.join("chunks"))?;
    let mut remaining: Vec<([u8; 32], u64, Vec<String>)> = groups
        .into_iter()
        .filter(|(h, _)| !matched_hashes.contains_key(h) && !terrain_matched_hashes.contains(h))
        .map(|(h, (sz, targets))| (h, sz, targets))
        .collect();
    // Sort by first target path so similar file types (.json, .dzm, .bytes, .dztx) compress together!
    remaining.sort_by(|a, b| a.2[0].cmp(&b.2[0]));

    let target_chunk_bytes = 32 * 1024 * 1024usize; // 32 MiB uncompressed per chunk
    let mut raw_chunks: Vec<(u32, Vec<u8>, Vec<ChunkItem>)> = Vec::new();
    let mut cur_buf = Vec::with_capacity(target_chunk_bytes);
    let mut cur_items = Vec::new();
    let mut chunk_idx = 0u32;

    for (h, sz, targets) in remaining {
        let src_path = out_root.join(targets[0].replace('/', "\\"));
        let bytes = fs::read(&src_path)
            .with_context(|| format!("read prepared output {}", src_path.display()))?;
        ensure!(
            bytes.len() as u64 == sz && blake3::hash(&bytes).as_bytes() == &h,
            "source file {} failed hash check",
            src_path.display()
        );
        if !cur_buf.is_empty() && cur_buf.len() + bytes.len() > target_chunk_bytes {
            raw_chunks.push((
                chunk_idx,
                std::mem::replace(&mut cur_buf, Vec::with_capacity(target_chunk_bytes)),
                std::mem::take(&mut cur_items),
            ));
            chunk_idx += 1;
        }
        let offset = cur_buf.len() as u32;
        cur_buf.extend_from_slice(&bytes);
        cur_items.push(ChunkItem {
            offset,
            size: bytes.len() as u32,
            expected_blake3: h,
            targets,
        });
    }
    if !cur_items.is_empty() {
        raw_chunks.push((chunk_idx, cur_buf, cur_items));
    }

    println!(
        "Compressing {} solid chunks in parallel...",
        raw_chunks.len()
    );
    let next = AtomicUsize::new(0);
    let chunk_tasks: Vec<ChunkTask> = std::thread::scope(|scope| -> Result<Vec<ChunkTask>> {
        let workers = 16usize;
        let mut handles = Vec::new();
        for _ in 0..workers {
            let raw_chunks = &raw_chunks;
            let next = &next;
            let bundle_out = &bundle_out;
            let pbo_key = &pbo_key;
            handles.push(scope.spawn(move || -> Result<Vec<ChunkTask>> {
                let mut local = Vec::new();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= raw_chunks.len() {
                        break;
                    }
                    let (c_idx, ref buf, ref items) = raw_chunks[i];
                    let mut compressed = zstd::encode_all(Cursor::new(buf), 3)?;
                    xor_keystream(pbo_key, c_idx, &mut compressed);
                    let file_name = format!("chunk_{c_idx:04}.zst");
                    fs::write(bundle_out.join("chunks").join(&file_name), &compressed)?;
                    local.push(ChunkTask {
                        chunk_idx: c_idx,
                        file_name,
                        uncompressed_size: buf.len() as u32,
                        items: items
                            .iter()
                            .map(|it| ChunkItem {
                                offset: it.offset,
                                size: it.size,
                                expected_blake3: it.expected_blake3,
                                targets: it.targets.clone(),
                            })
                            .collect(),
                    });
                }
                Ok(local)
            }));
        }
        let mut all = Vec::with_capacity(raw_chunks.len());
        for h in handles {
            all.extend(h.join().unwrap()?);
        }
        all.sort_by_key(|c| c.chunk_idx);
        Ok(all)
    })?;

    let mut pbo_tasks: Vec<PboTask> = matched_hashes.into_values().collect();
    pbo_tasks.sort_by_key(|t| (t.pbo_idx, t.offset));

    let recipe = RecipeManifest {
        schema: 1,
        input_sizes,
        directories: directories.into_iter().collect(),
        pbo_tasks,
        terrain_tasks,
        chunk_tasks,
    };
    let recipe_json = serde_json::to_vec(&recipe)?;
    let recipe_zst = zstd::encode_all(Cursor::new(&recipe_json), 9)?;
    fs::write(bundle_out.join("recipe.bin"), &recipe_zst)?;
    fs::copy(std::env::current_exe()?, bundle_out.join("prepare.exe"))?;

    println!(
        "Built native preparer bundle at {} in {:.2}s (PBO tasks: {}, Terrain tasks: {}, Chunks: {})",
        bundle_out.display(),
        t0.elapsed().as_secs_f64(),
        recipe.pbo_tasks.len(),
        recipe.terrain_tasks.len(),
        recipe.chunk_tasks.len()
    );
    Ok(())
}
