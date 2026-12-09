//! Publisher text that may be shown (policy §6): the title, the description
//! and the genres of a page pass the text filter together, or none of them
//! is shown and the record goes by its number. The same rule refuses a page
//! at publishing, shows a card and names a game in the consent window. What
//! is shown is squeezed.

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
