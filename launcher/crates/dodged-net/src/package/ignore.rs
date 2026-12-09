//! The `.gitignore` files of a game's sources folder: which of its paths
//! are not sources. Git's rules — blank lines and `#` comments, `!` takes a
//! path back, a trailing `/` matches directories only, a `/` at the start or
//! in the middle ties the pattern to the folder of its `.gitignore`, `*`,
//! `?`, `[…]` and `**`, trailing spaces dropped unless escaped — compared
//! without regard to ASCII case, as git does on Windows. A `.gitignore` in a
//! folder below the top rules that folder only, and over the rules above it.
//! The user's global excludes and `.git/info/exclude` are not read. What
//! [`dodged_package::outside_sources`] names is never sources.

use super::folder::open_publisher_file;
use anyhow::{ensure, Result};
use std::io::Read;
use std::path::{Path, PathBuf};

/// A `.gitignore` larger than this is no list of patterns.
const MAX_BYTES: u64 = 1 << 20;
/// One pattern against one path takes at most this many steps; a pattern
/// that needs more does not match.
const MAX_STEPS: u32 = 10_000;
/// A longer pattern (after [`stars`]) is no rule: a path is at most
/// [`dodged_package::MAX_PATH_BYTES`], and this bounds the depth of [`glob`].
const MAX_PATTERN_BYTES: usize = 4 * dodged_package::MAX_PATH_BYTES;

#[derive(Debug, Default)]
pub(super) struct Ignore {
    root: PathBuf,
    rules: Vec<Rule>,
    /// The folder whose `.gitignore` was read last (relative; "" the top).
    folder: Option<String>,
}

#[derive(Debug)]
struct Rule {
    /// The folder of its `.gitignore`, lower case ASCII, with a trailing
    /// `/`; "" at the top.
    base: String,
    /// Lower case ASCII.
    pattern: Vec<u8>,
    negated: bool,
    directory: bool,
    anchored: bool,
}

impl Ignore {
    /// The rules of `root/.gitignore`; none without the file.
    pub(super) fn read(root: &Path) -> Result<Self> {
        let mut ignore = Self {
            root: root.to_owned(),
            ..Self::default()
        };
        ignore.add("")?;
        Ok(ignore)
    }

    #[cfg(test)]
    pub(super) fn parse(text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        Self {
            rules: text
                .lines()
                .filter_map(|line| Rule::parse(line, ""))
                .collect(),
            ..Self::default()
        }
    }

    /// For the walk of the folder: [`Self::skips`], and the `.gitignore` of
    /// a folder read when its first entry comes — the walk is inside that
    /// folder then, so it is no link.
    pub(super) fn visit(&mut self, path: &str, directory: bool) -> Result<bool> {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        if self.folder.as_deref() != Some(folder) {
            self.add(folder)?;
        }
        Ok(self.skips(path, directory))
    }

    /// The rules of `folder/.gitignore`, after those read before.
    fn add(&mut self, folder: &str) -> Result<()> {
        self.folder = Some(folder.to_owned());
        let path = self.root.join(folder).join(".gitignore");
        if !path.is_file() {
            return Ok(());
        }
        let mut bytes = Vec::new();
        open_publisher_file(&path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "{} больше 1 МиБ",
            path.display()
        );
        let base = match folder {
            "" => String::new(),
            folder => format!("{}/", folder.to_ascii_lowercase()),
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        (self.rules).extend(text.lines().filter_map(|line| Rule::parse(line, &base)));
        Ok(())
    }

    /// `path` of the folder (relative, `/` between names) is not sources;
    /// `directory` — it is a directory. The last rule that matches decides.
    /// A directory left out is not walked: nothing inside it comes back.
    pub(super) fn skips(&self, path: &str, directory: bool) -> bool {
        if dodged_package::outside_sources(path) {
            return true;
        }
        let path = path.to_ascii_lowercase();
        let mut skipped = false;
        for rule in &self.rules {
            if rule.negated == skipped && rule.matches(&path, directory) {
                skipped = !rule.negated;
            }
        }
        skipped
    }
}

impl Rule {
    fn parse(line: &str, base: &str) -> Option<Self> {
        if line.starts_with('#') {
            return None;
        }
        // Trailing spaces go, but the one after a `\` stays.
        let trimmed = line.trim_end_matches(' ');
        let line = match trimmed.ends_with('\\') && trimmed.len() < line.len() {
            true => &line[..trimmed.len() + 1],
            false => trimmed,
        };
        let (negated, line) = match line.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        // `\#` and `\!` begin a pattern with the sign itself.
        let line = line
            .strip_prefix('\\')
            .filter(|rest| rest.starts_with(['#', '!']))
            .unwrap_or(line);
        let (directory, line) = match line.strip_suffix('/') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let anchored = line.contains('/');
        let line = line.strip_prefix('/').unwrap_or(line);
        let pattern = stars(line.to_ascii_lowercase().as_bytes());
        (!pattern.is_empty() && pattern.len() <= MAX_PATTERN_BYTES).then(|| Self {
            base: base.to_owned(),
            pattern,
            negated,
            directory,
            anchored,
        })
    }

    /// `path` is lower case. Only a path below the folder of the rule's
    /// `.gitignore` matches; a pattern without a `/` matches the last name
    /// of the path, at any depth.
    fn matches(&self, path: &str, directory: bool) -> bool {
        if self.directory && !directory {
            return false;
        }
        let Some(path) = path.strip_prefix(self.base.as_str()) else {
            return false;
        };
        let text = match self.anchored {
            true => path,
            false => path.rsplit('/').next().unwrap_or(path),
        };
        let mut steps = MAX_STEPS;
        glob(&self.pattern, text.as_bytes(), true, &mut steps)
    }
}

/// `pattern` with each run of `*` made one `*`, or `**` where the run is a
/// whole name, and `**/**/` made one `**/`: it means the same and takes
/// fewer steps.
fn stars(pattern: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pattern.len());
    let mut i = 0;
    while i < pattern.len() {
        match pattern[i] {
            b'\\' => {
                out.extend(&pattern[i..(i + 2).min(pattern.len())]);
                i += 2;
            }
            b'*' => {
                let end = i + pattern[i..].iter().take_while(|&&c| c == b'*').count();
                let whole = (i == 0 || pattern[i - 1] == b'/')
                    && (end == pattern.len() || pattern[end] == b'/');
                let after_any = out == b"**/" || out.ends_with(b"/**/");
                if whole && end - i > 1 && end < pattern.len() && after_any {
                    i = end + 1;
                    continue;
                }
                out.extend(match whole && end - i > 1 {
                    true => &b"**"[..],
                    false => b"*",
                });
                i = end;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// `*` and `?` stay within one name, `[…]` is a set (`!` or `^` turns it
/// over, `a-z` is a range), `\` takes the next sign as it is. `**` as a
/// whole name crosses any number of names: `**/` none too, a `**` at the
/// end everything below. `start`: `pattern` begins a name. Each call takes
/// one of `steps`; when none are left, nothing matches.
fn glob(pattern: &[u8], text: &[u8], start: bool, steps: &mut u32) -> bool {
    if *steps == 0 {
        return false;
    }
    *steps -= 1;
    match pattern {
        [] => text.is_empty(),
        [b'*', b'*'] if start => true,
        [b'*', b'*', b'/', rest @ ..] if start => {
            glob(rest, text, true, steps)
                || (0..text.len())
                    .filter(|&i| text[i] == b'/')
                    .any(|i| glob(rest, &text[i + 1..], true, steps))
        }
        [b'*', rest @ ..] => {
            let name = text.iter().position(|&c| c == b'/').unwrap_or(text.len());
            (0..=name).any(|i| glob(rest, &text[i..], false, steps))
        }
        [b'?', rest @ ..] => match text {
            [c, after @ ..] if *c != b'/' => glob(rest, after, false, steps),
            _ => false,
        },
        [b'[', rest @ ..] => match (set(rest), text) {
            (Some((matches, after)), [c, more @ ..]) if *c != b'/' => {
                matches(*c) && glob(after, more, false, steps)
            }
            (Some(_), _) => false,
            (None, [b'[', more @ ..]) => glob(rest, more, false, steps),
            (None, _) => false,
        },
        [b'\\', sign, rest @ ..] => match text {
            [c, after @ ..] if c == sign => glob(rest, after, false, steps),
            _ => false,
        },
        [sign, rest @ ..] => match text {
            [c, after @ ..] if c == sign => glob(rest, after, *sign == b'/', steps),
            _ => false,
        },
    }
}

/// The set that begins `pattern` (after its `[`): what it matches and the
/// pattern after its `]`; none without a `]`, then `[` is the sign itself.
#[allow(clippy::type_complexity)]
fn set(pattern: &[u8]) -> Option<(impl Fn(u8) -> bool + '_, &[u8])> {
    let (negated, body) = match pattern.first() {
        Some(b'!' | b'^') => (true, &pattern[1..]),
        _ => (false, pattern),
    };
    // A `]` right after the opening is a member.
    let end = 1 + body.get(1..)?.iter().position(|&c| c == b']')?;
    let end = match body.first() {
        Some(b']') => end,
        _ => body.iter().position(|&c| c == b']')?,
    };
    let members = &body[..end];
    let rest = &body[end + 1..];
    let matches = move |c: u8| {
        let mut found = false;
        let mut i = 0;
        while i < members.len() {
            if i + 2 < members.len() && members[i + 1] == b'-' {
                found |= (members[i]..=members[i + 2]).contains(&c);
                i += 3;
            } else {
                found |= members[i] == c;
                i += 1;
            }
        }
        found != negated
    };
    Some((matches, rest))
}

#[cfg(test)]
mod tests {
    use super::Ignore;

    const UNITY_GODOT: &str = "# Unity\n\
        /[Ll]ibrary/\n\
        /[Tt]emp/\n\
        *.csproj\n\
        !keep.csproj\n\
        .vs/\n\
        **/Logs\n\
        docs/**/*.tmp\n\
        build-?/\n\
        \\#hash.txt\n\
        \n\
        # Godot\n\
        .godot/\n\
        export_presets.cfg   \n";

    #[test]
    fn the_rules_of_git_leave_out_what_they_name() {
        let ignore = Ignore::parse(UNITY_GODOT);
        let skips = |path: &str, directory: bool| ignore.skips(path, directory);
        // Tied to the top, a set, a directory only, any case.
        assert!(skips("Library", true) && skips("library", true));
        assert!(!skips("Assets/Library", true), "tied to the top");
        assert!(
            !skips("Library", false),
            "a directory pattern skips no file"
        );
        assert!(skips("Temp", true));
        // A name pattern at any depth, and one taken back.
        assert!(skips("a.csproj", false) && skips("src/deep/b.CSPROJ", false));
        assert!(!skips("keep.csproj", false) && !skips("x/keep.csproj", false));
        assert!(skips(".vs", true) && skips("sub/.vs", true) && !skips(".vs", false));
        // `**`: any depth, none too.
        assert!(skips("Logs", true) && skips("x/y/logs", false));
        assert!(skips("docs/c.tmp", false) && skips("docs/a/b/c.tmp", false));
        assert!(!skips("docs/c.txt", false) && !skips("other/c.tmp", false));
        // `?`, an escaped `#`, trailing spaces.
        assert!(skips("build-1", true) && !skips("build-10", true));
        assert!(skips("#hash.txt", false));
        assert!(skips(".godot", true) && skips("export_presets.cfg", false));
        // Never sources; everything else is.
        assert!(skips(".git", true) && skips("addons/x/.git", false) && skips(".dodged", true));
        assert!(!skips("scripts/player.gd", false) && !skips("Assets/Player.cs", false));
    }

    #[test]
    fn sets_ranges_and_the_last_rule_decide() {
        let ignore = Ignore::parse("*.[oa]\n![!x]y.o\nlib[0-9]/\n**\n!src/\n!src/**\n");
        let skips = |path: &str, directory: bool| ignore.skips(path, directory);
        assert!(skips("main.o", false) && skips("lib.a", false));
        assert!(
            !skips("src", true) && !skips("src/main.o", false),
            "taken back last"
        );
        assert!(skips("other.txt", false), "`**` alone is everything");
        let ignore = Ignore::parse("*.[oa]\n![!x]y.o\nlib[0-9]/\n");
        assert!(!ignore.skips("ay.o", false) && ignore.skips("xy.o", false));
        assert!(ignore.skips("lib7", true) && !ignore.skips("libx", true));
        assert!(!Ignore::parse("[unclosed\n").skips("x", false));
        assert!(Ignore::parse("[unclosed\n").skips("[unclosed", false));
        assert!(Ignore::parse("[]]\n").skips("]", false));
    }

    #[test]
    fn spaces_stars_and_a_bound_on_steps() {
        // An escaped trailing space stays, an unescaped one goes.
        let ignore = Ignore::parse("a\\ \nb  \n");
        assert!(ignore.skips("a ", false) && !ignore.skips("a", false));
        assert!(ignore.skips("b", false));
        // A run of `*` is one `*`, or `**` as a whole name.
        let ignore = Ignore::parse("x***y\n/***/deep\n");
        assert!(ignore.skips("x-y", false) && !ignore.skips("x/y", false));
        assert!(ignore.skips("a/b/deep", false));
        // A pattern that backtracks without end stops at its bound.
        let ignore = Ignore::parse(&format!("{}b\n", "*a".repeat(40)));
        let name = "a".repeat(200);
        let started = std::time::Instant::now();
        for _ in 0..100 {
            assert!(!ignore.skips(&name, false));
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // `**/**/` is one `**/`.
        let ignore = Ignore::parse("**/**/**/x\n");
        assert!(ignore.skips("x", false) && ignore.skips("a/b/x", false));
    }

    /// A long pattern does not run the stack out: one beyond the bound is no
    /// rule, one within it stays shallow — on a stack smaller than a
    /// thread's on Windows.
    #[test]
    fn a_long_pattern_keeps_to_the_stack() {
        std::thread::Builder::new()
            .stack_size(512 << 10)
            .spawn(|| {
                let chain = Ignore::parse(&format!("{}x\n", "**/".repeat(20_000)));
                assert!(!chain.skips("a/b", false) && chain.skips("a/b/x", false));
                let over = Ignore::parse(&format!("{}\n", "a/".repeat(1_000)));
                assert!(over.rules.is_empty());
                let deep = Ignore::parse(&format!("{}a\n", "**/a/".repeat(191)));
                let path = format!("{}a", "a/".repeat(119));
                assert!(deep.rules.len() == 1 && !deep.skips(&path, false));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A nested `.gitignore` rules its own folder, over the top one; `.git`,
    /// `.dodged` and the agents' entry points at the top are never packed;
    /// the stamp of the folder follows the same rules.
    #[test]
    fn a_nested_gitignore_rules_its_folder() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let write = |path: &str, text: &str| -> std::io::Result<()> {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(path, text)
        };
        write(".gitignore", "*.log\n")?;
        write("addons/x/.gitignore", "secret.json\n/build/\n!keep.log\n")?;
        for path in [
            "main.gd",
            "a.log",
            "secret.json",
            "build/out.txt",
            "addons/x/secret.json",
            "addons/x/build/out.txt",
            "addons/x/keep.log",
            "addons/x/sub/build/kept.txt",
            "addons/y/secret.json",
            ".git/config",
            "a/.GIT/hooks/x",
            "x/.dodged/y",
            "CLAUDE.local.md",
            "AGENTS.override.md",
            "docs/CLAUDE.local.md",
        ] {
            write(path, "text\n")?;
        }
        let stamp = super::super::game_sources_stamp(dir.path());
        assert!(stamp.is_some());
        // What `.gitignore` leaves out does not move the stamp.
        write("addons/x/build/out.txt", "changed text\n")?;
        write("addons/x/build/new.txt", "new\n")?;
        write("b.log", "new\n")?;
        write(".git/config", "changed\n")?;
        assert_eq!(super::super::game_sources_stamp(dir.path()), stamp);
        let sources = super::super::author_game_sources(dir.path())?;
        let content = dodged_package::Content::decode(&sources.authored.content)?;
        let paths: Vec<&str> = content.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                ".gitignore",
                "addons/x/.gitignore",
                "addons/x/keep.log",
                "addons/x/sub/build/kept.txt",
                "addons/y/secret.json",
                "build/out.txt",
                "docs/CLAUDE.local.md",
                "main.gd",
                "secret.json",
            ]
        );
        // A file of the sources moves it, and so does a `.gitignore` — by
        // what it changes in the paths walked, when it leaves itself out.
        let moved = |path: &str, text: &str| -> anyhow::Result<bool> {
            let before = super::super::game_sources_stamp(dir.path());
            write(path, text)?;
            Ok(super::super::game_sources_stamp(dir.path()) != before)
        };
        assert!(moved("main.gd", "changed text\n")?);
        assert!(moved("addons/x/.gitignore", "secret.json\n")?);
        assert!(moved(".gitignore", "*.log\n.gitignore\n")?);
        assert!(!moved(".gitignore", "*.log\n.gitignore\nnomatch\n")?);
        assert!(moved(".gitignore", "*.log\n.gitignore\nmain.gd\n")?);
        Ok(())
    }

    #[test]
    fn utf8_bom_on_first_line_is_stripped() -> anyhow::Result<()> {
        let parsed = Ignore::parse("\u{feff}build/\n*.log\n");
        assert!(parsed.skips("build", true));
        assert!(!parsed.skips("build", false));
        assert!(parsed.skips("a.log", false));

        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join(".gitignore"), "\u{feff}target/\n*.tmp\n")?;
        let read = Ignore::read(dir.path())?;
        assert!(read.skips("target", true));
        assert!(!read.skips("target", false));
        assert!(read.skips("a.tmp", false));
        assert!(!read.skips("src/main.rs", false));
        Ok(())
    }
}
