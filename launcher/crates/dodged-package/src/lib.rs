//! Package format v3 of the open protocol (§4, §6): the manifest root, its
//! content, page and curator list, the path rule and the path key. Pure and
//! bounded, without I/O but for [`replace_file`], the one atomic write of a
//! file of `dodged-core`, `dodged-net` and the application, and its check
//! [`link_free`]. Descriptions request capabilities; they never
//! authorize native execution.
//!
//! Shared corpus: `store/spec/vectors/package/{ok,bad}/`.
mod assets;
mod attribution;
mod block;
mod content;
pub mod diff;
mod file;
mod list;
mod manifest;
pub mod merge;
mod path;
mod picture;
mod unicode;
#[rustfmt::skip]
mod unicode_tables;
#[cfg(test)]
mod tests;

pub use assets::*;
pub use attribution::*;
pub use block::*;
pub use content::*;
pub use file::{link_free, replace_file};
pub use list::*;
pub use manifest::*;
pub use path::*;
pub use picture::*;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};

pub type Hash = [u8; 32];

/// Limits of §4: anything bigger is refused by every client.
pub const MAX_MANIFEST_BYTES: u64 = 128 * 1024;
pub const MAX_CONTENT_BYTES: u64 = 128 * 1024 * 1024;
/// `list.json` of a curator list: launchers read lists by themselves (the
/// Board's places, subscriptions), so a list is small (22.11, E3).
pub const MAX_LIST_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_FILES: usize = 200_000;
pub const MAX_PATH_BYTES: usize = 240;
/// A file and a pack of the old form of `content.json`, and any other object.
pub const MAX_OBJECT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 1024 * 1024;

/// The refusal of §1.2 for an unknown mandatory value.
pub const NEWER_CLIENT: &str = "нужна новая версия клиента";

pub(crate) fn newer_client(what: &str) -> anyhow::Error {
    anyhow::anyhow!("{NEWER_CLIENT}: {}", dodged_sdk_proto::text::clean(what))
}

/// `{blake3, size}`: an object named by its BLAKE3 (§2).
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Hash)]
pub struct ObjectRef {
    #[serde(with = "hash_hex")]
    pub blake3: Hash,
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PackageFile {
    pub path: String,
    pub size: u64,
    #[serde(with = "hash_hex")]
    pub blake3: Hash,
}

impl From<&PackageFile> for ObjectRef {
    fn from(file: &PackageFile) -> Self {
        Self {
            blake3: file.blake3,
            size: file.size,
        }
    }
}

pub fn empty_hash() -> Hash {
    *blake3::hash(&[]).as_bytes()
}

pub fn validate_object(object: &ObjectRef, allow_empty: bool) -> Result<()> {
    ensure!(
        object.size <= MAX_OBJECT_BYTES,
        "object is bigger than {MAX_OBJECT_BYTES} bytes"
    );
    if object.size == 0 {
        ensure!(
            allow_empty && object.blake3 == empty_hash(),
            "invalid empty object"
        );
    } else {
        ensure!(
            object.blake3 != empty_hash(),
            "nonempty object has empty content hash"
        );
    }
    Ok(())
}

/// The size bound and the BLAKE3 root are checked before parsing:
/// unverified bytes never reach the JSON parser.
pub(crate) fn verify_bytes(name: &str, expected: &Hash, max: u64, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() as u64 <= max, "{name} exceeds {max} bytes");
    ensure!(
        blake3::hash(bytes).as_bytes() == expected,
        "{name} does not match {name}Hash"
    );
    Ok(())
}

pub(crate) fn verify_object(name: &str, object: &ObjectRef, max: u64, bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() as u64 == object.size,
        "{name} size differs from its reference"
    );
    verify_bytes(name, &object.blake3, max, bytes)
}

/// Members of one JSON object at most (§4): no object of the formats comes
/// near it, and the check of duplicate names keeps the names of an object.
pub const MAX_MEMBERS: usize = 1024;

/// I-JSON (RFC 7493, §1.6): UTF-8, no lone surrogates, and no duplicate
/// member names at any depth (serde would keep the last one silently); an
/// object has at most [`MAX_MEMBERS`] members.
pub(crate) fn parse_json(name: &str, bytes: &[u8]) -> Result<serde_json::Value> {
    serde_json::from_slice::<StrictValue>(bytes)
        .map(|value| value.0)
        .with_context(|| format!("parse {name}"))
}

/// Typed view of a value; unknown fields are skipped (§1.2).
pub(crate) fn typed<T: serde::de::DeserializeOwned>(
    name: &str,
    value: serde_json::Value,
) -> Result<T> {
    serde_json::from_value(value).with_context(|| format!("parse {name}"))
}

/// A strictly parsed JSON document straight into `T` (unknown fields are
/// skipped, §1.2). The rules of [`parse_json`] are checked first by a walk
/// that builds no tree: a described object of up to 128 MiB (`content.json`,
/// `original-assets.json`, `list.json`) costs what its typed value costs,
/// not a tree of every value in it (22.11).
pub(crate) fn parse<T: serde::de::DeserializeOwned>(name: &str, bytes: &[u8]) -> Result<T> {
    serde_json::from_slice::<Checked>(bytes).with_context(|| format!("parse {name}"))?;
    serde_json::from_slice(bytes).with_context(|| format!("parse {name}"))
}

/// A JSON text that passed the rules of [`parse_json`]; nothing of it is kept.
struct Checked;

impl<'de> Deserialize<'de> for Checked {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(CheckVisitor).map(|()| Checked)
    }
}

struct CheckVisitor;

impl<'de> serde::de::Visitor<'de> for CheckVisitor {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element::<Checked>()?.is_some() {}
        Ok(())
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut names = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            map.next_value::<Checked>()?;
            if names.len() == MAX_MEMBERS {
                return Err(serde::de::Error::custom(format!(
                    "an object has more than {MAX_MEMBERS} members"
                )));
            }
            if names.contains(&key) {
                return Err(serde::de::Error::custom(format!(
                    "duplicate member {key:?}"
                )));
            }
            names.insert(key);
        }
        Ok(())
    }
}

struct StrictValue(serde_json::Value);

impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor).map(StrictValue)
    }
}

struct StrictVisitor;

impl<'de> serde::de::Visitor<'de> for StrictVisitor {
    type Value = serde_json::Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(StrictValue(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(items.into())
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut object = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let StrictValue(value) = map.next_value()?;
            if object.len() == MAX_MEMBERS {
                return Err(serde::de::Error::custom(format!(
                    "an object has more than {MAX_MEMBERS} members"
                )));
            }
            if object.contains_key(&key) {
                return Err(serde::de::Error::custom(format!(
                    "duplicate member {key:?}"
                )));
            }
            object.insert(key, value);
        }
        Ok(object.into())
    }
}

pub(crate) fn identifier(value: &str, name: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')),
        "invalid {name}"
    );
    Ok(())
}

/// The text rule (§1.5): a text shown by a client has no hidden character.
pub(crate) fn plain_text(name: &str, value: &str, max: Option<usize>) -> Result<()> {
    if let Some(c) = value
        .chars()
        .find(|&c| dodged_sdk_proto::text::is_hidden(c))
    {
        bail!("{name} contains a hidden character U+{:04X}", c as u32);
    }
    if let Some(max) = max {
        ensure!(value.len() <= max, "{name} is longer than {max} bytes");
    }
    Ok(())
}

/// 64 hex digits of either case (§2: hashes and GameKey).
pub(crate) fn hex32(name: &str, text: &str) -> Result<Hash> {
    dodged_sdk_proto::ids::GameKey::from_hex(text)
        .map(|key| key.0)
        .with_context(|| format!("{name} must be 64 hex digits"))
}

pub mod hash_hex {
    use super::Hash;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(value: &Hash, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(blake3::Hash::from_bytes(*value).to_hex().as_str())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Hash, D::Error> {
        let text = String::deserialize(deserializer)?;
        super::hex32("hash", &text).map_err(serde::de::Error::custom)
    }
}
