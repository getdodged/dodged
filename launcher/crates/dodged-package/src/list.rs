//! `list.json` of a curator record (§6): picks and labels. The manifest of a
//! `curator-list` names it in `payload.list`. Verdicts on launcher releases
//! (`approve`, `object`) are labels too ([`Label::review`]); a label carries
//! no free text.
use crate::{
    hex32, parse, plain_text, validate_relative_path, verify_object, Hash, Manifest, ObjectRef,
    LABELS, MAX_LIST_BYTES,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CuratorList {
    pub picks: Vec<Pick>,
    pub labels: Vec<Label>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pick {
    pub game: Hash,
    pub note: Option<String>,
    pub title: String,
    /// One of the release's `payload.objects`.
    pub cover: Option<ObjectRef>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Label {
    pub target: Hash,
    /// The label covers one release; without it, the whole record.
    pub rel: Option<Hash>,
    /// The `releaseId` of the release an `approve` checked (§6).
    pub release: Option<u64>,
    /// `unacceptable` (the showcase mark) or `approve` / `object` ([`Label::review`]);
    /// unknown values are ignored by the launcher (§6).
    pub val: String,
    /// Of an `object`: the BLAKE3 of the reviewer's own build of the
    /// release's entry point — it did not match the release.
    pub built: Option<Hash>,
    /// Of an `object`: the lines of the release's sources it is about.
    pub at: Vec<Place>,
}

/// Lines `from..=to` (from 1) of the file `path` of a launcher release's
/// source tree.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Place {
    pub path: String,
    pub from: u32,
    pub to: u32,
}

/// An `object` names at most this many places (§6).
pub const MAX_PLACES: usize = 8;

/// A curator's verdict on one launcher release (§6).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Review {
    /// Built from `source`, matched `content`, the changes were read.
    Approve,
    /// An objection: a fact anyone can check — the digest of one's own
    /// build, or files and lines of the sources.
    Object,
}

impl Label {
    /// `approve` is a verdict only with `rel` and `release`; `object` only
    /// with `rel` and exactly one of `built` and `at`; otherwise they are
    /// unknown labels (§6).
    pub fn review(&self) -> Option<Review> {
        self.rel?;
        match (self.val.as_str(), self.built.is_some(), self.at.is_empty()) {
            ("approve", false, true) if self.release.is_some() => Some(Review::Approve),
            ("object", true, true) | ("object", false, false) => Some(Review::Object),
            _ => None,
        }
    }

    pub fn known(&self) -> bool {
        LABELS.contains(&self.val.as_str()) || self.review().is_some()
    }
}

#[derive(Deserialize, Serialize)]
struct ListWire {
    picks: Vec<PickWire>,
    labels: Vec<LabelWire>,
}

#[derive(Deserialize, Serialize)]
struct PickWire {
    game: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    card: CardWire,
}

#[derive(Deserialize, Serialize)]
struct CardWire {
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cover: Option<ObjectRef>,
}

#[derive(Deserialize, Serialize)]
struct LabelWire {
    target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release: Option<u64>,
    val: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    built: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    at: Vec<Place>,
}

impl CuratorList {
    /// `list.json` as an authoring tool writes it: compact JSON, the fields
    /// in the order of §6. Whether a client accepts it is decided by
    /// [`Manifest::decode_list`] of the manifest that names these bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let hex = |hash: &Hash| blake3::Hash::from_bytes(*hash).to_hex().to_string();
        let wire = ListWire {
            picks: self
                .picks
                .iter()
                .map(|pick| PickWire {
                    game: hex(&pick.game),
                    note: pick.note.clone(),
                    card: CardWire {
                        title: pick.title.clone(),
                        cover: pick.cover,
                    },
                })
                .collect(),
            labels: self
                .labels
                .iter()
                .map(|label| LabelWire {
                    target: hex(&label.target),
                    rel: label.rel.as_ref().map(hex),
                    release: label.release,
                    val: label.val.clone(),
                    built: label.built.as_ref().map(hex),
                    at: label.at.clone(),
                })
                .collect(),
        };
        let bytes = serde_json::to_vec(&wire)?;
        ensure!(
            bytes.len() as u64 <= MAX_LIST_BYTES,
            "list.json exceeds {MAX_LIST_BYTES} bytes"
        );
        Ok(bytes)
    }
}

impl Manifest {
    /// `bytes` are the object `payload.list` names.
    pub fn decode_list(&self, bytes: &[u8]) -> Result<CuratorList> {
        let payload = self.list().context("not a curator list manifest")?;
        verify_object("list", &payload.list, MAX_LIST_BYTES, bytes)?;
        let wire: ListWire = parse("list", bytes)?;
        let mut picks = Vec::with_capacity(wire.picks.len());
        for pick in wire.picks {
            plain_text("card.title", &pick.card.title, None)?;
            if let Some(note) = &pick.note {
                plain_text("note", note, None)?;
            }
            if let Some(cover) = &pick.card.cover {
                ensure!(
                    payload.objects.contains(cover),
                    "a card cover is not one of payload.objects"
                );
            }
            picks.push(Pick {
                game: hex32("pick game", &pick.game)?,
                note: pick.note,
                title: pick.card.title,
                cover: pick.card.cover,
            });
        }
        let mut labels = Vec::with_capacity(wire.labels.len());
        for label in wire.labels {
            plain_text("label val", &label.val, None)?;
            ensure!(!label.val.is_empty(), "a label has an empty val");
            ensure!(
                label.at.len() <= MAX_PLACES,
                "a label names more than {MAX_PLACES} places"
            );
            for place in &label.at {
                validate_relative_path(&place.path)?;
                ensure!(
                    1 <= place.from && place.from <= place.to,
                    "a place is lines from..=to, counted from 1"
                );
            }
            labels.push(Label {
                target: hex32("label target", &label.target)?,
                rel: label
                    .rel
                    .as_deref()
                    .map(|rel| hex32("label rel", rel))
                    .transpose()?,
                release: label.release,
                val: label.val,
                built: label
                    .built
                    .as_deref()
                    .map(|built| hex32("label built", built))
                    .transpose()?,
                at: label.at,
            });
        }
        Ok(CuratorList { picks, labels })
    }
}
