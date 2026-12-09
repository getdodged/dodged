//! The text rule (reference launcher policy §3): one rule for every text
//! that comes from the network or a game and is shown to the user — page,
//! curator list, `meta.title`, attribution, catalog, nickname. A hidden
//! character is a code point of Unicode general category Cc, Cf, Zl or Zp
//! (Unicode 15.1): controls, line and paragraph separators, bidi controls,
//! zero-width and other invisible format characters. Texts drop them
//! ([`clean`]) or are refused.
//!
//! Shared vectors: `store/spec/vectors/text.json`; the UI mirror is
//! `launcher/src/text.ts`. Paths inside a package follow their own rule
//! (protocol §4, `dodged_package::validate_relative_path`).
//!
//! A title or a description passes a second rule, the filter of links,
//! contacts, wallet addresses and listed words: [`spam`] (`text/filter.rs`).

mod filter;

pub use filter::{spam, squeeze, Spam};

/// Nickname limit in Unicode scalar values (Rust `chars`, TS `[...s]`).
pub const MAX_NICKNAME_CHARS: usize = 32;

/// Unicode general categories Cc, Cf, Zl and Zp (Unicode 15.1 list).
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{0600}'..='\u{0605}'
                | '\u{061C}'
                | '\u{06DD}'
                | '\u{070F}'
                | '\u{0890}'..='\u{0891}'
                | '\u{08E2}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{110BD}'
                | '\u{110CD}'
                | '\u{13430}'..='\u{1343F}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                | '\u{E0001}'
                | '\u{E0020}'..='\u{E007F}'
        )
}

/// `text` without hidden characters.
pub fn clean(text: &str) -> String {
    text.chars().filter(|c| !is_hidden(*c)).collect()
}

/// A nickname the user typed: refused with a hidden character anywhere,
/// then trimmed and 1–32 chars. Returns the nickname to keep.
pub fn validate_nickname(input: &str) -> Result<&str, &'static str> {
    if input.chars().any(is_hidden) {
        return Err("nickname contains control or invisible characters");
    }
    let nickname = input.trim();
    let count = nickname.chars().count();
    if count == 0 || count > MAX_NICKNAME_CHARS {
        return Err("nickname must be 1-32 characters");
    }
    Ok(nickname)
}

/// A nickname from elsewhere (a saved profile, a ticket) made valid without
/// asking: hidden characters dropped, trimmed, cut to 32 chars. May be empty.
pub fn clean_nickname(raw: &str) -> String {
    let visible = clean(raw);
    let cut: String = visible.trim().chars().take(MAX_NICKNAME_CHARS).collect();
    cut.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../../spec/vectors/text.json")).unwrap()
    }

    fn cases<'a>(vectors: &'a Value, name: &str) -> Vec<(&'a str, Option<&'a str>)> {
        let cases = vectors[name].as_array().unwrap();
        cases
            .iter()
            .map(|case| (case["in"].as_str().unwrap(), case["out"].as_str()))
            .collect()
    }

    #[test]
    fn every_char_matches_the_shared_hidden_ranges() {
        let vectors = vectors();
        let hex = |value: &Value| u32::from_str_radix(value.as_str().unwrap(), 16).unwrap();
        let ranges: Vec<(u32, u32)> = vectors["hidden"]
            .as_array()
            .unwrap()
            .iter()
            .map(|range| (hex(&range[0]), hex(&range[1])))
            .collect();
        let mismatched: Vec<u32> = (0..=0x10FFFF)
            .filter_map(char::from_u32)
            .map(u32::from)
            .filter(|&code| {
                let listed = ranges.iter().any(|&(from, to)| (from..=to).contains(&code));
                is_hidden(char::from_u32(code).unwrap()) != listed
            })
            .collect();
        assert!(mismatched.is_empty(), "{mismatched:x?}");
    }

    #[test]
    fn shared_clean_and_nickname_cases() {
        let vectors = vectors();
        for (input, out) in cases(&vectors, "clean") {
            assert_eq!(clean(input), out.unwrap(), "{input:?}");
        }
        assert_eq!(vectors["maxNicknameChars"], MAX_NICKNAME_CHARS);
        for (input, out) in cases(&vectors, "nickname") {
            assert_eq!(validate_nickname(input).ok(), out, "{input:?}");
        }
        for (input, out) in cases(&vectors, "nicknameClean") {
            let cleaned = clean_nickname(input);
            assert_eq!(cleaned, out.unwrap(), "{input:?}");
            if !cleaned.is_empty() {
                assert_eq!(validate_nickname(&cleaned), Ok(cleaned.as_str()));
            }
        }
    }
}
