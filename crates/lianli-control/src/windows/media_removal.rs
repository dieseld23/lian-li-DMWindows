use anyhow::{bail, Result};
use std::path::Path;

pub fn remove(
    _config_dir: &Path,
    _id: &str,
    _fingerprint: &str,
    _authorize: impl FnOnce() -> Result<()>,
) -> Result<()> {
    bail!("Windows keeps no managed media")
}
