//! What the wizard shows of a draft: the EXE files that may be the game's,
//! what it takes from the folder by name, the packed files, the record read
//! from TON and the notes. A pure function of the draft and the reads.

use super::draft::{found, Draft, PageForm, PageImages, EXTRA, ORIGINALS};
use crate::core::address_shown;
use dodged_sdk_proto::ids;
use dodged_ton::read::GameMutable;
use serde::Serialize;
use std::path::Path;
use tonlib_core::TonAddress;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordView {
    pub game_id: u64,
    pub publisher: String,
    pub guardian: String,
    pub payout: String,
    pub frozen: bool,
    pub listed: bool,
    /// nanoGRAM: of a price in dollars the fallback price.
    pub price: String,
    /// The price in dollars, micro-USD₮; none for a price in GRAM only.
    pub price_usd: Option<String>,
    pub current: Option<CurrentView>,
    /// The launcher's wallet is the publisher: it can sign `Publish`.
    pub mine: bool,
}

/// The current release of a record.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentView {
    /// `manifestHash`, 64 hex digits.
    pub manifest: String,
    pub release_id: u32,
    pub activation_at: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackedView {
    pub files: usize,
    pub packs: usize,
    pub bytes: u64,
    /// Bytes of the packs of a game; 0 for a launcher (whole files).
    pub stored: u64,
    /// Blocks this packing compressed, and blocks it took as they lay in
    /// the packs of the packing before.
    pub compressed: usize,
    pub reused: usize,
    pub written_packs: usize,
    pub objects: usize,
    pub longest_path: usize,
    pub content: String,
    pub content_size: u64,
    /// `source.json` of the sources, the number of their files and bytes.
    pub source: Option<String>,
    pub source_files: Option<usize>,
    pub source_bytes: u64,
    /// Binary files of a game's sources folder: they are left out.
    pub binary_files: usize,
    pub binary_bytes: u64,
}

/// Snapshot of the record's previous release found locally on this computer,
/// used to reuse page fields, system requirements, and images on updates.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousReleaseView {
    pub release_id: Option<u32>,
    pub page: PageForm,
    pub images: PageImages,
    pub can_copy_images: bool,
}

/// One draft as the wizard shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftView {
    pub id: String,
    pub folder: String,
    /// Approximate byte size of `folder` (used as a storage hint).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_bytes: Option<u64>,
    /// The EXE files at the top of the folder, all of them (`executables`).
    pub executables: Vec<String>,
    /// The one of them the wizard puts in by default; none — the developer
    /// chooses.
    pub chosen: Option<String>,
    /// What the wizard takes from the folder by name, in one line.
    pub found: Option<String>,
    /// The folder of the sources, if the release has them.
    pub source: Option<String>,
    /// They are a launcher's: the release is a version of the launcher.
    pub launcher: bool,
    /// `dodged.json` in the folder declares a `deps/1` data-only file package
    /// (no runnable EXE required).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub data_only: bool,
    pub page: Option<PageForm>,
    /// The pictures of the form (`publish_image`).
    pub images: PageImages,
    pub packed: Option<PackedView>,
    pub registering: bool,
    pub game_key: Option<String>,
    /// `dodged://<network>/<GameKey>`.
    pub link: Option<String>,
    pub record: Option<RecordView>,
    pub manifest: Option<String>,
    pub staged: bool,
    /// The record's current release is this manifest.
    pub published: bool,
    /// «Раздавать» is on.
    pub sharing: bool,
    /// The launcher's wallet, if any.
    pub wallet: Option<String>,
    pub notes: Vec<String>,
    /// A curator's list: the draft has no folder.
    pub list: Option<super::list::ListView>,
    /// Previous release data of this record available locally for one-click reuse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<PreviousReleaseView>,
}

/// What the view needs beyond the draft.
#[derive(Default)]
pub(super) struct Live {
    pub(super) wallet: Option<TonAddress>,
    pub(super) sharing: bool,
    /// The public node cannot be reached from outside (`closed_from_outside`).
    pub(super) closed: bool,
    pub(super) record: Option<(u64, GameMutable)>,
    pub(super) previous: Option<PreviousReleaseView>,
}

/// The EXE files at the top of the folder, all of them, and the one the
/// wizard puts in by default: the only one with a folder `<name>_Data` next
/// to it; without such — the only one whose name marks no service program
/// (`pe::service`, the same words by which the check of libraries passes
/// installers by); none if several are left or none.
pub(super) fn executables(folder: &Path) -> (Vec<String>, Option<String>) {
    let mut all: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.to_ascii_lowercase().ends_with(".exe"))
        .collect();
    all.sort();
    let with_data = |name: &String| {
        let stem = &name[..name.len() - ".exe".len()];
        folder.join(format!("{stem}_Data")).is_dir()
    };
    let of_the_game = |name: &String| !dodged_core::game::pe::service(name);
    let rules: [&dyn Fn(&String) -> bool; 2] = [&with_data, &of_the_game];
    let kept = rules
        .iter()
        .map(|rule| all.iter().filter(|name| rule(name)).collect::<Vec<_>>())
        .find(|kept| !kept.is_empty());
    let chosen = match kept.as_deref() {
        Some([only]) => Some((*only).clone()),
        _ => None,
    };
    (all, chosen)
}

/// What the wizard takes from the folder by name, in one line: the files
/// and, with a declaration, that the game requires its originals (their
/// names are known after packing).
fn found_line(draft: &Draft) -> Option<String> {
    let lies = |name| found(&draft.folder, name).is_some();
    let originals = lies(ORIGINALS);
    let mut files = Vec::new();
    if lies(EXTRA) {
        files.push(format!("{EXTRA} (дополнительные поля манифеста)"));
    }
    if originals {
        files.push(format!("{ORIGINALS} (декларация оригиналов)"));
    }
    if files.is_empty() {
        return None;
    }
    let mut line = format!("В папке игры найдено: {}.", files.join(", "));
    if originals {
        let products = draft.packed.as_ref().map(|p| p.originals.join(", "));
        line += &match products.filter(|p| !p.is_empty()) {
            Some(products) => format!(" Игра требует установленную: {products}."),
            None => " Игра будет требовать установленный оригинал.".to_owned(),
        };
    }
    Some(line)
}

pub(super) fn view(id: &str, draft: &Draft, cx: &Live) -> DraftView {
    let record = cx.record.as_ref().map(|(game_id, r)| RecordView {
        game_id: *game_id,
        publisher: address_shown(&r.keys.publisher, true),
        guardian: address_shown(&r.keys.guardian, true),
        payout: address_shown(&r.keys.seller_payout, true),
        frozen: r.frozen,
        listed: r.listed,
        price: r.price.to_string(),
        price_usd: (r.price_usd != num_bigint::BigUint::ZERO).then(|| r.price_usd.to_string()),
        current: r.current.as_ref().map(|c| CurrentView {
            manifest: format!("{:064x}", c.manifest_hash),
            release_id: c.release_id,
            activation_at: c.activation_at,
        }),
        mine: cx.wallet.as_ref() == Some(&r.keys.publisher),
    });
    let published = match (&record, &draft.manifest) {
        (
            Some(RecordView {
                current: Some(current),
                ..
            }),
            Some(manifest),
        ) => current.manifest == *manifest,
        _ => false,
    };
    let mut notes = Vec::new();
    if draft.manifest.is_some() {
        notes.push("Первым раздающим нового релиза будет ваш IP: его увидит любой, кто ищет релиз в DHT. Лучше публиковать с VPS или своего узла-раздатчика.".to_owned());
        if !cx.sharing {
            notes.push("«Раздавать» выключено: релиз никто не скачает, пока кто-то его не раздаёт. Включите «Раздавать» или разложите релиз на узел-раздатчик.".to_owned());
        } else if cx.closed {
            notes.push("Этот компьютер сейчас недоступен из интернета: релиз с него никто не скачает. Раздайте релиз с узла с открытым адресом.".to_owned());
        }
    }
    if let Some(r) = &record {
        if r.frozen {
            notes.push("Запись заморожена запасным кошельком: публиковать можно, но игроки не включат новый релиз, пока он не разморозит запись.".to_owned());
        }
        if !r.mine {
            notes.push("Издатель записи — не кошелёк этого лаунчера: `Publish` подпишите ссылкой на устройстве издателя.".to_owned());
        }
    }
    let (executables, chosen) = executables(&draft.folder);
    let data_only = found(&draft.folder, EXTRA)
        .and_then(|path| super::draft::read_json(&path, dodged_package::MAX_MANIFEST_BYTES).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|base| super::draft::is_data_only_extra(Some(&base)));
    DraftView {
        id: id.to_owned(),
        folder: draft
            .folder
            .display()
            .to_string()
            .trim_start_matches(r"\\?\")
            .to_owned(),
        folder_bytes: draft.packed.as_ref().map(|p| p.bytes).or(draft.folder_bytes),
        executables,
        chosen,
        found: found_line(draft),
        source: draft.source.as_ref().map(|p| {
            p.display()
                .to_string()
                .trim_start_matches(r"\\?\")
                .to_owned()
        }),
        launcher: super::draft::launcher(draft),
        data_only,
        page: draft.page.clone(),
        images: draft.images.clone(),
        packed: draft.packed.as_ref().map(|p| PackedView {
            files: p.files,
            packs: p.packs,
            bytes: p.bytes,
            stored: p.stored,
            compressed: p.compressed,
            reused: p.reused,
            written_packs: p.written_packs,
            objects: p.objects,
            longest_path: p.longest_path,
            content: hex::encode(p.content.blake3),
            content_size: p.content.size,
            source: p.source.map(|s| hex::encode(s.blake3)),
            source_files: p.source_files,
            source_bytes: p.source_bytes,
            binary_files: p.binary_files,
            binary_bytes: p.binary_bytes,
        }),
        registering: draft.registering.is_some(),
        game_key: draft.game_key.map(|g| g.to_hex()),
        link: draft
            .game_key
            .map(|g| ids::link(crate::ton_reads::family().network_id, &g)),
        record,
        manifest: draft.manifest.clone(),
        staged: draft.staged.is_some() && draft.staged == draft.manifest,
        published,
        sharing: cx.sharing,
        wallet: cx.wallet.as_ref().map(|wallet| address_shown(wallet, true)),
        notes,
        list: draft.list.as_ref().map(super::list::view),
        previous: cx.previous.as_ref().map(|p| PreviousReleaseView {
            release_id: p.release_id,
            page: p.page.clone(),
            images: p.images.clone(),
            can_copy_images: p.can_copy_images,
        }),
    }
}
