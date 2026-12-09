//! «Что проверить»: facts counted on this computer about the difference
//! between a version and the one it is compared with, each with a place in
//! the diff. A flag says where to look first; it never says «опасно» or
//! «безопасно», and no flag proves nothing.
//!
//! What is watched besides the common facts — the areas of a boundary, the
//! recipe of the build, files of their own — comes as a [`Watch`] from the
//! running launcher, never from the version: a version cannot strike itself
//! out of it. The launcher's own list is `core/updater/flags.rs`.
//!
//! Everything read here is untrusted text of somebody's version: it is only
//! compared, counted, cleaned of hidden characters and cut.

use dodged_package::diff::{
    each_change, Blob, Change, FileDiff, Opaque, Side, Tree, TreeDiff, MAX_TEXT_BYTES,
};
use dodged_sdk_proto::text::clean;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Flags listed for one diff; the counts go on.
pub const MAX_FLAGS: usize = 300;
/// Facts listed of one file (a lock file, the recipe, `package.json`).
const MAX_PER_FILE: usize = 64;
/// Characters of a value taken from the sources.
const MAX_VALUE: usize = 120;

/// What a diff is watched for besides the common facts.
pub struct Watch {
    /// The areas of the boundary: key, title, the folders (path prefixes)
    /// they hold. A file in one is flagged whenever it is added, changed,
    /// moved or removed.
    pub areas: &'static [(&'static str, &'static str, &'static [&'static str])],
    /// The recipe of the build: its tools with their SHA-256 and the
    /// commands; each changed value is a flag.
    pub recipe: Option<&'static str>,
    /// Files whose change is a fact of its own: path, kind, fact, text.
    pub pinned: &'static [(&'static str, &'static str, &'static str, &'static str)],
}

/// The recipe of the launcher build: its tools with their SHA-256 and the
/// commands.
pub const LAUNCHER_RECIPE: &str = "tools/launcher-toolchain.json";

/// The path of the support file of this build in the sources of a version
/// (`tools/export_launcher_source.py`).
pub const LAUNCHER_SUPPORT_PATH: &str = if crate::ton_reads::TESTNET {
    "launcher/src-tauri/config/support-testnet.json"
} else {
    "launcher/src-tauri/config/support.json"
};

/// The launcher's trust boundary: a file under one of these folders is flagged
/// whenever a step, working-folder diff or offer adds, changes, moves or
/// removes it. Paths are those of the source tree of a version
/// (`tools/export_launcher_source.py`).
const LAUNCHER_BOUNDARY: &[(&str, &str, &[&str])] = &[
    ("wallet", "кошелёк", &["launcher/crates/dodged-wallet/"]),
    (
        "core",
        "подпись, оплата и обновление",
        &["launcher/src-tauri/src/core/"],
    ),
    (
        "flags",
        "сравнение версий и флаги",
        &[
            "launcher/src-tauri/src/sources/",
            "launcher/src-tauri/src/sources.rs",
        ],
    ),
    ("sandbox", "песочница", &["launcher/crates/dodged-roles/"]),
    ("net", "сеть", &["launcher/crates/dodged-net/"]),
    ("ton", "проверка TON", &["launcher/crates/dodged-ton/"]),
    ("vendor", "вложенные чужие крейты", &["launcher/vendor/"]),
    ("build", "сборка", &["tools/"]),
];

/// A game's sources are watched only for the common facts.
pub const GAME: Watch = Watch {
    areas: &[],
    recipe: None,
    pinned: &[],
};

/// The launcher's watch: trust boundary, build recipe and developer support file.
pub const LAUNCHER: Watch = Watch {
    areas: LAUNCHER_BOUNDARY,
    recipe: Some(LAUNCHER_RECIPE),
    pinned: &[(
        LAUNCHER_SUPPORT_PATH,
        "support",
        "changed",
        "Меняется файл поддержки разработчика",
    )],
};

/// The [`Watch`] for a release or offer of `kind`.
pub const fn watch_for(kind: dodged_package::Kind) -> &'static Watch {
    match kind {
        dodged_package::Kind::Launcher => &LAUNCHER,
        _ => &GAME,
    }
}

/// The build's own files wherever they lie: a file name, or the end of a
/// path, or a folder name.
const BUILD_NAMES: &[&str] = &["build.rs", "tauri.conf.json"];
const BUILD_ENDS: &[&str] = &[".cargo/config.toml"];
const BUILD_FOLDERS: &[&str] = &["capabilities"];

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const NPM: &str = "https://registry.npmjs.org/";

/// One fact. `kind` is the row of the table of the design (E): `toolchain`,
/// `boundary`, `dependency`, `buildCode`, `agentFile`, `binary`, `hidden`,
/// `moved`, `addresses`, `parent`, `support`; `fact` says which fact of that
/// row.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Flag {
    pub kind: &'static str,
    pub fact: &'static str,
    /// The file of the diff the fact is about, and its line (of the new
    /// file) when it has one.
    pub path: Option<String>,
    pub line: Option<u32>,
    /// What the fact names: a package, a script, a key of the recipe, an
    /// area of the trust boundary.
    pub name: Option<String>,
    pub was: Option<String>,
    pub now: Option<String>,
    pub count: Option<u32>,
    /// The fact as a phrase.
    pub text: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Flags {
    /// At most [`MAX_FLAGS`].
    pub list: Vec<Flag>,
    /// Every flag by `kind`, listed or not.
    pub counts: BTreeMap<&'static str, usize>,
    /// The list is cut.
    pub cut: bool,
}

impl Flags {
    pub fn total(&self) -> usize {
        self.counts.values().sum()
    }

    fn push(&mut self, kind: &'static str, fact: &'static str, text: String) -> Option<&mut Flag> {
        *self.counts.entry(kind).or_default() += 1;
        if self.list.len() >= MAX_FLAGS {
            self.cut = true;
            return None;
        }
        self.list.push(Flag {
            kind,
            fact,
            path: None,
            line: None,
            name: None,
            was: None,
            now: None,
            count: None,
            text,
        });
        self.list.last_mut()
    }

    /// The fact about the parent of the step goes first.
    pub fn parent(&mut self, fact: &'static str, text: String) {
        if self.push("parent", fact, text).is_some() {
            self.list.rotate_right(1);
        }
    }
}

/// A value of somebody's file as a flag shows it.
fn value(text: &str) -> String {
    let cleaned = clean(text);
    let cut: String = cleaned.chars().take(MAX_VALUE).collect();
    if cut.len() < cleaned.len() {
        format!("{cut}…")
    } else {
        cut
    }
}

fn arrow(was: &Option<String>, now: &Option<String>) -> String {
    let side = |v: &Option<String>| v.clone().unwrap_or_else(|| "нет".to_owned());
    format!("{} → {}", side(was), side(now))
}

impl Watch {
    /// The areas of the boundary `path` lies in; the build's own files are
    /// the area `build` wherever they lie.
    pub fn areas(&self, path: &str) -> Vec<(&'static str, &'static str)> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let mut out: Vec<_> = (self.areas.iter())
            .filter(|(_, _, folders)| folders.iter().any(|folder| path.starts_with(folder)))
            .map(|(key, title, _)| (*key, *title))
            .collect();
        let build = BUILD_NAMES.contains(&name)
            || BUILD_ENDS
                .iter()
                .any(|end| path == *end || path.ends_with(&format!("/{end}")))
            || path
                .split('/')
                .rev()
                .skip(1)
                .any(|folder| BUILD_FOLDERS.contains(&folder));
        if build && !out.iter().any(|(key, _)| *key == "build") {
            out.push(("build", "сборка"));
        }
        out
    }
}

/// The whole text of a file, if it has one ([`Blob::text`]).
fn text(blob: Option<&Blob>) -> Option<&str> {
    blob?.text()
}

/// One package of a lock file: where it comes from and its checksum.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Locked {
    source: Option<String>,
    checksum: Option<String>,
}

/// (name, version) → package.
type Lock = BTreeMap<(String, String), Locked>;

/// `Cargo.lock`: the `[[package]]` tables with `name`, `version`, `source`
/// and `checksum`. Only these four plain `key = "value"` lines are read.
fn cargo_lock(text: &str) -> Lock {
    let mut lock = Lock::new();
    let mut fields: Option<BTreeMap<&str, &str>> = None;
    let mut flush = |fields: Option<BTreeMap<&str, &str>>| {
        let Some(fields) = fields else { return };
        if let (Some(name), Some(version)) = (fields.get("name"), fields.get("version")) {
            let field = |key| fields.get(key).map(|v| v.to_string());
            lock.insert(
                (name.to_string(), version.to_string()),
                Locked {
                    source: field("source"),
                    checksum: field("checksum"),
                },
            );
        }
    };
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            flush(fields.take());
            fields = (line == "[[package]]").then(BTreeMap::new);
        } else if let (Some(fields), Some((key, value))) = (fields.as_mut(), line.split_once(" = "))
        {
            if let Some(value) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                fields.insert(key, value);
            }
        }
    }
    flush(fields);
    lock
}

/// `package-lock.json`: `packages`, each with `version`, `resolved` and
/// `integrity`; the root package (the empty key) is the project itself.
fn npm_lock(text: &str) -> Option<Lock> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut lock = Lock::new();
    for (key, package) in json.get("packages")?.as_object()? {
        if key.is_empty() {
            continue;
        }
        let field = |name: &str| package.get(name)?.as_str().map(str::to_owned);
        let name = key.strip_prefix("node_modules/").unwrap_or(key);
        lock.insert(
            (name.to_owned(), field("version").unwrap_or_default()),
            Locked {
                source: field("resolved"),
                checksum: field("integrity"),
            },
        );
    }
    Some(lock)
}

/// One side of a file of the diff as a lock file.
enum LockFile {
    /// Not `Cargo.lock` or `package-lock.json`.
    NotLock,
    /// A lock file whose packages are not read.
    Unreadable,
    /// Its packages; a side without the file has none.
    Read(Lock),
}

impl LockFile {
    fn packages(self) -> Option<Lock> {
        match self {
            LockFile::Read(lock) => Some(lock),
            LockFile::NotLock | LockFile::Unreadable => None,
        }
    }
}

fn lock_of(path: &str, blob: Option<&Blob>) -> LockFile {
    let name = path.rsplit('/').next().unwrap_or(path);
    if !matches!(name, "Cargo.lock" | "package-lock.json") {
        return LockFile::NotLock;
    }
    let Some(blob) = blob else {
        return LockFile::Read(Lock::new());
    };
    let lock = text(Some(blob)).and_then(|text| match name {
        "Cargo.lock" => Some(cargo_lock(text)),
        _ => npm_lock(text),
    });
    lock.map_or(LockFile::Unreadable, LockFile::Read)
}

/// The JSON leaves of a value: pointer → the leaf as text.
fn leaves(prefix: &str, json: &serde_json::Value, out: &mut BTreeMap<String, String>) {
    match json {
        serde_json::Value::Object(map) => {
            for (key, item) in map {
                leaves(&format!("{prefix}/{key}"), item, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                leaves(&format!("{prefix}/{index}"), item, out);
            }
        }
        serde_json::Value::String(text) => {
            out.insert(prefix.to_owned(), text.clone());
        }
        other => {
            out.insert(prefix.to_owned(), other.to_string());
        }
    }
}

/// The leaves of the JSON file `blob` under `member` (the whole file when
/// empty); `None` — it is there and cannot be read.
fn json_leaves(blob: Option<&Blob>, member: &str) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    if blob.is_some() {
        let json: serde_json::Value = serde_json::from_str(text(blob)?).ok()?;
        let part = if member.is_empty() {
            Some(&json)
        } else {
            json.get(member)
        };
        if let Some(part) = part {
            leaves("", part, &mut out);
        }
    }
    Some(out)
}

/// The keys whose values differ, with both values.
fn changed_leaves(
    old: &BTreeMap<String, String>,
    new: &BTreeMap<String, String>,
) -> Vec<(String, Option<String>, Option<String>)> {
    let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    keys.into_iter()
        .filter(|key| old.get(*key) != new.get(*key))
        .map(|key| {
            (
                value(key),
                old.get(key).map(|v| value(v)),
                new.get(key).map(|v| value(v)),
            )
        })
        .collect()
}

struct Collector<'a> {
    old: &'a Tree,
    new: &'a Tree,
    watch: &'a Watch,
    flags: Flags,
}

impl Collector<'_> {
    fn flag(
        &mut self,
        kind: &'static str,
        fact: &'static str,
        file: &FileDiff,
        text: String,
    ) -> Option<&mut Flag> {
        let flag = self.flags.push(kind, fact, text)?;
        flag.path = Some(file.path.clone());
        Some(flag)
    }

    fn see(&mut self, file: &FileDiff) {
        let path = file.path.as_str();
        let name = path.rsplit('/').next().unwrap_or(path);
        let before = file.from.as_deref().unwrap_or(path);
        let (old, new) = (self.old.get(before), self.new.get(path));
        let watch = self.watch;
        if (watch.recipe).is_some_and(|recipe| path == recipe || before == recipe) {
            self.recipe(file, old, new);
        }
        for &(pinned, kind, fact, text) in watch.pinned {
            if path == pinned || before == pinned {
                self.flag(kind, fact, file, text.to_owned());
            }
        }
        let mut seen = BTreeSet::new();
        for (key, title) in watch.areas(before).into_iter().chain(watch.areas(path)) {
            if seen.insert(key) {
                let text = format!("Граница доверия — {title}: {path}");
                if let Some(flag) = self.flag("boundary", "file", file, text) {
                    flag.name = Some(key.to_owned());
                }
            }
        }
        if file.change != Change::Moved {
            match (lock_of(path, old), lock_of(path, new)) {
                (LockFile::NotLock, _) | (_, LockFile::NotLock) => {}
                (old, new) => self.locks(file, (old.packages(), new.packages())),
            }
        }
        if name == "build.rs" && new.is_some() {
            let fact = if old.is_some() && file.from.is_none() {
                ("changed", "изменён")
            } else {
                ("added", "новый")
            };
            let text = format!("Код, который исполняется при сборке: {} {path}", fact.1);
            self.flag("buildCode", fact.0, file, text);
        }
        if name == "package.json" && new.is_some() && file.change != Change::Moved {
            self.scripts(file, old, new);
        }
        if super::folder::agent_file(path) || super::folder::agent_file(before) {
            let text = format!(
                "Защищённый путь — его читают агенты, редакторы, git или Windows; «Принять» его не пишет: {path}"
            );
            self.flag("agentFile", "file", file, text);
        }
        self.kind_of_file(file);
        if file.hidden_lines > 0 {
            let text = format!(
                "Скрытые символы: {path}, добавленных строк с ними — {}",
                file.hidden_lines
            );
            if let Some(flag) = self.flag("hidden", "lines", file, text) {
                (flag.count, flag.line) = (Some(file.hidden_lines), file.first_hidden);
            }
        }
        if let Some(from) = &file.from {
            let text = format!("Перемещён без изменений: {from} → {path}");
            if let Some(flag) = self.flag("moved", "path", file, text) {
                flag.was = Some(from.clone());
                flag.now = Some(file.path.clone());
            }
        }
        if file.address_lines > 0 {
            let text = format!(
                "Адреса: {path}, добавленных строк с адресом сайта или IP — {}",
                file.address_lines
            );
            if let Some(flag) = self.flag("addresses", "lines", file, text) {
                (flag.count, flag.line) = (Some(file.address_lines), file.first_address);
            }
        }
    }

    fn recipe(&mut self, file: &FileDiff, old: Option<&Blob>, new: Option<&Blob>) {
        let path = &file.path;
        let (Some(was), Some(now)) = (json_leaves(old, ""), json_leaves(new, "")) else {
            let text = format!("Рецепт сборки {path} изменён и не читается как JSON");
            self.flag("toolchain", "unreadable", file, text);
            return;
        };
        let changed = changed_leaves(&was, &now);
        if changed.is_empty() {
            let text = format!("Рецепт сборки {path} изменён: значения те же, другая запись");
            self.flag("toolchain", "rewritten", file, text);
        }
        for (key, was, now) in changed.into_iter().take(MAX_PER_FILE) {
            let text = format!("Рецепт сборки: {key}: {}", arrow(&was, &now));
            if let Some(flag) = self.flag("toolchain", "value", file, text) {
                (flag.name, flag.was, flag.now) = (Some(key), was, now);
            }
        }
    }

    fn locks(&mut self, file: &FileDiff, locks: (Option<Lock>, Option<Lock>)) {
        let path = &file.path;
        let (Some(old), Some(new)) = locks else {
            let text = format!("Зависимости: {path} изменён и не разбирается");
            self.flag("dependency", "unreadable", file, text);
            return;
        };
        let registry = |source: &str| source == CRATES_IO || source.starts_with(NPM);
        let versions = |lock: &Lock, name: &str| -> BTreeSet<String> {
            lock.range((name.to_owned(), String::new())..)
                .take_while(|((n, _), _)| n == name)
                .map(|((_, version), _)| version.clone())
                .collect()
        };
        let names: BTreeSet<&String> = old.keys().chain(new.keys()).map(|(n, _)| n).collect();
        let mut facts: Vec<(&'static str, String, Option<String>, Option<String>)> = Vec::new();
        for name in names {
            let (was, now) = (versions(&old, name), versions(&new, name));
            let added: Vec<&String> = now.difference(&was).collect();
            let removed: Vec<&String> = was.difference(&now).collect();
            if let ([from], [to]) = (removed.as_slice(), added.as_slice()) {
                facts.push(("version", name.clone(), Some(value(from)), Some(value(to))));
            } else {
                for version in &removed {
                    facts.push(("removed", name.clone(), Some(value(version)), None));
                }
                for version in &added {
                    facts.push(("new", name.clone(), None, Some(value(version))));
                }
            }
            for version in &now {
                let key = (name.clone(), version.clone());
                let package = &new[&key];
                let before = old.get(&key);
                let foreign = package.source.as_deref().filter(|s| !registry(s));
                match before {
                    Some(before) if before.checksum != package.checksum => facts.push((
                        "checksum",
                        format!("{name} {}", value(version)),
                        before.checksum.as_deref().map(value),
                        package.checksum.as_deref().map(value),
                    )),
                    _ => {}
                }
                if let Some(source) = foreign {
                    if before.is_none_or(|before| before.source != package.source) {
                        facts.push((
                            "source",
                            format!("{name} {}", value(version)),
                            before.and_then(|b| b.source.as_deref()).map(value),
                            Some(value(source)),
                        ));
                    }
                }
            }
        }
        for (fact, name, was, now) in facts.into_iter().take(MAX_PER_FILE) {
            let name = value(&name);
            let text = match fact {
                "version" => format!("Зависимости ({path}): {name} {}", arrow(&was, &now)),
                "removed" => format!(
                    "Зависимости ({path}): удалена {name} {}",
                    was.clone().unwrap_or_default()
                ),
                "new" => format!(
                    "Зависимости ({path}): новая {name} {}",
                    now.clone().unwrap_or_default()
                ),
                "checksum" => format!(
                    "Зависимости ({path}): {name} — та же версия, другая сумма: {}",
                    arrow(&was, &now)
                ),
                _ => format!(
                    "Зависимости ({path}): {name} — источник не реестр: {}",
                    now.clone().unwrap_or_default()
                ),
            };
            if let Some(flag) = self.flag("dependency", fact, file, text) {
                (flag.name, flag.was, flag.now) = (Some(name), was, now);
            }
        }
    }

    fn scripts(&mut self, file: &FileDiff, old: Option<&Blob>, new: Option<&Blob>) {
        let path = &file.path;
        let Some(now) = json_leaves(new, "scripts") else {
            let text = format!("Код, который исполняется при сборке: {path} не читается как JSON");
            self.flag("buildCode", "unreadable", file, text);
            return;
        };
        let was = json_leaves(old, "scripts").unwrap_or_default();
        for (key, was, now) in changed_leaves(&was, &now).into_iter().take(MAX_PER_FILE) {
            let text = format!(
                "Код, который исполняется при сборке: scripts{key} в {path}: {}",
                arrow(&was, &now)
            );
            if let Some(flag) = self.flag("buildCode", "scripts", file, text) {
                (flag.name, flag.was, flag.now) = (Some(key), was, now);
            }
        }
    }

    fn kind_of_file(&mut self, file: &FileDiff) {
        let path = &file.path;
        let Some(new) = &file.new else { return };
        if file.change == Change::Moved {
            return;
        }
        let size = format!("{} байт", new.size);
        if new.executable {
            let text = format!("Исполняемый файл (начинается с MZ): {path}, {size}");
            self.flag("binary", "executable", file, text);
        }
        match file.opaque {
            Some(Opaque::Large) => {
                let text = format!("Большой файл, строки не показаны: {path}, {size}");
                self.flag("binary", "large", file, text);
            }
            Some(Opaque::Long) => {
                let text = format!("Файл длиннее 20 000 строк, строки не показаны: {path}, {size}");
                self.flag("binary", "long", file, text);
            }
            Some(Opaque::Binary) if !new.text => {
                let text = format!("Двоичный файл (не текст UTF-8): {path}, {size}");
                self.flag("binary", "binary", file, text);
            }
            _ => {}
        }
        // A file past 1 MiB has no lines but may still be source text: its
        // kind is told only within the limit, «Большой файл» says the rest.
        let within = |old: &&Side| old.size.max(new.size) <= MAX_TEXT_BYTES;
        if let Some(old) = (file.old.as_ref()).filter(|old| old.text != new.text && within(old)) {
            let kind = |text: bool| {
                if text {
                    "текст"
                } else {
                    "двоичный"
                }
            };
            let text = format!(
                "Файл сменил вид: {path}, {} → {}",
                kind(old.text),
                kind(new.text)
            );
            self.flag("binary", "kindChanged", file, text);
        }
        if file.long_lines > 0 {
            let text = format!(
                "Длинные строки: {path}, добавленных строк длиннее 500 знаков — {}",
                file.long_lines
            );
            if let Some(flag) = self.flag("binary", "longLines", file, text) {
                flag.count = Some(file.long_lines);
            }
        }
    }
}

/// The diff of two trees and its flags by `watch`, in one walk: the flags
/// see every file that differs, also those past the files a diff lists.
pub fn analyse(old: &Tree, new: &Tree, watch: &Watch) -> (TreeDiff, Flags) {
    let mut tree = TreeDiff::default();
    let mut collector = Collector {
        old,
        new,
        watch,
        flags: Flags::default(),
    };
    each_change(old, new, |file| {
        collector.see(&file);
        tree.push(file);
    });
    (tree, collector.flags)
}
