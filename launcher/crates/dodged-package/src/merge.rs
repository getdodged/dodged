//! Three versions of one text merged line by line: the base and two changes
//! of it — the folder of the user (`mine`) and a proposal or a newer release
//! (`theirs`). What only one side changed is taken from it; what both
//! changed alike is taken once; what they changed differently in the same
//! place, or right next to each other, becomes a block of conflict written
//! as git writes it, so that any editor and any agent know it. The markers
//! and a line end the merge adds take the line end of the file (CRLF or LF):
//! the first one of `mine`, else of `theirs`, else of the base.

use crate::diff::{script, Sign, FILE_WORK};
use std::ops::Range;

/// The text the merge gave and how many blocks of conflict it holds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merged {
    pub text: String,
    pub conflicts: usize,
}

/// One change of a side: the lines `base` of the base become the lines
/// `side` of that side.
#[derive(Clone, Debug)]
struct Hunk {
    base: Range<usize>,
    side: Range<usize>,
}

/// The merge of `mine` and `theirs`, both changed from `base`; `labels`
/// name the two sides in the markers. `None` when the two diffs together
/// cost more than the work of one file (`FILE_WORK` of `crate::diff`): the
/// caller then keeps `mine` and puts `theirs` beside it whole.
pub fn merge_text(base: &str, mine: &str, theirs: &str, labels: (&str, &str)) -> Option<Merged> {
    let crlf = [mine, theirs, base]
        .iter()
        .find_map(|t| t.find('\n').map(|at| t[..at].ends_with('\r')));
    let eol = if crlf == Some(true) { "\r\n" } else { "\n" };
    let (base, mine, theirs) = (lines(base), lines(mine), lines(theirs));
    let mut work = FILE_WORK;
    let ours = hunks(&base, &mine, &mut work)?;
    let others = hunks(&base, &theirs, &mut work)?;
    let mut out = Merged {
        text: String::new(),
        conflicts: 0,
    };
    let (mut a, mut b, mut at) = (0, 0, 0);
    while a < ours.len() || b < others.len() {
        // The next region of change: it begins at the first hunk of either
        // side and takes every hunk of both that reaches into it or touches
        // it — a change right next to another one is a conflict too.
        let first = match (ours.get(a), others.get(b)) {
            (Some(x), Some(y)) => x.base.start.min(y.base.start),
            (Some(x), None) => x.base.start,
            (None, Some(y)) => y.base.start,
            (None, None) => unreachable!(),
        };
        let (from_a, from_b) = (a, b);
        let mut end = first;
        loop {
            let touches = |hunk: Option<&Hunk>| hunk.is_some_and(|h| h.base.start <= end);
            if touches(ours.get(a)) {
                end = end.max(ours[a].base.end);
                a += 1;
            } else if touches(others.get(b)) {
                end = end.max(others[b].base.end);
                b += 1;
            } else {
                break;
            }
        }
        out.text.extend(base[at..first].iter().copied());
        let region = first..end;
        let mine_text = side(&base, &mine, &ours[from_a..a], region.clone());
        let theirs_text = side(&base, &theirs, &others[from_b..b], region);
        if from_b == b || mine_text == theirs_text {
            out.text.push_str(&mine_text);
        } else if from_a == a {
            out.text.push_str(&theirs_text);
        } else {
            out.conflicts += 1;
            out.text.push_str(&format!("<<<<<<< {}{eol}", labels.0));
            block(&mut out.text, &mine_text, eol, &format!("======={eol}"));
            block(
                &mut out.text,
                &theirs_text,
                eol,
                &format!(">>>>>>> {}{eol}", labels.1),
            );
        }
        at = end;
    }
    out.text.extend(base[at..].iter().copied());
    Some(out)
}

/// The lines of `text`, each with its line end.
fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// One side of a block of conflict: its text, ended by the line end `eol`
/// if it has none, then the marker `after`.
fn block(out: &mut String, text: &str, eol: &str, after: &str) {
    out.push_str(text);
    if !text.is_empty() && !text.ends_with('\n') {
        out.push_str(eol);
    }
    out.push_str(after);
}

/// The changes of `side` from `base`, in the order of the base; `None` past
/// what is left of `work`.
fn hunks(base: &[&str], side: &[&str], work: &mut u64) -> Option<Vec<Hunk>> {
    let signs = script(base, side, work)?;
    let (mut i, mut j) = (0, 0);
    let mut out: Vec<Hunk> = Vec::new();
    let mut open: Option<Hunk> = None;
    for sign in signs {
        match sign {
            Sign::Context => {
                out.extend(open.take());
                i += 1;
                j += 1;
            }
            Sign::Remove | Sign::Add => {
                let hunk = open.get_or_insert(Hunk {
                    base: i..i,
                    side: j..j,
                });
                if sign == Sign::Remove {
                    i += 1;
                    hunk.base.end = i;
                } else {
                    j += 1;
                    hunk.side.end = j;
                }
            }
        }
    }
    out.extend(open);
    Some(out)
}

/// The lines `region` of the base as `side` has them: its hunks there
/// applied, the rest of the region as in the base.
fn side(base: &[&str], lines: &[&str], hunks: &[Hunk], region: Range<usize>) -> String {
    let mut text = String::new();
    let mut at = region.start;
    for hunk in hunks {
        text.extend(base[at..hunk.base.start].iter().copied());
        text.extend(lines[hunk.side.clone()].iter().copied());
        at = hunk.base.end;
    }
    text.extend(base[at..region.end].iter().copied());
    text
}

#[cfg(test)]
mod tests {
    use super::merge_text;
    use crate::diff::MAX_TEXT_LINES;

    const LABELS: (&str, &str) = ("mine", "change 77ab10c2");

    fn merged(base: &str, mine: &str, theirs: &str) -> (String, usize) {
        let out = merge_text(base, mine, theirs, LABELS).unwrap();
        (out.text, out.conflicts)
    }

    #[test]
    fn changes_in_different_places_are_both_taken() {
        let base = "a\nb\nc\nd\ne\n";
        let mine = "A\nb\nc\nd\ne\n";
        let theirs = "a\nb\nc\nd\nE\nf\n";
        assert_eq!(merged(base, mine, theirs), ("A\nb\nc\nd\nE\nf\n".into(), 0));
        // One side only, either side.
        assert_eq!(merged(base, base, theirs).0, theirs);
        assert_eq!(merged(base, mine, base).0, mine);
        // The same change on both sides is taken once.
        assert_eq!(merged(base, mine, mine), (mine.into(), 0));
    }

    #[test]
    fn the_same_place_changed_twice_is_a_conflict_as_git_writes_it() {
        let base = "fn main() {\n    run();\n}\n";
        let mine = "fn main() {\n    run_fast();\n}\n";
        let theirs = "fn main() {\n    run_safe();\n}\n";
        let (text, conflicts) = merged(base, mine, theirs);
        assert_eq!(conflicts, 1);
        assert_eq!(
            text,
            "fn main() {\n<<<<<<< mine\n    run_fast();\n=======\n    run_safe();\n>>>>>>> change 77ab10c2\n}\n"
        );
        // Lines right next to each other changed by both: one conflict.
        let (_, conflicts) = merged("a\nb\nc\n", "A\nb\nc\n", "a\nB\nc\n");
        assert_eq!(conflicts, 1);
    }

    #[test]
    fn insertions_deletions_and_line_ends_survive() {
        // Both insert at the same place, differently: a conflict; a
        // deletion and an insertion elsewhere: both taken.
        let (text, conflicts) = merged("a\nb\n", "a\nx\nb\n", "a\ny\nb\n");
        assert_eq!(conflicts, 1);
        assert!(text.contains("x\n=======\ny\n"));
        let (text, conflicts) = merged("a\nb\nc\nd\n", "b\nc\nd\n", "a\nb\nc\nd\ne\n");
        assert_eq!((text.as_str(), conflicts), ("b\nc\nd\ne\n", 0));
        // CRLF lines and a last line without its end stay as they are.
        let (text, conflicts) = merged("a\r\nb\r\nc", "A\r\nb\r\nc", "a\r\nb\r\nC");
        assert_eq!((text.as_str(), conflicts), ("A\r\nb\r\nC", 0));
        let (text, _) = merged("a\nend", "a\nmine", "a\ntheirs");
        assert_eq!(
            text,
            "a\n<<<<<<< mine\nmine\n=======\ntheirs\n>>>>>>> change 77ab10c2\n"
        );
        // Empty files.
        assert_eq!(merged("", "", "new\n"), ("new\n".into(), 0));
        assert_eq!(merged("old\n", "", "old\n"), (String::new(), 0));
    }

    #[test]
    fn a_crlf_file_gets_crlf_markers() {
        let (text, conflicts) = merged("a\r\nend", "a\r\nmine", "a\r\ntheirs\r\n");
        assert_eq!(conflicts, 1);
        assert_eq!(
            text,
            "a\r\n<<<<<<< mine\r\nmine\r\n=======\r\ntheirs\r\n>>>>>>> change 77ab10c2\r\n"
        );
        // `mine` of one line without its end: the line end of `theirs`.
        let (text, conflicts) = merged("end", "mine", "theirs\r\n");
        assert_eq!(conflicts, 1);
        assert_eq!(
            text,
            "<<<<<<< mine\r\nmine\r\n=======\r\ntheirs\r\n>>>>>>> change 77ab10c2\r\n"
        );
    }

    /// Three versions with nothing in common: past the work of one file the
    /// merge gives up, and the caller keeps the two sides apart.
    #[test]
    fn an_expensive_merge_gives_none() {
        let text =
            |tag: &str| -> String { (0..MAX_TEXT_LINES).map(|i| format!("{tag}{i}\n")).collect() };
        let (base, mine, theirs) = (text("a"), text("b"), text("c"));
        assert!(merge_text(&base, &mine, &theirs, LABELS).is_none());
    }
}
