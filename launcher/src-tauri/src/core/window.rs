//! The native windows of the launcher: the question, the notice and the
//! payment window — one look and one content model (design-system §13,
//! policy §3).
//!
//! The main process draws them with Win32 alone: no WebView, no HTML and no
//! code of a game or a page can answer one. Callers give plain text, the same
//! text a test answers by ([`crate::core::sign`]); [`read`] is the one place
//! that lays it out, by the shape of its lines and nothing else:
//!
//! - the first line is the headline, the action in one line;
//! - an empty line separates blocks;
//! - `Подпись: значение` (a label of one to three words) is a row; an address
//!   or a hash in its value is set in the monospaced font, in groups of four;
//! - `  • подпись — значение`, indented, is a part of the row above it;
//! - a block with `• ` lines that are not indented is a warning: the whole
//!   block stands on the amber panel;
//! - a block of one short line that ends with `?` — the last such block — is
//!   the closing question of a question window: it names the button of the
//!   action («Установить?» → «Установить») and is not drawn; without it the
//!   buttons are «Да» and «Нет»;
//! - every other line is a paragraph.
//!
//! Characters of the hidden categories (protocol §1) are dropped, so a name a
//! publisher wrote stays inside the line its caller put it in.

mod native;
mod paint;
#[cfg(test)]
mod tests;

/// Tests that put real windows on the screen take turns: a desktop has one
/// foreground and one focus.
#[cfg(test)]
pub(crate) static SCREEN: std::sync::Mutex<()> = std::sync::Mutex::new(());

use std::time::Duration;

/// The button of the action is not taken this long after the window appears
/// and after each time it becomes active — it is gray, with a strip that runs
/// out: a click a game led the player to make, or the click that brings the
/// window up, lands before the player has seen the window.
pub(crate) const CONFIRM_DELAY: Duration = Duration::from_millis(1200);

/// What a window asks, that is, which buttons it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// One «ОК»: nothing is asked.
    Notice,
    /// The action its closing question names (or «Да») and the refusal.
    Question,
    /// «Оплатить» and «Отмена».
    Payment,
}

/// A window as it is drawn: what [`read`] made of its text.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Content {
    pub title: String,
    pub blocks: Vec<Block>,
    /// The button of the action; a notice has none.
    pub confirm: Option<String>,
    /// The button of the refusal: it is always there, it has the focus when
    /// the window opens, and Enter, Esc and the close button press it.
    pub refuse: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Block {
    /// The block stands on the amber panel.
    pub warning: bool,
    pub lines: Vec<Line>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line {
    /// The label of a row; a paragraph has none.
    pub label: Option<String>,
    pub text: String,
    /// A part of the row above: drawn indented.
    pub part: bool,
    /// A `• ` line.
    pub item: bool,
}

/// The longest closing question that still names a button.
const BUTTON_CHARS: usize = 32;

/// Lays `text` out for a window of `kind`: the rules are in the head of this
/// file.
pub(crate) fn read(text: &str, kind: Kind) -> Content {
    let visible: String = text
        .chars()
        .filter(|c| *c == '\n' || !dodged_sdk_proto::text::is_hidden(*c))
        .collect();
    let mut blocks: Vec<Vec<&str>> = vec![Vec::new()];
    for line in visible.lines().map(str::trim_end) {
        match (line.is_empty(), blocks.last_mut()) {
            (false, Some(block)) => block.push(line),
            (true, Some(block)) if !block.is_empty() => blocks.push(Vec::new()),
            _ => {}
        }
    }
    blocks.retain(|block| !block.is_empty());
    // The closing question: the last block of one short line with «?». What
    // the point of signature writes after it («Отправка: …») stays the last
    // thing above the buttons.
    let closing = |block: &[&str]| match block {
        [line] => line
            .strip_suffix('?')
            .filter(|action| action.chars().count() <= BUTTON_CHARS)
            .map(str::to_owned),
        _ => None,
    };
    let at = (1..blocks.len())
        .rev()
        .find(|at| kind == Kind::Question && closing(&blocks[*at]).is_some());
    let closing = at.and_then(|at| closing(&blocks.remove(at)));
    let (confirm, refuse) = match (kind, closing) {
        (Kind::Notice, _) => (None, "ОК"),
        (Kind::Payment, _) => (Some("Оплатить".to_owned()), "Отмена"),
        (Kind::Question, Some(action)) => (Some(action), "Отмена"),
        (Kind::Question, None) => (Some("Да".to_owned()), "Нет"),
    };
    let title = match blocks.first_mut() {
        Some(first) => first.remove(0).trim().to_owned(),
        None => String::new(),
    };
    let blocks = blocks
        .iter()
        .filter(|block| !block.is_empty())
        .map(|block| Block {
            warning: block.iter().any(|line| line.starts_with("• ")),
            lines: block.iter().map(|line| read_line(line)).collect(),
        })
        .collect();
    Content {
        title,
        blocks,
        confirm,
        refuse,
    }
}

fn read_line(line: &str) -> Line {
    let part = line.starts_with("  ");
    let line = line.trim();
    let (item, line) = match line.strip_prefix("• ") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let row = if item && part {
        line.split_once(" — ")
    } else if item {
        None
    } else {
        line.split_once(": ").filter(|(label, _)| {
            label.split(' ').count() <= 3 && label.chars().all(|c| c.is_alphanumeric() || c == ' ')
        })
    };
    let row = row.filter(|(label, value)| !label.is_empty() && !value.trim().is_empty());
    Line {
        label: row.map(|(label, _)| label.to_owned()),
        text: row.map_or(line, |(_, value)| value.trim()).to_owned(),
        part,
        item,
    }
}

/// An address or a hash: one long word of letters and digits.
fn is_code(word: &str) -> bool {
    word.len() >= 24
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':'))
}

/// The value of a row in pieces, each on lines of its own: plain text
/// (`false`) and addresses or hashes (`true`), these in groups of four.
pub(crate) fn pieces(value: &str) -> Vec<(bool, String)> {
    let mut pieces: Vec<(bool, String)> = Vec::new();
    let plain = |pieces: &mut Vec<(bool, String)>, text: &str| {
        if text.is_empty() {
            return;
        }
        match pieces.last_mut() {
            Some((false, last)) => {
                // Punctuation closes the word before it.
                if text.chars().all(|c| c.is_ascii_punctuation()) {
                    last.push_str(text);
                } else {
                    last.push(' ');
                    last.push_str(text);
                }
            }
            _ => pieces.push((false, text.to_owned())),
        }
    };
    for word in value.split(' ').filter(|word| !word.is_empty()) {
        let core = word.trim_matches(|c: char| c.is_ascii_punctuation() && c != '_' && c != '-');
        if !is_code(core) {
            plain(&mut pieces, word);
            continue;
        }
        let at = word.find(core).unwrap_or(0);
        plain(&mut pieces, &word[..at]);
        let letters: Vec<char> = core.chars().collect();
        let groups: Vec<String> = letters.chunks(4).map(|g| g.iter().collect()).collect();
        pieces.push((true, groups.join(" ")));
        plain(&mut pieces, &word[at + core.len()..]);
    }
    pieces
}

/// Shows the window of `text` and waits for the player: true is the button
/// of the action, taken no sooner than [`CONFIRM_DELAY`] after the window
/// appeared or became active. Its one caller, `sign`, shows it inside
/// `pause::while_games_paused`.
#[cfg_attr(test, allow(dead_code))]
pub(super) fn show(text: &str, kind: Kind) -> bool {
    native::show(&read(text, kind))
}
