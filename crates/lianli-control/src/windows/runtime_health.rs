//! Installation health as the daemon sees it. Windows needs no device
//! permissions or kernel modules, so there are no runtime findings yet.

use anyhow::Result;
use lianli_shared::config::HidBackend;
use lianli_shared::installation::InstallationFinding;
use std::path::Path;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub version: String,
    pub uid: u32,
    pub gid: u32,
    pub groups_fingerprint: String,
    #[serde(default)]
    pub hid_backend: Option<HidBackend>,
    pub findings: Vec<InstallationFinding>,
}

pub fn collect(executable: &Path) -> Result<Vec<InstallationFinding>> {
    Ok(collect_report(executable, None)?.findings)
}

pub fn collect_report(executable: &Path, hid_backend: Option<HidBackend>) -> Result<Report> {
    collect_report_with_media(executable, hid_backend, false, None)
}

pub fn collect_report_with_media(
    _executable: &Path,
    hid_backend: Option<HidBackend>,
    _media_tools: bool,
    _state_directory: Option<&Path>,
) -> Result<Report> {
    Ok(Report {
        version: env!("CARGO_PKG_VERSION").into(),
        uid: 0,
        gid: 0,
        groups_fingerprint: String::new(),
        hid_backend,
        findings: Vec::new(),
    })
}
