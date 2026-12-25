//! Desktop mode turns a panel into an extra monitor through Linux virtual
//! display backends. Windows has no backend yet, so no panel is ever claimed
//! and every panel stays available for LCD playback.

use std::collections::BTreeSet;

pub type DeviceKey = (u8, u8);

pub struct TurzxDeviceMatch;

pub fn enumerate_turzx() -> anyhow::Result<Vec<TurzxDeviceMatch>> {
    Ok(Vec::new())
}

pub struct DesktopDisplayRegistry;

impl DesktopDisplayRegistry {
    pub fn new() -> Self {
        Self
    }

    pub fn retry(&mut self, _key: DeviceKey, _pid: u16) -> bool {
        false
    }

    pub fn statuses(&self) -> Vec<lianli_shared::ipc::DesktopStreamStatus> {
        Vec::new()
    }

    pub fn set_video_policy(&self, _enabled: bool, _fps_limit: f32) {}

    pub fn set_h264_disabled(&mut self, _disabled: &BTreeSet<String>) {}

    pub fn restart_pending(&self) -> bool {
        false
    }

    pub fn h264_setting(&self, _panel_key: &str, _pid: u16) -> Option<bool> {
        None
    }

    pub fn start_session(&mut self, _socket: &std::path::Path) -> anyhow::Result<()> {
        Ok(())
    }

    pub fn sync(&mut self, _present: &[TurzxDeviceMatch]) {}

    /// Nothing is streaming, so a device is always already stopped.
    pub fn stop_for_device(&mut self, _key: DeviceKey) -> bool {
        true
    }

    pub fn finish_switch(&mut self, _key: DeviceKey) {}

    pub fn shutdown(&mut self) {}
}
