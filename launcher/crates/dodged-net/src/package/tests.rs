//! Tests of the packer: staging and its checks, authoring of native folders,
//! pins of the publisher's folder, curator lists and launcher sources; the
//! packer of `blocks/1` on folders of its own generator.

use super::authoring::{native_pack_groups, MAX_NATIVE_TRANSPORT_PACK_BYTES, SMALL_FILE_BYTES};
use super::cut::cut;
use super::folder::DirectoryPins;
use super::staging::package_objects;
use super::*;
use crate::{ObjectId, PackStore};
use anyhow::Result;
use dodged_package::{Block, Codec, Content, Manifest, ObjectRef, Pack, Package, PackageFile};
use serde_json::json;
use std::path::{Path, PathBuf};

const GAME_KEY: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

struct Fixture {
    manifest: PathBuf,
    content: PathBuf,
    payload: PathBuf,
    assets: PathBuf,
    bytes: Vec<u8>,
}

fn file(path: &str, bytes: &[u8]) -> PackageFile {
    PackageFile {
        path: path.into(),
        size: bytes.len() as u64,
        blake3: *blake3::hash(bytes).as_bytes(),
    }
}

/// A v3 package of three listed files; `packed` puts two of them into a pack.
fn fixture(dir: &Path, packed: bool) -> Result<Fixture> {
    let payload = dir.join("payload");
    std::fs::create_dir(&payload)?;
    let exe = b"synthetic publisher executable; never executed";
    let second: &[u8] = if packed {
        b"distinct second member"
    } else {
        exe
    };
    std::fs::write(payload.join("Game.exe"), exe)?;
    std::fs::write(payload.join("copy.dll"), second)?;
    // An unlisted file must never be picked up by the staging process.
    std::fs::write(payload.join("unlisted-original.pbo"), b"private original")?;
    let assets = serde_json::to_vec(&json!({"schema":1,"profile":"fixture-v1","sources":[{
        "id":"orig","product":{"provider":"steam","appId":480},
        "variants":[{"id":"fixture","files":[file("Addons/original.pbo",b"private original")]}]
    }]}))?;
    let assets_path = dir.join("original-assets.json");
    std::fs::write(&assets_path, &assets)?;
    let files = vec![
        file("Game.exe", exe),
        file("copy.dll", second),
        file("empty.dat", b""),
    ];
    let packs = if packed {
        let mut joined = exe.to_vec();
        joined.extend(second);
        vec![Pack {
            object: ObjectRef {
                blake3: *blake3::hash(&joined).as_bytes(),
                size: joined.len() as u64,
            },
            members: vec![0, 1],
        }]
    } else {
        vec![]
    };
    let content = Content::whole_files(files, packs)?.encode()?;
    let content_path = dir.join("content.json");
    std::fs::write(&content_path, &content)?;
    let reference =
        |bytes: &[u8]| json!({"blake3":blake3::hash(bytes).to_hex().as_str(),"size":bytes.len()});
    let mut manifest = serde_json::to_vec_pretty(
        &json!({"format":3,"kind":"game","gameKey":GAME_KEY,
            "version":"fixture","requires":["native-windows-x64/1","byoa/1"],"permissions":{},
            "page":{"title":"Fixture"},
            "payload":{"entrypoint":"Game.exe","content":reference(&content),"originalAssets":reference(&assets)}}),
    )?;
    manifest.push(b'\n'); // Exact publisher bytes are retained, not reserialized.
    let manifest_path = dir.join("manifest.json");
    std::fs::write(&manifest_path, &manifest)?;
    Ok(Fixture {
        manifest: manifest_path,
        content: content_path,
        payload,
        assets: assets_path,
        bytes: manifest,
    })
}

fn stage_args(fixture: &Fixture) -> Vec<String> {
    [
        &fixture.manifest,
        &fixture.content,
        &fixture.payload,
        &fixture.assets,
    ]
    .map(|path| path.to_str().unwrap().to_owned())
    .to_vec()
}

#[test]
fn stage_package_keeps_exact_manifest_and_never_stages_original_inputs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    let store = PackStore::open(dir.path().join("packs"))?;
    stage(&store, "stage-package", &stage_args(&fixture))?;
    let objects = store.objects();
    // manifest + content + declaration + one unique payload blob
    assert_eq!(objects.len(), 4);
    assert!(objects.contains(&ObjectId::from(blake3::hash(&fixture.bytes))));
    assert!(
        objects.contains(&ObjectId::from(blake3::hash(&std::fs::read(
            &fixture.content
        )?)))
    );
    assert!(!objects.contains(&ObjectId::from(blake3::hash(b"private original"))));
    assert!(!objects.contains(&ObjectId::from(blake3::hash(b""))));
    Ok(())
}

#[test]
fn stage_package_checks_all_files_before_creating_store_objects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    let store = PackStore::open(dir.path().join("packs"))?;
    std::fs::write(fixture.payload.join("copy.dll"), b"tampered")?;
    assert!(stage(&store, "stage-package", &stage_args(&fixture)).is_err());
    assert!(store.objects().is_empty());
    Ok(())
}

#[test]
fn stage_package_streams_ordered_packs_without_staging_member_objects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), true)?;
    let store = PackStore::open(dir.path().join("packs"))?;
    stage(&store, "stage-package", &stage_args(&fixture))?;
    let mut joined = std::fs::read(fixture.payload.join("Game.exe"))?;
    joined.extend(std::fs::read(fixture.payload.join("copy.dll"))?);
    let objects = store.objects();
    let id = ObjectId::from(blake3::hash(&joined));
    assert_eq!(objects.len(), 4); // exact manifest, content, declaration, the pack
    assert!(objects.contains(&id));
    assert_eq!(
        store.read_range(id, crate::ByteRange::new(0, joined.len() as u64)?)?,
        joined
    );
    for member in ["Game.exe", "copy.dll", "unlisted-original.pbo"] {
        let bytes = std::fs::read(fixture.payload.join(member))?;
        assert!(!objects.contains(&ObjectId::from(blake3::hash(&bytes))));
    }
    Ok(())
}

#[test]
fn stage_package_rejects_mismatched_content_and_member_bytes_before_creating_objects() -> Result<()>
{
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), true)?;
    let store = PackStore::open(dir.path().join("packs"))?;
    let content = std::fs::read(&fixture.content)?;
    // Another content.json than the manifest names.
    std::fs::write(&fixture.content, [content.as_slice(), b" "].concat())?;
    assert!(format!(
        "{:#}",
        stage(&store, "stage-package", &stage_args(&fixture)).unwrap_err()
    )
    .contains("content size differs"));
    assert!(store.objects().is_empty());
    std::fs::write(&fixture.content, &content)?;
    std::fs::write(fixture.payload.join("copy.dll"), b"tampered member!!!!!!!")?;
    assert!(stage(&store, "stage-package", &stage_args(&fixture)).is_err());
    assert!(store.objects().is_empty());
    Ok(())
}

fn author(payload: &Path, output: &Path, form: &[&str]) -> Result<serde_json::Value> {
    let mut args = vec![
        payload.to_str().unwrap(),
        output.to_str().unwrap(),
        "--game-key",
        GAME_KEY,
    ];
    args.extend(form);
    package_native(&args.into_iter().map(str::to_owned).collect::<Vec<_>>())
}

#[test]
fn package_native_packs_arbitrary_folders_in_blocks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let payload = dir.path().join("input");
    std::fs::create_dir_all(payload.join("arbitrary assets"))?;
    std::fs::write(payload.join("Any.exe"), b"never executed")?;
    std::fs::write(payload.join("arbitrary assets/settings.txt"), b"settings")?;
    std::fs::write(payload.join("arbitrary assets/shape.mesh"), b"geometry")?;
    std::fs::write(payload.join("empty.txt"), b"")?;
    std::fs::write(payload.join("large.bin"), vec![19u8; 4 * 1024 * 1024 + 1])?;
    let output = dir.path().join("out");
    let report = author(
        &payload,
        &output,
        &[
            "--entrypoint",
            "Any.exe",
            "--version",
            "1.0-test",
            "--title",
            "Тест",
        ],
    )?;
    let bytes = std::fs::read(output.join("manifest.json"))?;
    let content = std::fs::read(output.join("content.json"))?;
    assert_eq!(
        report["manifestHash"],
        blake3::hash(&bytes).to_hex().as_str()
    );
    assert_eq!(
        report["contentHash"],
        blake3::hash(&content).to_hex().as_str()
    );
    let manifest = Manifest::decode_verified(blake3::hash(&bytes).as_bytes(), &bytes)?;
    assert_eq!(
        blake3::Hash::from_bytes(manifest.game_key)
            .to_hex()
            .as_str(),
        GAME_KEY
    );
    assert_eq!(manifest.page.title, "Тест");
    // A game is packed in blocks and says so.
    assert_eq!(
        manifest.requires,
        [dodged_package::NATIVE_WINDOWS_X64, dodged_package::BLOCKS]
    );
    let package = Package::new(manifest, &content)?;
    assert_eq!(package.game().entrypoint.as_deref(), Some("Any.exe"));
    assert_eq!(package.files().len(), 5);
    // The packs lie beside content.json and give the files back.
    assert_unpacks(&package.content, &payload, &[&output.join("packs")])?;
    // The large file is cut into blocks of its own: 4 MiB and one byte.
    let sizes: Vec<u64> = package.content.blocks.iter().map(|b| b.size).collect();
    assert!(sizes.windows(2).any(|pair| pair == [4 * 1024 * 1024, 1]));
    assert_eq!(report["blockCount"], sizes.len());
    assert_eq!(report["bytes"], 4 * 1024 * 1024 + 1 + 14 + 8 + 8);
    // content.json and the packs
    assert_eq!(package.objects().len(), package.content.packs.len() + 1);

    // The store takes the packs from `out/packs`: they move, the root is last.
    let store = PackStore::open(dir.path().join("store"))?;
    let args: Vec<String> = [
        &output.join("manifest.json"),
        &output.join("content.json"),
        &payload,
    ]
    .map(|path| path.to_str().unwrap().to_owned())
    .to_vec();
    let packs: Vec<(ObjectRef, Vec<u8>)> = package
        .content
        .packs
        .iter()
        .map(|pack| {
            Ok((
                *pack,
                std::fs::read(pack_path(&output.join("packs"), pack))?,
            ))
        })
        .collect::<Result<_>>()?;
    // A pack with another byte is refused by the store: no root, and the
    // pack lies where it lay.
    let first = pack_path(&output.join("packs"), &packs[0].0);
    let mut broken = packs[0].1.clone();
    broken[0] ^= 1;
    std::fs::write(&first, &broken)?;
    assert!(stage(&store, "stage-package", &args).is_err());
    assert!(!store
        .objects()
        .contains(&ObjectId::from(blake3::hash(&bytes))));
    assert_eq!(std::fs::read(&first)?, broken);
    // A missing pack stops the staging before the first object.
    std::fs::remove_file(&first)?;
    let other = PackStore::open(dir.path().join("other"))?;
    let refused = stage(&other, "stage-package", &args).unwrap_err();
    assert!(format!("{refused:#}").contains("neither in"));
    assert!(other.objects().is_empty());
    std::fs::write(&first, &packs[0].1)?;

    stage(&store, "stage-package", &args)?;
    let objects = store.objects();
    assert_eq!(objects.len(), packs.len() + 2);
    assert!(objects.contains(&ObjectId::from(blake3::hash(&bytes))));
    assert!(objects.contains(&ObjectId::from(blake3::hash(&content))));
    for (pack, stored) in &packs {
        let id = ObjectId::from_bytes(pack.blake3);
        assert_eq!(
            &store.read_range(id, crate::ByteRange::new(0, pack.size)?)?,
            stored
        );
        assert!(!pack_path(&output.join("packs"), pack).exists());
    }
    // Staged again: the store holds the packs, nothing is missing.
    stage(&store, "stage-package", &args)?;
    Ok(())
}

#[test]
fn package_native_template_keeps_publisher_fields_and_writes_game_key_and_content() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    let template = dir.path().join("template.json");
    std::fs::write(
        &template,
        serde_json::to_vec(&json!({"kind":"game","version":"2.0",
            "requires":["native-windows-x64/1"],"permissions":{"internet":true},"futureField":{"kept":true},
            "page":{"title":"Template","genres":["RPG"]},"payload":{"entrypoint":"Game.exe"}}))?,
    )?;
    let output = dir.path().join("out");
    let report = author(
        &fixture.payload,
        &output,
        &["--manifest", template.to_str().unwrap()],
    )?;
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("manifest.json"))?)?;
    assert_eq!(value["format"], 3);
    assert_eq!(value["gameKey"], GAME_KEY);
    assert_eq!(value["futureField"]["kept"], true);
    assert_eq!(value["permissions"]["internet"], true);
    assert_eq!(value["payload"]["content"]["blake3"], report["contentHash"]);
    // The packer adds `blocks/1` to what the template requires.
    assert_eq!(
        value["requires"],
        json!(["native-windows-x64/1", "blocks/1"])
    );
    // The folder scan finds every file, the unlisted one included.
    assert_eq!(report["fileCount"], 3);
    Ok(())
}

#[test]
fn package_native_rejects_in_tree_output_overwrite_links_and_bad_arguments() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    let form = ["--entrypoint", "Game.exe", "--version", "1", "--title", "x"];
    let inside = fixture.payload.join("out");
    assert!(author(&fixture.payload, &inside, &form)
        .unwrap_err()
        .to_string()
        .contains("outside"));
    assert!(!inside.join("manifest.json").exists());
    // The fixture's own manifest.json sits in the output directory.
    assert!(author(&fixture.payload, dir.path(), &form)
        .unwrap_err()
        .to_string()
        .contains("already exists"));
    assert_eq!(std::fs::read(&fixture.manifest)?, fixture.bytes);
    let output = dir.path().join("new");
    assert!(author(&fixture.payload, &output, &["--entrypoint", "Game.exe"]).is_err());
    assert!(author(&fixture.payload, &output, &["--title", "x", "--title", "y"]).is_err());
    // Hard links are rejected without following them into author output.
    std::fs::hard_link(
        fixture.payload.join("Game.exe"),
        fixture.payload.join("alias.exe"),
    )?;
    assert!(author(&fixture.payload, &output, &form)
        .unwrap_err()
        .to_string()
        .contains("hard link"));
    assert!(!output.join("manifest.json").exists());
    Ok(())
}

/// A tree of `count` small files of `size` each, the paths in order.
fn small_files(count: usize, size: u64) -> Vec<PackageFile> {
    (0..count)
        .map(|index| PackageFile {
            path: format!("src/{index:06}.txt"),
            size,
            blake3: [7; 32],
        })
        .collect()
}

/// The paths of each pack: what two layouts are compared by.
fn packed_paths(files: &[PackageFile]) -> Vec<Vec<String>> {
    let groups = native_pack_groups(files);
    let paths = |members: &Vec<usize>| members.iter().map(|&i| files[i].path.clone()).collect();
    groups.iter().map(paths).collect()
}

#[test]
fn whole_files_are_packed_in_path_order_within_16_mib() {
    // 260 files of 4 MiB: no boundary of their own lets a pack grow past
    // 16 MiB, so the cap cuts them in fours; a large file is no member.
    let mut files = small_files(260, SMALL_FILE_BYTES);
    files.push(PackageFile {
        path: "src/zz-large.bin".into(),
        size: SMALL_FILE_BYTES + 1,
        blake3: [8; 32],
    });
    let groups = native_pack_groups(&files);
    assert!(groups.iter().all(|members| !members.is_empty()));
    assert!(!groups.iter().flatten().any(|&index| index == 260));
    for members in &groups {
        let bytes: u64 = members.iter().map(|&i| files[i].size).sum();
        assert!(bytes <= MAX_NATIVE_TRANSPORT_PACK_BYTES);
        assert!(members.windows(2).all(|pair| pair[1] == pair[0] + 1));
    }
    assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), 260);
    // Small files of 40 KiB: about one pack per 4 MiB.
    let files = small_files(2_000, 40 * 1024);
    let packs = native_pack_groups(&files).len();
    assert!((8..=60).contains(&packs), "{packs} packs for 78 MiB");
}

#[test]
fn a_change_moves_only_the_packs_around_it() {
    let base = small_files(2_000, 40 * 1024);
    let before = packed_paths(&base);
    // The same paths and sizes: the same packs, whatever the bytes.
    let mut edited = base.clone();
    edited[777].blake3 = [9; 32];
    assert_eq!(packed_paths(&edited), before);
    // A file added and one removed: every pack away from them stays.
    let mut changed = base.clone();
    changed.insert(
        1_000,
        PackageFile {
            path: "src/000999b.txt".into(),
            size: 40 * 1024,
            blake3: [5; 32],
        },
    );
    changed.remove(300);
    let after = packed_paths(&changed);
    let kept = after.iter().filter(|pack| before.contains(pack)).count();
    assert!(
        kept + 4 >= before.len(),
        "{kept} of {} packs kept",
        before.len()
    );
}

#[cfg(windows)]
#[test]
fn publisher_parent_pins_block_replacement_through_staging_and_allow_child_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    let checked = package_objects(
        &fixture.manifest,
        &fixture.content,
        &fixture.payload,
        Some(&fixture.assets),
        None,
        &[],
    )?;
    let replaced = dir.path().join("replaced-payload");
    assert!(std::fs::rename(&fixture.payload, &replaced).is_err());
    drop(checked);
    std::fs::rename(&fixture.payload, &replaced)?;
    std::fs::rename(&replaced, &fixture.payload)?;

    let output_parent = dir.path().join("output");
    std::fs::create_dir(&output_parent)?;
    let mut pins = DirectoryPins::default();
    pins.ancestors(&output_parent)?;
    assert!(std::fs::rename(&output_parent, &replaced).is_err());
    std::fs::write(
        output_parent.join("manifest.json"),
        b"child creation stays possible",
    )?;
    drop(pins);
    std::fs::rename(&output_parent, &replaced)?;
    Ok(())
}

#[test]
fn stage_package_requires_and_authenticates_asset_declaration() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    assert!(package_objects(
        &fixture.manifest,
        &fixture.content,
        &fixture.payload,
        None,
        None,
        &[]
    )
    .is_err());
    let mut bytes = std::fs::read(&fixture.assets)?;
    bytes[0] = b' '; // Same size, different root, invalid JSON.
    std::fs::write(&fixture.assets, bytes)?;
    let error = package_objects(
        &fixture.manifest,
        &fixture.content,
        &fixture.payload,
        Some(&fixture.assets),
        None,
        &[],
    )
    .err()
    .unwrap();
    assert!(error.to_string().contains("originalAssetsHash"));
    Ok(())
}

#[test]
fn stage_package_generates_catalog_notice_from_verified_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    let mut value: serde_json::Value = serde_json::from_slice(&fixture.bytes)?;
    value["page"]["attribution"] = json!({"independentProject":true,"sources":[{
        "source":"orig","title":"Orig","studio":"Original studio"
    }]});
    let attributed = serde_json::to_vec(&value)?;
    std::fs::write(&fixture.manifest, &attributed)?;
    let staged = package_objects(
        &fixture.manifest,
        &fixture.content,
        &fixture.payload,
        Some(&fixture.assets),
        None,
        &[],
    )?;
    assert_eq!(staged.manifest, attributed);
    let notice = staged.asset_notice.unwrap();
    assert!(notice.independent_project);
    assert_eq!(notice.sources[0].title, "Orig");
    assert_eq!(
        notice.sources[0].product,
        dodged_package::Product::Steam { app_id: 480 }
    );
    value["page"]["attribution"]["sources"][0]["source"] = json!("undeclared");
    std::fs::write(&fixture.manifest, serde_json::to_vec(&value)?)?;
    assert!(package_objects(
        &fixture.manifest,
        &fixture.content,
        &fixture.payload,
        Some(&fixture.assets),
        None,
        &[]
    )
    .is_err());
    Ok(())
}

/// A curator list (protocol §6): its card image, `list.json` and root go
/// into the store; an image the manifest does not name is refused.
#[test]
fn stage_list_puts_a_curator_list_and_its_images() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let image = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x02\x58\0\0\x03\x84 fixture cover".to_vec();
    let reference = |bytes: &[u8]| json!({"blake3": blake3::hash(bytes).to_hex().as_str(), "size": bytes.len()});
    let list = serde_json::to_vec(&json!({
        "picks": [{"game": "ab".repeat(32), "card": {"title": "Игра", "cover": reference(&image)}}],
        "labels": [{"target": "cd".repeat(32), "val": "unacceptable"}],
    }))?;
    let manifest = serde_json::to_vec(&json!({
        "format": 3, "kind": "curator-list", "gameKey": "ef".repeat(32), "version": "1",
        "requires": [], "permissions": {}, "page": {"title": "Куратор"},
        "payload": {"list": reference(&list), "objects": [reference(&image)]},
    }))?;
    let paths =
        ["manifest.json", "list.json", "cover.png", "other.png"].map(|name| dir.path().join(name));
    std::fs::write(&paths[0], &manifest)?;
    std::fs::write(&paths[1], &list)?;
    std::fs::write(&paths[2], &image)?;
    std::fs::write(&paths[3], b"not a picture")?;
    let args = |images: &[&PathBuf]| {
        [&paths[0], &paths[1]]
            .into_iter()
            .chain(images.iter().copied())
            .map(|path| path.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let store = PackStore::open(dir.path().join("packs"))?;
    let refused = stage(&store, "stage-list", &args(&[&paths[3]])).unwrap_err();
    assert!(refused
        .to_string()
        .contains("is not a still PNG, JPEG or WebP"));
    std::fs::write(&paths[3], [&image[..], b" not named"].concat())?;
    assert!(stage(&store, "stage-list", &args(&[&paths[3]])).is_err());
    assert!(store.objects().is_empty());
    stage(&store, "stage-list", &args(&[&paths[2]]))?;
    let objects = store.objects();
    assert_eq!(objects.len(), 3);
    for bytes in [&manifest, &list, &image] {
        assert!(objects.contains(&ObjectId::from(blake3::hash(bytes))));
    }
    Ok(())
}

#[test]
fn inventory_reads_only_explicit_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let fixture = fixture(dir.path(), false)?;
    std::fs::write(fixture.payload.join("empty.dat"), b"")?;
    let paths = dir.path().join("paths.json");
    std::fs::write(&paths, br#"["Game.exe","copy.dll","empty.dat"]"#)?;
    let files = inventory_files(&fixture.payload, &paths)?;
    let content = Content::decode(&std::fs::read(&fixture.content)?)?;
    assert_eq!(files, content.files);
    assert_eq!(
        std::fs::read(fixture.payload.join("unlisted-original.pbo"))?,
        b"private original"
    );
    Ok(())
}

#[test]
fn inventory_rejects_invalid_colliding_and_unbounded_lists_before_reading_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = dir.path().join("paths.json");
    for list in [
        json!([]),
        json!(["../outside"]),
        json!(["CON"]),
        json!(["file:stream"]),
        json!(["Game.exe", "game.exe"]),
        json!(["tree", "tree/file"]),
        json!(["e\u{301}.txt", "\u{e9}.txt"]),
    ] {
        std::fs::write(&paths, serde_json::to_vec(&list)?)?;
        let error = inventory_files(dir.path(), &paths).unwrap_err();
        assert!(
            !format!("{error:#}").contains("publisher file"),
            "validated before any file access: {error:#}"
        );
    }
    std::fs::write(
        &paths,
        vec![b' '; dodged_package::MAX_ORIGINAL_ASSETS_BYTES as usize + 1],
    )?;
    assert!(inventory_files(dir.path(), &paths)
        .unwrap_err()
        .to_string()
        .contains("descriptor exceeds"));
    Ok(())
}

#[test]
fn prepared_output_inventory_can_exceed_the_manifest_byte_limit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = dir.path().join("paths.json");
    let names: Vec<_> = (0..80_000)
        .map(|n| format!("prepared_runtime_asset_{n:06}_with_a_source_specific_name.bin"))
        .collect();
    let bytes = serde_json::to_vec(&names)?;
    assert!(bytes.len() as u64 > dodged_package::MAX_MANIFEST_BYTES);
    std::fs::write(&paths, bytes)?;
    // The valid bounded list reaches file resolution. The fixture deliberately
    // contains no assets; this must not fail at the smaller manifest bound.
    // Files are hashed on several threads: any of them may be reported first.
    let error = format!("{:#}", inventory_files(dir.path(), &paths).unwrap_err());
    assert!(!error.contains("descriptor exceeds"), "{error}");
    assert!(error.contains("prepared_runtime_asset_"), "{error}");
    Ok(())
}

/// A launcher's sources are packed by the same packer into a second
/// `content.json` (`payload.source`) and staged with the release.
#[test]
fn a_launcher_carries_its_sources_into_the_store() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let payload = dir.path().join("build");
    std::fs::create_dir_all(&payload)?;
    std::fs::write(payload.join("dodged.exe"), b"never executed")?;
    let sources = dir.path().join("src-tree");
    std::fs::create_dir_all(sources.join("src"))?;
    std::fs::write(sources.join("Cargo.toml"), b"[package]")?;
    std::fs::write(sources.join("src/main.rs"), b"fn main() {}")?;
    std::fs::write(sources.join("big.bin"), vec![3u8; 4 * 1024 * 1024 + 1])?;
    // The launcher's recipe makes the sources a launcher's.
    std::fs::create_dir_all(sources.join("tools"))?;
    std::fs::write(sources.join(LAUNCHER_RECIPE), b"{}")?;
    let output = dir.path().join("out");
    let form = [
        "--entrypoint",
        "dodged.exe",
        "--version",
        "1.0",
        "--title",
        "DODGED",
        "--source",
        sources.to_str().unwrap(),
    ];
    let report = author(&payload, &output, &form)?;
    // A launcher's sources are its whole folder, binary files too.
    assert_eq!(report["sourceFileCount"], 4);
    let bytes = std::fs::read(output.join("manifest.json"))?;
    let manifest = Manifest::decode_verified(blake3::hash(&bytes).as_bytes(), &bytes)?;
    assert_eq!(manifest.kind, dodged_package::Kind::Launcher);
    // A launcher keeps the old form: a launcher before `blocks/1` reads it.
    assert_eq!(manifest.requires, [dodged_package::NATIVE_WINDOWS_X64]);
    assert!(!output.join("packs").exists());
    assert!(Content::decode(&std::fs::read(output.join("content.json"))?).is_ok());
    let listing = std::fs::read(output.join("source.json"))?;
    assert_eq!(
        manifest.source().unwrap().blake3,
        *blake3::hash(&listing).as_bytes()
    );
    let tree = manifest.decode_source(&listing)?;
    // Without its sources a launcher root is refused.
    let mut stripped: serde_json::Value = serde_json::from_slice(&bytes)?;
    stripped["payload"]
        .as_object_mut()
        .unwrap()
        .remove("source");
    let content = std::fs::read(output.join("content.json"))?;
    assert!(manifest_bytes(stripped, GAME_KEY, &content, None)
        .unwrap_err()
        .to_string()
        .contains("payload.source"));

    let store = PackStore::open(dir.path().join("packs"))?;
    let [m, c] = [output.join("manifest.json"), output.join("content.json")];
    let mut args: Vec<String> = [&m, &c, &payload]
        .map(|p| p.to_str().unwrap().to_owned())
        .to_vec();
    // The sources are required for a launcher.
    assert!(stage(&store, "stage-package", &args).is_err());
    assert!(store.objects().is_empty());
    args.extend([
        "--source".to_owned(),
        output.join("source.json").to_str().unwrap().to_owned(),
        sources.to_str().unwrap().to_owned(),
    ]);
    stage(&store, "stage-package", &args)?;
    let objects = store.objects();
    assert!(objects.contains(&ObjectId::from(blake3::hash(&listing))));
    assert!(objects.contains(&ObjectId::from(blake3::hash(&bytes))));
    // Every source file is in the store, in a pack or by itself.
    assert!(objects.contains(&ObjectId::from(blake3::hash(&vec![
        3u8;
        4 * 1024 * 1024 + 1
    ]))));
    assert_eq!(
        tree.packs.len(),
        objects
            .iter()
            .filter(|id| tree
                .packs
                .iter()
                .any(|p| ObjectId::from_bytes(p.blake3) == **id))
            .count()
    );
    // A changed source file stops the staging before any object.
    let other = PackStore::open(dir.path().join("packs2"))?;
    std::fs::write(sources.join("src/main.rs"), b"fn main() { evil() }")?;
    assert!(stage(&other, "stage-package", &args).is_err());
    assert!(other.objects().is_empty());
    Ok(())
}

/// A game's sources are the text files of its project folder without the
/// paths of its `.gitignore`: binary files and what git leaves out never go,
/// the game itself stays in blocks and its sources are whole files.
#[test]
fn a_game_carries_the_text_of_its_project() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let payload = dir.path().join("build");
    std::fs::create_dir_all(&payload)?;
    std::fs::write(payload.join("Game.exe"), b"never executed")?;
    let project = dir.path().join("project");
    for folder in ["scripts", "Library/cache", ".git", "art"] {
        std::fs::create_dir_all(project.join(folder))?;
    }
    std::fs::write(project.join(".gitignore"), b"/Library/\n*.log\n")?;
    std::fs::write(project.join("project.godot"), b"[application]\n")?;
    std::fs::write(project.join("scripts/player.gd"), b"extends Node\n")?;
    std::fs::write(project.join("scripts/debug.log"), b"left out by .gitignore")?;
    std::fs::write(project.join("Library/cache/a.txt"), b"left out by .gitignore")?;
    std::fs::write(project.join(".git/HEAD"), b"ref: refs/heads/main\n")?;
    std::fs::write(project.join("art/hero.png"), b"\x89PNG\r\n\x1a\n\0\0\0binary")?;
    // Not source text either: another encoding, a zero byte far in.
    std::fs::write(project.join("scripts/latin.txt"), b"caf\xe9\n")?;
    std::fs::write(project.join("art/late.bin"), [&[b'a'; 9000][..], b"\0"].concat())?;
    let sources = author_game_sources(&project)?;
    assert_eq!((sources.binary_files, sources.binary_bytes), (3, 17 + 5 + 9001));
    let tree = Content::decode(&sources.authored.content)?;
    let paths: Vec<&str> = tree.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, [".gitignore", "project.godot", "scripts/player.gd"]);

    let output = dir.path().join("out");
    let form = [
        "--entrypoint",
        "Game.exe",
        "--version",
        "1.0",
        "--title",
        "Game",
        "--source",
        project.to_str().unwrap(),
    ];
    let report = author(&payload, &output, &form)?;
    assert_eq!(report["sourceFileCount"], 3);
    let bytes = std::fs::read(output.join("manifest.json"))?;
    let manifest = Manifest::decode_verified(blake3::hash(&bytes).as_bytes(), &bytes)?;
    assert_eq!(manifest.kind, dodged_package::Kind::Game);
    assert!(manifest.requires(dodged_package::BLOCKS));
    let listing = std::fs::read(output.join("source.json"))?;
    assert_eq!(manifest.decode_source(&listing)?.files.len(), 3);

    let store = PackStore::open(dir.path().join("packs"))?;
    let [m, c, l] = [
        output.join("manifest.json"),
        output.join("content.json"),
        output.join("source.json"),
    ];
    let args: Vec<String> = [&m, &c, &payload]
        .iter()
        .map(|p| p.to_str().unwrap().to_owned())
        .chain(["--source".to_owned(), l.to_str().unwrap().to_owned()])
        .chain([project.to_str().unwrap().to_owned()])
        .collect();
    stage(&store, "stage-package", &args)?;
    assert!(store
        .objects()
        .contains(&ObjectId::from(blake3::hash(&listing))));

    // A folder of nothing but binary files has no sources.
    let art = dir.path().join("art-only");
    std::fs::create_dir_all(&art)?;
    std::fs::write(art.join("hero.png"), b"\x89PNG\0")?;
    let refused = author_game_sources(&art).unwrap_err().to_string();
    assert!(refused.contains("нет текстовых файлов"));
    Ok(())
}

/// Launcher working folders keep binary assets (icons, fonts, bundled setup
/// executables) while still respecting `.gitignore` and skipping `.git`/`.dodged`.
#[test]
fn author_launcher_sources_keeps_binary_assets_and_respects_gitignore() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("launcher-work");
    for folder in [
        "launcher/src-tauri/icons",
        "launcher/src-tauri/src",
        "launcher/target/debug",
        ".git",
        ".dodged",
    ] {
        std::fs::create_dir_all(root.join(folder))?;
    }
    std::fs::write(root.join(".gitignore"), b"**/target/\n")?;
    std::fs::write(root.join("launcher/src-tauri/src/main.rs"), b"fn main() {}\n")?;
    std::fs::write(
        root.join("launcher/src-tauri/icons/icon.png"),
        b"\x89PNG\r\n\x1a\n\0\0\0icon",
    )?;
    std::fs::write(root.join("launcher/target/debug/dodged.exe"), b"MZignored")?;
    std::fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n")?;
    std::fs::write(root.join(".dodged/folder.json"), b"{}")?;

    let authored = author_launcher_sources(&root)?;
    let tree = Content::decode(&authored.content)?;
    let paths: Vec<&str> = tree.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            ".gitignore",
            "launcher/src-tauri/icons/icon.png",
            "launcher/src-tauri/src/main.rs",
        ]
    );
    Ok(())
}

/// The fixture with a page that names a cover, a header, a hero and a
/// screenshot (own bytes, made here): its manifest is rewritten, the image
/// files lie outside the game folder.
fn with_page_images(dir: &Path, fixture: &mut Fixture) -> Result<[PathBuf; 4]> {
    // The heads of a JPEG and a WebP of 600 × 900.
    const JPEG: &[u8] = b"\xFF\xD8\xFF\xC0\x00\x11\x08\x03\x84\x02\x58";
    const WEBP: &[u8] = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9D\x01\x2A\x58\x02\x84\x03";
    let images = [
        (dir.join("cover.jpg"), [JPEG, b" own cover"].concat()),
        (dir.join("shot.webp"), [WEBP, b" own shot"].concat()),
        (dir.join("header.jpg"), [JPEG, b" own header"].concat()),
        (dir.join("hero.jpg"), [JPEG, b" own hero"].concat()),
    ];
    let reference =
        |bytes: &[u8]| json!({"blake3":blake3::hash(bytes).to_hex().as_str(),"size":bytes.len()});
    let mut manifest: serde_json::Value = serde_json::from_slice(&fixture.bytes)?;
    manifest["page"]["cover"] = reference(&images[0].1);
    manifest["page"]["screenshots"] = json!([reference(&images[1].1)]);
    manifest["page"]["header"] = reference(&images[2].1);
    manifest["page"]["hero"] = reference(&images[3].1);
    fixture.bytes = serde_json::to_vec_pretty(&manifest)?;
    std::fs::write(&fixture.manifest, &fixture.bytes)?;
    for (path, bytes) in &images {
        std::fs::write(path, bytes)?;
    }
    Ok(images.map(|(path, _)| path))
}

/// Protocol §4: the cover, header, hero and screenshots of the page are
/// objects of the release; a store that has the root has them too.
#[test]
fn stage_package_puts_the_page_images_with_the_release() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut fixture = fixture(dir.path(), false)?;
    let images = with_page_images(dir.path(), &mut fixture)?;
    let store = PackStore::open(dir.path().join("packs"))?;
    let image = |path: &PathBuf| ["--image".to_owned(), path.to_str().unwrap().to_owned()];
    // A page image without its file: the root would name an object nobody has.
    let mut args = stage_args(&fixture);
    args.extend(image(&images[0]));
    let refused = stage(&store, "stage-package", &args).unwrap_err();
    assert!(format!("{refused:#}").contains("the page names image"));
    // A file that is no still picture within its pixels is refused before
    // anything else.
    let stray = dir.path().join("stray.jpg");
    std::fs::write(&stray, b"\xFF\xD8\xFF\xC0\x00\x11\x08\x10\x01\x10\x01")?;
    let mut with_stray = stage_args(&fixture);
    with_stray.extend(images.iter().chain([&stray]).flat_map(image));
    let refused = stage(&store, "stage-package", &with_stray).unwrap_err();
    assert!(format!("{refused:#}").contains("is not a still PNG, JPEG or WebP"));
    // A file the page does not name is no object of the release.
    std::fs::write(&stray, std::fs::read(&images[0])?.repeat(2))?;
    let mut with_stray = stage_args(&fixture);
    with_stray.extend(images.iter().chain([&stray]).flat_map(image));
    let refused = stage(&store, "stage-package", &with_stray).unwrap_err();
    assert!(format!("{refused:#}").contains("is not an image of the page"));
    assert!(store.objects().is_empty());

    // The header and the hero are images of the page like the cover: each
    // needs its file.
    args.extend(image(&images[1]));
    args.extend(image(&images[2]));
    let refused = stage(&store, "stage-package", &args).unwrap_err();
    assert!(format!("{refused:#}").contains("the page names image"));
    assert!(store.objects().is_empty());

    args.extend(image(&images[3]));
    stage(&store, "stage-package", &args)?;
    let objects = store.objects();
    // manifest + content + declaration + one payload blob + four images
    assert_eq!(objects.len(), 8);
    for image in &images {
        let bytes = std::fs::read(image)?;
        let id = ObjectId::from(blake3::hash(&bytes));
        assert!(objects.contains(&id), "{} is not staged", image.display());
        assert_eq!(
            store.read_range(id, crate::ByteRange::new(0, bytes.len() as u64)?)?,
            bytes
        );
    }
    assert!(objects.contains(&ObjectId::from(blake3::hash(&fixture.bytes))));
    Ok(())
}

// ----- The packer of `blocks/1` -----

const MIB: usize = 1024 * 1024;

/// The generator of the block tests (xorshift64*): a seed gives its bytes.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    /// Bytes zstd cannot shrink.
    fn noise(&mut self, len: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(len + 8);
        while bytes.len() < len {
            bytes.extend(self.next().to_le_bytes());
        }
        bytes.truncate(len);
        bytes
    }

    /// Bytes zstd shrinks well: words of a small dictionary.
    fn text(&mut self, len: usize) -> Vec<u8> {
        const WORDS: [&str; 8] = [
            "mesh ", "texture ", "0.25 ", "vertex ", "\n", "level ", "sound ", "1024 ",
        ];
        let mut bytes = Vec::with_capacity(len + 8);
        while bytes.len() < len {
            bytes.extend(WORDS[self.below(8) as usize].as_bytes());
        }
        bytes.truncate(len);
        bytes
    }
}

fn write_file(root: &Path, path: &str, bytes: &[u8]) {
    let file = root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

/// A path under `prefix` whose file of `size` bytes ends a pack: the rule
/// of `cut.rs`, written here once more.
fn ends_pack(prefix: &str, size: u64) -> String {
    (0..)
        .map(|n| format!("{prefix}{n}.bin"))
        .find(|path| {
            let hash = blake3::hash(path.as_bytes());
            u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap()) >> 42 < size
        })
        .unwrap()
}

/// A game folder of the seed, about 16 MiB: small files of both kinds in
/// directories, empty files (the first and the last path too), a file of
/// exactly 4 MiB, one a byte longer, three files that end a pack.
fn game(root: &Path, seed: u64) {
    let mut rng = Rng(seed);
    for n in 0..120 {
        let len = rng.below(60_000) as usize;
        let bytes = if n % 3 == 0 {
            rng.noise(len)
        } else {
            rng.text(len)
        };
        write_file(root, &format!("data/d{}/file-{n:03}.bin", n % 7), &bytes);
    }
    for path in ["0-empty.txt", "data/d3/empty.cfg", "zz/last-empty"] {
        write_file(root, path, b"");
    }
    write_file(root, "exact.bin", &rng.text(4 * MIB));
    write_file(root, "over.bin", &rng.text(4 * MIB + 1));
    for prefix in ["data/d1/cut-", "m/cut-", "w/cut-"] {
        let bytes = rng.text(1_200_000);
        write_file(root, &ends_pack(prefix, 1_200_000), &bytes);
    }
    write_file(root, "Game.exe", &rng.noise(300_000));
}

fn pack_path(folder: &Path, pack: &ObjectRef) -> PathBuf {
    folder.join(format!(
        "{}.pack",
        blake3::Hash::from_bytes(pack.blake3).to_hex()
    ))
}

/// Packs `root` into `packs` at level 1.
fn pack_blocks(
    root: &Path,
    packs: &Path,
    previous: Option<(&Content, &Path)>,
) -> Result<(Authored, Content)> {
    let folders = previous.map(|(_, packs)| [packs]);
    let previous = previous
        .zip(folders.as_ref())
        .map(|((content, _), packs)| Previous { content, packs });
    let authored = author_blocks(root, packs, previous, 1)?;
    let content = Content::decode_blocks(&authored.content)?;
    assert_eq!(authored.blocks, content.blocks.len());
    assert_eq!(authored.packs, content.packs.len());
    Ok((authored, content))
}

fn count_files(folder: &Path) -> usize {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| match path.is_dir() {
            true => count_files(&path),
            false => 1,
        })
        .sum()
}

/// The player's side: the packs of `content`, found in `folders`, give
/// every file of `root` back byte for byte. `Block::decode` is the check of
/// the client: one zstd frame without a dictionary and a checksum, a window
/// of at most 16 MiB, exactly `size` bytes with the BLAKE3 of the block.
fn assert_unpacks(content: &Content, root: &Path, folders: &[&Path]) -> Result<()> {
    let packs: Vec<Vec<u8>> = content
        .packs
        .iter()
        .map(|pack| {
            let path = folders
                .iter()
                .map(|folder| pack_path(folder, pack))
                .find(|path| path.is_file())
                .expect("the pack lies in one of the folders");
            let bytes = std::fs::read(path)?;
            assert_eq!(bytes.len() as u64, pack.size);
            assert_eq!(blake3::hash(&bytes).as_bytes(), &pack.blake3);
            Ok(bytes)
        })
        .collect::<Result<_>>()?;
    let mut stream = Vec::new();
    for (block, offset) in content.blocks.iter().zip(content.offsets()?) {
        let stored = &packs[block.pack as usize][offset as usize..][..block.stored as usize];
        stream.extend_from_slice(&block.decode(stored)?);
    }
    let mut at = 0;
    for file in &content.files {
        let bytes = std::fs::read(root.join(&file.path))?;
        assert_eq!(bytes.len() as u64, file.size, "{}", file.path);
        assert!(stream[at..][..bytes.len()] == bytes[..], "{}", file.path);
        at += bytes.len();
    }
    assert_eq!(at, stream.len());
    assert_eq!(content.files.len(), count_files(root));
    Ok(())
}

/// Every entry of a folder of packs: its bytes and when it was written.
fn snapshot(
    folder: &Path,
) -> std::collections::BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let written = std::fs::metadata(&path).unwrap().modified().unwrap();
            (path.clone(), (std::fs::read(&path).unwrap(), written))
        })
        .collect()
}

/// The blocks of `new` that `old` does not have, and the packs.
fn fresh(old: &Content, new: &Content) -> (usize, usize) {
    let key = |block: &Block| (block.blake3, block.size, block.codec, block.stored);
    let blocks: std::collections::HashSet<_> = old.blocks.iter().map(key).collect();
    let packs: std::collections::HashSet<_> = old.packs.iter().collect();
    (
        new.blocks
            .iter()
            .filter(|block| !blocks.contains(&key(block)))
            .count(),
        new.packs
            .iter()
            .filter(|pack| !packs.contains(pack))
            .count(),
    )
}

#[test]
fn blocks_give_every_file_back() -> Result<()> {
    for seed in [1, 2] {
        let dir = tempfile::tempdir()?;
        let (root, packs) = (dir.path().join("game"), dir.path().join("packs"));
        game(&root, seed);
        let (authored, content) = pack_blocks(&root, &packs, None)?;
        assert_unpacks(&content, &root, &[&packs])?;
        // Every block was compressed, every pack written; the text shrank.
        assert_eq!(authored.compressed, content.blocks.len());
        assert_eq!(authored.written, content.packs.len());
        assert!(authored.stored < authored.bytes * 3 / 4);
        // Three files end a pack; only empty files follow the last.
        assert!(content.packs.len() >= 3, "{} packs", content.packs.len());
        // A block holds at most 4 MiB; the file of exactly 4 MiB is one
        // block, the file a byte longer is that and a block of one byte.
        let sizes: Vec<u64> = content.blocks.iter().map(|block| block.size).collect();
        assert!(sizes.iter().all(|size| *size <= 4 * MIB as u64));
        let whole = sizes.iter().filter(|size| **size == 4 * MIB as u64);
        assert_eq!(whole.count(), 2);
        assert!(sizes.windows(2).any(|pair| pair == [4 * MIB as u64, 1]));
        // Small files share blocks: fewer blocks than files.
        assert!(content.blocks.len() < 60, "{} blocks", content.blocks.len());
    }
    Ok(())
}

#[test]
fn a_file_from_512_kib_gets_isolated_64_mib_packs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs) = (dir.path().join("game"), dir.path().join("packs"));
    write_file(&root, "a.txt", b"before the big file");
    write_file(&root, "m.bin", &[3u8; 600 * 1024]);
    write_file(&root, "n.txt", b"between isolated files");
    write_file(&root, "z.txt", b"after the big file");
    // Zeros, so that neither the folder nor the packs fill the disk.
    let size = 128 * MIB as u64 + 7;
    std::fs::File::create(root.join("big.bin"))?.set_len(size)?;
    let (_, content) = pack_blocks(&root, &packs, None)?;
    assert_unpacks(&content, &root, &[&packs])?;
    // a.txt | 32 blocks of 4 MiB and one of 7 bytes | m.bin | n.txt + z.txt
    let sizes: Vec<u64> = content.blocks.iter().map(|block| block.size).collect();
    assert_eq!(sizes.len(), 36);
    assert_eq!((sizes[0], sizes[33], sizes[34], sizes[35]), (19, 7, 600 * 1024, 40));
    let of = |index: usize| content.blocks[index].pack;
    assert_eq!((of(0), of(1), of(17), of(33), of(34), of(35)), (0, 1, 2, 3, 4, 5));
    assert_eq!(content.packs.len(), 6);
    Ok(())
}

#[test]
fn packing_again_copies_every_block_and_writes_no_pack() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs) = (dir.path().join("game"), dir.path().join("packs"));
    game(&root, 3);
    let (first, content) = pack_blocks(&root, &packs, None)?;
    let before = snapshot(&packs);

    // The previous release in the same folder.
    let (again, _) = pack_blocks(&root, &packs, Some((&content, &packs)))?;
    assert_eq!((again.compressed, again.written), (0, 0));
    assert_eq!(again.content, first.content);
    assert!(snapshot(&packs) == before);

    // The previous release in another folder: the packs stay there.
    let other = dir.path().join("other");
    let (again, _) = pack_blocks(&root, &other, Some((&content, &packs)))?;
    assert_eq!((again.compressed, again.written), (0, 0));
    assert_eq!(again.content, first.content);
    assert_eq!(count_files(&other), 0);
    assert!(snapshot(&packs) == before);

    // No previous release, but the packs of an interrupted run: finished
    // packs are known by their companions.
    let (again, _) = pack_blocks(&root, &packs, None)?;
    assert_eq!((again.compressed, again.written), (0, 0));
    assert_eq!(again.content, first.content);
    assert!(snapshot(&packs) == before);
    Ok(())
}

#[test]
fn an_interrupted_packing_compresses_only_what_is_missing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs) = (dir.path().join("game"), dir.path().join("packs"));
    game(&root, 4);
    let (first, content) = pack_blocks(&root, &packs, None)?;
    // The run stopped before its last pack: no pack, no companion; a
    // temporary file is left.
    let last = *content.packs.last().unwrap();
    std::fs::remove_file(pack_path(&packs, &last))?;
    std::fs::remove_file(pack_path(&packs, &last).with_extension("blocks"))?;
    std::fs::write(packs.join("pack.tmp"), b"half a pack")?;
    let lost = content
        .blocks
        .iter()
        .filter(|block| block.pack as usize == content.packs.len() - 1)
        .count();
    let (again, same) = pack_blocks(&root, &packs, None)?;
    assert_eq!((again.compressed, again.written), (lost, 1));
    assert_eq!(again.content, first.content);
    assert!(!packs.join("pack.tmp").exists());
    assert_unpacks(&same, &root, &[&packs])?;
    Ok(())
}

/// A change of one small file — its bytes, its length — or one more small
/// file changes at most two blocks and two packs; every other block is
/// stored byte for byte as before.
#[test]
fn a_small_change_changes_at_most_two_blocks_and_two_packs() -> Result<()> {
    type Change = fn(&Path, &mut Rng);
    let changes: [Change; 4] = [
        // Other bytes of the same length.
        |root, rng| write_file(root, "data/d3/file-017.bin", &rng.text(9_000)),
        // A longer and a shorter file.
        |root, rng| {
            let path = root.join("data/d5/file-040.bin");
            let mut bytes = std::fs::read(&path).unwrap();
            bytes.extend(rng.noise(5_000));
            std::fs::write(path, bytes).unwrap();
        },
        |root, _| write_file(root, "data/d2/file-100.bin", b"short now"),
        // One more file.
        |root, rng| write_file(root, "data/d4/added.bin", &rng.text(30_000)),
    ];
    for seed in [5, 6, 7] {
        let dir = tempfile::tempdir()?;
        let (root, packs) = (dir.path().join("game"), dir.path().join("packs"));
        game(&root, seed);
        // Same length: the first change must not change the plan.
        write_file(&root, "data/d3/file-017.bin", &Rng(seed).noise(9_000));
        let (_, mut content) = pack_blocks(&root, &packs, None)?;
        let mut rng = Rng(seed + 100);
        for (number, change) in changes.iter().enumerate() {
            change(&root, &mut rng);
            let next = dir.path().join(format!("packs-{number}"));
            let before = snapshot(&packs);
            let (authored, changed) = pack_blocks(&root, &next, Some((&content, &packs)))?;
            let (blocks, new_packs) = fresh(&content, &changed);
            let what = format!("seed {seed}, change {number}: {blocks} blocks, {new_packs} packs");
            assert!(blocks >= 1 && new_packs <= 2 && new_packs >= 1, "{what}");
            // Only the new blocks were compressed, only the new packs written.
            assert_eq!(authored.compressed, blocks, "{what}");
            assert_eq!(authored.written, new_packs, "{what}");
            assert_eq!(count_files(&next), 2 * new_packs, "{what}");
            assert!(snapshot(&packs) == before);
            assert_unpacks(&changed, &root, &[&next, &packs])?;
            // The next change starts from this release, its packs together.
            for (path, (bytes, _)) in snapshot(&next) {
                std::fs::write(packs.join(path.file_name().unwrap()), bytes)?;
            }
            content = changed;
        }
    }
    Ok(())
}

#[test]
fn what_zstd_cannot_shrink_is_stored_as_it_is() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs) = (dir.path().join("game"), dir.path().join("packs"));
    let mut rng = Rng(8);
    write_file(&root, "noise.bin", &rng.noise(2 * MIB + 5));
    write_file(&root, "small-noise.bin", &rng.noise(70_000));
    let (authored, content) = pack_blocks(&root, &packs, None)?;
    assert!(content
        .blocks
        .iter()
        .all(|block| block.codec == Codec::Raw && block.stored == block.size));
    assert_eq!(authored.stored, authored.bytes);
    assert_unpacks(&content, &root, &[&packs])?;

    // A ~30% compressible file falls short of the 2x cutoff and stays Raw,
    // while highly compressible text next to it becomes a zstd frame.
    let mut moderate = rng.noise(1_400_000);
    moderate.extend(std::iter::repeat_n(b'a', 600_000));
    write_file(&root, "moderate.bin", &moderate);
    write_file(&root, "text.txt", &rng.text(2 * MIB));
    let (_, content) = pack_blocks(&root, &packs, Some((&content, &packs)))?;
    let zstd = content.blocks.iter().filter(|b| b.codec == Codec::Zstd);
    assert!(zstd.clone().count() == 1 && zstd.clone().all(|b| b.stored * 2 <= b.size));
    assert!(content
        .blocks
        .iter()
        .filter(|b| b.codec == Codec::Raw)
        .all(|b| b.stored == b.size));
    assert_unpacks(&content, &root, &[&packs])?;
    Ok(())
}

#[test]
fn a_file_that_changes_while_it_is_packed_is_refused() -> Result<()> {
    // The inventory and the packing read the same bytes, or the packing
    // stops: here the list says one thing and the folder another.
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("game");
    write_file(&root, "Game.exe", b"the bytes of the inventory");
    let mut files = vec![file("Game.exe", b"the bytes of the inventory")];
    let packs = dir.path().join("packs");
    let root = root.canonicalize()?;
    assert!(super::cut::pack(&root, files.clone(), &packs, None, 1).is_ok());
    for bytes in [
        b"THE bytes of the inventory".as_slice(),
        b"the bytes of the inventory and more",
        b"the bytes",
    ] {
        std::fs::write(root.join("Game.exe"), bytes)?;
        let refused = super::cut::pack(&root, files.clone(), &packs, None, 1);
        let refused = format!("{:#}", refused.err().unwrap());
        assert!(refused.contains("changed while it was packed"), "{refused}");
    }
    // A listed empty file that is not empty any more.
    std::fs::write(root.join("Game.exe"), b"the bytes of the inventory")?;
    write_file(&root, "empty.txt", b"not empty");
    files.push(file("empty.txt", b""));
    assert!(super::cut::pack(&root, files, &packs, None, 1).is_err());
    assert!(!packs.join("pack.tmp").exists());
    Ok(())
}

/// The plan of a big game, without its bytes: 40 000 files, 150 GiB.
#[test]
fn the_cut_keeps_its_limits_on_a_big_game() {
    let mut rng = Rng(9);
    let mut files: Vec<PackageFile> = (0..40_000)
        .map(|n| {
            let size = match n % 1000 {
                0 => 0,
                1 if n < 5000 => 20 * 1024 * MIB as u64 + rng.below(1000),
                2 => 128 * MIB as u64,
                3 => MIB as u64,
                4 => MIB as u64 - 1,
                5..=40 => rng.below(64 * MIB as u64),
                _ => rng.below(400_000),
            };
            PackageFile {
                path: format!("d{}/f{n}", rng.below(50)),
                size,
                blake3: [0; 32],
            }
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let pieces = cut(&files);
    let total: u64 = files.iter().map(|file| file.size).sum();
    assert!(total > 150 * 1024 * MIB as u64);
    assert_eq!(pieces.iter().map(|piece| piece.size).sum::<u64>(), total);
    assert!(pieces.len() <= dodged_package::MAX_BLOCKS);
    assert!(pieces
        .iter()
        .all(|piece| (1..=4 * MIB as u64).contains(&piece.size)));
    // Packs are numbered in order, each at most 64 MiB of file bytes.
    let mut packs = vec![0u64; pieces.last().unwrap().pack as usize + 1];
    for pair in pieces.windows(2) {
        assert!(pair[1].pack == pair[0].pack || pair[1].pack == pair[0].pack + 1);
    }
    for piece in &pieces {
        packs[piece.pack as usize] += piece.size;
    }
    assert!(packs
        .iter()
        .all(|size| (1..=64 * MIB as u64).contains(size)));
    // Where blocks and packs begin, in bytes of the stream.
    let mut at = 0u64;
    let mut block_starts = std::collections::HashSet::from([total]);
    let mut pack_starts = std::collections::HashSet::from([total]);
    let mut piece_ranges = Vec::with_capacity(pieces.len());
    for (index, piece) in pieces.iter().enumerate() {
        block_starts.insert(at);
        if index == 0 || pieces[index - 1].pack != piece.pack {
            pack_starts.insert(at);
        }
        let next = at + piece.size;
        piece_ranges.push((at, next, piece.pack));
        at = next;
    }
    let mut large_packs = std::collections::HashSet::new();
    let mut p_idx = 0usize;
    let mut at = 0u64;
    for file in &files {
        let end = at + file.size;
        // A file from 256 KiB has blocks of its own, from 512 KiB packs of its own.
        if file.size >= 256 * 1024 {
            assert!(block_starts.contains(&at) && block_starts.contains(&end));
        }
        if file.size >= 512 * 1024 {
            assert!(pack_starts.contains(&at) && pack_starts.contains(&end));
            while p_idx < piece_ranges.len() && piece_ranges[p_idx].1 <= at {
                p_idx += 1;
            }
            let mut scan = p_idx;
            while scan < piece_ranges.len() && piece_ranges[scan].0 < end {
                large_packs.insert(piece_ranges[scan].2 as usize);
                scan += 1;
            }
        }
        at = end;
    }
    assert!(packs
        .iter()
        .enumerate()
        .all(|(idx, size)| large_packs.contains(&idx) || *size <= 8 * MIB as u64));
    assert!(pieces.len() < 80_000, "{} blocks", pieces.len());
    assert!(packs.len() < 8_000, "{} packs", packs.len());
}

/// A sparse file of 20 GiB (above the 16 GiB an object of the old form may
/// have) is packed block by block; the memory is the blocks in flight.
/// `cargo test -p dodged-net --lib a_sparse_file_of_20_gib -- --ignored`
#[cfg(windows)]
#[test]
#[ignore = "reads 20 GiB twice"]
fn a_sparse_file_of_20_gib_is_packed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs) = (dir.path().join("game"), dir.path().join("packs"));
    write_file(&root, "Game.exe", b"never executed");
    let big = root.join("world.bin");
    let size = 20 * 1024 * MIB as u64;
    let file = std::fs::File::create(&big)?;
    // Without the sparse flag the file would take 20 GiB of the disk.
    let flagged = std::process::Command::new("fsutil")
        .args(["sparse", "setflag"])
        .arg(&big)
        .status()?;
    assert!(flagged.success(), "fsutil sparse setflag");
    file.set_len(size)?;
    drop(file);
    let (authored, content) = pack_blocks(&root, &packs, None)?;
    assert_eq!(authored.bytes, size + 14);
    assert_eq!(content.blocks.len(), 5120 + 1);
    // 64 MiB of the file in a pack, and the pack of Game.exe.
    assert_eq!(content.packs.len(), 320 + 1);
    assert!(authored.stored < 16 * MIB as u64);
    // The first and the last block of the file decode to zeros.
    let offsets = content.offsets()?;
    for index in [1, 5120] {
        let block = content.blocks[index];
        let pack = std::fs::read(pack_path(&packs, &content.packs[block.pack as usize]))?;
        let stored = &pack[offsets[index] as usize..][..block.stored as usize];
        assert!(block.decode(stored)?.iter().all(|byte| *byte == 0));
    }
    Ok(())
}

#[test]
fn changing_one_file_keeps_every_other_medium_and_large_file_pack_identical() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs_v1, packs_v2) = (
        dir.path().join("game"),
        dir.path().join("packs-v1"),
        dir.path().join("packs-v2"),
    );
    let mut rng = Rng(11);
    write_file(&root, "a_tiny.txt", b"small config v1");
    write_file(&root, "assets/level1.pak", &rng.noise(900 * 1024));
    write_file(&root, "assets/level2.pak", &rng.text(2 * MIB));
    write_file(&root, "assets/level3.pak", &rng.noise(3 * MIB));
    write_file(&root, "z_tiny.txt", b"end config v1");

    let (_, v1) = pack_blocks(&root, &packs_v1, None)?;
    // Change a small file and add a new medium file; all 3 unchanged >=512 KiB
    // level files must keep the exact same pack BLAKE3 hashes.
    write_file(&root, "a_tiny.txt", b"small config v2 extended");
    write_file(&root, "assets/level1b.pak", &rng.noise(700 * 1024));

    let (authored_v2, v2) = pack_blocks(&root, &packs_v2, Some((&v1, &packs_v1)))?;
    let v1_packs: std::collections::HashSet<_> = v1.packs.iter().copied().collect();
    let reused: Vec<_> = v2.packs.iter().filter(|p| v1_packs.contains(p)).collect();
    // level1, level2, level3 AND z_tiny.txt (in its own trailing bucket after level3)
    assert_eq!(reused.len(), 4);
    assert_eq!(authored_v2.written, 2); // updated a_tiny + new level1b
    assert_unpacks(&v2, &root, &[&packs_v2, &packs_v1])?;
    Ok(())
}

#[test]
fn editing_inside_a_large_file_only_changes_its_touched_64_mib_pack() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs_v1, packs_v2) = (
        dir.path().join("game"),
        dir.path().join("packs-v1"),
        dir.path().join("packs-v2"),
    );
    // 140 MiB sparse-friendly large file (3 packs: 64 MiB + 64 MiB + 12 MiB)
    let big_path = root.join("huge.pak");
    std::fs::create_dir_all(&root)?;
    let file = std::fs::File::create(&big_path)?;
    file.set_len(140 * MIB as u64)?;
    drop(file);

    let (_, v1) = pack_blocks(&root, &packs_v1, None)?;
    assert_eq!(v1.packs.len(), 3);

    // Patch 16 bytes inside the middle 64 MiB pack (~80 MiB offset).
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().write(true).open(&big_path)?;
        f.seek(SeekFrom::Start(80 * MIB as u64))?;
        f.write_all(&Rng(42).noise(64))?;
    }
    let (authored_v2, v2) = pack_blocks(&root, &packs_v2, Some((&v1, &packs_v1)))?;
    assert_eq!(v2.packs.len(), 3);
    let v1_packs: std::collections::HashSet<_> = v1.packs.iter().copied().collect();
    let unchanged = v2.packs.iter().filter(|p| v1_packs.contains(p)).count();
    assert_eq!(unchanged, 2, "first and third 64 MiB packs stay identical");
    assert_eq!(authored_v2.written, 1);
    assert_unpacks(&v2, &root, &[&packs_v2, &packs_v1])?;
    Ok(())
}

#[test]
fn repacking_reuses_blocks_from_compacted_slices() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (root, packs_v1, packs_v2) = (
        dir.path().join("game"),
        dir.path().join("packs-v1"),
        dir.path().join("packs-v2"),
    );
    let mut rng = Rng(99);
    let raw_bytes = rng.noise(600 * 1024);
    write_file(&root, "assets/raw.bin", &raw_bytes);
    write_file(&root, "small.cfg", b"v1");
    let (_, v1) = pack_blocks(&root, &packs_v1, None)?;

    // Compact raw.bin's pack from .pack to .slices pointing to `root`
    let raw_pack_idx = v1
        .blocks
        .iter()
        .find_map(|b| {
            v1.raw_pack_slices(b.pack as usize)
                .map(|_| b.pack as usize)
        })
        .expect("pure raw pack for raw.bin");
    let slices = v1.raw_pack_slices(raw_pack_idx).unwrap();
    let pack_ref = v1.packs[raw_pack_idx];
    std::fs::remove_file(pack_path(&packs_v1, &pack_ref))?;
    let slices_path = crate::packstore::slices_object_path(
        &packs_v1,
        crate::ObjectId::from_bytes(pack_ref.blake3),
    );
    let map = dodged_package::PackSlices {
        base: root.canonicalize()?,
        slices,
    };
    dodged_package::replace_file(&slices_path, &serde_json::to_vec(&map)?)?;

    // Modify small.cfg only; raw.bin must reuse the compacted .slices without writing a pack
    write_file(&root, "small.cfg", b"v2");
    let (authored_v2, v2) = pack_blocks(&root, &packs_v2, Some((&v1, &packs_v1)))?;
    assert_eq!(authored_v2.written, 1);
    assert!(v2.packs.contains(&pack_ref));
    assert!(!pack_path(&packs_v2, &pack_ref).exists());

    // Now test copying a prefix from `PackSource::Slices` in `PackBuilder::file`:
    // put two 300 KiB incompressible files in a shared raw bucket pack, compact to `.slices`
    // pointing to `shared_root_v1`, temporarily hard-link `shared_root_v1/a.bin` (so
    // `.slices` shared-read is exercised), change `b.bin` in a clean `shared_root_v2` tree, and repack.
    let (shared_root_v1, shared_root_v2, p1, p2) = (
        dir.path().join("shared-bucket-v1"),
        dir.path().join("shared-bucket-v2"),
        dir.path().join("p1"),
        dir.path().join("p2"),
    );
    let part_a = rng.noise(300 * 1024);
    let mut part_b = rng.noise(300 * 1024);
    write_file(&shared_root_v1, "a.bin", &part_a);
    write_file(&shared_root_v1, "b.bin", &part_b);
    let (_, bucket_v1) = pack_blocks(&shared_root_v1, &p1, None)?;
    assert_eq!(bucket_v1.packs.len(), 1);
    let bucket_idx = 0usize;
    let bucket_ref = bucket_v1.packs[bucket_idx];
    let bucket_slices = bucket_v1.raw_pack_slices(bucket_idx).expect("pure raw bucket");
    std::fs::remove_file(pack_path(&p1, &bucket_ref))?;
    let bucket_slices_path = crate::packstore::slices_object_path(
        &p1,
        crate::ObjectId::from_bytes(bucket_ref.blake3),
    );
    let bucket_map = dodged_package::PackSlices {
        base: shared_root_v1.canonicalize()?,
        slices: bucket_slices,
    };
    dodged_package::replace_file(&bucket_slices_path, &serde_json::to_vec(&bucket_map)?)?;
    std::fs::hard_link(shared_root_v1.join("a.bin"), dir.path().join("a.link"))?;
    part_b[0] ^= 0xff;
    write_file(&shared_root_v2, "a.bin", &part_a);
    write_file(&shared_root_v2, "b.bin", &part_b);
    let (bucket_authored_v2, bucket_v2) =
        pack_blocks(&shared_root_v2, &p2, Some((&bucket_v1, &p1)))?;
    assert_eq!(bucket_authored_v2.written, 1);
    assert_unpacks(&bucket_v2, &shared_root_v2, &[&p2, &p1])?;
    Ok(())
}

/// Sealed PackStore packs (`.pack` + `.state` + `.obao`) trigger whole-bucket
/// fast-path reuse: unchanged large files skip re-reading and re-decoding their
/// previous packs while producing an identical `content.json`.
#[test]
fn fast_path_reuses_trusted_buckets_without_rereading_packs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("game");
    let p1 = dir.path().join("p1");
    let p2 = dir.path().join("p2");
    let store_dir = dir.path().join("store");
    let mut rng = Rng(42);
    write_file(&root, "big-text.dat", &rng.text(700 * 1024));
    write_file(&root, "big-raw.bin", &rng.noise(700 * 1024));
    write_file(&root, "patch.cfg", b"version=1");

    let (_, v1) = pack_blocks(&root, &p1, None)?;
    assert_eq!(v1.packs.len(), 3);

    // Seal every v1 pack into a real PackStore so `.state` + `.obao` exist.
    let store = crate::PackStore::open(&store_dir)?;
    for pack in &v1.packs {
        let id = crate::ObjectId::from_bytes(pack.blake3);
        let staging = store_dir.join(crate::STAGING_DIR);
        std::fs::create_dir_all(&staging)?;
        std::fs::copy(
            pack_path(&p1, pack),
            staging.join(format!("{}.pack", id.hex())),
        )?;
        store.adopt(id, pack.size).expect("adopt pack");
    }

    // Mutate only the small file; both large isolated files must reuse via fast-path.
    write_file(&root, "patch.cfg", b"version=2");
    let (authored_v2, v2) = pack_blocks(&root, &p2, Some((&v1, &store_dir)))?;
    assert_eq!(authored_v2.written, 1);
    assert_eq!(authored_v2.compressed, 1);
    assert_eq!(v2.packs.len(), 3);
    let kept = v2
        .packs
        .iter()
        .filter(|pack| v1.packs.contains(pack))
        .count();
    assert_eq!(kept, 2);
    assert_unpacks(&v2, &root, &[&p2, &store_dir])?;
    Ok(())
}
