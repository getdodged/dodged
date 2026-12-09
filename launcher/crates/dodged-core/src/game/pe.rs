//! The libraries a game's EXE needs, and the one rule for them. A game is
//! the developer's EXE in AppContainer and installs nothing (Visual C++,
//! DirectX, .NET): a DLL that an EXE — or a DLL of its folder — imports
//! statically and that is neither next to that EXE nor in Windows stops it
//! at once (0xC0000135). So:
//! - a DLL is found as an API set, next to the EXE (case aside), or in
//!   Windows: System32 for a 64-bit EXE, SysWOW64 for a 32-bit one;
//! - a DLL of a redistributable package (`LIBRARIES`) counts only next to
//!   the EXE when a package is published: the developer has the packages
//!   installed, a player has not, and Microsoft allows them next to the EXE;
//! - a debug DLL of Visual C++ is never published; Visual C++ 2005/2008
//!   lives in WinSxS by the EXE's manifest and is left to Windows;
//! - an EXE for the shared .NET is not published.
//!
//! The wizard checks every PE image `.exe` of a package but the service
//! programs ([`check_package`]); a launch checks the EXE it starts
//! ([`check_launch`]).
//! Only the import table is read (delay-load is not), of a file nobody
//! vouches for: bounds and limits at every step, never a panic.

use anyhow::{ensure, Context, Result};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// Where the parts of a PE header lie in `data`, the start of the file; the
/// one reading of the header (`authenticode::digest` of main reads it too).
pub struct Header {
    /// `Machine`: [`I386`] for a 32-bit image.
    pub machine: u16,
    /// The optional header.
    pub optional: usize,
    /// Its data directories: the import table is the second.
    pub directories: usize,
    /// The section table and the number of its entries, 40 bytes each.
    pub table: usize,
    pub sections: usize,
}

/// `Machine` of a 32-bit x86 image: it runs under WOW64.
pub const I386: u16 = 0x14C;

/// `MZ`, `PE\0\0` at `e_lfanew` and a PE32 or PE32+ optional header; None —
/// not a PE image. The bounds of what follows are the caller's.
pub fn header(data: &[u8]) -> Option<Header> {
    if data.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(data, 0x3C)? as usize;
    if data.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let (sections, optional_size) = (u16_at(data, pe + 6)?, u16_at(data, pe + 20)?);
    let optional = pe + 24;
    let directories = match u16_at(data, optional)? {
        0x10B => optional + 96,
        0x20B => optional + 112,
        _ => return None,
    };
    Some(Header {
        machine: u16_at(data, pe + 4)?,
        optional,
        directories,
        table: optional + optional_size as usize,
        sections: sections as usize,
    })
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(bytes.try_into().ok()?))
}
fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// Parts of a name that mark a service program — an installer, a crash
/// reporter — and not the game: the wizard does not choose such an EXE as
/// the game's by default nor checks its libraries.
const SERVICE: [&str; 7] = [
    "crash", "report", "handler", "unins", "setup", "redist", "helper",
];

/// The file `name` is a service program by its name.
pub fn service(name: &str) -> bool {
    let name = name.to_lowercase();
    SERVICE.iter().any(|mark| name.contains(mark))
}

/// What the rule does with the DLLs of a row of [`LIBRARIES`].
#[derive(PartialEq)]
enum Kind {
    /// Of a redistributable package: next to the EXE, Microsoft allows it.
    Redistributable,
    /// Of a debug build of Visual C++: may not be given out at all.
    Debug,
    /// Of Visual C++ 2005/2008: Windows finds it in WinSxS by the manifest
    /// of the EXE; not checked.
    SideBySide,
}

/// A row: its kind, the package and what a player may install meanwhile,
/// its DLLs (lower case, without `.dll`; `*` at the end — any rest).
struct Library {
    kind: Kind,
    name: &'static str,
    installer: &'static str,
    dlls: &'static [&'static str],
}

/// The DLLs the rule knows by name; none of them is in clean Windows 10/11.
/// Windows has its own files of similar names, and they are not here:
/// `xinput1_4`, `xinput9_1_0`, `xaudio2_8`, `xaudio2_9`, `d3dcompiler_47`,
/// `mfc42`, `mfc42u`, `msvcp_win`, `ucrtbase`, `atl` and the `*_clr0400`
/// copies of .NET Framework.
const LIBRARIES: [Library; 8] = [
    Library {
        kind: Kind::Redistributable,
        name: "Microsoft Visual C++ 2015–2022",
        installer: "Microsoft Visual C++ Redistributable",
        dlls: &[
            "vcruntime140",
            "vcruntime140_1",
            "vcruntime140_threads",
            "msvcp140",
            "msvcp140_1",
            "msvcp140_2",
            "msvcp140_atomic_wait",
            "msvcp140_codecvt_ids",
            "concrt140",
            "vccorlib140",
            "vcomp140",
            "mfc140",
            "mfc140u",
        ],
    },
    Library {
        kind: Kind::Redistributable,
        name: "Microsoft Visual C++ 2013",
        installer: "Microsoft Visual C++ 2013 Redistributable",
        dlls: &["msvcr120", "msvcp120", "vcomp120", "mfc120", "mfc120u"],
    },
    Library {
        kind: Kind::Redistributable,
        name: "Microsoft Visual C++ 2012",
        installer: "Microsoft Visual C++ 2012 Redistributable",
        dlls: &["msvcr110", "msvcp110", "vcomp110", "mfc110", "mfc110u"],
    },
    Library {
        kind: Kind::Redistributable,
        name: "Microsoft Visual C++ 2010",
        installer: "Microsoft Visual C++ 2010 Redistributable",
        dlls: &[
            "msvcr100", "msvcp100", "vcomp100", "mfc100", "mfc100u", "atl100",
        ],
    },
    Library {
        kind: Kind::Redistributable,
        name: "Microsoft Visual C++ 2002/2003",
        installer: "",
        dlls: &[
            "msvcr70", "msvcp70", "mfc70", "mfc70u", "atl70", "msvcr71", "msvcp71", "mfc71",
            "mfc71u", "atl71",
        ],
    },
    Library {
        kind: Kind::Redistributable,
        name: "DirectX (June 2010)",
        installer: "DirectX End-User Runtimes (June 2010)",
        dlls: &[
            "d3dx9_*",
            "d3dx10*",
            "d3dx11_*",
            "d3dcompiler_3*",
            "d3dcompiler_40",
            "d3dcompiler_41",
            "d3dcompiler_42",
            "d3dcompiler_43",
            "d3dcsx_42",
            "d3dcsx_43",
            "xinput1_1",
            "xinput1_2",
            "xinput1_3",
            "xaudio2_0",
            "xaudio2_1",
            "xaudio2_2",
            "xaudio2_3",
            "xaudio2_4",
            "xaudio2_5",
            "xaudio2_6",
            "xaudio2_7",
            "x3daudio*",
            "xactengine*",
            "xapofx*",
        ],
    },
    Library {
        kind: Kind::Debug,
        name: "отладочная Visual C++",
        installer: "",
        dlls: &[
            "vcruntime140d",
            "vcruntime140_1d",
            "vcruntime140_threadsd",
            "msvcp140d",
            "msvcp140_1d",
            "msvcp140_2d",
            "msvcp140d_atomic_wait",
            "msvcp140d_codecvt_ids",
            "concrt140d",
            "vccorlib140d",
            "vcomp140d",
            "mfc140d",
            "mfc140ud",
            "ucrtbased",
            "msvcr120d",
            "msvcp120d",
            "msvcr110d",
            "msvcp110d",
            "msvcr100d",
            "msvcp100d",
        ],
    },
    Library {
        kind: Kind::SideBySide,
        name: "Microsoft Visual C++ 2005/2008",
        installer: "",
        dlls: &[
            "msvcr80", "msvcp80", "msvcm80", "msvcr90", "msvcp90", "msvcm90", "mfc80*", "mfc90*",
            "mfcm80*", "mfcm90*", "atl80", "atl90", "vcomp", "vcomp90",
        ],
    },
];

/// The row of a DLL, by its [`key`].
fn library(key: &str) -> Option<&'static Library> {
    let stem = key.strip_suffix(".dll")?;
    LIBRARIES.iter().find(|library| {
        library.dlls.iter().any(|dll| match dll.strip_suffix('*') {
            Some(prefix) => stem.starts_with(prefix),
            None => stem == *dll,
        })
    })
}
fn of_kind(key: &str, kind: Kind) -> bool {
    library(key).is_some_and(|library| library.kind == kind)
}

/// A DLL name as Windows looks it up: case aside, `.dll` when it has no
/// extension.
fn key(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    match name.contains('.') {
        true => name,
        false => name + ".dll",
    }
}

const DEBUG: &str = "игра собрана в отладочном режиме (Debug): опубликуйте сборку Release";

/// The refusal of an EXE `exe` (its path in the folder) for the shared .NET.
fn dotnet_text(exe: &str) -> String {
    format!("Игре нужен общий .NET для {exe}, а в чистой Windows его нет. Соберите игру как self-contained.")
}

/// The name of the file at `path` (in the folder, with `/`), lower case.
fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

/// The wizard, before packing: every PE image `.exe` of the package
/// `folder` ([`header`]; a DOS or Win16 EXE is none) at any depth, but a
/// service program by its name, is not for the shared .NET and needs
/// nothing a clean Windows lacks. `started` (paths in the folder) are the
/// EXE the launcher starts: they are checked whatever they are, and so is
/// an EXE whose name starts with the name of one of them without `.exe`
/// (`CrashCourse-Win64-Shipping.exe` of `CrashCourse.exe`).
pub fn check_package(folder: &Path, started: &[&str]) -> Result<()> {
    let system = system_folders()?;
    let started: Vec<String> = started
        .iter()
        .map(|path| path.to_ascii_lowercase())
        .collect();
    let stems: Vec<String> = (started.iter().map(|path| file_name(path)))
        .filter_map(|name| Some(name.strip_suffix(".exe")?.to_owned()))
        .filter(|stem| !stem.is_empty())
        .collect();
    for (shown, exe) in executables(folder)? {
        let name = file_name(&shown);
        let of_started = stems.iter().any(|stem| name.starts_with(stem.as_str()));
        let skipped = (service(&name) && !of_started) || !pe_image(&exe)?;
        if !started.contains(&shown.to_ascii_lowercase()) && skipped {
            continue;
        }
        ensure!(!shared_dotnet(&exe)?, "{}", dotnet_text(&shown));
        let missing = needed(&exe, true, &|wow64, key| {
            system[usize::from(wow64)].join(key).is_file()
        })?;
        ensure!(missing.is_empty(), "{}", package_text(&shown, &missing));
    }
    Ok(())
}

/// Before a start of a game or its preparer: a DLL its EXE needs lies next
/// to it or in Windows, or the start is refused. What this cannot read,
/// Windows decides: the launch never stops on a doubt of its own.
pub fn check_launch(exe: &Path) -> Result<()> {
    let Ok(system) = system_folders() else {
        return Ok(());
    };
    let found = |wow64: bool, key: &str| system[usize::from(wow64)].join(key).is_file();
    match needed(exe, false, &found) {
        Ok(missing) if !missing.is_empty() => anyhow::bail!("{}", launch_text(&missing)),
        _ => Ok(()),
    }
}

/// Windows' own DLLs: System32 for a 64-bit process, SysWOW64 for a 32-bit
/// one.
fn system_folders() -> Result<[PathBuf; 2]> {
    use windows_sys::Win32::System::SystemInformation::{
        GetSystemDirectoryW, GetSystemWow64DirectoryW,
    };
    // SAFETY: each call writes at most `length` characters into the buffer.
    let native = folder(|buffer, length| unsafe { GetSystemDirectoryW(buffer, length) })?;
    let wow64 = folder(|buffer, length| unsafe { GetSystemWow64DirectoryW(buffer, length) })?;
    Ok([native, wow64])
}
fn folder(get: impl Fn(*mut u16, u32) -> u32) -> Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buffer = [0u16; 512];
    let length = get(buffer.as_mut_ptr(), buffer.len() as u32) as usize;
    ensure!(
        length > 0 && length < buffer.len(),
        "системная папка Windows не найдена"
    );
    Ok(std::ffi::OsString::from_wide(&buffer[..length]).into())
}

/// Bounds of the reading of one image, of the walk and of a package.
const HEAD: u64 = 64 * 1024;
const MAX_SECTIONS: usize = 96;
const MAX_IMPORTS: u32 = 1024;
const MAX_NAME: usize = 255;
const MAX_IMAGES: usize = 512;
const MAX_DEPTH: usize = 16;
const MAX_EXECUTABLES: usize = 1024;
const MAX_RUNTIMECONFIG: u64 = 64 * 1024;

const NOT_PE: &str = "это не программа Windows (PE)";
const CUT: &str = "файл обрезан";
const OUTSIDE: &str = "таблица библиотек указывает за пределы файла";
const BAD_NAME: &str = "имя библиотеки повреждено";

/// The `.exe` files of `folder` at any depth, by their path in it with `/`,
/// in order. Links are not followed; what the packer leaves out is left
/// out here too.
fn executables(folder: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    let mut pending = vec![(folder.to_owned(), String::new())];
    while let Some((directory, prefix)) = pending.pop() {
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let (kind, name) = (entry.file_type()?, entry.file_name());
            let Some(name) = name.to_str() else {
                continue;
            };
            let shown = format!("{prefix}{name}");
            if dodged_package::outside_sources(&shown) {
                continue;
            }
            if kind.is_dir() {
                pending.push((entry.path(), shown + "/"));
            } else if kind.is_file() && name.to_ascii_lowercase().ends_with(".exe") {
                found.push((shown, entry.path()));
                ensure!(
                    found.len() <= MAX_EXECUTABLES,
                    "в папке игры больше {MAX_EXECUTABLES} EXE"
                );
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The file is a PE image by its first [`HEAD`] bytes, as [`imports`]
/// reads it ([`header`]): `MZ` alone is a DOS or Win16 program.
fn pe_image(path: &Path) -> Result<bool> {
    let mut head = Vec::new();
    File::open(path)?.take(HEAD).read_to_end(&mut head)?;
    Ok(header(&head).is_some())
}

/// The EXE is a .NET app for the shared .NET: its `<name>.runtimeconfig.json`
/// (UTF-8, a BOM allowed) names `framework` or `frameworks` (a
/// self-contained one names `includedFrameworks`). A file there that does
/// not parse is refused.
fn shared_dotnet(exe: &Path) -> Result<bool> {
    let config = exe.with_extension("runtimeconfig.json");
    let shown = config.file_name().unwrap_or_default().to_string_lossy();
    let read = || -> Result<bool> {
        let file = match File::open(&config) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            file => file?,
        };
        let mut bytes = Vec::new();
        file.take(MAX_RUNTIMECONFIG + 1).read_to_end(&mut bytes)?;
        let limit = MAX_RUNTIMECONFIG;
        ensure!(bytes.len() as u64 <= limit, "больше {limit} байт");
        let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        let value: serde_json::Value = serde_json::from_slice(text).context("это не JSON")?;
        let options = value
            .get("runtimeOptions")
            .and_then(|options| options.as_object());
        let options = options.context("в нём нет объекта runtimeOptions")?;
        Ok(options.contains_key("framework") || options.contains_key("frameworks"))
    };
    read().with_context(|| format!("Файл игры {shown} не читается"))
}

/// The DLLs `exe` needs and Windows will not find, as the import tables
/// name them: of the EXE and, through every DLL of its folder it loads, of
/// those DLLs. A name is found as an API set (`api-ms-*`, `ext-ms-*`), as a
/// file of the folder of the EXE, case aside (its imports are read in
/// turn), or in Windows: `system(wow64, key)`, `wow64` for a 32-bit EXE.
/// For a package (`publish`) a DLL of [`LIBRARIES`] counts only next to
/// the EXE, and a debug one nowhere.
fn needed(exe: &Path, publish: bool, system: &dyn Fn(bool, &str) -> bool) -> Result<Vec<String>> {
    let folder = exe.parent().context("у EXE нет папки")?;
    let mut here = HashMap::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if let (true, Some(name)) = (entry.file_type()?.is_file(), name.to_str()) {
            here.insert(name.to_ascii_lowercase(), entry.path());
        }
    }
    let own = exe.file_name().and_then(|name| name.to_str());
    let mut seen: HashSet<String> = own.map(str::to_ascii_lowercase).into_iter().collect();
    let (mut level, mut missing, mut read) = (vec![exe.to_owned()], Vec::new(), 0);
    // The process is as wide as its EXE, the first image read.
    let mut bits = None;
    for depth in 1.. {
        if level.is_empty() {
            break;
        }
        ensure!(depth <= MAX_DEPTH, "слишком длинная цепочка библиотек");
        let mut next = Vec::new();
        for image in level {
            read += 1;
            ensure!(read <= MAX_IMAGES, "слишком много библиотек");
            let shown = image.file_name().unwrap_or_default().to_string_lossy();
            let (machine, names) =
                imports(&image).with_context(|| format!("Файл игры {shown} не читается"))?;
            let wow64 = *bits.get_or_insert(machine == I386);
            for name in names {
                let key = key(&name);
                let api_set = key.starts_with("api-ms-") || key.starts_with("ext-ms-");
                if api_set || of_kind(&key, Kind::SideBySide) || !seen.insert(key.clone()) {
                    continue;
                }
                let (known, debug) = (library(&key).is_some(), of_kind(&key, Kind::Debug));
                match here.get(&key).filter(|_| !(publish && debug)) {
                    Some(path) => next.push(path.clone()),
                    None if (publish && known) || !system(wow64, &key) => missing.push(name),
                    None => {}
                }
            }
        }
        level = next;
    }
    Ok(missing)
}

/// One section as Windows maps it: `span` bytes from `address`, the first
/// `raw` of them from the file at `at`, zeros after them.
struct Section {
    address: u32,
    span: u32,
    raw: u32,
    at: u32,
}

struct Image {
    file: File,
    length: u64,
    /// `SizeOfHeaders`: an address below it is its own offset in the file.
    headers: u32,
    sections: Vec<Section>,
}

impl Image {
    /// Up to `count` bytes of the mapped image from address `rva`; fewer at
    /// the end of its section.
    fn read(&mut self, rva: u32, count: usize) -> Result<Vec<u8>> {
        let (at, span, raw) = match rva < self.headers {
            true => (u64::from(rva), self.headers - rva, self.headers - rva),
            false => {
                let section = self
                    .sections
                    .iter()
                    .find(|section| rva >= section.address && rva - section.address < section.span);
                let section = section.context(OUTSIDE)?;
                let offset = rva - section.address;
                let at = u64::from(section.at) + u64::from(offset);
                (
                    at,
                    section.span - offset,
                    section.raw.saturating_sub(offset),
                )
            }
        };
        let count = count.min(span as usize);
        let from_file = count.min(raw as usize);
        ensure!(at + from_file as u64 <= self.length, CUT);
        let mut bytes = vec![0; count];
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(&mut bytes[..from_file])?;
        Ok(bytes)
    }
}

/// `Machine` of the PE file at `path` and the DLL names of its import
/// table, as written there. A file that is not a PE image, or whose table
/// lies outside it, is refused.
fn imports(path: &Path) -> Result<(u16, Vec<String>)> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut head = vec![0; length.min(HEAD) as usize];
    file.read_exact(&mut head)?;
    let header = header(&head).context(NOT_PE)?;
    ensure!(header.sections <= MAX_SECTIONS, NOT_PE);
    let at = |offset: usize| u32_at(&head, offset).context(CUT);
    // `NumberOfRvaAndSizes` stands right before the directories, inside the
    // optional header.
    ensure!(header.directories <= header.table, NOT_PE);
    let mut names = Vec::new();
    if at(header.directories - 4)? < 2 {
        return Ok((header.machine, names));
    }
    ensure!(header.directories + 16 <= header.table, NOT_PE);
    let table = at(header.directories + 8)?;
    if table == 0 {
        return Ok((header.machine, names));
    }
    let mut sections = Vec::with_capacity(header.sections);
    for entry in (0..header.sections).map(|index| header.table + 40 * index) {
        let (size, raw) = (at(entry + 8)?, at(entry + 16)?);
        let span = if size == 0 { raw } else { size };
        sections.push(Section {
            address: at(entry + 12)?,
            span,
            raw: raw.min(span),
            at: at(entry + 20)?,
        });
    }
    let headers = at(header.optional + 60)?;
    let mut image = Image {
        file,
        length,
        headers,
        sections,
    };
    for index in 0..=MAX_IMPORTS {
        ensure!(index < MAX_IMPORTS, "слишком много библиотек");
        let entry = image.read(table.checked_add(20 * index).context(OUTSIDE)?, 20)?;
        let (name, thunks) = (u32_at(&entry, 12), u32_at(&entry, 16));
        let (name, thunks) = name.zip(thunks).context(OUTSIDE)?;
        // The loader stops at the first entry without a name or thunks.
        if name == 0 || thunks == 0 {
            break;
        }
        let bytes = image.read(name, MAX_NAME + 1)?;
        let end = bytes.iter().position(|byte| *byte == 0).context(BAD_NAME)?;
        let plain = |byte: &u8| (0x20..0x7F).contains(byte) && !b"\\/:".contains(byte);
        ensure!(end > 0 && bytes[..end].iter().all(plain), BAD_NAME);
        names.push(String::from_utf8_lossy(&bytes[..end]).into_owned());
    }
    Ok((header.machine, names))
}

/// How many names a text lists; the rest is counted.
const SHOWN: usize = 6;

/// `parts` of a list of `total` names, and how many of them are left out.
fn counted(parts: &[String], total: usize) -> String {
    match total.saturating_sub(SHOWN) {
        0 => parts.join(", "),
        rest => format!("{} и ещё {rest}", parts.join(", ")),
    }
}

/// «A.dll, B.dll (Пакет), C.dll»: the names as the import tables write
/// them, those of one package together, at most [`SHOWN`].
fn listing(missing: &[String]) -> String {
    let mut groups: Vec<(Option<&str>, Vec<&str>)> = Vec::new();
    for name in missing.iter().take(SHOWN) {
        let of = library(&key(name)).map(|library| library.name);
        match groups.iter_mut().find(|(group, _)| *group == of) {
            Some((_, names)) => names.push(name),
            None => groups.push((of, vec![name])),
        }
    }
    let parts: Vec<String> = groups
        .iter()
        .map(|(of, names)| match of {
            Some(package) => format!("{} ({package})", names.join(", ")),
            None => names.join(", "),
        })
        .collect();
    counted(&parts, missing.len())
}

/// The debug DLLs among `missing`, listed, and whether there is one.
fn debug_dlls(missing: &[String]) -> Option<(String, bool)> {
    let debug: Vec<String> = missing
        .iter()
        .filter(|name| of_kind(&key(name), Kind::Debug))
        .cloned()
        .collect();
    let shown = debug.iter().take(SHOWN).cloned().collect::<Vec<_>>();
    (!debug.is_empty()).then(|| (counted(&shown, debug.len()), debug.len() == 1))
}

/// The refusal of the wizard for the EXE `exe` (its path in the folder).
fn package_text(exe: &str, missing: &[String]) -> String {
    if let Some((debug, one)) = debug_dlls(missing) {
        let needs = if one { "нужен" } else { "нужны" };
        return format!("Игре {needs} {debug} для {exe} — {DEBUG}.");
    }
    let one = missing.len() == 1;
    let allowed = missing
        .iter()
        .all(|name| of_kind(&key(name), Kind::Redistributable));
    format!(
        "Игре {} {} для {exe}, а в чистой Windows {} нет. Положите {} рядом с этим EXE{}.",
        if one { "нужен" } else { "нужны" },
        listing(missing),
        if one { "его" } else { "их" },
        if one {
            "этот файл"
        } else {
            "эти файлы"
        },
        if allowed {
            " — Microsoft это разрешает"
        } else {
            ""
        },
    )
}

/// The refusal of a launch: what is missing, from which package, and what
/// the player can install meanwhile.
fn launch_text(missing: &[String]) -> String {
    let files = |one: bool| if one { "файла" } else { "файлов" };
    if let Some((debug, one)) = debug_dlls(missing) {
        return format!("Игре не хватает {} {debug} — {DEBUG}.", files(one));
    }
    let one = missing.len() == 1;
    let mut packages: Vec<&Library> = Vec::new();
    let mut unknown = false;
    for name in missing {
        match library(&key(name)) {
            Some(of) if !packages.iter().any(|known| known.name == of.name) => packages.push(of),
            Some(_) => {}
            None => unknown = true,
        }
    }
    let what = match (packages.as_slice(), unknown) {
        ([only], false) => {
            let names: Vec<String> = missing.iter().take(SHOWN).cloned().collect();
            let they = if one { "он" } else { "они" };
            format!(
                "{} {} — {they} из {}",
                files(one),
                counted(&names, missing.len()),
                only.name
            )
        }
        _ => format!("{} {}", files(one), listing(missing)),
    };
    let mut text = format!(
        "Игре не хватает {what}. Автор игры должен положить {} рядом с EXE",
        if one { "его" } else { "их" }
    );
    // Visual C++ 2002/2003 has no installer of its own.
    let installers: Vec<&str> = (packages.iter().map(|package| package.installer))
        .filter(|installer| !installer.is_empty())
        .collect();
    if !installers.is_empty() {
        text += &format!(
            "; пока можно установить {} с сайта Microsoft",
            installers.join(" и ")
        );
    }
    text + "."
}

/// A 64-bit PE image of our own that imports `imports` and nothing else:
/// the fixture of the tests of this rule, here and in main. It never runs.
pub fn fixture(imports: &[&str]) -> Vec<u8> {
    image(false, imports)
}

/// [`fixture`], 32-bit (PE32, i386) with `pe32`.
fn image(pe32: bool, imports: &[&str]) -> Vec<u8> {
    fn put(data: &mut [u8], at: usize, value: u32, width: usize) {
        data[at..at + width].copy_from_slice(&value.to_le_bytes()[..width]);
    }
    let (machine, magic, size, directories) = match pe32 {
        true => (u32::from(I386), 0x10B, 0xE0, 96),
        false => (0x8664, 0x20B, 0xF0, 112),
    };
    // One section `.idata` at address 0x1000, in the file from 0x200:
    // the descriptors with the null one, an empty thunk list, the names.
    const SECTION: u32 = 0x1000;
    let mut section = vec![0u8; 20 * (imports.len() + 1) + 8];
    let thunks = SECTION + 20 * (imports.len() as u32 + 1);
    for (index, name) in imports.iter().enumerate() {
        let at = SECTION + section.len() as u32;
        put(&mut section, 20 * index + 12, at, 4);
        put(&mut section, 20 * index + 16, thunks, 4);
        section.extend(name.as_bytes());
        section.push(0);
    }
    let mut data = vec![0u8; 0x200];
    data[..2].copy_from_slice(b"MZ");
    put(&mut data, 0x3C, 0x40, 4);
    data[0x40..0x44].copy_from_slice(b"PE\0\0");
    put(&mut data, 0x44, machine, 2);
    put(&mut data, 0x46, 1, 2);
    put(&mut data, 0x54, size, 2);
    put(&mut data, 0x56, 0x22, 2);
    let optional = 0x58;
    put(&mut data, optional, magic, 2);
    put(&mut data, optional + 60, 0x200, 4);
    put(&mut data, optional + directories - 4, 16, 4);
    if !imports.is_empty() {
        put(&mut data, optional + directories + 8, SECTION, 4);
        put(&mut data, optional + directories + 12, thunks - SECTION, 4);
    }
    let table = optional + size as usize;
    data[table..table + 6].copy_from_slice(b".idata");
    put(&mut data, table + 8, section.len() as u32, 4);
    put(&mut data, table + 12, SECTION, 4);
    put(&mut data, table + 16, section.len() as u32, 4);
    put(&mut data, table + 20, 0x200, 4);
    data.extend(section);
    data
}

#[cfg(test)]
mod tests;
