//! What the user knows about their PC and no sensor can tell.

use crate::tuning::{CoolingMode, FanRole};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The longest any one answer is kept.
pub const MAX_TEXT_CHARS: usize = 500;
pub const MAX_LABEL_CHARS: usize = 40;
/// More groups than any PC has, so a file cannot grow without bound.
pub const MAX_GROUPS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanPosition {
    Front,
    Top,
    Rear,
    Bottom,
    Side,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RadiatorOf {
    CpuCooler,
    GraphicsCard,
}

/// Which of the two the user minds more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bother {
    SteadyNoise,
    ChangingNoise,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupDescription {
    pub device_id: String,
    /// What the user calls this group. It stands in for the device id in an export.
    pub label: String,
    pub fan_model: String,
    pub size_mm: Option<u16>,
    pub role: Option<FanRole>,
    pub position: Option<FanPosition>,
    pub radiator: Option<RadiatorOf>,
    /// The slowest speed a mode may give the group, in percent.
    pub slowest_percent: Option<u8>,
    pub notes: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wants {
    pub cpu_max_c: Option<f32>,
    pub gpu_max_c: Option<f32>,
    pub bothered_by: Option<Bother>,
    pub per_mode: BTreeMap<CoolingMode, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PcDescription {
    pub groups: Vec<GroupDescription>,
    pub cpu: String,
    pub case: String,
    pub cooler: String,
    pub graphics_card: String,
    pub obstructions: String,
    pub microphone_place: String,
    pub comments: String,
    pub wants: Wants,
}

fn cut(text: &mut String, chars: usize) {
    let kept: String = text.trim().chars().take(chars).collect();
    *text = kept;
}

fn sensible(limit: &mut Option<f32>) {
    limit.take_if(|value| !(40.0..=110.0).contains(value));
}

impl PcDescription {
    /// The description as it is saved: trimmed, cut to length, and without
    /// limits no part could be meant to run at.
    pub fn tidied(mut self) -> Self {
        self.groups.retain(|group| !group.device_id.is_empty());
        self.groups.truncate(MAX_GROUPS);
        for group in &mut self.groups {
            cut(&mut group.label, MAX_LABEL_CHARS);
            cut(&mut group.fan_model, MAX_TEXT_CHARS);
            cut(&mut group.notes, MAX_TEXT_CHARS);
            group
                .slowest_percent
                .take_if(|percent| !(1..=100).contains(percent));
        }
        for text in [
            &mut self.cpu,
            &mut self.case,
            &mut self.cooler,
            &mut self.graphics_card,
            &mut self.obstructions,
            &mut self.microphone_place,
            &mut self.comments,
        ] {
            cut(text, MAX_TEXT_CHARS);
        }
        for text in self.wants.per_mode.values_mut() {
            cut(text, MAX_TEXT_CHARS);
        }
        self.wants.per_mode.retain(|_, text| !text.is_empty());
        sensible(&mut self.wants.cpu_max_c);
        sensible(&mut self.wants.gpu_max_c);
        self
    }

    pub fn group(&self, device_id: &str) -> Option<&GroupDescription> {
        self.groups
            .iter()
            .find(|group| group.device_id == device_id)
    }

    pub fn slowest_percents(&self) -> BTreeMap<&str, u8> {
        self.groups
            .iter()
            .filter_map(|group| Some((group.device_id.as_str(), group.slowest_percent?)))
            .collect()
    }
}

/// A fan group the test can measure, as the daemon sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KnownGroup {
    pub device_id: String,
    pub device_type: String,
    pub fan_count: u8,
}

/// The description with what the daemon can fill in by itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PcDescriptionView {
    #[serde(default)]
    pub description: PcDescription,
    #[serde(default)]
    pub known_cpu: Option<String>,
    #[serde(default)]
    pub known_groups: Vec<KnownGroup>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_an_empty_description_and_a_full_one_round_trips() {
        let empty: PcDescription = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, PcDescription::default());
        let full = PcDescription {
            groups: vec![GroupDescription {
                device_id: "wireless:aa".into(),
                label: "Bottom".into(),
                fan_model: "UNI FAN TL".into(),
                size_mm: Some(120),
                role: Some(FanRole::Intake),
                position: Some(FanPosition::Bottom),
                radiator: None,
                slowest_percent: Some(30),
                notes: "Right under the graphics card".into(),
            }],
            wants: Wants {
                cpu_max_c: Some(80.0),
                per_mode: BTreeMap::from([(CoolingMode::Quiet, "Barely heard".into())]),
                ..Wants::default()
            },
            ..PcDescription::default()
        };
        let text = serde_json::to_string(&full).unwrap();
        assert_eq!(serde_json::from_str::<PcDescription>(&text).unwrap(), full);
        assert_eq!(full.clone().tidied(), full);
    }

    #[test]
    fn a_saved_description_is_trimmed_cut_and_free_of_impossible_limits() {
        let long = "å".repeat(MAX_TEXT_CHARS + 20);
        let tidied = PcDescription {
            comments: long,
            case: "  Mid tower \n".into(),
            groups: vec![
                GroupDescription {
                    device_id: "wireless:aa".into(),
                    label: "x".repeat(90),
                    slowest_percent: Some(0),
                    ..GroupDescription::default()
                },
                GroupDescription::default(),
            ],
            wants: Wants {
                cpu_max_c: Some(8.0),
                gpu_max_c: Some(80.0),
                per_mode: BTreeMap::from([(CoolingMode::Normal, "   ".into())]),
                ..Wants::default()
            },
            ..PcDescription::default()
        }
        .tidied();
        assert_eq!(tidied.comments.chars().count(), MAX_TEXT_CHARS);
        assert_eq!(tidied.case, "Mid tower");
        assert_eq!(tidied.groups.len(), 1);
        assert_eq!(tidied.groups[0].label.len(), MAX_LABEL_CHARS);
        assert_eq!(tidied.groups[0].slowest_percent, None);
        assert_eq!(tidied.wants.cpu_max_c, None);
        assert_eq!(tidied.wants.gpu_max_c, Some(80.0));
        assert!(tidied.wants.per_mode.is_empty());
    }
}
