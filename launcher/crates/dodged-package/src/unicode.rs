//! NFC and simple case folding of Unicode 15.1 (protocol §4, the path key).
//! The tables are generated from the 15.1.0 character database by
//! `unicode/gen_tables.py`; crates follow newer Unicode versions, whose NFC
//! differs for characters assigned after 15.1.
use crate::unicode_tables::{CASE_FOLDING, CCC, COMPOSITION, DECOMPOSITION};

const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

fn char_of(cp: u32) -> char {
    char::from_u32(cp).expect("table holds scalar values")
}

fn ccc(c: char) -> u8 {
    let cp = c as u32;
    match CCC.binary_search_by(|&(first, last, _)| {
        if last < cp {
            std::cmp::Ordering::Less
        } else if first > cp {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(index) => CCC[index].2,
        Err(_) => 0,
    }
}

fn decompose(c: char, out: &mut Vec<char>) {
    let cp = c as u32;
    if (S_BASE..S_BASE + S_COUNT).contains(&cp) {
        let s = cp - S_BASE;
        out.push(char_of(L_BASE + s / N_COUNT));
        out.push(char_of(V_BASE + (s % N_COUNT) / T_COUNT));
        if !s.is_multiple_of(T_COUNT) {
            out.push(char_of(T_BASE + s % T_COUNT));
        }
        return;
    }
    match DECOMPOSITION.binary_search_by_key(&cp, |entry| entry.0) {
        Ok(index) => {
            let (_, first, second) = DECOMPOSITION[index];
            decompose(char_of(first), out);
            if second != 0 {
                decompose(char_of(second), out);
            }
        }
        Err(_) => out.push(c),
    }
}

fn compose(first: char, second: char) -> Option<char> {
    let (a, b) = (first as u32, second as u32);
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return char::from_u32(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE).is_multiple_of(T_COUNT)
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return char::from_u32(a + b - T_BASE);
    }
    COMPOSITION
        .binary_search_by_key(&(a, b), |entry| (entry.0, entry.1))
        .ok()
        .map(|index| char_of(COMPOSITION[index].2))
}

/// Normalization Form C (UAX #15): canonical decomposition, canonical
/// ordering, canonical composition.
pub fn nfc(text: &str) -> String {
    let mut chars = Vec::with_capacity(text.len());
    for c in text.chars() {
        decompose(c, &mut chars);
    }
    let mut start = 0;
    while start < chars.len() {
        let end = start + chars[start..].iter().take_while(|&&c| ccc(c) != 0).count();
        // A stable sort keeps marks of one class in their order.
        chars[start..end].sort_by_key(|&c| ccc(c));
        start = end + 1;
    }
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut starter = None;
    // Class of the last character kept after the starter; None while adjacent.
    let mut last = None;
    for c in chars {
        let class = ccc(c);
        if let Some(index) = starter {
            let blocked = last.is_some_and(|last| last == 0 || last >= class);
            if !blocked {
                if let Some(composite) = compose(out[index], c) {
                    out[index] = composite;
                    continue;
                }
            }
        }
        if class == 0 {
            starter = Some(out.len());
            last = None;
        } else {
            last = Some(class);
        }
        out.push(c);
    }
    out.into_iter().collect()
}

/// Simple case folding: CaseFolding.txt statuses C and S.
pub fn fold(c: char) -> char {
    match CASE_FOLDING.binary_search_by_key(&(c as u32), |entry| entry.0) {
        Ok(index) => char_of(CASE_FOLDING[index].1),
        Err(_) => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_compositions_and_foldings() {
        assert_eq!(nfc("e\u{301}"), "\u{e9}");
        assert_eq!(nfc("\u{212b}"), "\u{c5}"); // ANGSTROM SIGN is a singleton
        assert_eq!(nfc("a\u{323}\u{302}"), "\u{1ead}");
        assert_eq!(nfc("a\u{302}\u{323}"), "\u{1ead}"); // canonical order first
        assert_eq!(nfc("\u{1100}\u{1161}\u{11a8}"), "\u{ac01}");
        assert_eq!(nfc("\u{ac00}\u{11a8}"), "\u{ac01}");
        assert_eq!(nfc("\u{f900}"), "\u{8c48}"); // CJK compatibility, singleton
        assert_eq!(nfc("\u{2adc}"), "\u{2add}\u{338}"); // composition exclusion
        assert_eq!(fold('A'), 'a');
        assert_eq!(fold('\u{3a3}'), '\u{3c3}');
        assert_eq!(fold('\u{3c2}'), '\u{3c3}'); // final sigma
        assert_eq!(fold('\u{1e9e}'), '\u{df}'); // S: capital sharp s
        assert_eq!(fold('\u{df}'), '\u{df}'); // F only: stays
        assert_eq!(fold('\u{130}'), '\u{130}'); // T and F only: stays
        assert_eq!(fold('\u{212a}'), 'k');
        assert_eq!(fold('\u{ab70}'), '\u{13a0}'); // Cherokee folds to upper case
        assert_eq!(fold('\u{1c90}'), '\u{10d0}'); // Georgian Mtavruli
    }

    /// Unicode's own NFC conformance file for 15.1 (2.6 MB, not stored here):
    /// `DODGED_UCD_NORMALIZATION_TEST=<NormalizationTest.txt> cargo test
    /// -p dodged-package normalization_test_15_1 -- --ignored`.
    #[test]
    #[ignore]
    fn normalization_test_15_1() {
        let path = std::env::var("DODGED_UCD_NORMALIZATION_TEST").expect("path to the file");
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.starts_with("# NormalizationTest-15.1.0.txt"));
        let parse = |field: &str| -> String {
            field
                .split(' ')
                .map(|hex| char_of(u32::from_str_radix(hex, 16).unwrap()))
                .collect()
        };
        let mut listed = std::collections::HashSet::new();
        let mut checked = 0;
        let mut part1 = false;
        for line in text.lines() {
            if line.starts_with("@Part") {
                part1 = line.starts_with("@Part1");
                continue;
            }
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let c: Vec<String> = line.split(';').take(5).map(parse).collect();
            if part1 {
                listed.insert(c[0].chars().next().unwrap());
            }
            for (source, expected) in [(0, 1), (1, 1), (2, 1), (3, 3), (4, 3)] {
                assert_eq!(nfc(&c[source]), c[expected], "{line}");
            }
            checked += 1;
        }
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            if !listed.contains(&c) {
                assert_eq!(nfc(&c.to_string()), c.to_string(), "U+{:04X}", c as u32);
            }
        }
        assert!(checked > 19_000, "{checked}");
    }
}
