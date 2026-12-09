//! The player's consent before any code that requests clipboard access runs:
//! AppContainer sandboxing stays active unconditionally for every game and
//! preparer; a native prompt is shown only when a release requests `clipboard`.

use super::{Games, Plan};
use anyhow::ensure;
use dodged_core::PreferencesService;
use dodged_package::Permissions;
use dodged_sdk_proto::ids::GameKey;

/// Requests the player's consent only when `plan` declares `clipboard: true`;
/// stored per game with its release so a refusal runs nothing.
pub(super) fn ensure_consent(
    plan: &Plan,
    confirm: impl FnOnce(&str) -> bool,
) -> anyhow::Result<()> {
    match Question::of(plan)? {
        Some(question) => question.ask(confirm)?.keep(),
        None => Ok(()),
    }
}

/// The question of [`ensure_consent`], gathered while the game's files
/// cannot be pruned: `None` when clipboard is not requested or consent already
/// covers it.
pub(super) struct Question {
    text: String,
    agreed: Agreed,
}

/// The «Да» of the window, not kept yet: the caller keeps it only while the
/// game is still in the library.
pub(super) struct Agreed {
    preferences: PreferencesService,
    game_key: String,
    manifest: String,
    wanted: Permissions,
}

impl Question {
    pub(super) fn of(plan: &Plan) -> anyhow::Result<Option<Self>> {
        if !plan.descriptor.manifest.permissions.clipboard {
            return Ok(None);
        }
        let wanted = Permissions {
            clipboard: true,
            ..Permissions::default()
        };
        let preferences = PreferencesService::new(&plan.paths.app_data)?;
        let game_key = hex::encode(plan.identity.game_key()?);
        if !preferences.needs_consent(&game_key, &wanted)? {
            return Ok(None);
        }
        let name = shown_name(
            &plan.descriptor.manifest.page,
            None,
            GameKey(plan.identity.game_key()?),
        );
        Ok(Some(Self {
            text: consent_question(&name),
            agreed: Agreed {
                preferences,
                game_key,
                manifest: hex::encode(plan.release.manifest),
                wanted,
            },
        }))
    }

    /// The window: «Да» gives the answer to keep, a refusal is an error.
    pub(super) fn ask(self, confirm: impl FnOnce(&str) -> bool) -> anyhow::Result<Agreed> {
        ensure!(confirm(&self.text), "Отменено: права игры не подтверждены.");
        Ok(self.agreed)
    }
}

impl Agreed {
    pub(super) fn keep(self) -> anyhow::Result<()> {
        self.preferences
            .set_consent(&self.game_key, &self.manifest, self.wanted)
            .map(drop)
    }
}

/// True when the preparation runs a preparer whose manifest asks `clipboard: true`
/// and the player has not approved it yet.
pub(super) fn preparer_awaits_consent(plan: &Plan) -> anyhow::Result<bool> {
    if plan.descriptor.game().prepare.is_none() || !plan.descriptor.manifest.permissions.clipboard
    {
        return Ok(false);
    }
    let wanted = Permissions {
        clipboard: true,
        ..Permissions::default()
    };
    PreferencesService::new(&plan.paths.app_data)?.needs_consent(
        &hex::encode(plan.identity.game_key()?),
        &wanted,
    )
}

impl Games {
    /// A removed game forgets its consent.
    pub(crate) fn forget_consent(&self, game: GameKey) {
        if let Err(error) = self.withdraw(game) {
            eprintln!("consent of a removed game: {error}");
        }
    }

    /// Removes the kept consent of `game`: true when there was one.
    fn withdraw(&self, game: GameKey) -> Result<bool, String> {
        let paths = self
            .delivery
            .library(|library| Ok(library.paths().clone()))?;
        PreferencesService::new(&paths.app_data)
            .and_then(|preferences| preferences.withdraw_consent(&hex::encode(game.0)))
            .map_err(|error| format!("{error:#}"))
    }
}

/// The status line while a preparation waits for clipboard consent.
pub(super) const CONSENT_BEFORE_PREPARER: &str =
    "Для подготовки требуется доступ к буферу обмена. Нажмите «Установить», чтобы подтвердить.";

/// The name of the game in the consent window (`Игра <8 hex>…` when text fails filter).
pub(super) fn shown_name(page: &dodged_package::Page, number: Option<u64>, key: GameKey) -> String {
    crate::catalog::text_shown(&page.title, &page.summary, &page.genres).map_or_else(
        || crate::catalog::nameless("Игра", number, key),
        |text| text.title,
    )
}

/// Concise two-line question when a release requests `clipboard: true`.
pub(super) fn consent_question(title: &str) -> String {
    format!(
        "Игра «{title}» запрашивает доступ к буферу обмена (может читать и изменять скопированный текст).\n\nРазрешить?"
    )
}
