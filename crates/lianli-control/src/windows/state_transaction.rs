//! Multi-file state transactions are only started by service switching and
//! backup restore, which Windows does not offer yet, so none can be pending.

use anyhow::Result;
use std::path::Path;

pub fn recover(_config_path: &Path) -> Result<Option<String>> {
    Ok(None)
}
