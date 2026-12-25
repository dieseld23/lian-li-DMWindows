//! Managed media import copies user files to a Linux system daemon that
//! cannot read them. The Windows service reads user files directly.

use anyhow::{bail, Result};
use lianli_shared::{config::LcdConfig, template::LcdTemplate};

const UNUSED: &str = "Media import is not needed on Windows. The daemon reads your files directly";

pub fn start(
    _instance: &str,
    _lcds: Vec<LcdConfig>,
    _templates: Vec<LcdTemplate>,
) -> Result<String> {
    bail!(UNUSED)
}

pub fn status() -> Result<Option<serde_json::Value>> {
    Ok(None)
}

pub fn result(_instance: &str, _id: &str) -> Result<serde_json::Value> {
    bail!(UNUSED)
}
