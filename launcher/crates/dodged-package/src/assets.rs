use crate::{
    identifier, parse, validate_files, validate_relative_path, verify_bytes, Hash, PackageFile,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const MAX_ORIGINAL_ASSETS_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_SOURCES: usize = 16;
pub const MAX_SOURCE_INPUTS: usize = 256;
pub const MAX_ASSET_RECORDS: usize = 100_000;

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OriginalAssets {
    pub schema: u32,
    pub profile: String,
    pub sources: Vec<AssetSource>,
    #[serde(default)]
    pub assets: Vec<AssetReference>,
    #[serde(default)]
    pub outputs: Vec<PackageFile>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AssetSource {
    pub id: String,
    pub product: Product,
    #[serde(default)]
    pub discovery: Option<Discovery>,
    pub variants: Vec<AssetVariant>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(tag = "provider", deny_unknown_fields)]
pub enum Product {
    #[serde(rename = "steam")]
    Steam {
        #[serde(rename = "appId")]
        app_id: u32,
    },
    #[serde(rename = "steam-workshop")]
    SteamWorkshop {
        #[serde(rename = "appId")]
        app_id: u32,
        #[serde(rename = "itemId")]
        item_id: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Discovery {
    pub install_app_id: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AssetVariant {
    pub id: String,
    pub files: Vec<PackageFile>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AssetReference {
    pub id: String,
    pub source: String,
    pub path: String,
    #[serde(default)]
    pub entry: Option<String>,
    pub usage: AssetUsage,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AssetUsage {
    Direct,
    Prepared,
}

impl Product {
    pub fn key(&self) -> String {
        match self {
            Self::Steam { app_id } => format!("steam:{app_id}"),
            Self::SteamWorkshop { app_id, item_id } => format!("steam-workshop:{app_id}:{item_id}"),
        }
    }
    pub fn app_id(&self) -> u32 {
        match self {
            Self::Steam { app_id } | Self::SteamWorkshop { app_id, .. } => *app_id,
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(self.app_id() > 0, "Steam AppID must be positive");
        if let Self::SteamWorkshop { item_id, .. } = self {
            let id = item_id.parse::<u64>().ok().filter(|id| *id > 0);
            ensure!(
                id.is_some_and(|id| id.to_string() == *item_id),
                "Workshop item ID must be canonical uint64 digits"
            );
        }
        Ok(())
    }
}

impl AssetSource {
    pub fn install_app_id(&self) -> u32 {
        self.discovery
            .as_ref()
            .map(|d| d.install_app_id)
            .unwrap_or_else(|| self.product.app_id())
    }
    pub fn validate(&self) -> Result<()> {
        identifier(&self.id, "source ID")?;
        self.product.validate()?;
        ensure!(
            self.install_app_id() > 0,
            "installation AppID must be positive"
        );
        ensure!(
            !self.variants.is_empty() && self.variants.len() <= 64,
            "source needs 1..=64 variants"
        );
        let mut ids = HashSet::new();
        let mut input_paths = HashSet::new();
        for variant in &self.variants {
            identifier(&variant.id, "source variant")?;
            ensure!(ids.insert(&variant.id), "duplicate source variant");
            ensure!(
                !variant.files.is_empty() && variant.files.len() <= MAX_SOURCE_INPUTS,
                "source variant needs 1..={MAX_SOURCE_INPUTS} files"
            );
            validate_files(&variant.files)?;
            input_paths.extend(variant.files.iter().map(|file| &file.path));
        }
        ensure!(
            input_paths.len() <= MAX_SOURCE_INPUTS,
            "too many distinct original input paths"
        );
        Ok(())
    }
}

impl OriginalAssets {
    pub fn decode_verified(hash: &Hash, bytes: &[u8]) -> Result<Self> {
        verify_bytes("originalAssets", hash, MAX_ORIGINAL_ASSETS_BYTES, bytes)?;
        let value: Self = parse("originalAssets", bytes)?;
        value.validate()?;
        Ok(value)
    }
    pub fn source(&self, id: &str) -> Option<&AssetSource> {
        self.sources.iter().find(|s| s.id == id)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(self.schema == 1, "unsupported original assets schema");
        identifier(&self.profile, "asset profile")?;
        ensure!(
            !self.sources.is_empty() && self.sources.len() <= MAX_SOURCES,
            "declaration needs 1..={MAX_SOURCES} sources"
        );
        let mut ids = HashSet::new();
        let mut products = HashSet::new();
        let mut max_inputs = 0usize;
        for source in &self.sources {
            source.validate()?;
            ensure!(ids.insert(&source.id), "duplicate source ID");
            ensure!(
                products.insert(source.product.key()),
                "duplicate original product"
            );
            max_inputs += source
                .variants
                .iter()
                .flat_map(|v| &v.files)
                .map(|file| &file.path)
                .collect::<HashSet<_>>()
                .len();
        }
        ensure!(
            max_inputs <= MAX_SOURCE_INPUTS,
            "too many simultaneously opened original files"
        );
        validate_files(&self.outputs)?;
        let mut sizes = HashMap::new();
        for file in self
            .sources
            .iter()
            .flat_map(|source| &source.variants)
            .flat_map(|variant| &variant.files)
            .chain(&self.outputs)
        {
            if let Some(size) = sizes.insert(file.blake3, file.size) {
                ensure!(
                    size == file.size,
                    "one original/output hash has conflicting sizes"
                );
            }
        }
        ensure!(
            self.assets.len() <= MAX_ASSET_RECORDS,
            "too many logical assets"
        );
        let mut asset_ids = HashSet::new();
        for asset in &self.assets {
            identifier(&asset.id, "asset ID")?;
            ensure!(asset_ids.insert(&asset.id), "duplicate asset ID");
            validate_relative_path(&asset.path)?;
            if let Some(entry) = &asset.entry {
                validate_relative_path(entry)?;
            }
            let source = self
                .source(&asset.source)
                .ok_or_else(|| anyhow::anyhow!("asset refers to missing source"))?;
            ensure!(
                source
                    .variants
                    .iter()
                    .all(|v| v.files.iter().any(|f| f.path == asset.path)),
                "asset path is absent from a source variant"
            );
            ensure!(
                asset.usage != AssetUsage::Prepared || !self.outputs.is_empty(),
                "prepared asset needs declared outputs"
            );
        }
        Ok(())
    }
}
