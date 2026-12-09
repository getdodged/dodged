//! The text filter (reference launcher policy, not protocol): a title or a
//! description is not shown when its simple form carries a link, a wallet
//! address, a contact or a listed word. The lists and the folding tables
//! are `store/spec/text-filter.json`, compiled in: they change only with a
//! launcher version. It is a filter against lazy spam, not a guarantee.
//!
//! The simple form, in order:
//! 1. Hidden characters ([`is_hidden`]), combining marks and variation
//!    selectors are dropped.
//! 2. Every character is folded by the tables of the file: lower case;
//!    full-width, mathematical, enclosed and flag letters and digits become
//!    plain ones; accents go; Cyrillic and Greek look-alikes become Latin
//!    letters; spaces, brackets, punctuation, symbols and emoji outside
//!    ASCII become a space.
//! 3. A dot word (`dot`, `точка`, `тчк`) standing as a whole word between
//!    spaces becomes a dot standing alone.
//! 4. A dot standing alone between spaces (`a . b`, `a[.]b`, `a (dot) b`)
//!    is joined to both neighbours; a dot that follows its word keeps the
//!    space after it, so an ordinary sentence end joins nothing.
//! 5. A middle dot or bullet is a dot between two word characters and a
//!    space anywhere else.
//!
//! A word character is `a`–`z`, `0`–`9` or anything from U+0080 that
//! survived the folding; a word is a run of them.
//!
//! The answer is the first of:
//! - link: `://`; a scheme name as a word (`http`, `hxxp`); `www.` or
//!   `xn--` at the start of a word; a listed messenger or short-link host;
//!   `label.ending` where the label is two or more word characters, not
//!   all digits, and the ending is a whole word of the list; an IPv4
//!   address with a port.
//! - wallet: 48 characters of `a-z 0-9 _ -` that start like a TON friendly
//!   address (`EQ UQ kQ 0Q Ef Uf kf 0f`); 26 or more ASCII letters and
//!   digits in a row with at least one of each (raw TON, ETH, BTC, TRON).
//! - contact: `@` and three or more word characters or `_`; a messenger
//!   name as a word; nine or more digits with at most two spaces or
//!   hyphens between neighbours.
//! - word: a listed word or phrase as whole words, also with digits read
//!   as letters (`0 1 3 4 5 7` as `o i e a s t`).

use super::is_hidden;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Why [`spam`] refuses a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spam {
    Link,
    Contact,
    Wallet,
    Word,
}

impl Spam {
    /// The name used by the shared vectors and the UI.
    pub fn as_str(self) -> &'static str {
        match self {
            Spam::Link => "link",
            Spam::Contact => "contact",
            Spam::Wallet => "wallet",
            Spam::Word => "word",
        }
    }
}

/// Why a title or a description must not be shown, or `None` when it may.
pub fn spam(text: &str) -> Option<Spam> {
    let filter = filter();
    let simple = filter.simple(text);
    let words = phrases(&simple);
    let read = |c: char| filter.digits.get(&c).copied().unwrap_or(c);
    let leet: String = words.chars().map(read).collect();
    let listed = |list: &[String]| {
        let found = |entry: &String| words.contains(entry) || leet.contains(entry);
        list.iter().any(found)
    };
    if filter.link(&simple) || listed(&filter.schemes) {
        Some(Spam::Link)
    } else if wallet(&simple) {
        Some(Spam::Wallet)
    } else if contact(&simple) || listed(&filter.contacts) {
        Some(Spam::Contact)
    } else if listed(&filter.words) {
        Some(Spam::Word)
    } else {
        None
    }
}

/// `text` for display: a character repeated five or more times in a row is
/// cut to three. Not a refusal.
pub fn squeeze(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for run in chars.chunk_by(|a, b| a == b) {
        let keep = if run.len() >= 5 { 3 } else { run.len() };
        out.extend(&run[..keep]);
    }
    out
}

/// `store/spec/text-filter.json` as written.
#[derive(Deserialize)]
struct Data {
    drop: Vec<(String, String)>,
    ranges: Vec<(String, String, String, u32)>,
    chars: BTreeMap<String, HashMap<char, String>>,
    digits: HashMap<char, char>,
    dots: Vec<String>,
    schemes: Vec<String>,
    tlds: Vec<String>,
    hosts: Vec<String>,
    contacts: Vec<String>,
    words: BTreeMap<String, Vec<String>>,
}

/// Step 2 of the simple form.
struct Fold {
    drop: Vec<(u32, u32)>,
    ranges: Vec<[u32; 4]>,
    chars: HashMap<char, String>,
}

impl Fold {
    /// A listed character is replaced; any other is moved by its range and
    /// the result is looked up once more.
    fn fold(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            let code = u32::from(c);
            if is_hidden(c) || self.drop.iter().any(|&(a, b)| (a..=b).contains(&code)) {
                continue;
            }
            if let Some(to) = self.chars.get(&c) {
                out.push_str(to);
                continue;
            }
            let range = self.ranges.iter().find(|r| (r[0]..=r[1]).contains(&code));
            let moved = range
                .and_then(|r| char::from_u32(r[2] + (code - r[0]) % r[3]))
                .unwrap_or(c);
            match self.chars.get(&moved) {
                Some(to) => out.push_str(to),
                None => out.push(moved),
            }
        }
        out
    }
}

/// The file prepared for matching: every list entry is folded like a text.
struct Filter {
    fold: Fold,
    digits: HashMap<char, char>,
    /// ` dot `, with the spaces.
    dots: Vec<String>,
    /// ` word ` or ` two words `, with the spaces (see [`phrases`]).
    schemes: Vec<String>,
    contacts: Vec<String>,
    words: Vec<String>,
    tlds: Vec<Vec<char>>,
    hosts: Vec<Vec<char>>,
}

fn filter() -> &'static Filter {
    static FILTER: OnceLock<Filter> = OnceLock::new();
    FILTER.get_or_init(|| {
        let data: Data = serde_json::from_str(include_str!("../../../../../spec/text-filter.json"))
            .expect("spec/text-filter.json");
        let hex = |s: &String| u32::from_str_radix(s, 16).expect("hex code point");
        let fold = Fold {
            drop: data.drop.iter().map(|(a, b)| (hex(a), hex(b))).collect(),
            ranges: data
                .ranges
                .iter()
                .map(|(first, last, base, period)| [hex(first), hex(last), hex(base), *period])
                .collect(),
            chars: data.chars.into_values().flatten().collect(),
        };
        let chars = |entry: &String| fold.fold(entry).chars().collect::<Vec<char>>();
        let phrase = |entry: &String| phrases(&chars(entry));
        Filter {
            dots: data
                .dots
                .iter()
                .map(|dot| format!(" {} ", fold.fold(dot)))
                .collect(),
            schemes: data.schemes.iter().map(phrase).collect(),
            contacts: data.contacts.iter().map(phrase).collect(),
            words: data.words.values().flatten().map(phrase).collect(),
            tlds: data.tlds.iter().map(chars).collect(),
            hosts: data.hosts.iter().map(chars).collect(),
            digits: data.digits,
            fold,
        }
    })
}

fn is_word(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || !c.is_ascii()
}

/// The words of a simple form, each between single spaces: ` a b c `.
fn phrases(simple: &[char]) -> String {
    let mut out = String::from(" ");
    for word in simple.split(|c| !is_word(*c)).filter(|w| !w.is_empty()) {
        out.extend(word);
        out.push(' ');
    }
    out
}

impl Filter {
    fn simple(&self, text: &str) -> Vec<char> {
        let mut folded = format!(" {} ", self.fold.fold(text));
        for dot in &self.dots {
            folded = folded.replace(dot.as_str(), " . ");
        }
        let folded: Vec<char> = folded.chars().collect();
        let at = |i: usize| folded.get(i).copied().unwrap_or(' ');
        let mut out = Vec::with_capacity(folded.len());
        let mut joined = false;
        for (i, &c) in folded.iter().enumerate() {
            let (before, after) = (at(i.wrapping_sub(1)), at(i + 1));
            match c {
                '.' if before == ' ' && after == ' ' => {
                    while out.last() == Some(&' ') {
                        out.pop();
                    }
                    out.push('.');
                    joined = true;
                    continue;
                }
                ' ' if joined => continue,
                '·' if is_word(before) && is_word(after) => out.push('.'),
                '·' => out.push(' '),
                _ => out.push(c),
            }
            joined = false;
        }
        out
    }

    fn link(&self, t: &[char]) -> bool {
        let at = |i: usize| t.get(i).copied().unwrap_or(' ');
        let starts = |i: usize, s: &str| t[i..].iter().copied().take(s.len()).eq(s.chars());
        (0..t.len()).any(|i| {
            let word_start = !is_word(at(i.wrapping_sub(1)));
            let host = |host: &Vec<char>| t[i..].starts_with(host) && !is_word(at(i + host.len()));
            let ending = || {
                let label = || t[..i].iter().rev().take_while(|c| is_word(**c));
                let end = t[i + 1..].iter().take_while(|c| is_word(**c)).count();
                label().count() >= 2
                    && label().any(|c| !c.is_ascii_digit())
                    && self.tlds.iter().any(|tld| tld[..] == t[i + 1..i + 1 + end])
            };
            starts(i, "://")
                || word_start && (starts(i, "www.") || starts(i, "xn--") || ip_port(&t[i..]))
                || word_start && self.hosts.iter().any(host)
                || t[i] == '.' && ending()
        })
    }
}

/// `1.2.3.4:5` at the start of `t`: four groups of one to three digits and
/// a port.
fn ip_port(t: &[char]) -> bool {
    let mut i = 0;
    for separator in ['.', '.', '.', ':'] {
        let digits = t[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=3).contains(&digits) || t.get(i + digits) != Some(&separator) {
            return false;
        }
        i += digits + 1;
    }
    t.get(i).is_some_and(char::is_ascii_digit)
}

fn wallet(t: &[char]) -> bool {
    let plain = |c: &char| c.is_ascii_lowercase() || c.is_ascii_digit();
    t.split(|c| !(plain(c) || matches!(c, '_' | '-')))
        .any(|run| {
            let ton = run.len() == 48 && matches!(run[..2], ['e' | 'u' | 'k' | '0', 'q' | 'f']);
            let long = |part: &[char]| {
                part.len() >= 26
                    && part.iter().any(char::is_ascii_digit)
                    && part.iter().any(char::is_ascii_lowercase)
            };
            ton || run.split(|c| !plain(c)).any(long)
        })
}

fn contact(t: &[char]) -> bool {
    let (mut digits, mut gap) = (0, 0);
    for (i, &c) in t.iter().enumerate() {
        let name = || t[i + 1..].iter().take_while(|c| is_word(**c) || **c == '_');
        match c {
            '@' if name().count() >= 3 => return true,
            '0'..='9' => (digits, gap) = (digits + 1, 0),
            ' ' | '-' if gap < 2 => gap += 1,
            _ => (digits, gap) = (0, 0),
        }
        if digits >= 9 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn cases<'a>(vectors: &'a Value, name: &str) -> Vec<(&'a str, Option<&'a str>)> {
        let cases = vectors[name].as_array().unwrap();
        cases
            .iter()
            .map(|case| (case["in"].as_str().unwrap(), case["out"].as_str()))
            .collect()
    }

    #[test]
    fn shared_spam_and_squeeze_cases() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../../../spec/vectors/text.json")).unwrap();
        let spam_cases = cases(&vectors, "spam");
        assert!(spam_cases.len() >= 60);
        for (input, out) in spam_cases {
            assert_eq!(spam(input).map(Spam::as_str), out, "{input:?}");
        }
        for (input, out) in cases(&vectors, "squeeze") {
            assert_eq!(squeeze(input), out.unwrap(), "{input:?}");
        }
    }

    /// Every line of the file is caught for the reason of its list.
    #[test]
    fn every_listed_entry_is_caught() {
        let data: Data =
            serde_json::from_str(include_str!("../../../../../spec/text-filter.json")).unwrap();
        let words: Vec<&String> = data.words.values().flatten().collect();
        assert!(words.len() <= 100);
        let reason = |text: String| spam(&text).map(Spam::as_str);
        for entry in data.tlds {
            assert_eq!(reason(format!("Example.{entry}")), Some("link"), "{entry}");
        }
        for entry in data.hosts.iter().chain(&data.schemes) {
            assert_eq!(reason(format!("see {entry} /x")), Some("link"), "{entry}");
        }
        for entry in data.dots {
            assert_eq!(
                reason(format!("example {entry} com")),
                Some("link"),
                "{entry}"
            );
        }
        for entry in data.contacts {
            assert_eq!(reason(format!("Наш {entry}!")), Some("contact"), "{entry}");
        }
        for entry in words {
            let upper = entry.to_uppercase();
            assert_eq!(reason(format!("«{upper}»")), Some("word"), "{entry}");
            assert_eq!(reason(format!("x{entry}")), None, "x{entry}");
        }
    }
}
