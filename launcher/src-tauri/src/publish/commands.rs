//! The commands of the wizard: arguments → a step of `steps` → the answer.
//! Paths come from native dialogs only; a command that ends in a signature
//! runs behind the gate of the wallet (`core::gated`), the others as plain
//! blocking work.

use super::change::{status, Change, Managed};
use super::draft::{
    self, busy, drafts_root, open_folder, ImageChange, PageForm, PageImages, ReuseScope,
};
use super::list::Collection;
use super::record::{KeysForm, Sign, Signed};
use super::steps::{self, context, OwnRecord};
use super::view::{view, DraftView};
use crate::core::{gated, WalletState};
use crate::delivery::Delivery;
use crate::work::{blocking, text};
use anyhow::Result;
use dodged_sdk_proto::ids::GameKey;
use tauri::State;

/// Every kept draft.
#[tauri::command]
pub async fn publish_drafts(sharing: State<'_, Delivery>) -> Result<Vec<DraftView>, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<_> {
        let root = drafts_root()?;
        let base = context(&sharing, None)?;
        let drafts = draft::all(&root);
        let stores = sharing.pack_stores();
        Ok(drafts
            .iter()
            .map(|(id, draft)| {
                let mut cx = super::view::Live {
                    wallet: base.wallet.clone(),
                    sharing: base.sharing,
                    closed: base.closed,
                    record: None,
                    previous: None,
                };
                if let Some(prev) = draft::previous_release(&root, id, draft, None, &stores) {
                    cx.previous = Some(super::view::PreviousReleaseView {
                        release_id: None,
                        page: prev.page,
                        images: prev.images,
                        can_copy_images: prev.has_images,
                    });
                }
                view(id, draft, &cx)
            })
            .collect())
    })
    .await
}

/// The folder of a game, chosen in the native dialog: its kept draft or a
/// new one.
#[tauri::command]
pub async fn publish_choose(sharing: State<'_, Delivery>) -> Result<Option<DraftView>, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<_> {
        let Some(folder) = crate::folder_dialog::choose("Выберите папку готовой игры", true)?
        else {
            return Ok(None);
        };
        let root = drafts_root()?;
        let (id, draft) = open_folder(&root, &folder)?;
        let cx = steps::with_previous(context(&sharing, None)?, &root, &id, &draft, &sharing);
        Ok(Some(view(&id, &draft, &cx)))
    })
    .await
}

/// The sources of draft `id`: a folder chosen in the native dialog, none
/// (`clear`), or the working folder of its record `game_key` («Опубликовать
/// релиз» of «Мои изменения»). The release is packed again with them;
/// `None` — the dialog was closed.
#[tauri::command]
pub async fn publish_source(
    sharing: State<'_, Delivery>,
    id: String,
    clear: bool,
    game_key: Option<GameKey>,
) -> Result<Option<DraftView>, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<_> {
        let _one = busy(&id)?;
        const TITLE: &str = "Выберите папку исходников";
        let root = drafts_root()?;
        let folder = match (clear, game_key) {
            (true, _) => None,
            (false, Some(game)) => Some(draft::working_source(&draft::load(&root, &id)?, game)?),
            (false, None) => match crate::folder_dialog::choose(TITLE, true)? {
                Some(folder) => Some(folder),
                None => return Ok(None),
            },
        };
        let draft = draft::set_source(&root, &id, folder.as_deref())?;
        let cx = steps::with_previous(
            context(&sharing, draft.game_key)?,
            &root,
            &id,
            &draft,
            &sharing,
        );
        Ok(Some(view(&id, &draft, &cx)))
    })
    .await
}

/// Packs the folder of draft `id` with `page`: the version of the release
/// is its number in the record, nobody types it. A release with sources
/// names as its parent (`payload.parent`) the current release of its
/// record, by a proven read; a launcher's first release — the running
/// version; a game's first one — the base of its sources folder when that
/// is a working folder (a fork, [`draft::fork_base`]).
#[tauri::command]
pub async fn publish_pack(
    sharing: State<'_, Delivery>,
    updater: State<'_, crate::core::Updater>,
    id: String,
    page: PageForm,
) -> Result<DraftView, String> {
    let (sharing, updater) = (sharing.inner().clone(), updater.inner().clone());
    blocking(move || -> Result<_> {
        let _one = busy(&id)?;
        let root = drafts_root()?;
        let kept = draft::load(&root, &id)?;
        let (release, current) = steps::next_release(&kept)?;
        let parent = match draft::launcher(&kept) {
            true => current.or_else(|| updater.running()),
            false => current.or_else(|| draft::fork_base(&kept)),
        };
        let is_launcher = draft::launcher(&kept);
        let packs_library = (!is_launcher).then(|| sharing.publish_library()).flatten();
        // Only pass the target library's own pack & download stores for pack
        // skip-reuse: `stage()` opens only that library's PackStore, so reusing
        // a pack held exclusively in another library would fail at stage time.
        let stores = sharing
            .library(|library| {
                let paths = library.paths();
                let lib = packs_library.as_deref().unwrap_or(&paths.library);
                Ok(vec![paths.packs_of(lib), paths.downloads_of(lib)])
            })
            .unwrap_or_else(|_| sharing.pack_stores());
        let draft = draft::pack_in(
            &root,
            &id,
            page,
            release,
            parent,
            &stores,
            packs_library.as_deref(),
            current,
        )?;
        let cx = steps::with_previous(
            context(&sharing, draft.game_key)?,
            &root,
            &id,
            &draft,
            &sharing,
        );
        Ok(view(&id, &draft, &cx))
    })
    .await
}

/// `Register` of a new record for draft `id`.
#[tauri::command]
pub async fn publish_register(
    wallet: State<'_, WalletState>,
    id: String,
    keys: KeysForm,
    sign: Sign,
) -> Result<Signed, String> {
    let step = move || steps::register(&drafts_root()?, &id, &keys, sign);
    gated(wallet, move || step().map_err(text)).await
}

/// Binds draft `id` to its record: an existing one (`address`: the address
/// of its game — a link `dodged://`, a GameKey or the TON address of the
/// record) or the one its `Register` made. Then reads the record. When a fresh
/// empty draft is bound to an existing record, pre-fills page fields and images
/// from the record's previous release if available locally.
#[tauri::command]
pub async fn publish_bind(
    sharing: State<'_, Delivery>,
    id: String,
    address: Option<String>,
) -> Result<DraftView, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<_> {
        let root = drafts_root()?;
        let bound_explicit = address.is_some();
        let mut draft = steps::record(&root, &id, address.as_deref())?;
        let cx = context(&sharing, draft.game_key)?;
        if bound_explicit {
            let current = cx
                .record
                .as_ref()
                .and_then(|(_, r)| r.current.as_ref())
                .map(|c| {
                    let mut bytes = [0u8; 32];
                    let raw = c.manifest_hash.to_bytes_be();
                    let offset = 32usize.saturating_sub(raw.len());
                    bytes[offset..].copy_from_slice(&raw[raw.len().saturating_sub(32)..]);
                    bytes
                });
            draft = draft::prefill_if_empty(&root, &id, current, &sharing.pack_stores())?;
        }
        let cx = steps::with_previous(cx, &root, &id, &draft, &sharing);
        Ok(view(&id, &draft, &cx))
    })
    .await
}

/// Copies the requested slice (`all`, `info`, `images`, `requirements`) from
/// the record's previous release into draft `id`.
#[tauri::command]
pub async fn publish_reuse_previous(
    sharing: State<'_, Delivery>,
    id: String,
    scope: ReuseScope,
) -> Result<DraftView, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<_> {
        let _one = busy(&id)?;
        let root = drafts_root()?;
        let kept = draft::load(&root, &id)?;
        let cx = context(&sharing, kept.game_key)?;
        let current = cx
            .record
            .as_ref()
            .and_then(|(_, r)| r.current.as_ref())
            .map(|c| {
                let mut bytes = [0u8; 32];
                let raw = c.manifest_hash.to_bytes_be();
                let offset = 32usize.saturating_sub(raw.len());
                bytes[offset..].copy_from_slice(&raw[raw.len().saturating_sub(32)..]);
                bytes
            });
        let draft = draft::reuse_previous(&root, &id, current, &sharing.pack_stores(), scope)?;
        let cx = steps::with_previous(cx, &root, &id, &draft, &sharing);
        Ok(view(&id, &draft, &cx))
    })
    .await
}

/// `Publish` of the manifest of draft `id`, journalled first. A game's
/// release is put into the role's store before it is signed: the record
/// names no release that nobody has. When a game release is sent from this
/// launcher, the game is also added to this computer's favorites (the
/// developer's curator collection), triggering auto-publish if the collection
/// is already live.
#[tauri::command]
pub async fn publish_release(
    wallet: State<'_, WalletState>,
    sharing: State<'_, Delivery>,
    showcase: State<'_, crate::catalog::Showcase>,
    updater: State<'_, crate::core::Updater>,
    id: String,
    sign: Sign,
) -> Result<Signed, String> {
    let (sharing, showcase, updater) = (
        sharing.inner().clone(),
        showcase.inner().clone(),
        updater.inner().clone(),
    );
    let sharing_after = sharing.clone();
    let id_after = id.clone();
    let step = move || {
        let _one = busy(&id)?;
        steps::publish(&drafts_root()?, &id, sign, &sharing)
    };
    let signed = gated(wallet, move || step().map_err(text)).await?;
    if signed.sent.is_some() {
        let id_launcher = id_after.clone();
        let is_launcher = blocking(move || {
            Ok::<_, anyhow::Error>(
                drafts_root().is_ok_and(|root| steps::is_launcher_draft(&root, &id_launcher)),
            )
        })
        .await
        .unwrap_or(false);
        if is_launcher {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(25));
                updater.wake();
            });
        }
        let added = blocking(move || steps::include_published_game(&drafts_root()?, &id_after))
            .await
            .ok()
            .flatten();
        if let Some((game, manifest)) = added {
            steps::publish_collection_after_game(sharing_after, showcase, game, manifest);
        }
    }
    Ok(signed)
}

/// «Подборка» as its page shows it: the name, what a press would publish,
/// the address of the curator record and its place on the Board. No TON.
#[tauri::command]
pub async fn publish_collection_status(
    showcase: State<'_, crate::catalog::Showcase>,
) -> Result<Collection, String> {
    let showcase = showcase.inner().clone();
    blocking(move || steps::collection_status(None, &showcase)).await
}

/// «Занять место» / «Продлить»: a place of the record of the published
/// collection on the Board (`steps::board_place`), after its native window.
#[tauri::command]
pub async fn publish_board_place(
    wallet: State<'_, WalletState>,
    showcase: State<'_, crate::catalog::Showcase>,
) -> Result<Collection, String> {
    let showcase = showcase.inner().clone();
    gated(wallet, move || steps::board_place(&showcase).map_err(text)).await
}

/// «Опубликовать подборку» under `name`: the next step of the one button
/// (`steps::collection`). Each message after its native window.
#[tauri::command]
pub async fn publish_collection(
    wallet: State<'_, WalletState>,
    sharing: State<'_, Delivery>,
    showcase: State<'_, crate::catalog::Showcase>,
    name: String,
) -> Result<Collection, String> {
    let (sharing, showcase) = (sharing.inner().clone(), showcase.inner().clone());
    let step = move || steps::collection(&name, &sharing, &showcase);
    gated(wallet, move || step().map_err(text)).await
}

/// What is in TON now of the record at `address` — the address of a game
/// («Управление записью»).
#[tauri::command]
pub async fn publish_record_status(
    sharing: State<'_, Delivery>,
    address: String,
) -> Result<Managed, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<_> {
        let (game, read) = steps::managed(&address)?;
        let _ = sharing.note_release(game, read.clone());
        // The rate only for the hint to refresh the fallback price.
        Ok(status(game, &read, &crate::ton_reads::shown_rate()))
    })
    .await
}

/// One change of the record at `address`: its price (the publisher's
/// `SetPrice`), on or off sale, its invoice key (the guardian's `Guard`), or
/// its payout address (the `SetPayout` of the payout address itself).
#[tauri::command]
pub async fn publish_record_change(
    wallet: State<'_, WalletState>,
    address: String,
    change: Change,
    sign: Sign,
) -> Result<Signed, String> {
    gated(wallet, move || {
        steps::change(&address, &change, sign).map_err(text)
    })
    .await
}

/// «Мои записи»: what «Управление записью» and the wizard offer to pick.
#[tauri::command]
pub async fn publish_records(sharing: State<'_, Delivery>) -> Result<Vec<OwnRecord>, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<_> {
        let network = crate::ton_reads::family().network_id;
        let journal = sharing.journal_records();
        Ok(steps::own_records(&drafts_root()?, &journal, network))
    })
    .await
}

/// What a new record keeps (§3.4, §3.9): the deposit of this network's
/// StoreRoot, but at least the rent ahead of a record at the proven prices
/// of the network config — `fees::record_keeps`, the number the window of
/// `Register` names. nanoGRAM.
#[tauri::command]
pub async fn publish_deposit() -> Result<String, String> {
    blocking(|| -> Result<_> {
        let prices = crate::ton_reads::prices()?;
        Ok(dodged_ton::fees::record_keeps(crate::ton_reads::family(), &prices).to_string())
    })
    .await
}

/// Forgets draft `id`: its folder in `publish/`; the game folder stays.
#[tauri::command]
pub async fn publish_forget(id: String) -> Result<(), String> {
    blocking(move || -> Result<_> {
        let _one = busy(&id)?;
        draft::forget(&drafts_root()?, &id)
    })
    .await
}

/// One change of the pictures of draft `id` (the cover, the header, the
/// hero, a screenshot, a removal); answers the pictures the draft has now.
#[tauri::command]
pub async fn publish_image(id: String, change: ImageChange) -> Result<PageImages, String> {
    blocking(move || draft::change_images(&drafts_root()?, &id, change)).await
}

/// Picture `blake3` of draft `id` for the form, as a `data:` URL.
#[tauri::command]
pub async fn publish_image_data(id: String, blake3: String) -> Result<String, String> {
    blocking(move || draft::image_url(&drafts_root()?, &id, &blake3)).await
}
