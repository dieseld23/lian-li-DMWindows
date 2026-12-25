//! Managed media exists on Linux to hand user files to a system daemon that
//! cannot read them. The Windows service reads user files directly, so the
//! managed store is always empty.

use anyhow::{bail, Result};
use lianli_shared::template::catalog::{CatalogDirectoryReview, CatalogStorageEntry};
use std::path::Path;

pub fn inspect(_config_dir: &Path) -> Result<Vec<CatalogStorageEntry>> {
    Ok(Vec::new())
}

pub fn review(_config_dir: &Path, _id: &str) -> Result<CatalogDirectoryReview> {
    bail!("Windows keeps no managed media")
}
