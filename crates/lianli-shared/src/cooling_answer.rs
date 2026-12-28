//! The answer an AI, or the app itself, gives to a full test: curves per mode
//! and group, under the names the export used.

use crate::fan_response::{CurveResponse, ResponsePreset};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const ANSWER_FORMAT: &str = "lianli-cooling-answer/1";
pub const MAX_ANSWER_BYTES: usize = 256 * 1024;
pub const MAX_LEG_POINTS: usize = 16;
pub const MAX_LEGS: usize = 4;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CoolingAnswer {
    pub format: String,
    #[serde(default)]
    pub title: String,
    /// By mode name. Each is read by itself, so one that is wrong does not
    /// take the others with it.
    #[serde(default)]
    pub modes: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub advice: Vec<String>,
    #[serde(default)]
    pub measure_next: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnswerMode {
    /// By the group's label.
    pub groups: BTreeMap<String, AnswerGroup>,
    /// The pump's own curve, in percent of its speed range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump: Option<AnswerGroup>,
    #[serde(default)]
    pub explanation: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AnswerGroup {
    pub legs: Vec<AnswerLeg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<AnswerResponse>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnswerLeg {
    /// "cpu", "gpu" or "liquid".
    pub sensor: String,
    /// Temperature in °C and speed in percent.
    pub points: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnswerResponse {
    /// "fast", "balanced" or "smooth".
    Preset(String),
    Exact(CurveResponse),
}

impl AnswerResponse {
    pub fn response(&self) -> Option<CurveResponse> {
        match self {
            Self::Exact(response) => Some(*response),
            Self::Preset(name) => match name.trim().to_ascii_lowercase().as_str() {
                "fast" => Some(ResponsePreset::Fast.response()),
                "balanced" => Some(ResponsePreset::Balanced.response()),
                "smooth" => Some(ResponsePreset::Smooth.response()),
                _ => None,
            },
        }
    }
}
