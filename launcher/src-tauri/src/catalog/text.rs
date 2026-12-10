//! Publisher text that may be shown (policy §6): the title, the description
//! and the genres of a page pass the text filter together, or none of them
//! is shown and the record goes by its number. The same rule refuses a page
//! at publishing, shows a card and names a game in the consent window. What
//! is shown is squeezed.

use dodged_package::{RequirementsTier, SystemRequirements};
use dodged_sdk_proto::ids::GameKey;
use dodged_sdk_proto::text::{spam, squeeze, Spam};

/// The one line shown in place of a page text that failed the filter.
pub(crate) const HIDDEN: &str = "Текст страницы скрыт: в нём ссылка, контакт или реклама";

/// The texts of a page as they are shown.
pub(crate) struct PageText {
    pub(crate) title: String,
    pub(crate) summary: String,
    pub(crate) genres: Vec<String>,
}

/// Why one text fails the filter. A line break counts as a space, as in the
/// format check of a description: the filter itself drops it and would join
/// the end of a line to the start of the next.
pub(crate) fn fails(text: &str) -> Option<Spam> {
    spam(&text.replace('\n', " "))
}

/// The first text of a page that fails the filter: where it stands («В
/// названии», «В описании», «В жанре») and why.
pub(crate) fn refused(
    title: &str,
    summary: &str,
    genres: &[String],
) -> Option<(&'static str, Spam)> {
    let genres = genres.iter().map(|genre| ("жанре", genre.as_str()));
    [("названии", title), ("описании", summary)]
        .into_iter()
        .chain(genres)
        .find_map(|(place, text)| Some((place, fails(text)?)))
}

/// First field of `requirements` that fails the text filter: where it stands
/// («В системных требованиях (процессор)» etc.) and why.
pub(crate) fn requirements_refused(req: &SystemRequirements) -> Option<(&'static str, Spam)> {
    let tier = |t: &RequirementsTier| {
        [
            ("системных требованиях (ОС)", t.os.as_deref()),
            ("системных требованиях (процессор)", t.cpu.as_deref()),
            ("системных требованиях (ОЗУ)", t.ram.as_deref()),
            ("системных требованиях (видеокарта)", t.gpu.as_deref()),
            ("системных требованиях (графика)", t.directx.as_deref()),
            ("системных требованиях (место на диске)", t.storage.as_deref()),
            ("системных требованиях (дополнительно)", t.notes.as_deref()),
        ]
        .into_iter()
        .find_map(|(place, value)| Some((place, fails(value?)?)))
    };
    req.minimum
        .as_ref()
        .and_then(tier)
        .or_else(|| req.recommended.as_ref().and_then(tier))
}

/// `requirements` ready for display (empty fields trimmed, text squeezed);
/// `None` when empty or when any field fails the text filter.
pub(crate) fn requirements_shown(req: &SystemRequirements) -> Option<SystemRequirements> {
    let cleaned = req.cleaned()?;
    if requirements_refused(&cleaned).is_some() {
        return None;
    }
    let map_opt = |value: Option<String>| value.map(|s| squeeze(&s));
    let map_tier = |t: RequirementsTier| RequirementsTier {
        os: map_opt(t.os),
        cpu: map_opt(t.cpu),
        ram: map_opt(t.ram),
        gpu: map_opt(t.gpu),
        directx: map_opt(t.directx),
        storage: map_opt(t.storage),
        notes: map_opt(t.notes),
    };
    Some(SystemRequirements {
        minimum: cleaned.minimum.map(map_tier),
        recommended: cleaned.recommended.map(map_tier),
    })
}

/// The page text to show, each text squeezed; nothing when any of them fails
/// the filter.
pub(crate) fn text_shown(title: &str, summary: &str, genres: &[String]) -> Option<PageText> {
    if refused(title, summary, genres).is_some() {
        return None;
    }
    Some(PageText {
        title: squeeze(title),
        summary: squeeze(summary),
        genres: genres.iter().map(|genre| squeeze(genre)).collect(),
    })
}

/// «№N · first 8 hex of the GameKey» next to the name of a record: two
/// records may share a name (policy §2). Without a number — the hex alone.
/// The one place the tag is made; the window shows it as it is.
pub(crate) fn record_tag(number: Option<u64>, key: GameKey) -> String {
    let hex = &key.to_hex()[..8];
    match number {
        Some(number) => format!("№{number} · {hex}"),
        None => hex.to_owned(),
    }
}

/// The name of a record whose page text is not shown: «Игра №N» or «Куратор
/// №N», and by the start of its key until the number is read.
pub(crate) fn nameless(kind: &str, number: Option<u64>, key: GameKey) -> String {
    match number {
        Some(number) => format!("{kind} №{number}"),
        None => format!("{kind} {}…", &key.to_hex()[..8]),
    }
}
