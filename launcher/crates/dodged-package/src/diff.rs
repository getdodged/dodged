//! The line diff of two file trees: what the page «Лаунчер» shows of a step
//! and its parent, and the lines of one file ([`file_lines`]) that the page
//! of a game shows of its sources. Pure and bounded: no disk, no network, no keys; the text
//! of the files is untrusted and is only compared, cut and counted.
//!
//! The limits are the rule, not a tuning:
//! - a tree diff lists at most [`MAX_DIFF_FILES`] files, the rest only counted;
//! - a file bigger than [`MAX_TEXT_BYTES`], longer than [`MAX_TEXT_LINES`] or
//!   not UTF-8 has no lines: only its size and hash, before and after;
//! - a line is shown up to [`MAX_LINE_CHARS`] characters and marked `long`;
//! - the comparison of one file does a bounded amount of work (Myers with a
//!   work limit): past it the file is shown as replaced whole.
use crate::Hash;
use dodged_sdk_proto::text::is_hidden;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};

pub const MAX_DIFF_FILES: usize = 500;
pub const MAX_TEXT_BYTES: u64 = 1024 * 1024;
pub const MAX_TEXT_LINES: usize = 20_000;
pub const MAX_LINE_CHARS: usize = 500;
/// Unchanged lines kept around a change.
pub const CONTEXT: usize = 3;
/// A file with more changed lines comes folded in a tree diff: its lines
/// are asked for apart ([`diff_file`]).
pub const FOLD_LINES: u32 = 400;
/// Lines of all the hunks a tree diff carries; files past it come folded.
pub const INLINE_LINES: usize = 4_000;
/// Steps of the comparison of one file (and of one merge, `crate::merge`),
/// and of a whole tree.
pub(crate) const FILE_WORK: u64 = 4_000_000;
const TREE_WORK: u64 = 64_000_000;
/// Distinct hidden characters named for one line.
const MAX_HIDDEN: usize = 8;

/// Source text, the one rule for the sources of a game and for an offer
/// (docs/source-changes-design.md §2): the whole file is UTF-8 without a
/// zero byte. Any other file is binary. The limits of a diff only decide
/// whether it is shown line by line.
pub fn source_text(bytes: &[u8]) -> bool {
    source_str(bytes).is_some()
}

/// The text of a file that is [`source_text`]; none for any other.
pub fn source_str(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

/// [`source_text`] of a file read through `input` piece by piece, so a
/// large file is never held whole; it stops at the first byte that breaks
/// the rule.
pub fn source_text_read(mut input: impl std::io::Read) -> std::io::Result<bool> {
    let mut buffer = vec![0u8; 64 * 1024];
    // Bytes of a character cut by the end of the last piece.
    let mut kept = 0;
    loop {
        let n = match input.read(&mut buffer[kept..]) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n == 0 {
            return Ok(kept == 0);
        }
        let end = kept + n;
        if buffer[kept..end].contains(&0) {
            return Ok(false);
        }
        kept = match std::str::from_utf8(&buffer[..end]) {
            Ok(_) => 0,
            Err(e) if e.error_len().is_none() => {
                buffer.copy_within(e.valid_up_to()..end, 0);
                end - e.valid_up_to()
            }
            Err(_) => return Ok(false),
        };
    }
}

/// One file of a tree. `bytes` are the whole file, or any start of it (at
/// least 2 bytes) when the file is bigger than [`MAX_TEXT_BYTES`]: such a
/// file is never read as text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Blob {
    pub size: u64,
    pub blake3: Hash,
    pub bytes: Vec<u8>,
}

impl Blob {
    pub fn whole(bytes: Vec<u8>) -> Self {
        Self {
            size: bytes.len() as u64,
            blake3: *blake3::hash(&bytes).as_bytes(),
            bytes,
        }
    }

    /// The whole text of a file of source text within [`MAX_TEXT_BYTES`];
    /// none for any other, and for a blob that holds only its start.
    pub fn text(&self) -> Option<&str> {
        (self.size <= MAX_TEXT_BYTES && self.bytes.len() as u64 == self.size)
            .then(|| source_str(&self.bytes))
            .flatten()
    }

    /// Why the file has no lines, or its lines (each with its line end).
    pub fn lines(&self) -> Result<Vec<&str>, Opaque> {
        if self.size > MAX_TEXT_BYTES {
            return Err(Opaque::Large);
        }
        let text = self.text().ok_or(Opaque::Binary)?;
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        if lines.len() > MAX_TEXT_LINES {
            return Err(Opaque::Long);
        }
        Ok(lines)
    }

    fn side(&self) -> Side {
        Side {
            size: self.size,
            blake3: self.blake3,
            text: self.text().is_some(),
            executable: self.bytes.starts_with(b"MZ"),
        }
    }
}

/// Path → file. A caller may leave out the files equal on both sides.
pub type Tree = BTreeMap<String, Blob>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Change {
    Added,
    Removed,
    Changed,
    /// The same bytes under another path (`from`).
    Moved,
}

/// Why a file has no lines.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Opaque {
    /// Not source text (UTF-8 without a zero byte, [`source_str`]).
    Binary,
    /// Bigger than [`MAX_TEXT_BYTES`].
    Large,
    /// More than [`MAX_TEXT_LINES`] lines.
    Long,
}

/// One side of a changed file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Side {
    pub size: u64,
    #[serde(with = "crate::hash_hex")]
    pub blake3: Hash,
    /// Source text ([`source_str`]) of at most [`MAX_TEXT_BYTES`], held whole.
    pub text: bool,
    /// Starts with `MZ`.
    pub executable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    pub path: String,
    /// Of a moved file: where it was.
    pub from: Option<String>,
    pub change: Change,
    /// Lines added and removed; 0 for a file without lines.
    pub added: u32,
    pub removed: u32,
    pub old: Option<Side>,
    pub new: Option<Side>,
    /// The file has no lines here: only `old` and `new`.
    pub opaque: Option<Opaque>,
    /// The comparison passed its work limit: every old line is shown
    /// removed and every new line added.
    pub replaced: bool,
    /// Added lines longer than [`MAX_LINE_CHARS`].
    pub long_lines: u32,
    /// Added lines with a hidden character, and the first of them (a line
    /// number of the new file).
    pub hidden_lines: u32,
    pub first_hidden: Option<u32>,
    /// Added lines that hold the address of a site or an IPv4 address.
    pub address_lines: u32,
    pub first_address: Option<u32>,
    /// The hunks are left out of a tree diff ([`FOLD_LINES`],
    /// [`INLINE_LINES`]): the file is asked for apart.
    pub folded: bool,
    pub hunks: Vec<Hunk>,
}

/// Lines `old_start..` of the old file against `new_start..` of the new
/// one (from 1), with [`CONTEXT`] unchanged lines around the changes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    pub lines: Vec<Line>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Sign {
    Context,
    Add,
    Remove,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub sign: Sign,
    /// Its number in the old and in the new file, from 1.
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// Without the line end, at most [`MAX_LINE_CHARS`] characters; a
    /// hidden character is replaced with U+FFFD.
    pub text: String,
    /// The line is longer than shown.
    pub long: bool,
    /// Code points of its hidden characters (a tab is not one here), at
    /// most 8 distinct.
    pub hidden: Vec<u32>,
    /// The file ends here without a line end.
    pub no_newline: bool,
}

/// A line of a source file holds the address of a site (`scheme://`,
/// `www.`) or what reads as an IPv4 address.
pub fn has_address(line: &str) -> bool {
    let scheme = line.match_indices("://").any(|(at, _)| {
        line[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric())
    });
    scheme
        || line.to_ascii_lowercase().contains("www.")
        || line
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .any(|token| {
                let parts: Vec<&str> = token.split('.').collect();
                parts.len() == 4
                    && parts.iter().all(|part| {
                        (1..=3).contains(&part.len()) && part.parse::<u16>().is_ok_and(|n| n <= 255)
                    })
            })
}

/// A hidden character of source code: the text rule ([`is_hidden`]) without
/// the tab, plus what draws nothing in code and hides it there — variation
/// selectors, Hangul fillers, the combining grapheme joiner and the blank
/// Braille pattern. Names and titles keep their emoji: this is for code only.
pub fn hidden_in_code(c: char) -> bool {
    c != '\t'
        && (is_hidden(c)
            || matches!(
                c,
                '\u{034F}'
                    | '\u{115F}'
                    | '\u{1160}'
                    | '\u{2800}'
                    | '\u{3164}'
                    | '\u{FE00}'..='\u{FE0F}'
                    | '\u{FFA0}'
                    | '\u{E0100}'..='\u{E01EF}'
            ))
}

fn body(raw: &str) -> &str {
    let line = raw.strip_suffix('\n').unwrap_or(raw);
    line.strip_suffix('\r').unwrap_or(line)
}

fn shown(sign: Sign, old: Option<u32>, new: Option<u32>, raw: &str) -> Line {
    let mut hidden = Vec::new();
    let mut text = String::new();
    let mut long = false;
    for (index, c) in body(raw).chars().enumerate() {
        let hides = hidden_in_code(c);
        if hides && hidden.len() < MAX_HIDDEN && !hidden.contains(&(c as u32)) {
            hidden.push(c as u32);
        }
        if index < MAX_LINE_CHARS {
            text.push(if hides { '\u{FFFD}' } else { c });
        } else {
            long = true;
        }
    }
    Line {
        sign,
        old,
        new,
        text,
        long,
        hidden,
        no_newline: !raw.ends_with('\n'),
    }
}

/// The shortest edit script of `a` into `b` (Myers, O(ND)), or `None` once
/// it has cost more than `work` allows.
fn myers(a: &[u32], b: &[u32], work: &mut u64) -> Option<Vec<Sign>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = n + m;
    let off = max + 1;
    let mut v = vec![0isize; (2 * max + 3) as usize];
    let mut trace: Vec<Vec<u32>> = Vec::new();
    fn spend(work: &mut u64, cost: u64) -> bool {
        let enough = *work >= cost;
        *work = work.saturating_sub(cost);
        enough
    }
    for d in 0..=max {
        if !spend(work, (2 * d + 3) as u64) {
            return None;
        }
        // The furthest points before round `d`, diagonals -d-1..=d+1.
        let window = &v[(off - d - 1) as usize..=(off + d + 1) as usize];
        trace.push(window.iter().map(|&x| x as u32).collect());
        for k in (-d..=d).step_by(2) {
            let down = k == -d || (k != d && v[(off + k - 1) as usize] < v[(off + k + 1) as usize]);
            let mut x = if down {
                v[(off + k + 1) as usize]
            } else {
                v[(off + k - 1) as usize] + 1
            };
            let start = x;
            while x < n && x - k < m && a[x as usize] == b[(x - k) as usize] {
                x += 1;
            }
            if !spend(work, (x - start) as u64) {
                return None;
            }
            v[(off + k) as usize] = x;
            if x >= n && x - k >= m {
                return Some(backtrack(&trace, d, n, m));
            }
        }
    }
    None
}

fn backtrack(trace: &[Vec<u32>], rounds: isize, n: isize, m: isize) -> Vec<Sign> {
    let (mut x, mut y) = (n, m);
    let mut out = Vec::with_capacity((n + m) as usize);
    for d in (0..=rounds).rev() {
        let at = |k: isize| trace[d as usize][(k + d + 1) as usize] as isize;
        let k = x - y;
        let down = k == -d || (k != d && at(k - 1) < at(k + 1));
        let before = if down { k + 1 } else { k - 1 };
        let (px, py) = (at(before), at(before) - before);
        while x > px && y > py {
            out.push(Sign::Context);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            out.push(if down { Sign::Add } else { Sign::Remove });
        }
        (x, y) = (px, py);
    }
    out.reverse();
    out
}

/// The edit script of `old` into `new`, line by line; `None` past the work
/// limit. The merge of three versions works from it too (`crate::merge`).
pub(crate) fn script(old: &[&str], new: &[&str], work: &mut u64) -> Option<Vec<Sign>> {
    fn intern<'a>(ids: &mut HashMap<&'a str, u32>, lines: &[&'a str]) -> Vec<u32> {
        lines
            .iter()
            .map(|line| {
                let next = ids.len() as u32;
                *ids.entry(line).or_insert(next)
            })
            .collect()
    }
    let mut ids = HashMap::new();
    let (a, b) = (intern(&mut ids, old), intern(&mut ids, new));
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut file_work = FILE_WORK.min(*work);
    let before = file_work;
    // One side has nothing left: no search is needed.
    let middle = match (a.is_empty(), b.is_empty()) {
        (true, _) => Some(vec![Sign::Add; b.len()]),
        (_, true) => Some(vec![Sign::Remove; a.len()]),
        _ => myers(a, b, &mut file_work),
    };
    *work -= before - file_work;
    let mut out = vec![Sign::Context; head];
    out.extend(middle?);
    out.extend(std::iter::repeat_n(Sign::Context, tail));
    Some(out)
}

/// The diff of one file: `old` under `from` (or `path`), `new` under
/// `path`. `work` is what is left of the tree's work limit.
fn file(
    path: &str,
    from: Option<&str>,
    old: Option<&Blob>,
    new: Option<&Blob>,
    work: &mut u64,
) -> FileDiff {
    let mut out = FileDiff {
        path: path.to_owned(),
        from: from.map(str::to_owned),
        change: match (old, new, from) {
            (_, _, Some(_)) => Change::Moved,
            (None, _, _) => Change::Added,
            (_, None, _) => Change::Removed,
            _ => Change::Changed,
        },
        added: 0,
        removed: 0,
        old: old.map(Blob::side),
        new: new.map(Blob::side),
        opaque: None,
        replaced: false,
        long_lines: 0,
        hidden_lines: 0,
        first_hidden: None,
        address_lines: 0,
        first_address: None,
        folded: false,
        hunks: Vec::new(),
    };
    if out.change == Change::Moved {
        return out;
    }
    fn lines(blob: Option<&Blob>) -> Result<Vec<&str>, Opaque> {
        blob.map_or(Ok(Vec::new()), Blob::lines)
    }
    let (old, new) = match (lines(old), lines(new)) {
        (Ok(old), Ok(new)) => (old, new),
        (_, Err(why)) | (Err(why), _) => {
            out.opaque = Some(why);
            return out;
        }
    };
    let signs = script(&old, &new, work).unwrap_or_else(|| {
        out.replaced = true;
        let mut all = vec![Sign::Remove; old.len()];
        all.resize(old.len() + new.len(), Sign::Add);
        all
    });
    // Each step with the lines of both files consumed before it.
    let (mut o, mut n) = (0u32, 0u32);
    let mut steps = Vec::with_capacity(signs.len());
    for sign in signs {
        steps.push((sign, o, n));
        match sign {
            Sign::Context => (o, n) = (o + 1, n + 1),
            Sign::Remove => {
                o += 1;
                out.removed += 1;
            }
            Sign::Add => {
                n += 1;
                out.added += 1;
                let text = body(new[n as usize - 1]);
                if text.chars().nth(MAX_LINE_CHARS).is_some() {
                    out.long_lines += 1;
                }
                if text.chars().any(hidden_in_code) {
                    out.hidden_lines += 1;
                    out.first_hidden.get_or_insert(n);
                }
                if has_address(text) {
                    out.address_lines += 1;
                    out.first_address.get_or_insert(n);
                }
            }
        }
    }
    let mut at = 0;
    while let Some(first) = (at..steps.len()).find(|&i| steps[i].0 != Sign::Context) {
        let start = first.saturating_sub(CONTEXT);
        let mut end = first + 1;
        // The hunk goes on while the next change is within two contexts.
        while let Some(next) =
            (end..steps.len().min(end + 2 * CONTEXT + 1)).find(|&i| steps[i].0 != Sign::Context)
        {
            end = next + 1;
        }
        let end = steps.len().min(end + CONTEXT);
        let lines: Vec<Line> = steps[start..end]
            .iter()
            .map(|&(sign, o, n)| match sign {
                Sign::Context => shown(sign, Some(o + 1), Some(n + 1), new[n as usize]),
                Sign::Remove => shown(sign, Some(o + 1), None, old[o as usize]),
                Sign::Add => shown(sign, None, Some(n + 1), new[n as usize]),
            })
            .collect();
        let count = |skip: Sign| lines.iter().filter(|l| l.sign != skip).count() as u32;
        let (old_lines, new_lines) = (count(Sign::Add), count(Sign::Remove));
        let (_, o, n) = steps[start];
        out.hunks.push(Hunk {
            old_start: o + u32::from(old_lines > 0),
            old_lines,
            new_start: n + u32::from(new_lines > 0),
            new_lines,
            lines,
        });
        at = end;
    }
    out
}

/// The lines of one file as a diff shows its unchanged lines (numbered from
/// 1 in `new`, hidden characters marked, cut at [`MAX_LINE_CHARS`]), or why
/// it has none — by the same limits.
pub fn file_lines(blob: &Blob) -> Result<Vec<Line>, Opaque> {
    let lines = blob.lines()?;
    let numbered = lines.iter().zip(1u32..);
    Ok(numbered
        .map(|(raw, n)| shown(Sign::Context, None, Some(n), raw))
        .collect())
}

/// The whole diff of one file, never folded: `old` under `from` when the
/// file moved, else under `path`.
pub fn diff_file(
    path: &str,
    from: Option<&str>,
    old: Option<&Blob>,
    new: Option<&Blob>,
) -> FileDiff {
    let mut work = FILE_WORK;
    file(path, from, old, new, &mut work)
}

/// Every file that differs between the trees, in path order, each diffed
/// whole. A removed and an added file with the same bytes are one moved
/// file (an empty file never is). The work of all the comparisons together
/// is bounded: past the limit the files left are shown replaced whole.
pub fn each_change(old: &Tree, new: &Tree, mut each: impl FnMut(FileDiff)) {
    let mut gone: HashMap<(Hash, u64), VecDeque<&str>> = HashMap::new();
    for (path, blob) in old {
        if blob.size > 0 && !new.contains_key(path) {
            let paths = gone.entry((blob.blake3, blob.size)).or_default();
            paths.push_back(path);
        }
    }
    // New path → old path of the moved files; the old paths apart.
    let mut moved: BTreeMap<&str, &str> = BTreeMap::new();
    for (path, blob) in new {
        if !old.contains_key(path) {
            let from = gone.get_mut(&(blob.blake3, blob.size));
            if let Some(from) = from.and_then(VecDeque::pop_front) {
                moved.insert(path, from);
            }
        }
    }
    let left: std::collections::HashSet<&str> = moved.values().copied().collect();
    let paths: std::collections::BTreeSet<&str> = old
        .keys()
        .chain(new.keys())
        .map(String::as_str)
        .filter(|path| !left.contains(path))
        .collect();
    let mut work = TREE_WORK;
    for path in paths {
        let from = moved.get(path).copied();
        let (before, after) = (old.get(from.unwrap_or(path)), new.get(path));
        let same = |a: &Blob, b: &Blob| a.size == b.size && a.blake3 == b.blake3;
        if from.is_none() && before.zip(after).is_some_and(|(a, b)| same(a, b)) {
            continue;
        }
        each(file(path, from, before, after, &mut work));
    }
}

/// The diff of two trees as a page shows it: at most [`MAX_DIFF_FILES`]
/// files, the big ones folded.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeDiff {
    pub files: Vec<FileDiff>,
    /// Files that differ; `files` lists the first of them when `truncated`.
    pub total: usize,
    pub truncated: bool,
    /// Lines of all the files that differ, listed or not.
    pub added: u64,
    pub removed: u64,
    #[serde(skip)]
    inlined: usize,
}

impl TreeDiff {
    /// Takes the next file of [`each_change`].
    pub fn push(&mut self, mut file: FileDiff) {
        self.total += 1;
        self.added += u64::from(file.added);
        self.removed += u64::from(file.removed);
        if self.files.len() >= MAX_DIFF_FILES {
            self.truncated = true;
            return;
        }
        let lines: usize = file.hunks.iter().map(|hunk| hunk.lines.len()).sum();
        if file.added + file.removed > FOLD_LINES || self.inlined + lines > INLINE_LINES {
            file.folded = !file.hunks.is_empty();
            file.hunks = Vec::new();
        } else {
            self.inlined += lines;
        }
        self.files.push(file);
    }
}

pub fn diff_trees(old: &Tree, new: &Tree) -> TreeDiff {
    let mut tree = TreeDiff::default();
    each_change(old, new, |file| tree.push(file));
    tree
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &[u8])]) -> Tree {
        files
            .iter()
            .map(|(path, bytes)| (path.to_string(), Blob::whole(bytes.to_vec())))
            .collect()
    }

    fn text(lines: impl IntoIterator<Item = String>) -> Vec<u8> {
        lines
            .into_iter()
            .flat_map(|line| (line + "\n").into_bytes())
            .collect()
    }

    /// One rule of source text, the same whole and piece by piece: a
    /// character cut by the end of a piece is fine, a zero byte or a
    /// broken character anywhere — even past the first 8000 bytes — is not.
    #[test]
    fn source_text_is_whole_utf8_without_a_zero_byte() {
        /// Gives one byte per read: every character is cut.
        struct Drip<'a>(&'a [u8]);
        impl std::io::Read for Drip<'_> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let Some((first, rest)) = self.0.split_first() else {
                    return Ok(0);
                };
                out[0] = *first;
                self.0 = rest;
                Ok(1)
            }
        }
        let long = "ж".repeat(70_000);
        let cases: &[(&[u8], bool)] = &[
            (b"", true),
            ("fn main() {} // привет ⟦\n".as_bytes(), true),
            (long.as_bytes(), true),
            (b"caf\xe9\n", false),
            (b"a\0b", false),
            (&long.as_bytes()[..long.len() - 1], false),
            (&[long.as_bytes(), b"\xff"].concat(), false),
            (&[long.as_bytes(), b"\0"].concat(), false),
        ];
        for (bytes, text) in cases {
            assert_eq!(source_text(bytes), *text, "{} bytes", bytes.len());
            assert_eq!(source_text_read(Drip(bytes)).unwrap(), *text);
        }
    }

    fn one(old: &[u8], new: &[u8]) -> FileDiff {
        diff_file(
            "a.rs",
            None,
            Some(&Blob::whole(old.to_vec())),
            Some(&Blob::whole(new.to_vec())),
        )
    }

    /// The edit script turns the old lines into the new ones.
    fn replay(diff: &FileDiff, old: &[u8], new: &[u8]) {
        let old: Vec<&str> = std::str::from_utf8(old).unwrap().lines().collect();
        let new: Vec<&str> = std::str::from_utf8(new).unwrap().lines().collect();
        for line in diff.hunks.iter().flat_map(|hunk| &hunk.lines) {
            if let Some(o) = line.old {
                assert_eq!(old[o as usize - 1], line.text, "old {o}");
            }
            if let Some(n) = line.new {
                assert_eq!(new[n as usize - 1], line.text, "new {n}");
            }
            assert_eq!(
                line.sign == Sign::Context,
                line.old.is_some() && line.new.is_some()
            );
        }
        let count = |sign| {
            let lines = diff.hunks.iter().flat_map(|hunk| &hunk.lines);
            lines.filter(|line| line.sign == sign).count() as u32
        };
        assert_eq!(
            (count(Sign::Add), count(Sign::Remove)),
            (diff.added, diff.removed)
        );
        assert_eq!(
            old.len() as u32 - diff.removed,
            new.len() as u32 - diff.added
        );
    }

    #[test]
    fn hunks_carry_three_lines_of_context_and_both_line_numbers() {
        let old = text((1..=30).map(|i| format!("line {i}")));
        let new = text((1..=30).map(|i| match i {
            10 => "changed".to_owned(),
            25 => "also changed".to_owned(),
            i => format!("line {i}"),
        }));
        let diff = one(&old, &new);
        assert_eq!(
            (diff.change, diff.added, diff.removed),
            (Change::Changed, 2, 2)
        );
        assert_eq!(diff.hunks.len(), 2);
        let first = &diff.hunks[0];
        assert_eq!(
            (
                first.old_start,
                first.old_lines,
                first.new_start,
                first.new_lines
            ),
            (7, 7, 7, 7)
        );
        let signs: Vec<Sign> = first.lines.iter().map(|line| line.sign).collect();
        use Sign::*;
        assert_eq!(
            signs,
            [Context, Context, Context, Remove, Add, Context, Context, Context]
        );
        assert_eq!((first.lines[3].old, first.lines[3].new), (Some(10), None));
        assert_eq!((first.lines[4].old, first.lines[4].new), (None, Some(10)));
        assert_eq!(diff.hunks[1].old_start, 22);
        replay(&diff, &old, &new);
        // Changes within two contexts of each other are one hunk.
        let near = text((1..=30).map(|i| match i {
            10 | 16 => "changed".to_owned(),
            i => format!("line {i}"),
        }));
        assert_eq!(one(&old, &near).hunks.len(), 1);
        // Insertions and deletions shift the numbers of the two sides apart.
        let grown = text((1..=30).flat_map(|i| {
            let extra = (i == 5).then(|| "new".to_owned());
            (i != 20)
                .then(|| format!("line {i}"))
                .into_iter()
                .chain(extra)
        }));
        let diff = one(&old, &grown);
        assert_eq!((diff.added, diff.removed), (1, 1));
        replay(&diff, &old, &grown);
        let last = diff.hunks[1].lines.last().unwrap();
        assert_eq!((last.old, last.new), (Some(23), Some(23)));
    }

    #[test]
    fn added_and_removed_files_and_the_end_without_a_line_end() {
        let added = diff_file("a", None, None, Some(&Blob::whole(b"one\ntwo".to_vec())));
        assert_eq!(
            (added.change, added.added, added.removed),
            (Change::Added, 2, 0)
        );
        let hunk = &added.hunks[0];
        assert_eq!(
            (
                hunk.old_start,
                hunk.old_lines,
                hunk.new_start,
                hunk.new_lines
            ),
            (0, 0, 1, 2)
        );
        assert!(!hunk.lines[0].no_newline && hunk.lines[1].no_newline);
        let removed = diff_file("a", None, Some(&Blob::whole(b"one\n".to_vec())), None);
        assert_eq!((removed.change, removed.removed), (Change::Removed, 1));
        // Only the line end of the last line differs: the hashes differ, and
        // so does the line.
        let diff = one(b"one\ntwo", b"one\ntwo\n");
        assert_eq!((diff.added, diff.removed), (1, 1));
        // CRLF is not shown, and is no hidden character of the line.
        let diff = one(b"a\r\n", b"b\r\n");
        assert_eq!(diff.hunks[0].lines[1].text, "b");
        assert_eq!(diff.hidden_lines, 0);
    }

    #[test]
    fn the_same_bytes_under_another_path_are_a_move() {
        let old = tree(&[("a/x.rs", b"fn x() {}\n"), ("keep", b"k"), ("e1", b"")]);
        let new = tree(&[("b/x.rs", b"fn x() {}\n"), ("keep", b"k"), ("e2", b"")]);
        let diff = diff_trees(&old, &new);
        let facts: Vec<_> = diff
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.from.as_deref(), f.change))
            .collect();
        assert_eq!(
            facts,
            [
                ("b/x.rs", Some("a/x.rs"), Change::Moved),
                ("e1", None, Change::Removed),
                ("e2", None, Change::Added),
            ]
        );
        assert_eq!((diff.total, diff.added, diff.removed), (3, 0, 0));
    }

    #[test]
    fn binary_large_and_long_files_have_no_lines() {
        let big = Blob {
            size: MAX_TEXT_BYTES + 1,
            blake3: [1; 32],
            bytes: b"MZ".to_vec(),
        };
        let diff = diff_file("big.exe", None, None, Some(&big));
        assert_eq!(diff.opaque, Some(Opaque::Large));
        let side = diff.new.unwrap();
        assert!(side.executable && !side.text && diff.hunks.is_empty() && diff.added == 0);
        let exact = vec![b'a'; MAX_TEXT_BYTES as usize];
        assert_eq!(one(b"", &exact).opaque, None);
        let diff = one(b"text\n", &[0xff, 0xfe, 0x00]);
        assert_eq!(diff.opaque, Some(Opaque::Binary));
        assert!(diff.old.unwrap().text && !diff.new.unwrap().text);
        // UTF-8 with a zero byte is not source text either: one rule.
        let diff = one(b"text\n", b"te\0xt\n");
        assert_eq!(diff.opaque, Some(Opaque::Binary));
        assert!(!diff.new.unwrap().text);
        let long = text((0..=MAX_TEXT_LINES).map(|i| i.to_string()));
        assert_eq!(one(b"", &long).opaque, Some(Opaque::Long));
        let fits = text((0..MAX_TEXT_LINES).map(|i| i.to_string()));
        assert_eq!(one(b"", &fits).added, MAX_TEXT_LINES as u32);
    }

    #[test]
    fn long_lines_hidden_characters_and_addresses_are_marked() {
        let long = "x".repeat(MAX_LINE_CHARS + 1);
        let new = format!(
            "{long}\nlet a = \"\u{202e}evil\u{200b}\";\n\tfetch(\"https://example.org/x\");\nconnect(\"10.0.0.255:80\")\nversion = \"1.2.3\"\n{}\n",
            "y".repeat(MAX_LINE_CHARS)
        );
        let diff = one(b"", new.as_bytes());
        let lines = &diff.hunks[0].lines;
        assert!(lines[0].long && lines[0].text.chars().count() == MAX_LINE_CHARS);
        assert!(!lines[5].long);
        assert_eq!(lines[1].hidden, [0x202e, 0x200b]);
        assert_eq!(lines[1].text, "let a = \"\u{fffd}evil\u{fffd}\";");
        assert!(lines[2].hidden.is_empty(), "a tab is not hidden in code");
        assert_eq!(
            (diff.long_lines, diff.hidden_lines, diff.first_hidden),
            (1, 1, Some(2))
        );
        assert_eq!((diff.address_lines, diff.first_address), (2, Some(3)));
        for (line, wanted) in [
            ("see http://a.b", true),
            ("WWW.example.org", true),
            ("ip 192.168.1.1", true),
            ("ip 192.168.1.256", false),
            ("1.2.3", false),
            ("1.2.3.4.5", false),
        ] {
            assert_eq!(has_address(line), wanted, "{line}");
        }
        // What hides code without being a format character is marked too.
        let new = "let x\u{3164} = 1;\nrun(\"\u{FE0F}\u{E0100}\");\n";
        let diff = one(b"", new.as_bytes());
        let lines = &diff.hunks[0].lines;
        assert_eq!(lines[0].hidden, [0x3164]);
        assert_eq!(lines[1].hidden, [0xFE0F, 0xE0100]);
        assert_eq!((diff.hidden_lines, diff.first_hidden), (2, Some(1)));
    }

    /// Two files of the most lines with nothing in common: the comparison
    /// stops at its work limit and the file is shown replaced whole.
    #[test]
    fn a_degenerate_input_is_shown_replaced_whole() {
        let old = text((0..MAX_TEXT_LINES).map(|i| format!("a{i}")));
        let new = text((0..MAX_TEXT_LINES).map(|i| format!("b{i}")));
        let started = std::time::Instant::now();
        let diff = one(&old, &new);
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        assert!(diff.replaced);
        let lines = MAX_TEXT_LINES as u32;
        assert_eq!((diff.added, diff.removed), (lines, lines));
        assert_eq!(diff.hunks.len(), 1);
        // A real edit of a big file is far below the limit.
        let edited = text((0..MAX_TEXT_LINES).map(|i| match i % 100 {
            0 => format!("b{i}"),
            _ => format!("a{i}"),
        }));
        let diff = one(&old, &edited);
        assert!(!diff.replaced);
        assert_eq!((diff.added, diff.removed), (200, 200));
        replay(&diff, &old, &edited);
    }

    #[test]
    fn a_tree_diff_lists_500_files_and_folds_the_big_ones() {
        let names: Vec<String> = (0..MAX_DIFF_FILES + 7)
            .map(|i| format!("f{i:04}"))
            .collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .map(|n| (n.as_str(), b"x\n".as_slice()))
            .collect();
        let diff = diff_trees(&Tree::new(), &tree(&files));
        assert!(diff.truncated);
        assert_eq!(
            (diff.files.len(), diff.total),
            (MAX_DIFF_FILES, MAX_DIFF_FILES + 7)
        );
        assert_eq!(diff.added, (MAX_DIFF_FILES + 7) as u64);
        assert_eq!(diff.files[0].path, "f0000");

        let big = text((0..=FOLD_LINES).map(|i| i.to_string()));
        let small = text((0..FOLD_LINES).map(|i| i.to_string()));
        let diff = diff_trees(&Tree::new(), &tree(&[("big", &big), ("small", &small)]));
        assert!(diff.files[0].folded && diff.files[0].hunks.is_empty());
        assert_eq!(diff.files[0].added, FOLD_LINES + 1);
        assert!(!diff.files[1].folded && diff.files[1].hunks.len() == 1);
        // Past the lines a tree diff carries, the rest is folded too.
        let many: Vec<String> = (0..20).map(|i| format!("m{i:02}")).collect();
        let files: Vec<(&str, &[u8])> = many
            .iter()
            .map(|n| (n.as_str(), small.as_slice()))
            .collect();
        let diff = diff_trees(&Tree::new(), &tree(&files));
        let inline = diff.files.iter().filter(|f| !f.folded).count();
        assert_eq!(inline, INLINE_LINES / FOLD_LINES as usize);
        // Equal files are no change.
        let same = tree(&[("a", b"1\n")]);
        assert_eq!(diff_trees(&same, &same), TreeDiff::default());
    }

    /// A small generator of the same numbers on every run: no crate, no clock.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, below: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % below.max(1)
        }
    }

    /// The length of the longest common subsequence, by the plain table.
    fn lcs(a: &[String], b: &[String]) -> usize {
        let mut row = vec![0usize; b.len() + 1];
        for x in a {
            let mut diagonal = 0;
            for (j, y) in b.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = if x == y {
                    diagonal + 1
                } else {
                    above.max(row[j])
                };
                diagonal = above;
            }
        }
        row[b.len()]
    }

    /// The hunks applied to the old lines, as a patch tool does it: what is
    /// between the hunks is copied, a hunk replaces its old lines.
    fn patched(diff: &FileDiff, old: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = 0usize;
        for hunk in &diff.hunks {
            // `old_start` of a hunk without old lines is the line before it.
            let start = (hunk.old_start as usize).saturating_sub(usize::from(hunk.old_lines > 0));
            assert!(start >= at, "hunks overlap or go back");
            out.extend_from_slice(&old[at..start]);
            let mut o = start;
            for line in &hunk.lines {
                match line.sign {
                    Sign::Context => {
                        assert_eq!(old[o], line.text, "a context line is not the old line");
                        out.push(old[o].clone());
                        o += 1;
                    }
                    Sign::Remove => {
                        assert_eq!(old[o], line.text, "a removed line is not the old line");
                        o += 1;
                    }
                    Sign::Add => out.push(line.text.clone()),
                }
            }
            assert_eq!(o - start, hunk.old_lines as usize, "old_lines of the header");
            at = o;
        }
        out.extend_from_slice(&old[at..]);
        out
    }

    #[test]
    fn random_edits_patch_back_and_are_the_shortest_script() {
        let mut rng = Rng(0x00D0_D6ED);
        for round in 0..600 {
            // Few distinct lines: many equal ones, the hard case of a diff.
            let alphabet = 2 + rng.next(6);
            let line = |rng: &mut Rng| format!("l{}", rng.next(alphabet));
            let old: Vec<String> = (0..rng.next(60)).map(|_| line(&mut rng)).collect();
            let mut new = old.clone();
            for _ in 0..rng.next(12) {
                let at = rng.next(new.len() + 1);
                match rng.next(3) {
                    0 => new.insert(at, line(&mut rng)),
                    1 if at < new.len() => {
                        new.remove(at);
                    }
                    _ if at < new.len() => new[at] = line(&mut rng),
                    _ => {}
                }
            }
            // Every third file ends without a line end.
            let bytes = |lines: &[String], open: bool| {
                let mut out = text(lines.iter().cloned());
                if open && !out.is_empty() {
                    out.pop();
                }
                out
            };
            let open = round % 3 == 0 && old.last() == new.last();
            let (a, b) = (bytes(&old, open), bytes(&new, open));
            let diff = one(&a, &b);
            assert!(!diff.replaced, "round {round}: the work limit was hit");

            // 1. The patch gives the new file.
            assert_eq!(patched(&diff, &old), new, "round {round}");
            // 2. The script is the shortest one: no line is shown changed
            //    that could have been kept.
            let kept = lcs(&old, &new);
            assert_eq!(
                (diff.removed as usize, diff.added as usize),
                (old.len() - kept, new.len() - kept),
                "round {round}"
            );
            // 3. The headers and the line numbers agree with the lines.
            let mut last_end = 0u32;
            for hunk in &diff.hunks {
                let olds: Vec<u32> = hunk.lines.iter().filter_map(|l| l.old).collect();
                let news: Vec<u32> = hunk.lines.iter().filter_map(|l| l.new).collect();
                assert_eq!(olds.len() as u32, hunk.old_lines);
                assert_eq!(news.len() as u32, hunk.new_lines);
                assert!(olds.windows(2).all(|w| w[1] == w[0] + 1));
                assert!(news.windows(2).all(|w| w[1] == w[0] + 1));
                if let Some(first) = olds.first() {
                    assert_eq!(*first, hunk.old_start);
                    assert!(*first > last_end, "round {round}: hunks overlap");
                    last_end = *olds.last().unwrap();
                }
                if let Some(first) = news.first() {
                    assert_eq!(*first, hunk.new_start);
                }
                // No more than the context around the changes.
                let lead = hunk.lines.iter().take_while(|l| l.sign == Sign::Context);
                let tail = hunk.lines.iter().rev().take_while(|l| l.sign == Sign::Context);
                assert!(lead.count() <= CONTEXT && tail.count() <= CONTEXT);
                assert!(hunk.lines.iter().any(|l| l.sign != Sign::Context));
            }
            // 4. Equal files have no hunks; different ones have some.
            assert_eq!(diff.hunks.is_empty(), a == b, "round {round}");
        }
    }

    #[test]
    fn a_change_of_line_ends_only_is_a_change_and_never_lost() {
        // The same words with CRLF: every line differs, none is dropped.
        let diff = one(b"a\nb\n", b"a\r\nb\r\n");
        assert_eq!((diff.added, diff.removed), (2, 2));
        // The last line gets its line end: one line changed, marked.
        let diff = one(b"a\nb", b"a\nb\n");
        assert_eq!((diff.added, diff.removed), (1, 1));
        let lines = &diff.hunks[0].lines;
        assert!(lines.iter().any(|l| l.sign == Sign::Remove && l.no_newline));
        assert!(lines.iter().any(|l| l.sign == Sign::Add && !l.no_newline));
    }

    /// The lines of one file: numbered from 1, hidden characters marked as
    /// in a diff, the same limits; a file without lines says why.
    #[test]
    fn the_lines_of_one_file_follow_the_limits_of_a_diff() {
        let lines = file_lines(&Blob::whole(b"a\r\nb\xe2\x80\xaec\nend".to_vec())).unwrap();
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["a", "b\u{FFFD}c", "end"]);
        assert_eq!(
            lines.iter().map(|l| l.new).collect::<Vec<_>>(),
            [Some(1), Some(2), Some(3)]
        );
        let unchanged = |l: &Line| l.sign == Sign::Context && l.old.is_none();
        assert!(lines.iter().all(unchanged));
        assert_eq!(lines[1].hidden, [0x202E]);
        assert!(lines[2].no_newline && !lines[1].no_newline);
        assert!(file_lines(&Blob::whole(Vec::new())).unwrap().is_empty());
        let binary = Blob::whole(vec![0xff, 0xfe]);
        assert_eq!(file_lines(&binary), Err(Opaque::Binary));
        let long = Blob::whole(b"\n".repeat(MAX_TEXT_LINES + 1));
        assert_eq!(file_lines(&long), Err(Opaque::Long));
        let large = Blob {
            size: MAX_TEXT_BYTES + 1,
            blake3: [0; 32],
            bytes: b"ab".to_vec(),
        };
        assert_eq!(file_lines(&large), Err(Opaque::Large));
    }
}
