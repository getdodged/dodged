//! Manifest v3 (`manifest.json`, the root named by `manifestHash`) and the
//! package it roots, protocol §4. Keep the verified bytes for persistence:
//! reserialization is not a substitute for the hash.
use crate::{
    hex32, newer_client, parse_json, path_key, plain_text, typed, validate_object,
    validate_relative_path, verify_bytes, verify_object, Attribution, Content, Hash, ObjectRef,
    PackageFile, BLOCKS, MAX_CONTENT_BYTES, MAX_IMAGE_BYTES, MAX_LIST_BYTES, MAX_MANIFEST_BYTES,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const MANIFEST_FORMAT: u32 = 3;
/// The only executable kind of v1 (§7.1).
pub const NATIVE_WINDOWS_X64: &str = "native-windows-x64/1";
/// Original assets: `original-assets.json` v1, prepare ABI 1, read-only handles.
pub const BYOA: &str = "byoa/1";
/// Record dependencies: data-only package (`entrypoint` omitted) or `payload.uses`
/// (up to [`MAX_USES`] other records mounted read-only into the game sandbox).
pub const DEPS: &str = "deps/1";
pub const MAX_USES: usize = 4;
/// Maximum number of game executables that may request the NVIDIA large shader
/// heap driver profile bit (`payload.nvidiaShaderHeap`).
pub const MAX_NVIDIA_SHADER_HEAP: usize = 4;
/// The one label of the showcase (§6): unacceptable content. The record goes
/// to the end with the mark; nothing is hidden or blocked. Self labels share
/// the vocabulary.
pub const LABELS: &[&str] = &["unacceptable"];
/// Curators' verdicts on a launcher release (§6): known only with `rel`, an
/// `object` only with exactly one fact too ([`crate::Label::review`]).
pub const REVIEWS: &[&str] = &["approve", "object"];
/// `version` is shown only; of every kind of manifest (§4).
pub const MAX_VERSION_BYTES: usize = 32;
pub const MAX_TITLE_BYTES: usize = 128;
pub const MAX_SUMMARY_BYTES: usize = 2048;
pub const MAX_GENRES: usize = 8;
pub const MAX_GENRE_BYTES: usize = 32;
pub const MAX_SCREENSHOTS: usize = 16;
pub const MAX_REQ_FIELD_BYTES: usize = 160;
pub const MAX_REQ_NOTES_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Game,
    CuratorList,
    Launcher,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Manifest {
    pub kind: Kind,
    /// Must equal the record that published it (`check_record`).
    pub game_key: Hash,
    pub version: String,
    /// Known entries only: an unknown one refuses the manifest.
    pub requires: Vec<String>,
    pub permissions: Permissions,
    pub page: Page,
    pub payload: Payload,
}

/// Independent flags (§7.1); a missing or unknown flag is not granted.
pub use dodged_sdk_proto::permissions::Permissions;

#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub lang: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    /// Library Capsule, 2:3.
    #[serde(default)]
    pub cover: Option<ObjectRef>,
    /// Header Capsule, 920×430.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<ObjectRef>,
    /// Library Hero, 3840×1240.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hero: Option<ObjectRef>,
    #[serde(default)]
    pub screenshots: Vec<ObjectRef>,
    /// Known values only; unknown ones are skipped.
    #[serde(default)]
    pub self_labels: Vec<String>,
    /// Server key fingerprints, 64 hex digits.
    #[serde(default)]
    pub servers: Vec<String>,
    #[serde(default)]
    pub attribution: Option<Attribution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requirements: Option<SystemRequirements>,
}

/// Optional system requirements on a game page (`page.requirements`, §4).
#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemRequirements {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<RequirementsTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<RequirementsTier>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RequirementsTier {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directx: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl RequirementsTier {
    /// Trims whitespace and drops empty fields; returns `None` when nothing remains.
    pub fn cleaned(&self) -> Option<Self> {
        let trim = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let cleaned = Self {
            os: trim(&self.os),
            cpu: trim(&self.cpu),
            ram: trim(&self.ram),
            gpu: trim(&self.gpu),
            directx: trim(&self.directx),
            storage: trim(&self.storage),
            notes: trim(&self.notes),
        };
        (!cleaned.is_empty()).then_some(cleaned)
    }

    pub fn is_empty(&self) -> bool {
        self.os.is_none()
            && self.cpu.is_none()
            && self.ram.is_none()
            && self.gpu.is_none()
            && self.directx.is_none()
            && self.storage.is_none()
            && self.notes.is_none()
    }

    pub fn validate(&self, prefix: &str) -> Result<()> {
        for (name, value, limit) in [
            ("os", self.os.as_deref(), MAX_REQ_FIELD_BYTES),
            ("cpu", self.cpu.as_deref(), MAX_REQ_FIELD_BYTES),
            ("ram", self.ram.as_deref(), MAX_REQ_FIELD_BYTES),
            ("gpu", self.gpu.as_deref(), MAX_REQ_FIELD_BYTES),
            ("directx", self.directx.as_deref(), MAX_REQ_FIELD_BYTES),
            ("storage", self.storage.as_deref(), MAX_REQ_FIELD_BYTES),
            ("notes", self.notes.as_deref(), MAX_REQ_NOTES_BYTES),
        ] {
            if let Some(text) = value {
                plain_text(&format!("{prefix}.{name}"), text, Some(limit))?;
            }
        }
        Ok(())
    }
}

impl SystemRequirements {
    /// Trims and strips empty tiers; returns `None` when nothing remains.
    pub fn cleaned(&self) -> Option<Self> {
        let minimum = self.minimum.as_ref().and_then(RequirementsTier::cleaned);
        let recommended = self.recommended.as_ref().and_then(RequirementsTier::cleaned);
        (minimum.is_some() || recommended.is_some()).then_some(Self {
            minimum,
            recommended,
        })
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(tier) = &self.minimum {
            tier.validate("page.requirements.minimum")?;
        }
        if let Some(tier) = &self.recommended {
            tier.validate("page.requirements.recommended")?;
        }
        Ok(())
    }
}

impl Page {
    /// Every image the page names (§4): cover, header, hero, screenshots.
    pub fn images(&self) -> impl Iterator<Item = &ObjectRef> {
        self.cover
            .iter()
            .chain(&self.header)
            .chain(&self.hero)
            .chain(&self.screenshots)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Payload {
    /// `game` and `launcher`.
    Game(GamePayload),
    CuratorList(ListPayload),
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GamePayload {
    /// Entry executable inside `files/`. Omitted (`None`) only for a data-only
    /// package (`deps/1`, `uses` empty, no permissions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    pub content: ObjectRef,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare: Option<Prepare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_assets: Option<ObjectRef>,
    /// The `content.json` of the source tree (§4), always of whole files:
    /// required of a launcher, optional of a game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ObjectRef>,
    /// Optional: the `manifestHash` of the release this one is a step upon
    /// (§4). Without it the parent is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "parent_hex")]
    pub parent: Option<Hash>,
    /// Optional: downloading and launching this game require public seeding
    /// unless the player holds an active VIP subscription.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_seeding: bool,
    /// Optional (`deps/1`): up to [`MAX_USES`] other records whose active
    /// installed `files/` folders are mounted read-only (`Access::Data`) when
    /// this game runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "uses_hex")]
    pub uses: Vec<Hash>,
    /// Optional: up to [`MAX_NVIDIA_SHADER_HEAP`] relative paths inside `files/`
    /// of `.exe` binaries whose NVIDIA driver profile needs the large shader
    /// heap bit (`0x001A_BC0F |= 0x4000_0000`). The launcher configures the
    /// driver profile itself without ever elevating game code.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nvidia_shader_heap: Vec<String>,
}

/// `payload.uses`: list of 64-hex `GameKey`s, never zero.
mod uses_hex {
    use crate::Hash;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(values: &[Hash], serializer: S) -> Result<S::Ok, S::Error> {
        let texts: Vec<String> = values
            .iter()
            .map(|hash| blake3::Hash::from_bytes(*hash).to_hex().to_string())
            .collect();
        texts.serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Hash>, D::Error> {
        let texts = Vec::<String>::deserialize(deserializer)?;
        texts
            .iter()
            .map(|text| {
                let hash = crate::hex32("uses", text).map_err(serde::de::Error::custom)?;
                if hash == [0; 32] {
                    return Err(serde::de::Error::custom("uses must not contain zero"));
                }
                Ok(hash)
            })
            .collect()
    }
}

/// `payload.parent`: 64 hex digits, never all zeros (no manifest hashes to
/// zero in a record, §3.7).
mod parent_hex {
    use crate::Hash;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(
        value: &Option<Hash>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(hash) => crate::hash_hex::serialize(hash, serializer),
            None => serializer.serialize_none(),
        }
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Hash>, D::Error> {
        let Some(text) = Option::<String>::deserialize(deserializer)? else {
            return Ok(None);
        };
        let hash = crate::hex32("parent", &text).map_err(serde::de::Error::custom)?;
        if hash == [0; 32] {
            return Err(serde::de::Error::custom("parent must not be zero"));
        }
        Ok(Some(hash))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct Prepare {
    pub directory: String,
    pub entrypoint: String,
    pub abi: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct ListPayload {
    pub list: ObjectRef,
    pub objects: Vec<ObjectRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Root {
    game_key: String,
    version: String,
    permissions: Permissions,
    page: Page,
}

impl Manifest {
    /// Parses and checks one root. The record is checked separately
    /// (`check_record`), by the caller that knows which record it read.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() as u64 <= MAX_MANIFEST_BYTES,
            "manifest exceeds {MAX_MANIFEST_BYTES} bytes"
        );
        let mut value = parse_json("manifest", bytes)?;
        let object = value
            .as_object_mut()
            .context("manifest must be an object")?;
        // Versions first: a newer manifest may have any other shape.
        let format: u32 = typed(
            "manifest format",
            object.remove("format").unwrap_or_default(),
        )?;
        match format {
            MANIFEST_FORMAT => {}
            1 | 2 => bail!("manifest format {format} is no longer supported"),
            newer => return Err(newer_client(&format!("format {newer}"))),
        }
        let kind: String = typed("manifest kind", object.remove("kind").unwrap_or_default())?;
        let kind = match kind.as_str() {
            "game" => Kind::Game,
            "curator-list" => Kind::CuratorList,
            "launcher" => Kind::Launcher,
            other => return Err(newer_client(&format!("kind {other}"))),
        };
        let requires: Vec<String> = typed(
            "manifest requires",
            object.remove("requires").unwrap_or_default(),
        )?;
        if let Some(unknown) = requires
            .iter()
            .find(|r| ![NATIVE_WINDOWS_X64, BYOA, BLOCKS, DEPS].contains(&r.as_str()))
        {
            return Err(newer_client(unknown));
        }
        let payload = object.remove("payload").unwrap_or_default();
        let root: Root = typed("manifest", value)?;
        let payload = match kind {
            Kind::Game | Kind::Launcher => Payload::Game(typed("manifest payload", payload)?),
            Kind::CuratorList => Payload::CuratorList(typed("manifest payload", payload)?),
        };
        let mut manifest = Self {
            kind,
            game_key: hex32("gameKey", &root.game_key)?,
            version: root.version,
            requires,
            permissions: root.permissions,
            page: root.page,
            payload,
        };
        manifest
            .page
            .self_labels
            .retain(|label| LABELS.contains(&label.as_str()));
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn decode_verified(manifest_hash: &Hash, bytes: &[u8]) -> Result<Self> {
        verify_bytes("manifest", manifest_hash, MAX_MANIFEST_BYTES, bytes)?;
        Self::decode(bytes)
    }

    /// `gameKey` must name the record whose release pointed here (§4).
    pub fn check_record(&self, game_key: &Hash) -> Result<()> {
        ensure!(
            &self.game_key == game_key,
            "manifest gameKey belongs to another record"
        );
        Ok(())
    }

    pub fn requires(&self, what: &str) -> bool {
        self.requires.iter().any(|entry| entry == what)
    }

    /// The originals of `assets` as the page credits them (or by store and
    /// number where it does not): what the player is told, and the game a
    /// build is of on a showcase.
    pub fn credits(&self, assets: &crate::OriginalAssets) -> Result<crate::AssetNotice> {
        match &self.page.attribution {
            Some(attribution) => attribution.notice(assets),
            None => crate::AssetNotice::fallback(assets),
        }
    }

    pub fn game(&self) -> Option<&GamePayload> {
        match &self.payload {
            Payload::Game(payload) => Some(payload),
            Payload::CuratorList(_) => None,
        }
    }

    pub fn list(&self) -> Option<&ListPayload> {
        match &self.payload {
            Payload::CuratorList(payload) => Some(payload),
            Payload::Game(_) => None,
        }
    }

    /// `payload.source`: the `content.json` of the sources, if the release
    /// has them.
    pub fn source(&self) -> Option<ObjectRef> {
        self.game()?.source
    }

    /// `payload.parent`: the release this one is a step upon, if it names
    /// one.
    pub fn parent(&self) -> Option<Hash> {
        self.game()?.parent
    }

    /// `payload.requireSeeding`: whether downloading and running this game
    /// requires public seeding (unless the player has active VIP).
    pub fn require_seeding(&self) -> bool {
        self.game().is_some_and(|game| game.require_seeding)
    }

    /// `payload.uses`: other records whose files this game mounts read-only.
    pub fn uses(&self) -> &[Hash] {
        self.game().map_or(&[], |game| game.uses.as_slice())
    }

    /// `payload.nvidiaShaderHeap`: relative `.exe` paths inside `files/` whose
    /// NVIDIA driver profile needs the large shader heap bit.
    pub fn nvidia_shader_heap(&self) -> &[String] {
        self.game()
            .map_or(&[], |game| game.nvidia_shader_heap.as_slice())
    }

    /// True when this is a data-only game package (`deps/1`, no `entrypoint`).
    pub fn is_data_only(&self) -> bool {
        self.game().is_some_and(|game| game.entrypoint.is_none())
    }

    /// `bytes` are the object `payload.source` names: a file tree in the
    /// old form of `content.json` — whole files, whatever `requires` says,
    /// so that each file is read alone — a [`crate::source_tree`]. It names
    /// no entrypoint: nothing of it is run.
    pub fn decode_source(&self, bytes: &[u8]) -> Result<Content> {
        let source = self.source().context("the release has no sources")?;
        verify_object("source", &source, MAX_CONTENT_BYTES, bytes)?;
        crate::source_tree(bytes)
    }

    /// A verified `content.json` in the form `requires` names.
    fn decode_content(&self, bytes: &[u8]) -> Result<Content> {
        if self.requires(BLOCKS) {
            Content::decode_blocks(bytes)
        } else {
            Content::decode(bytes)
        }
    }

    fn validate(&self) -> Result<()> {
        plain_text("version", &self.version, Some(MAX_VERSION_BYTES))?;
        let page = &self.page;
        plain_text("page.title", &page.title, Some(MAX_TITLE_BYTES))?;
        // §4: a line feed U+000A is the one hidden character a summary may
        // hold (same byte length, so the limit is unchanged).
        let summary = page.summary.replace('\n', " ");
        plain_text("page.summary", &summary, Some(MAX_SUMMARY_BYTES))?;
        if let Some(lang) = &page.lang {
            plain_text("page.lang", lang, None)?;
        }
        ensure!(
            page.genres.len() <= MAX_GENRES,
            "more than {MAX_GENRES} genres"
        );
        for genre in &page.genres {
            plain_text("genre", genre, Some(MAX_GENRE_BYTES))?;
        }
        ensure!(
            page.screenshots.len() <= MAX_SCREENSHOTS,
            "more than {MAX_SCREENSHOTS} screenshots"
        );
        for image in page.images() {
            image_ref(image)?;
        }
        for server in &page.servers {
            hex32("server fingerprint", server)?;
        }
        if let Some(attribution) = &page.attribution {
            attribution.validate()?;
        }
        if let Some(requirements) = &page.requirements {
            requirements.validate()?;
        }
        let native = self.requires(NATIVE_WINDOWS_X64);
        let byoa = self.requires(BYOA);
        let deps = self.requires(DEPS);
        match &self.payload {
            Payload::Game(game) => {
                if let Some(source) = &game.source {
                    validate_object(source, false)?;
                    ensure!(
                        source.size <= MAX_CONTENT_BYTES,
                        "source exceeds {MAX_CONTENT_BYTES} bytes"
                    );
                }
                validate_object(&game.content, false)?;
                ensure!(
                    game.content.size <= MAX_CONTENT_BYTES,
                    "content exceeds {MAX_CONTENT_BYTES} bytes"
                );
                let Some(entrypoint) = game.entrypoint.as_deref() else {
                    ensure!(
                        self.kind == Kind::Game && deps,
                        "a package without entrypoint requires {DEPS}"
                    );
                    ensure!(
                        !native
                            && !byoa
                            && game.uses.is_empty()
                            && game.nvidia_shader_heap.is_empty()
                            && game.prepare.is_none()
                            && game.original_assets.is_none()
                            && page.attribution.is_none(),
                        "a data-only package runs nothing and has no originals or uses"
                    );
                    ensure!(
                        !self.permissions.internet
                            && !self.permissions.lan
                            && !self.permissions.clipboard,
                        "a data-only package requests no permissions"
                    );
                    return Ok(());
                };
                ensure!(native, "a game requires {NATIVE_WINDOWS_X64}");
                if self.kind == Kind::Launcher {
                    ensure!(!byoa, "a launcher cannot require {BYOA}");
                    ensure!(
                        !deps && game.uses.is_empty(),
                        "a launcher cannot require {DEPS}"
                    );
                    ensure!(
                        game.nvidia_shader_heap.is_empty(),
                        "a launcher cannot declare payload.nvidiaShaderHeap"
                    );
                    ensure!(
                        game.source.is_some(),
                        "a launcher names its sources in payload.source"
                    );
                }
                ensure!(
                    deps == !game.uses.is_empty(),
                    "{DEPS} and payload.uses go together"
                );
                ensure!(
                    game.uses.len() <= MAX_USES,
                    "more than {MAX_USES} dependencies in payload.uses"
                );
                let mut seen_uses = HashSet::new();
                for dep in &game.uses {
                    ensure!(*dep != [0; 32], "payload.uses must not contain zero");
                    ensure!(*dep != self.game_key, "a game cannot depend on itself");
                    ensure!(seen_uses.insert(*dep), "duplicate dependency in payload.uses");
                }
                validate_executable(entrypoint)?;
                ensure!(
                    game.nvidia_shader_heap.len() <= MAX_NVIDIA_SHADER_HEAP,
                    "more than {MAX_NVIDIA_SHADER_HEAP} entries in payload.nvidiaShaderHeap"
                );
                let mut seen_nv_exes = HashSet::new();
                for exe in &game.nvidia_shader_heap {
                    validate_executable(exe)?;
                    let basename = exe.rsplit('/').next().unwrap_or(exe);
                    ensure!(
                        is_safe_exe_basename(basename),
                        "nvidiaShaderHeap executable name must be simple ASCII .exe: {exe:?}"
                    );
                    ensure!(
                        seen_nv_exes.insert(basename.to_ascii_lowercase()),
                        "duplicate executable name in payload.nvidiaShaderHeap: {basename:?}"
                    );
                }
                ensure!(
                    byoa == game.original_assets.is_some(),
                    "{BYOA} and originalAssets go together"
                );
                ensure!(
                    page.attribution.is_none() || game.original_assets.is_some(),
                    "attribution requires originalAssets"
                );
                if let Some(assets) = &game.original_assets {
                    validate_object(assets, false)?;
                    ensure!(
                        assets.size <= crate::MAX_ORIGINAL_ASSETS_BYTES,
                        "original assets declaration is too large"
                    );
                }
                if let Some(prepare) = &game.prepare {
                    ensure!(byoa, "prepare requires {BYOA}");
                    if prepare.abi != 1 {
                        return Err(newer_client(&format!("prepare abi {}", prepare.abi)));
                    }
                    validate_relative_path(&prepare.directory)?;
                    validate_executable(&prepare.entrypoint)?;
                    let directory = format!("{}/", path_key(&prepare.directory));
                    ensure!(
                        path_key(&prepare.entrypoint).starts_with(&directory),
                        "preparer must be inside its directory"
                    );
                    ensure!(
                        !path_key(entrypoint).starts_with(&directory),
                        "game entrypoint must be outside preparer directory"
                    );
                }
            }
            Payload::CuratorList(list) => {
                ensure!(
                    !native && !byoa && !deps && page.attribution.is_none(),
                    "a curator list runs nothing and has no original assets or deps"
                );
                ensure!(!self.requires(BLOCKS), "a curator list has no blocks");
                validate_object(&list.list, false)?;
                // Checked here, before the list is fetched: a root naming a
                // larger list is refused without downloading it (22.11).
                ensure!(
                    list.list.size <= MAX_LIST_BYTES,
                    "list exceeds {MAX_LIST_BYTES} bytes"
                );
                for object in &list.objects {
                    image_ref(object)?;
                }
            }
        }
        Ok(())
    }
}

fn image_ref(image: &ObjectRef) -> Result<()> {
    validate_object(image, false)?;
    ensure!(
        image.size <= MAX_IMAGE_BYTES,
        "image exceeds {MAX_IMAGE_BYTES} bytes"
    );
    Ok(())
}

/// Strict check for a bare `.exe` filename used in `payload.nvidiaShaderHeap`
/// and the elevated `--nvidia-shader-heap=` helper argument: ASCII letters,
/// digits, `.`, `-`, `_`, 5..=64 bytes, ending with `.exe`, no leading `.`/`-`,
/// and no `..`.
pub fn is_safe_exe_basename(name: &str) -> bool {
    let bytes = name.as_bytes();
    (5..=64).contains(&bytes.len())
        && !name.starts_with('.')
        && !name.starts_with('-')
        && !name.contains("..")
        && name.to_ascii_lowercase().ends_with(".exe")
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn validate_executable(path: &str) -> Result<()> {
    validate_relative_path(path)?;
    ensure!(
        path.to_ascii_lowercase().ends_with(".exe"),
        "entrypoint must be an EXE: {path:?}"
    );
    Ok(())
}

/// A verified game root together with its verified content: what install,
/// preparation and launch work from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Package {
    pub manifest: Manifest,
    pub content: Content,
}

impl Package {
    /// `bytes` are the object `payload.content` names.
    pub fn new(manifest: Manifest, bytes: &[u8]) -> Result<Self> {
        let game = manifest.game().context("not a game manifest")?;
        verify_object("content", &game.content, MAX_CONTENT_BYTES, bytes)?;
        let content = manifest.decode_content(bytes)?;
        let package = Self { manifest, content };
        package.check()?;
        Ok(package)
    }

    fn check(&self) -> Result<()> {
        let game = self.game();
        for (name, path) in game
            .entrypoint
            .as_ref()
            .map(|p| ("entrypoint", p))
            .into_iter()
            .chain(game.prepare.as_ref().map(|p| ("preparer", &p.entrypoint)))
            .chain(
                game.nvidia_shader_heap
                    .iter()
                    .map(|p| ("nvidiaShaderHeap", p)),
            )
        {
            let file = self
                .content
                .file(path)
                .with_context(|| format!("{name} is not a file of the content: {path:?}"))?;
            ensure!(file.size > 0, "{name} is empty");
        }
        Ok(())
    }

    pub fn game(&self) -> &GamePayload {
        self.manifest.game().expect("a package is a game")
    }

    pub fn files(&self) -> &[PackageFile] {
        &self.content.files
    }

    /// Objects to download after the root: `content.json`, the originals
    /// declaration and the packs. Original files and prepared outputs are
    /// never network objects; empty files are created locally.
    pub fn objects(&self) -> Vec<ObjectRef> {
        let game = self.game();
        let mut seen = HashSet::new();
        std::iter::once(game.content)
            .chain(game.original_assets)
            .chain(self.content.packs.iter().copied())
            .filter(|object| object.size > 0 && seen.insert(object.blake3))
            .collect()
    }

    /// Project publisher names onto the immutable product identities.
    pub fn asset_notice(&self, assets: &crate::OriginalAssets) -> Result<crate::AssetNotice> {
        ensure!(
            self.game().original_assets.is_some(),
            "attribution requires originalAssets"
        );
        self.manifest.credits(assets)
    }

    /// Check the declaration against this exact package, not only its own
    /// schema. Publishers and installers share the same compatibility check.
    pub fn decode_original_assets(&self, bytes: &[u8]) -> Result<crate::OriginalAssets> {
        let reference = self
            .game()
            .original_assets
            .context("manifest has no original assets declaration")?;
        ensure!(
            bytes.len() as u64 == reference.size,
            "original assets declaration size mismatch"
        );
        let assets = crate::OriginalAssets::decode_verified(&reference.blake3, bytes)?;
        self.asset_notice(&assets)?;
        ensure!(
            assets.outputs.is_empty() || self.game().prepare.is_some(),
            "declared outputs require a native preparer"
        );
        let mut sizes: HashMap<Hash, u64> = self
            .objects()
            .into_iter()
            .chain(self.content.files.iter().map(ObjectRef::from))
            .map(|object| (object.blake3, object.size))
            .collect();
        for file in assets
            .sources
            .iter()
            .flat_map(|source| &source.variants)
            .flat_map(|variant| &variant.files)
            .chain(&assets.outputs)
        {
            if let Some(size) = sizes.insert(file.blake3, file.size) {
                ensure!(
                    size == file.size,
                    "package and declaration disagree on content size"
                );
            }
        }
        Ok(assets)
    }
}
