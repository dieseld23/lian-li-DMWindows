//! Stands in for the microphone where the app cannot listen.

use crate::microphone_setup::{Keep, MeterView, MicrophoneSettings};
use anyhow::{bail, Result};
use lianli_tuning::hearing::Heard;
use std::time::Instant;

const NOT_HERE: &str = "Listening is not available on this platform";

pub fn available() -> bool {
    false
}

pub fn names() -> Vec<String> {
    Vec::new()
}

pub fn settings(_name: Option<&str>) -> Result<MicrophoneSettings> {
    bail!(NOT_HERE)
}

pub fn unmute(_name: Option<&str>) -> Result<()> {
    bail!(NOT_HERE)
}

pub fn set_level(_name: Option<&str>, _percent: u8) -> Result<()> {
    bail!(NOT_HERE)
}

pub fn unfiltered(_name: Option<&str>) -> Result<bool> {
    bail!(NOT_HERE)
}

pub fn measure(
    _name: Option<&str>,
    _seconds: f32,
    _each_moment: bool,
    _keep: Option<Keep>,
) -> Result<(Heard, Instant)> {
    bail!(NOT_HERE)
}

pub fn meter(_name: Option<&str>) -> Result<Option<MeterView>> {
    bail!(NOT_HERE)
}

pub fn stop_meter() {}
