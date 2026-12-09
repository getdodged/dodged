//! Publisher display statements. These names never identify installed products
//! or authorize native execution; Product and the trusted release retain that role.
use crate::{identifier, OriginalAssets, Product, MAX_SOURCES};
use anyhow::{ensure, Result};
use dodged_sdk_proto::text::is_hidden;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const MAX_ATTRIBUTION_TEXT_BYTES: usize = 256;

/// `page.attribution` of a manifest with original assets; unknown fields are
/// skipped like everywhere in the manifest (§4).
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Attribution {
    pub independent_project: bool,
    pub sources: Vec<SourceAttribution>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct SourceAttribution {
    pub source: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub studio: Option<String>,
}

/// Small catalog/page projection generated from a verified release declaration.
/// Catalog copies are display hints, not evidence of ownership or permission.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetNotice {
    pub independent_project: bool,
    pub sources: Vec<AssetNoticeSource>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AssetNoticeSource {
    pub product: Product,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub studio: Option<String>,
}

impl Attribution {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.sources.is_empty() && self.sources.len() <= MAX_SOURCES,
            "attribution needs 1..={MAX_SOURCES} sources"
        );
        let mut ids = HashSet::new();
        for source in &self.sources {
            identifier(&source.source, "attribution source")?;
            ensure!(ids.insert(&source.source), "duplicate attribution source");
            validate_name(&source.title)?;
            if let Some(studio) = &source.studio {
                validate_name(studio)?;
            }
        }
        Ok(())
    }

    pub(crate) fn notice(&self, assets: &OriginalAssets) -> Result<AssetNotice> {
        self.validate()?;
        ensure!(
            self.sources.len() == assets.sources.len(),
            "attribution must cover every declared original source"
        );
        let sources = assets
            .sources
            .iter()
            .map(|source| {
                let attribution = self
                    .sources
                    .iter()
                    .find(|entry| entry.source == source.id)
                    .ok_or_else(|| {
                        anyhow::anyhow!("attribution must cover every declared original source")
                    })?;
                Ok(AssetNoticeSource {
                    product: source.product.clone(),
                    title: attribution.title.clone(),
                    studio: attribution.studio.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let notice = AssetNotice {
            independent_project: self.independent_project,
            sources,
        };
        notice.validate()?;
        Ok(notice)
    }
}

impl AssetNotice {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.sources.is_empty() && self.sources.len() <= MAX_SOURCES,
            "asset notice needs 1..={MAX_SOURCES} sources"
        );
        let mut products = HashSet::new();
        for source in &self.sources {
            source.product.validate()?;
            ensure!(
                products.insert(source.product.key()),
                "duplicate asset notice product"
            );
            validate_name(&source.title)?;
            if let Some(studio) = &source.studio {
                validate_name(studio)?;
            }
        }
        Ok(())
    }

    pub(crate) fn fallback(assets: &OriginalAssets) -> Result<Self> {
        let notice = Self {
            independent_project: false,
            sources: assets
                .sources
                .iter()
                .map(|source| {
                    let title = match &source.product {
                        Product::Steam { app_id } => format!("Steam · AppID {app_id}"),
                        Product::SteamWorkshop { app_id, item_id } => {
                            format!("Steam Workshop · AppID {app_id} · {item_id}")
                        }
                    };
                    AssetNoticeSource {
                        product: source.product.clone(),
                        title,
                        studio: None,
                    }
                })
                .collect(),
        };
        notice.validate()?;
        Ok(notice)
    }
}

fn validate_name(value: &str) -> Result<()> {
    ensure!(!value.is_empty() && value.len() <= MAX_ATTRIBUTION_TEXT_BYTES && value.trim() == value,
        "attribution name must be a trimmed nonempty string up to {MAX_ATTRIBUTION_TEXT_BYTES} bytes");
    ensure!(
        !value
            .chars()
            .any(|c| is_hidden(c) || matches!(c, '<' | '>')),
        "attribution name must be plain text without control or invisible characters"
    );
    Ok(())
}
