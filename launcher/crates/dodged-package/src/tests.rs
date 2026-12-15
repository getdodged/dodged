use super::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn hash(bytes: &[u8]) -> Hash {
    *blake3::hash(bytes).as_bytes()
}
fn hex(hash: &Hash) -> String {
    blake3::Hash::from_bytes(*hash).to_hex().to_string()
}
fn file(path: &str, bytes: &[u8]) -> PackageFile {
    PackageFile {
        path: path.into(),
        size: bytes.len() as u64,
        blake3: hash(bytes),
    }
}
fn reference(bytes: &[u8]) -> Value {
    json!({"blake3": hex(&hash(bytes)), "size": bytes.len()})
}
const KEY: Hash = [0x11; 32];

fn manifest_value(content: &[u8]) -> Value {
    json!({"format":3,"kind":"game","gameKey":hex(&KEY),"version":"1.0",
        "requires":["native-windows-x64/1"],"permissions":{},"page":{"title":"Fixture"},
        "payload":{"entrypoint":"Game.exe","content":reference(content)}})
}
fn package(manifest: &Value, content: &[u8]) -> anyhow::Result<Package> {
    let bytes = serde_json::to_vec(manifest)?;
    Package::new(Manifest::decode_verified(&hash(&bytes), &bytes)?, content)
}
fn content(files: Vec<PackageFile>, packs: Vec<Pack>) -> Vec<u8> {
    Content::whole_files(files, packs)
        .unwrap()
        .encode()
        .unwrap()
}
fn originals() -> OriginalAssets {
    OriginalAssets {
        schema: 1,
        profile: "pbo-v1".into(),
        sources: vec![AssetSource {
            id: "orig".into(),
            product: Product::Steam { app_id: 480 },
            discovery: None,
            variants: vec![AssetVariant {
                id: "test-fixture".into(),
                files: vec![file("Addons/a.pbo", b"original fixture")],
            }],
        }],
        assets: vec![],
        outputs: vec![],
    }
}

// ---- The shared corpus `spec/vectors/package/{ok,bad}/` ----

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../spec/vectors/package")
}

/// Appends an unknown member `pad` so that the object is exactly `target`
/// bytes of compact JSON.
fn pad(bytes: &mut Vec<u8>, target: usize) {
    assert_eq!(bytes.pop(), Some(b'}'));
    let comma = if bytes.len() > 1 { "," } else { "" };
    let fixed = bytes.len() + comma.len() + r#""pad":""}"#.len();
    let fill = "x".repeat(target.checked_sub(fixed).expect("padTo is too small"));
    bytes.extend(format!(r#"{comma}"pad":"{fill}"}}"#).as_bytes());
    assert_eq!(bytes.len(), target);
}

fn substitute(value: &mut Value, name: &str, with: &Value) {
    match value {
        Value::String(text) if text == name => *value = with.clone(),
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| substitute(item, name, with)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|item| substitute(item, name, with)),
        _ => {}
    }
}

/// Bytes of one object of a case: compact JSON of `case[key]`, padded.
fn object_bytes(case: &Value, key: &str) -> Option<Vec<u8>> {
    let mut value = case.get(key)?.clone();
    if key == "content" {
        if let Some(many) = case.get("contentFiles") {
            let files = value["files"].as_array_mut().unwrap();
            for index in 0..many["count"].as_u64().unwrap() {
                let mut entry = many.clone();
                let entry = entry.as_object_mut().unwrap();
                entry.remove("count");
                let path = entry["path"]
                    .as_str()
                    .unwrap()
                    .replace("{i}", &index.to_string());
                entry.insert("path".into(), path.into());
                files.push(Value::Object(entry.clone()));
            }
        }
        if let Some(many) = case.get("contentBlocks") {
            let number = |name: &str| many[name].as_u64().unwrap();
            let (count, per_pack, stored) = (number("count"), number("perPack"), number("stored"));
            let first = value["packs"].as_array().unwrap().len() as u64;
            let blocks = value["blocks"].as_array_mut().unwrap();
            for index in 0..count {
                blocks.push(json!({"size": many["size"], "blake3": many["blake3"],
                    "pack": first + index / per_pack, "codec": many["codec"], "stored": stored}));
            }
            let packs = value["packs"].as_array_mut().unwrap();
            for pack in 0..count.div_ceil(per_pack) {
                let blocks = per_pack.min(count - pack * per_pack);
                packs.push(json!({"size": blocks * stored, "blake3": many["packBlake3"]}));
            }
        }
    }
    let mut bytes = serde_json::to_vec(&value).unwrap();
    if let Some(target) = case.get(format!("{key}PadTo").as_str()) {
        pad(&mut bytes, target.as_u64().unwrap() as usize);
    }
    Some(bytes)
}

fn unhex(text: &Value) -> Vec<u8> {
    let text = text.as_str().unwrap().as_bytes();
    let digit = |c: u8| (c as char).to_digit(16).unwrap() as u8;
    text.chunks(2)
        .map(|pair| digit(pair[0]) << 4 | digit(pair[1]))
        .collect()
}

/// The files of `content` from the bytes of its packs: every block decoded
/// and checked, every file checked against its BLAKE3. Path -> hex.
fn unpack(content: &Content, packs: &[Vec<u8>]) -> anyhow::Result<Value> {
    assert_eq!(
        packs.len(),
        content.packs.len(),
        "packBytes names every pack"
    );
    for (pack, bytes) in content.packs.iter().zip(packs) {
        assert_eq!(pack.blake3, hash(bytes), "packBytes differ from the pack");
    }
    let mut stream = Vec::new();
    for (block, offset) in content.blocks.iter().zip(content.offsets()?) {
        let stored = &packs[block.pack as usize][offset as usize..][..block.stored as usize];
        stream.extend_from_slice(&block.decode(stored)?);
    }
    let mut files = serde_json::Map::new();
    let mut rest = stream.as_slice();
    for file in &content.files {
        let (bytes, after) = rest.split_at(file.size as usize);
        anyhow::ensure!(hash(bytes) == file.blake3, "file does not match its BLAKE3");
        let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        files.insert(file.path.clone(), text.into());
        rest = after;
    }
    Ok(files.into())
}

/// Everything a client checks for one case; returns facts for `expect`.
fn run_case(case: &Value) -> anyhow::Result<Value> {
    let content = object_bytes(case, "content");
    let assets = object_bytes(case, "originalAssets");
    let list = object_bytes(case, "list");
    let source = object_bytes(case, "source");
    let bytes = match case.get("manifestText") {
        Some(text) => text.as_str().unwrap().as_bytes().to_vec(),
        None => {
            let mut manifest = case["manifest"].clone();
            for (name, object) in [
                ("$content", &content),
                ("$originalAssets", &assets),
                ("$list", &list),
                ("$source", &source),
            ] {
                if let Some(object) = object {
                    substitute(&mut manifest, name, &reference(object));
                }
            }
            let mut bytes = serde_json::to_vec(&manifest).unwrap();
            if let Some(target) = case.get("manifestPadTo") {
                pad(&mut bytes, target.as_u64().unwrap() as usize);
            }
            bytes
        }
    };
    let manifest = Manifest::decode_verified(&hash(&bytes), &bytes)?;
    let record = match case.get("record") {
        Some(record) => hex32("record", record.as_str().unwrap())?,
        None => manifest.game_key,
    };
    manifest.check_record(&record)?;
    let mut facts = json!({
        "kind": match manifest.kind { Kind::Game => "game", Kind::CuratorList => "curator-list", Kind::Launcher => "launcher" },
        "requires": manifest.requires,
        "permissions": manifest.permissions,
        "selfLabels": manifest.page.self_labels,
        "parent": manifest.parent().map(|parent| hex(&parent)),
        "pathKeys": case.get("expect").and_then(|e| e.get("pathKeys")).map(|keys| {
            keys.as_object().unwrap().keys().map(|path| (path.clone(), Value::from(path_key(path)))).collect::<serde_json::Map<_, _>>()
        }),
    });
    if let Some(source) = &source {
        facts["sourceFiles"] = manifest.decode_source(source)?.files.len().into();
    }
    if manifest.game().is_some() {
        let package = Package::new(manifest, &content.expect("a game case has content"))?;
        facts["objects"] = package.objects().len().into();
        facts["files"] = package.files().len().into();
        if let Some(packs) = case.get("packBytes") {
            let packs: Vec<_> = packs.as_array().unwrap().iter().map(unhex).collect();
            facts["fileBytes"] = unpack(&package.content, &packs)?;
        }
        if let Some(assets) = assets {
            package.decode_original_assets(&assets)?;
        }
    } else {
        let list = manifest.decode_list(&list.expect("a list case has list.json"))?;
        facts["labels"] = list
            .labels
            .iter()
            .map(|label| json!({"val": label.val, "known": label.known()}))
            .collect();
        facts["objections"] = list
            .labels
            .iter()
            .filter(|l| l.review() == Some(Review::Object))
            .map(|l| json!({"built": l.built.map(|b| hex(&b)), "at": l.at}))
            .collect();
        facts["picks"] = list.picks.len().into();
    }
    Ok(facts)
}

#[test]
fn shared_corpus() {
    let mut failures = Vec::new();
    let mut counts = [0; 2];
    for (index, verdict) in ["ok", "bad"].into_iter().enumerate() {
        let mut entries: Vec<_> = std::fs::read_dir(corpus().join(verdict))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let case: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(
                case["verdict"], verdict,
                "{name}: verdict differs from its directory"
            );
            assert!(case["reason"].is_string(), "{name}: no reason");
            counts[index] += 1;
            match (run_case(&case), verdict) {
                (Ok(facts), "ok") => {
                    if let Some(expect) = case.get("expect").and_then(Value::as_object) {
                        for (key, wanted) in expect {
                            if &facts[key] != wanted {
                                failures.push(format!(
                                    "{name}: {key} = {}, expected {wanted}",
                                    facts[key]
                                ));
                            }
                        }
                    }
                }
                (Ok(_), _) => failures.push(format!("{name}: accepted")),
                (Err(error), "ok") => failures.push(format!("{name}: refused: {error:#}")),
                (Err(error), _) => {
                    let wanted = case["error"].as_str().expect("a bad case names its error");
                    if !format!("{error:#}").contains(wanted) {
                        failures.push(format!(
                            "{name}: refused for another reason: {error:#} (expected {wanted:?})"
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(
        counts[0] >= 20 && counts[1] >= 60,
        "corpus is smaller than expected: {counts:?}"
    );
}

/// The values this crate knows are in `spec/registry.json` under their names.
#[test]
fn registry_lists_kinds_requires_permissions_and_labels() {
    let registry: Value =
        serde_json::from_slice(&std::fs::read(corpus().join("../../registry.json")).unwrap())
            .unwrap();
    assert_eq!(registry["manifestFormat"], MANIFEST_FORMAT);
    let keys = |name: &str| -> Vec<String> {
        let mut keys: Vec<_> = registry[name]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    };
    let sorted = |mut values: Vec<&str>| {
        values.sort();
        values.into_iter().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(
        keys("kind"),
        sorted(vec!["game", "curator-list", "launcher"])
    );
    assert_eq!(
        keys("requires"),
        sorted(vec![NATIVE_WINDOWS_X64, BYOA, BLOCKS, DEPS])
    );
    assert_eq!(
        keys("blockCodecs"),
        sorted(vec![Codec::Raw.name(), Codec::Zstd.name()])
    );
    assert_eq!(
        keys("permissions"),
        sorted(
            serde_json::to_value(Permissions::default())
                .unwrap()
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect()
        )
    );
    assert_eq!(
        keys("curatorLabels"),
        sorted(LABELS.iter().chain(REVIEWS).copied().collect())
    );
}

// ---- Unit tests of what the corpus cannot show ----

#[test]
fn old_content_reads_into_blocks_and_packs_are_the_network_objects() {
    let files = vec![
        file("Game.exe", b"exe"),
        file("small.dll", b"dll"),
        file("standalone.bin", b"standalone"),
        file("blank.txt", b""),
        file("copy.dll", b"exe"),
    ];
    let pack = ObjectRef {
        blake3: hash(b"exedll"),
        size: 6,
    };
    let packs = vec![Pack {
        object: pack,
        members: vec![0, 1],
    }];
    let bytes = content(files.clone(), packs);
    let decoded = Content::decode(&bytes).unwrap();
    // Every non-empty file is one raw block; a file outside the packs is a
    // pack of its own, after the packs of the wire.
    let raw = |file: &PackageFile, pack: u32| Block {
        size: file.size,
        blake3: file.blake3,
        pack,
        codec: Codec::Raw,
        stored: file.size,
    };
    let (standalone, copy) = (ObjectRef::from(&files[2]), ObjectRef::from(&files[4]));
    assert_eq!(
        decoded,
        Content {
            blocks: vec![
                raw(&files[0], 0),
                raw(&files[1], 0),
                raw(&files[2], 1),
                raw(&files[4], 2)
            ],
            packs: vec![pack, standalone, copy],
            files,
        }
    );
    assert_eq!(decoded.offsets().unwrap(), [0, 3, 0, 0]);
    assert_eq!(
        decoded.plain_files().unwrap(),
        [Some((0, 0)), Some((0, 3)), Some((1, 0)), None, Some((2, 0))]
    );
    assert_eq!(decoded.encode().unwrap(), bytes);
    let package = package(&manifest_value(&bytes), &bytes).unwrap();
    // content.json, the pack, the standalone file; copy.dll has the bytes of
    // a packed file but stays its own network object.
    let content = ObjectRef {
        blake3: hash(&bytes),
        size: bytes.len() as u64,
    };
    assert_eq!(package.objects(), vec![content, pack, standalone, copy]);
}

#[test]
fn a_pack_of_one_file_is_written_as_a_file_outside_the_packs() {
    let files = vec![file("Game.exe", b"exe"), file("a.dll", b"dll")];
    let alone = Pack {
        object: ObjectRef::from(&files[1]),
        members: vec![1],
    };
    let packed = Content::whole_files(files.clone(), vec![alone]).unwrap();
    let loose = Content::whole_files(files, vec![]).unwrap();
    assert_eq!(packed.encode().unwrap(), loose.encode().unwrap());
    assert_eq!(Content::decode(&packed.encode().unwrap()).unwrap(), loose);
}

fn blocks_fixture() -> (Content, Vec<u8>) {
    let content = Content {
        files: vec![
            file("Game.exe", b"exe"),
            file("blank.txt", b""),
            file("data.bin", b"data"),
        ],
        blocks: vec![
            Block {
                size: 5,
                blake3: hash(b"exeda"),
                pack: 0,
                codec: Codec::Zstd,
                stored: 9,
            },
            Block {
                size: 2,
                blake3: hash(b"ta"),
                pack: 1,
                codec: Codec::Raw,
                stored: 2,
            },
        ],
        packs: vec![
            ObjectRef {
                blake3: [7; 32],
                size: 9,
            },
            ObjectRef {
                blake3: hash(b"ta"),
                size: 2,
            },
        ],
    };
    let bytes = content.encode_blocks().unwrap();
    (content, bytes)
}

#[test]
fn blocks_content_round_trips_and_is_read_only_when_the_manifest_requires_it() {
    let (content, bytes) = blocks_fixture();
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        format!(
            r#"{{"files":[{{"path":"Game.exe","size":3,"blake3":"{}"}},{{"path":"blank.txt","size":0,"blake3":"{}"}},{{"path":"data.bin","size":4,"blake3":"{}"}}],"blocks":[{{"size":5,"blake3":"{}","pack":0,"codec":"zstd","stored":9}},{{"size":2,"blake3":"{ta}","pack":1,"codec":"raw","stored":2}}],"packs":[{{"blake3":"{}","size":9}},{{"blake3":"{ta}","size":2}}]}}"#,
            hex(&hash(b"exe")),
            hex(&hash(b"")),
            hex(&hash(b"data")),
            hex(&hash(b"exeda")),
            hex(&[7; 32]),
            ta = hex(&hash(b"ta")),
        )
    );
    assert_eq!(Content::decode_blocks(&bytes).unwrap(), content);
    assert_eq!(content.offsets().unwrap(), [0, 0]);
    // The old form holds whole files only.
    let error = |result: anyhow::Result<Vec<u8>>| format!("{:#}", result.unwrap_err());
    assert!(error(content.encode()).contains("cut into blocks"));
    assert!(error(content.plain_files().map(|_| vec![])).contains("cut into blocks"));
    // `requires` chooses the form: without `blocks/1` the same bytes are
    // read in the old form, where `blocks` is an unknown field and these
    // packs hold no file.
    let mut manifest = manifest_value(&bytes);
    let old = package(&manifest, &bytes).unwrap_err();
    assert!(format!("{old:#}").contains("a pack has no files"));
    manifest["requires"] = json!(["native-windows-x64/1", "blocks/1"]);
    let new = package(&manifest, &bytes).unwrap();
    assert_eq!(new.content, content);
    assert_eq!(new.objects().len(), 3);
}

/// One zstd block (RFC 8878 §3.1.1.2): type 0 raw, 1 RLE.
fn zstd_block(kind: u32, last: bool, size: u32, body: &[u8]) -> Vec<u8> {
    let header = (size << 3) | (kind << 1) | last as u32;
    [&header.to_le_bytes()[..3], body].concat()
}

fn zstd_frame(header: &[u8], blocks: &[Vec<u8>]) -> Vec<u8> {
    [&[0x28, 0xB5, 0x2F, 0xFD], header, &blocks.concat()].concat()
}

#[test]
fn a_zstd_bomb_stops_at_the_declared_size() {
    // 400 000 RLE blocks of 128 KiB: 48 GiB out of 1.6 MiB. Decoding stops
    // once the window (16 MiB) and the declared size are full.
    const BLOCKS: u32 = 400_000;
    let blocks: Vec<_> = (0..BLOCKS)
        .map(|index| zstd_block(1, index == BLOCKS - 1, 128 * 1024, b"x"))
        .collect();
    let bomb = zstd_frame(&[0x00, 0x70], &blocks);
    let error = decode_block(Codec::Zstd, &bomb, 4096).unwrap_err();
    assert!(error.to_string().contains("longer than the block"));
    // No block is declared bigger than the limit either.
    let error = decode_block(Codec::Zstd, &bomb, u64::from(BLOCKS) * 128 * 1024).unwrap_err();
    assert!(error.to_string().contains("1..=16777216"));
}

#[test]
fn raw_blocks_are_borrowed_and_checked() {
    let block = Block {
        size: 3,
        blake3: hash(b"exe"),
        pack: 0,
        codec: Codec::Raw,
        stored: 3,
    };
    assert!(matches!(
        block.decode(b"exe").unwrap(),
        std::borrow::Cow::Borrowed(b"exe")
    ));
    assert!(block.decode(b"exe!").is_err());
    assert!(block.decode(b"exf").is_err());
    assert!(decode_block(Codec::Raw, b"exe", 4).is_err());
}

/// Every cut of a real frame is a refusal; every flipped bit is a refusal or
/// the same bytes. Never a panic.
#[test]
fn a_damaged_zstd_frame_is_refused_or_decodes_to_the_same_bytes() {
    let case: Value =
        serde_json::from_slice(&std::fs::read(corpus().join("ok/unpack-raw-zstd.json")).unwrap())
            .unwrap();
    let pack = unhex(&case["packBytes"][0]);
    let wire = &case["content"]["blocks"][1];
    let block = Block {
        size: wire["size"].as_u64().unwrap(),
        blake3: hex32("hash", wire["blake3"].as_str().unwrap()).unwrap(),
        pack: 0,
        codec: Codec::Zstd,
        stored: wire["stored"].as_u64().unwrap(),
    };
    let frame = &pack[16..];
    let whole = block.decode(frame).unwrap().into_owned();
    assert_eq!(whole.len(), 1000);
    for cut in 0..frame.len() {
        assert!(decode_block(Codec::Zstd, &frame[..cut], block.size).is_err());
    }
    for at in 0..frame.len() {
        for bit in 0..8 {
            let mut damaged = frame.to_vec();
            damaged[at] ^= 1 << bit;
            if let Ok(bytes) = block.decode(&damaged) {
                assert_eq!(*bytes, *whole);
            }
        }
    }
}

#[test]
fn content_must_match_its_reference_and_the_manifest_must_match_its_root() {
    let bytes = content(vec![file("Game.exe", b"exe")], vec![]);
    let manifest = manifest_value(&bytes);
    let mut other = bytes.clone();
    other.push(b' ');
    assert!(format!("{:#}", package(&manifest, &other).unwrap_err()).contains("size differs"));
    let mut same_size = bytes.clone();
    same_size[0] = b' ';
    assert!(format!("{:#}", package(&manifest, &same_size).unwrap_err()).contains("contentHash"));
    let root = serde_json::to_vec(&manifest).unwrap();
    assert!(Manifest::decode_verified(&[7; 32], &root)
        .unwrap_err()
        .to_string()
        .contains("manifestHash"));
    // Unverified bytes never reach the parser.
    assert!(Manifest::decode_verified(&[7; 32], b"not json")
        .unwrap_err()
        .to_string()
        .contains("manifestHash"));
    let oversized = vec![b' '; MAX_MANIFEST_BYTES as usize + 1];
    assert!(Manifest::decode_verified(&hash(&oversized), &oversized)
        .unwrap_err()
        .to_string()
        .contains("exceeds"));
}

fn byoa(assets: &OriginalAssets, prepare: bool) -> (Value, Vec<u8>, Vec<u8>) {
    let declaration = serde_json::to_vec(assets).unwrap();
    let mut files = vec![file("Game.exe", b"synthetic executable fixture")];
    if prepare {
        files.push(file("prepare/helper.exe", b"helper"));
    }
    let bytes = content(files, vec![]);
    let mut manifest = manifest_value(&bytes);
    manifest["requires"] = json!(["native-windows-x64/1", "byoa/1"]);
    manifest["payload"]["originalAssets"] = reference(&declaration);
    if prepare {
        manifest["payload"]["prepare"] =
            json!({"directory":"prepare","entrypoint":"prepare/helper.exe","abi":1});
    }
    manifest["page"]["attribution"] = json!({"independentProject":true,"sources":[{"source":"orig","title":"Orig","studio":"Original studio"}]});
    (manifest, bytes, declaration)
}

#[test]
fn attribution_projects_names_to_declared_products_without_changing_original_bytes() {
    let (mut manifest, bytes, declaration) = byoa(&originals(), false);
    let first = package(&manifest, &bytes).unwrap();
    let assets = first.decode_original_assets(&declaration).unwrap();
    let notice = first.asset_notice(&assets).unwrap();
    assert!(notice.independent_project);
    assert_eq!(notice.sources[0].product, Product::Steam { app_id: 480 });
    assert_eq!(notice.sources[0].title, "Orig");
    assert_eq!(notice.sources[0].studio.as_deref(), Some("Original studio"));
    manifest["page"]["attribution"]["sources"][0]["title"] = json!("A new display title");
    let updated = package(&manifest, &bytes).unwrap();
    assert_eq!(
        updated.decode_original_assets(&declaration).unwrap(),
        assets
    );
    assert_eq!(first.objects(), updated.objects());
    manifest["page"]
        .as_object_mut()
        .unwrap()
        .remove("attribution");
    let plain = package(&manifest, &bytes).unwrap();
    let fallback = plain
        .asset_notice(&plain.decode_original_assets(&declaration).unwrap())
        .unwrap();
    assert!(!fallback.independent_project);
    assert_eq!(fallback.sources[0].title, "Steam · AppID 480");
}

#[test]
fn attribution_cannot_omit_invent_or_repeat_an_original_source() {
    let (manifest, bytes, declaration) = byoa(&originals(), false);
    for sources in [
        json!([]),
        json!([{"source":"another-product","title":"Original"}]),
        json!([{"source":"orig","title":"Original"},{"source":"orig","title":"Duplicate"}]),
    ] {
        let mut invalid = manifest.clone();
        invalid["page"]["attribution"]["sources"] = sources;
        assert!(package(&invalid, &bytes)
            .and_then(|p| p.decode_original_assets(&declaration))
            .is_err());
    }
    for bad in [
        "",
        " Original",
        "Original\nStudio",
        "<b>Original</b>",
        &"x".repeat(257),
    ] {
        let mut invalid = manifest.clone();
        invalid["page"]["attribution"]["sources"][0]["studio"] = json!(bad);
        assert!(package(&invalid, &bytes).is_err(), "accepted {bad:?}");
    }
}

#[test]
fn declaration_pair_requires_matching_bytes_and_a_preparer_for_outputs() {
    let mut assets = originals();
    assets.outputs.push(file("generated.bin", b"derived"));
    let (manifest, bytes, declaration) = byoa(&assets, false);
    assert!(package(&manifest, &bytes)
        .unwrap()
        .decode_original_assets(&declaration)
        .unwrap_err()
        .to_string()
        .contains("preparer"));
    let (manifest, bytes, declaration) = byoa(&assets, true);
    let package_ = package(&manifest, &bytes).unwrap();
    assert_eq!(
        package_.decode_original_assets(&declaration).unwrap(),
        assets
    );
    assert!(package_
        .decode_original_assets(&declaration[..declaration.len() - 1])
        .is_err());
    let mut tampered = declaration.clone();
    tampered[0] = b' ';
    assert!(package_
        .decode_original_assets(&tampered)
        .unwrap_err()
        .to_string()
        .contains("originalAssetsHash"));
    // A declared original with the bytes of a package file but another size.
    assets.outputs.clear();
    assets.sources[0].variants[0].files[0].blake3 = hash(b"synthetic executable fixture");
    let (manifest, bytes, declaration) = byoa(&assets, false);
    assert!(package(&manifest, &bytes)
        .unwrap()
        .decode_original_assets(&declaration)
        .unwrap_err()
        .to_string()
        .contains("disagree"));
}

#[test]
fn original_sources_variants_and_outputs_are_strict() {
    let assets = originals();
    assets.validate().unwrap();
    let mut duplicate = assets.clone();
    duplicate.sources.push(duplicate.sources[0].clone());
    assert!(duplicate.validate().is_err());
    let mut broken = assets.clone();
    broken.assets.push(AssetReference {
        id: "tree".into(),
        source: "missing".into(),
        path: "Addons/a.pbo".into(),
        entry: None,
        usage: AssetUsage::Direct,
    });
    assert!(broken.validate().is_err());
    broken.assets[0].source = "orig".into();
    broken.assets[0].usage = AssetUsage::Prepared;
    assert!(broken.validate().is_err());
    broken
        .outputs
        .push(file("textures/tree.bin", b"derived fixture"));
    broken.validate().unwrap();
    broken
        .outputs
        .push(file("TEXTURES/tree.bin", b"different fixture"));
    assert!(broken.validate().is_err());
    let mut wire = serde_json::to_value(&assets).unwrap();
    wire["sources"][0]["product"]["provider"] = json!("other-launcher");
    assert!(serde_json::from_value::<OriginalAssets>(wire).is_err());
}

#[test]
fn original_union_input_count_is_bounded_across_variants() {
    let mut assets = originals();
    assets.sources[0].variants = (0..2)
        .map(|variant| AssetVariant {
            id: variant.to_string(),
            files: (0..129)
                .map(|index| file(&format!("{variant}/{index}.pbo"), b"fixture"))
                .collect(),
        })
        .collect();
    assert!(assets.validate().is_err());
}

#[test]
fn workshop_identity_and_dlc_discovery_are_explicit() {
    let product = Product::SteamWorkshop {
        app_id: 480,
        item_id: "12345".into(),
    };
    product.validate().unwrap();
    assert_eq!(product.key(), "steam-workshop:480:12345");
    assert!(Product::SteamWorkshop {
        app_id: 480,
        item_id: "00123".into()
    }
    .validate()
    .is_err());
    let mut source = originals().sources.remove(0);
    source.product = Product::Steam { app_id: 999 };
    source.discovery = Some(Discovery {
        install_app_id: 480,
    });
    assert_eq!(source.install_app_id(), 480);
}

#[test]
fn declaration_bytes_are_bounded_and_hashed_before_json_parsing() {
    assert!(
        OriginalAssets::decode_verified(&[7; 32], b"this is not JSON")
            .unwrap_err()
            .to_string()
            .contains("originalAssetsHash")
    );
    let oversized = vec![b' '; MAX_ORIGINAL_ASSETS_BYTES as usize + 1];
    assert!(OriginalAssets::decode_verified(&[0; 32], &oversized)
        .unwrap_err()
        .to_string()
        .contains("exceeds"));
}

#[test]
fn notices_reject_duplicate_products() {
    let mut notice = AssetNotice {
        independent_project: false,
        sources: vec![AssetNoticeSource {
            product: Product::SteamWorkshop {
                app_id: 480,
                item_id: "123456".into(),
            },
            title: "Workshop fixture".into(),
            studio: None,
        }],
    };
    notice.validate().unwrap();
    notice.sources.push(notice.sources[0].clone());
    assert!(notice.validate().is_err());
}

/// A verdict carries no free text (§6): an approval is `rel` and `release`
/// and nothing else, an objection is `rel` and exactly one fact — `built`
/// or `at`; anything else is an unknown label.
#[test]
fn a_verdict_is_an_approval_without_fields_or_an_objection_with_one_fact() {
    let label = |val: &str, release: Option<u64>, built: Option<Hash>, at: Vec<Place>| Label {
        target: [4; 32],
        rel: Some([5; 32]),
        release,
        val: val.into(),
        built,
        at,
    };
    let place = || Place {
        path: "launcher/src/main.rs".into(),
        from: 120,
        to: 140,
    };
    let review = |l: &Label| l.review();
    assert_eq!(
        review(&label("approve", Some(2), None, vec![])),
        Some(Review::Approve)
    );
    assert_eq!(
        review(&label("object", None, Some([7; 32]), vec![])),
        Some(Review::Object)
    );
    assert_eq!(
        review(&label("object", None, None, vec![place()])),
        Some(Review::Object)
    );
    for unknown in [
        label("approve", None, None, vec![]),
        label("approve", Some(2), Some([7; 32]), vec![]),
        label("approve", Some(2), None, vec![place()]),
        label("object", None, None, vec![]),
        label("object", None, Some([7; 32]), vec![place()]),
        Label {
            rel: None,
            ..label("object", None, Some([7; 32]), vec![])
        },
    ] {
        assert_eq!(unknown.review(), None, "{unknown:?}");
        assert!(!unknown.known());
    }
    let list = CuratorList {
        picks: vec![],
        labels: vec![
            label("approve", Some(2), None, vec![]),
            label("object", None, None, vec![place()]),
        ],
    };
    assert_eq!(
        String::from_utf8(list.encode().unwrap()).unwrap(),
        format!(
            r#"{{"picks":[],"labels":[{{"target":"{t}","rel":"{r}","release":2,"val":"approve"}},{{"target":"{t}","rel":"{r}","val":"object","at":[{{"path":"launcher/src/main.rs","from":120,"to":140}}]}}]}}"#,
            t = hex(&[4; 32]),
            r = hex(&[5; 32])
        )
    );
}

#[test]
fn many_files_in_deep_unique_directories_are_valid() {
    // §4 limits files, not directories.
    let deep: Vec<_> = (0..45_000)
        .map(|index| file(&format!("a{index}/b/file.bin"), b"x"))
        .collect();
    validate_files(&deep).unwrap();
}

#[test]
fn git_and_the_launcher_folder_are_never_sources() {
    for path in [
        ".git/config",
        "a/.GIT/hooks/x",
        "git~1/config",
        "x/.dodged/y",
        "DODGED~2/f",
        "a/.git. /b",
    ] {
        assert!(is_service_path(path) && outside_sources(path), "{path}");
    }
    for path in [
        ".gitignore",
        ".github/x",
        "git/config",
        "git~/x",
        "git~1a/x",
        "x.git/y",
        "src/CLAUDE.local.md",
    ] {
        assert!(!outside_sources(path), "{path}");
    }
    for path in ["CLAUDE.local.md", "agents.override.md"] {
        assert!(!is_service_path(path) && outside_sources(path), "{path}");
    }
    // A release of either kind whose sources hold such a path is no
    // release (§4).
    let content = br#"{"files":[{"path":"Game.exe","size":1,"blake3":"0101010101010101010101010101010101010101010101010101010101010101"}],"packs":[]}"#;
    for path in [
        ".git/config",
        "a/.GIT/hooks/x",
        "git~1/config",
        "x/.dodged/y",
    ] {
        let source = Content::whole_files(vec![file(path, b"evil")], Vec::new())
            .and_then(|source| source.encode())
            .unwrap();
        for kind in ["game", "launcher"] {
            let mut manifest = manifest_value(content);
            manifest["kind"] = kind.into();
            manifest["payload"]["source"] = reference(&source);
            let bytes = serde_json::to_vec(&manifest).unwrap();
            let manifest = Manifest::decode_verified(&hash(&bytes), &bytes).unwrap();
            let refused = manifest.decode_source(&source).unwrap_err().to_string();
            assert!(
                refused.contains(".git or .dodged"),
                "{kind} {path}: {refused}"
            );
        }
    }
}

/// The strict rules of §4 hold without a tree too (`parse`, used for
/// `content.json`, `original-assets.json` and `list.json`; 22.11): a duplicate
/// name at any depth, a lone surrogate, a BOM, trailing bytes and an object of
/// more than `MAX_MEMBERS` members are refused; an unknown member of any size
/// is skipped by the typed pass.
#[test]
fn strict_json_is_checked_without_a_tree() {
    use serde::de::IgnoredAny;
    let parse = |text: &str| crate::parse::<IgnoredAny>("test", text.as_bytes()).map(drop);
    assert!(parse(r#"{"a":[{"b":1,"c":"é"}],"d":null}"#).is_ok());
    let error = parse(r#"{"a":[{"b":1,"b":2}]}"#).unwrap_err();
    assert!(format!("{error:#}").contains("duplicate member"), "{error:#}");
    assert!(parse(r#"{"a":"\ud800"}"#).is_err(), "a lone surrogate");
    assert!(parse("\u{feff}{}").is_err(), "a BOM");
    assert!(parse("{} x").is_err(), "trailing bytes");
    let members = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!("\"k{i}\":0")).collect();
        format!("{{{}}}", names.join(","))
    };
    assert!(parse(&members(crate::MAX_MEMBERS)).is_ok());
    let error = parse(&members(crate::MAX_MEMBERS + 1)).unwrap_err();
    assert!(format!("{error:#}").contains("members"), "{error:#}");
    #[derive(serde::Deserialize)]
    struct Wire {
        files: Vec<u32>,
    }
    let zeros = vec!["0"; 100_000].join(",");
    let big = format!(r#"{{"files":[1,2],"pad":[{zeros}]}}"#);
    let wire: Wire = crate::parse("test", big.as_bytes()).unwrap();
    assert_eq!(wire.files, [1, 2]);
}

#[test]
fn deps_v1_accepts_data_only_and_dependent_games_and_rejects_invalid_forms() {
    let data_bytes = content(vec![file("assets/world.bin", b"world data")], vec![]);
    let data_manifest = json!({
        "format": 3,
        "kind": "game",
        "gameKey": hex(&KEY),
        "version": "1.0",
        "requires": [DEPS],
        "permissions": {},
        "page": {"title": "Base Assets"},
        "payload": {"content": reference(&data_bytes)}
    });
    let data_pkg = package(&data_manifest, &data_bytes).unwrap();
    assert!(data_pkg.manifest.is_data_only());
    assert!(data_pkg.manifest.uses().is_empty());

    // Data-only package rejects permissions, native require, or uses.
    for mutate in [
        Box::new(|v: &mut Value| v["permissions"]["internet"] = true.into()) as Box<dyn Fn(&mut Value)>,
        Box::new(|v: &mut Value| v["requires"] = json!([NATIVE_WINDOWS_X64, DEPS])),
        Box::new(|v: &mut Value| v["requires"] = json!([])),
        Box::new(|v: &mut Value| v["payload"]["uses"] = json!([hex(&[0x22; 32])])),
    ] {
        let mut bad = data_manifest.clone();
        mutate(&mut bad);
        assert!(package(&bad, &data_bytes).is_err(), "{bad}");
    }

    // Dependent game with `uses`.
    let dep_a = [0x22; 32];
    let dep_b = [0x33; 32];
    let game_bytes = content(vec![file("Game.exe", b"MZrun")], vec![]);
    let mut dep_manifest = manifest_value(&game_bytes);
    dep_manifest["requires"] = json!([NATIVE_WINDOWS_X64, DEPS]);
    dep_manifest["payload"]["uses"] = json!([hex(&dep_a), hex(&dep_b)]);
    let dep_pkg = package(&dep_manifest, &game_bytes).unwrap();
    assert!(!dep_pkg.manifest.is_data_only());
    assert_eq!(dep_pkg.manifest.uses(), &[dep_a, dep_b]);

    // Missing deps/1, empty uses with deps/1, self-dep, duplicate, zero, > MAX_USES, launcher.
    for mutate in [
        Box::new(|v: &mut Value| v["requires"] = json!([NATIVE_WINDOWS_X64])) as Box<dyn Fn(&mut Value)>,
        Box::new(|v: &mut Value| v["payload"]["uses"] = json!([])),
        Box::new(|v: &mut Value| v["payload"]["uses"] = json!([hex(&KEY)])),
        Box::new(|v: &mut Value| v["payload"]["uses"] = json!([hex(&dep_a), hex(&dep_a)])),
        Box::new(|v: &mut Value| v["payload"]["uses"] = json!([hex(&[0; 32])])),
        Box::new(|v: &mut Value| {
            v["payload"]["uses"] = json!([
                hex(&[1; 32]),
                hex(&[2; 32]),
                hex(&[3; 32]),
                hex(&[4; 32]),
                hex(&[5; 32])
            ]);
        }),
        Box::new(|v: &mut Value| v["kind"] = "launcher".into()),
    ] {
        let mut bad = dep_manifest.clone();
        mutate(&mut bad);
        assert!(package(&bad, &game_bytes).is_err(), "{bad}");
    }
}

#[test]
fn page_requirements_validate_plain_text_and_limits() {
    let bytes = content(vec![file("Game.exe", b"exe")], vec![]);
    let mut valid = manifest_value(&bytes);
    valid["page"]["requirements"] = json!({
        "minimum": {
            "os": "Windows 10 (64-bit)",
            "cpu": "Intel Core i5-10400 / AMD Ryzen 5 3600",
            "ram": "8 ГБ",
            "gpu": "NVIDIA GeForce GTX 1060 (6 ГБ) / AMD Radeon RX 580",
            "directx": "DirectX 11",
            "storage": "25 ГБ SSD",
            "notes": "Интернет для сетевой игры"
        },
        "recommended": {
            "cpu": "Intel Core i5-12400F / AMD Ryzen 5 5600",
            "ram": "16 ГБ",
            "gpu": "NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT"
        }
    });
    let parsed = package(&valid, &bytes).unwrap();
    let req = parsed.manifest.page.requirements.as_ref().unwrap();
    assert_eq!(req.minimum.as_ref().unwrap().ram.as_deref(), Some("8 ГБ"));
    assert_eq!(
        req.recommended.as_ref().unwrap().gpu.as_deref(),
        Some("NVIDIA GeForce RTX 3060 / AMD Radeon RX 6700 XT")
    );

    let mut hidden = valid.clone();
    hidden["page"]["requirements"]["minimum"]["cpu"] = "Intel\u{200B}Core".into();
    assert!(package(&hidden, &bytes).is_err());

    let mut long = valid.clone();
    long["page"]["requirements"]["minimum"]["gpu"] = "G".repeat(MAX_REQ_FIELD_BYTES + 1).into();
    assert!(package(&long, &bytes).is_err());

    let mut long_notes = valid.clone();
    long_notes["page"]["requirements"]["minimum"]["notes"] =
        "N".repeat(MAX_REQ_NOTES_BYTES + 1).into();
    assert!(package(&long_notes, &bytes).is_err());
}

#[test]
fn nvidia_shader_heap_validates_paths_names_uniqueness_and_content() {
    let bytes = content(
        vec![
            file("launcher.exe", b"MZlauncher"),
            file("bin/runtime/larp.exe", b"MZlarp"),
            file("bin/alt/larp.exe", b"MZdup"),
            file("bin/bad name.exe", b"MZspace"),
        ],
        vec![],
    );
    let mut valid = manifest_value(&bytes);
    valid["payload"]["entrypoint"] = "launcher.exe".into();
    valid["payload"]["nvidiaShaderHeap"] = json!(["bin/runtime/larp.exe"]);
    let pkg = package(&valid, &bytes).unwrap();
    assert_eq!(pkg.manifest.nvidia_shader_heap(), &["bin/runtime/larp.exe"]);

    for mutate in [
        // Missing from content.json.
        Box::new(|v: &mut Value| {
            v["payload"]["nvidiaShaderHeap"] = json!(["bin/runtime/missing.exe"])
        }) as Box<dyn Fn(&mut Value)>,
        // Duplicate basename across directories.
        Box::new(|v: &mut Value| {
            v["payload"]["nvidiaShaderHeap"] = json!(["bin/runtime/larp.exe", "bin/alt/larp.exe"])
        }),
        // Unsafe basename (contains space).
        Box::new(|v: &mut Value| v["payload"]["nvidiaShaderHeap"] = json!(["bin/bad name.exe"])),
        // Non-exe path.
        Box::new(|v: &mut Value| v["payload"]["nvidiaShaderHeap"] = json!(["bin/runtime/larp.dll"])),
        // Too many entries (> MAX_NVIDIA_SHADER_HEAP).
        Box::new(|v: &mut Value| {
            v["payload"]["nvidiaShaderHeap"] =
                json!(["a.exe", "b.exe", "c.exe", "d.exe", "e.exe"])
        }),
        // Forbidden on launcher releases.
        Box::new(|v: &mut Value| {
            v["kind"] = "launcher".into();
            v["payload"]["source"] = reference(&bytes);
        }),
    ] {
        let mut bad = valid.clone();
        mutate(&mut bad);
        assert!(package(&bad, &bytes).is_err(), "{bad}");
    }
}
