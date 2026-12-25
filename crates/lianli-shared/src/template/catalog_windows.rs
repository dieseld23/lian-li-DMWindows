//! Windows stand-in for the catalog storage modules, which rely on Linux
//! descriptor pinning. The types mirror `catalog_review` and `catalog_storage`
//! field for field because they travel over IPC.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub(super) const RECEIPT_NAME: &str = ".lianli-catalog.json";

const UNAVAILABLE: &str = "The LCD template catalog is not available on Windows yet";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogReviewedFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub matches_catalog: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogDirectoryReview {
    pub directory: String,
    pub sha256: String,
    pub bytes: u64,
    pub files: Vec<CatalogReviewedFile>,
    pub missing_files: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogStorageEntry {
    pub directory: String,
    pub bytes: u64,
    pub ownership_verified: bool,
    pub issue: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_ui: Option<crate::ui_message::UiMessage>,
    #[serde(default)]
    pub saved_references: Vec<String>,
    #[serde(default)]
    pub saved_references_checked: bool,
    #[serde(default)]
    pub saved_reference_count: u32,
    #[serde(default)]
    pub runtime_referenced: bool,
    #[serde(default)]
    pub runtime_references_checked: bool,
}

pub fn inspect_storage(_config_dir: &Path) -> Result<Vec<CatalogStorageEntry>> {
    Ok(Vec::new())
}

pub fn review_catalog_directory(_config_dir: &Path, _name: &str) -> Result<CatalogDirectoryReview> {
    bail!(UNAVAILABLE)
}

pub fn remove_catalog_directory(
    _config_dir: &Path,
    _name: &str,
    _sha256: &str,
    _authorize: impl FnOnce() -> Result<()>,
) -> Result<()> {
    bail!(UNAVAILABLE)
}

pub(super) fn unavailable<T>() -> Result<T> {
    bail!(UNAVAILABLE)
}
