//! Payment settings in `state/payment.json`: the wallet this node's seeder
//! share is paid to (`seederWallet`; a file written before the name changed
//! says `tipWallet`, as the `DGWHO1` field does). It is never an address of
//! the store's contracts. The inviter an earlier version kept there is read
//! no more.

use super::payout::{payout_ok, NOT_A_WALLET};
use crate::core::wallet_commands::{address_shown, wallet_address};
use crate::ton_reads;
use crate::work::{blocking, text};
use dodged_core::Paths;
use dodged_ton::parse_address;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tonlib_core::TonAddress;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// The seeder wallet of this node's public `DGWHO1` record, raw `0:hex`.
    #[serde(default, alias = "tipWallet")]
    pub seeder_wallet: Option<String>,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("payment.json")
}

/// A missing file is the default; a damaged one too, and its bytes are kept
/// beside it as `.bad`. A file of an earlier version (with the inviter or the
/// answer about the network share) is read without those fields.
pub(super) fn load_settings(dir: &Path) -> Settings {
    dodged_core::load_json(&file(dir)).unwrap_or_default()
}

/// Changes the settings in `dir`: read, changed and written as one step
/// (`dodged_core::update_json`). Answers what is stored now.
pub(super) fn update_settings(
    dir: &Path,
    change: impl FnOnce(&mut Settings),
) -> Result<Settings, String> {
    let updated = dodged_core::update_json(&file(dir), |settings: &mut Settings| {
        change(settings);
        Ok(settings.clone())
    });
    updated.map_err(|e| format!("Не удалось сохранить настройки оплаты: {e:#}"))
}

/// The settings in `dir` are `settings` from now on: what the tests arrange.
#[cfg(test)]
pub(super) fn save_settings(dir: &Path, settings: &Settings) -> Result<(), String> {
    update_settings(dir, |stored| *stored = settings.clone()).map(drop)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    /// The wallet of the seeder share, as people read an address.
    pub seeder_wallet: Option<String>,
}

fn view(settings: &Settings) -> SettingsView {
    let shown_raw = |raw: &Option<String>| {
        raw.as_deref()
            .and_then(|r| parse_address(r).ok())
            .map(|a| address_shown(&a, false))
    };
    SettingsView {
        seeder_wallet: shown_raw(&settings.seeder_wallet),
    }
}

pub(super) fn account_id(raw: Option<&str>) -> Option<[u8; 32]> {
    parse_address(raw?)
        .ok()?
        .hash_part
        .as_slice()
        .try_into()
        .ok()
}

/// The seeder wallet the net role puts into this node's `DGWHO1` record
/// (policy §4), from the settings in `dir`: `main` puts it into delivery at
/// start, the setting below when it changes.
pub(crate) fn seeder_wallet(dir: &Path) -> Option<[u8; 32]> {
    account_id(load_settings(dir).seeder_wallet.as_deref())
}

/// Settings: the wallet a sharing node is paid to. It is public (every
/// `DGWHO1` answer names it), so the window advises a separate wallet.
#[tauri::command]
pub async fn set_seeder_wallet(
    sharing: tauri::State<'_, crate::delivery::Delivery>,
    address: Option<String>,
) -> Result<SettingsView, String> {
    let sharing = sharing.inner().clone();
    blocking(move || -> Result<SettingsView, String> {
        let dir = Paths::state_dir().map_err(text)?;
        let wallet = match address.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(typed) => {
                let address = parse_address(typed)
                    .ok()
                    .filter(|a| a.workchain == 0)
                    .ok_or("Это не адрес кошелька TON в основной цепи.")?;
                let wallet = wallet_address();
                if !payout_ok(&address, wallet.as_ref(), &[], ton_reads::payout_allowed)
                    .map_err(text)?
                {
                    return Err(NOT_A_WALLET.to_owned());
                }
                Some(address)
            }
        };
        let wallet = wallet.as_ref().map(TonAddress::to_hex);
        let settings = update_settings(&dir, |settings| settings.seeder_wallet = wallet)?;
        sharing.set_seeder_wallet(account_id(settings.seeder_wallet.as_deref()));
        Ok(view(&settings))
    })
    .await
}

/// The payment settings.
#[tauri::command]
pub async fn payment_status() -> Result<SettingsView, String> {
    blocking(|| -> anyhow::Result<_> { Ok(view(&load_settings(&Paths::state_dir()?))) }).await
}
