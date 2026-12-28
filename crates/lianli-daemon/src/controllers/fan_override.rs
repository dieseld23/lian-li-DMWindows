use lianli_shared::device_id::DeviceFamily;
use lianli_shared::fan::{FanConfig, FanGroup, FanSpeed};
use lianli_shared::ipc::DeviceInfo;
use parking_lot::Mutex;
use std::borrow::Cow;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long an override holds without being renewed.
pub const OVERRIDE_DEADLINE: Duration = Duration::from_secs(5);
/// How long a lapsed override keeps its fans at full speed.
pub const LAPSE_FULL_HOLD: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
struct Entry {
    pwm: [u8; 4],
    deadline: Instant,
}

/// Temporary fixed speeds that take priority over the saved fan settings.
///
/// The owner renews each entry before its deadline. An entry left to lapse
/// means its owner died mid-run, possibly with fans slow under load, so those
/// fans run at full speed for a while before the saved settings return.
pub struct FanOverrides {
    entries: Mutex<HashMap<String, Entry>>,
    full: u8,
}

impl Default for FanOverrides {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
            full: u8::MAX,
        }
    }
}

impl FanOverrides {
    /// For pumps, whose speeds are percent of their own range.
    pub fn for_pumps() -> Self {
        Self {
            full: 100,
            ..Self::default()
        }
    }

    pub fn set(&self, device_id: &str, pwm: u8, now: Instant) {
        self.set_each(device_id, [pwm; 4], now);
    }

    /// One speed per fan of the group, in slot order.
    pub fn set_each(&self, device_id: &str, pwm: [u8; 4], now: Instant) {
        self.entries.lock().insert(
            device_id.to_owned(),
            Entry {
                pwm,
                deadline: now + OVERRIDE_DEADLINE,
            },
        );
    }

    pub fn release(&self, device_id: &str) {
        self.entries.lock().remove(device_id);
    }

    /// The speed of a device that runs at one speed.
    pub fn effective(&self, device_id: &str, now: Instant) -> Option<u8> {
        self.effective_each(device_id, now).map(|pwm| pwm[0])
    }

    pub fn effective_each(&self, device_id: &str, now: Instant) -> Option<[u8; 4]> {
        let mut entries = self.entries.lock();
        let entry = *entries.get(device_id)?;
        if now <= entry.deadline {
            Some(entry.pwm)
        } else if now <= entry.deadline + LAPSE_FULL_HOLD {
            Some([self.full; 4])
        } else {
            entries.remove(device_id);
            None
        }
    }

    pub fn any_active(&self, now: Instant) -> bool {
        let mut entries = self.entries.lock();
        entries.retain(|_, entry| now <= entry.deadline + LAPSE_FULL_HOLD);
        !entries.is_empty()
    }

    /// Every held device with the speed it is to run at now.
    pub fn held(&self, now: Instant) -> HashMap<String, u8> {
        self.device_ids()
            .into_iter()
            .filter_map(|id| {
                let speed = self.effective(&id, now)?;
                Some((id, speed))
            })
            .collect()
    }

    pub fn device_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.entries.lock().keys().cloned().collect();
        ids.sort();
        ids
    }
}

/// Whether a device may be given an override. Anything with a pump is
/// excluded, because the fan controller drives a pump through the same
/// group as its fans.
pub fn overridable(device: &DeviceInfo) -> bool {
    let aio = matches!(
        device.family,
        DeviceFamily::Galahad2Trinity
            | DeviceFamily::HydroShiftLcd
            | DeviceFamily::Galahad2Lcd
            | DeviceFamily::HydroShift2Lcd
            | DeviceFamily::HydroShift2OledCurveLed
            | DeviceFamily::WirelessAio
    );
    device.has_fan
        && !device.has_pump
        && !device.has_pump_control
        && !aio
        && !device.is_unbound_wireless
        && device.wireless_group_mac.is_none()
}

/// The configured groups, plus one for each overridden device that has none.
pub fn with_override_groups<'a>(
    config: &'a FanConfig,
    override_ids: &[String],
) -> Cow<'a, [FanGroup]> {
    let missing: Vec<&String> = override_ids
        .iter()
        .filter(|id| {
            !config
                .speeds
                .iter()
                .any(|group| group.device_id.as_ref() == Some(*id))
        })
        .collect();
    if missing.is_empty() {
        return Cow::Borrowed(&config.speeds);
    }
    let mut groups = config.speeds.clone();
    groups.extend(missing.into_iter().map(|id| FanGroup {
        device_id: Some(id.clone()),
        temp_source: None,
        speeds: std::array::from_fn(|_| FanSpeed::Constant(0)),
    }));
    Cow::Owned(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lianli_shared::fan::{FanConfig, FanGroup, FanSpeed};
    use lianli_shared::ipc::DeviceInfo;
    use std::time::{Duration, Instant};

    fn device(extra: serde_json::Value) -> DeviceInfo {
        let mut value = serde_json::json!({
            "device_id": "wireless:aa:bb:cc:dd:ee:01", "family": "Tlv2Led", "name": "UNI FAN TL Wireless",
            "has_lcd": false, "has_fan": true, "has_pump": false, "has_rgb": true, "mb_sync_support": false
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn override_lifecycle() {
        let overrides = FanOverrides::default();
        let start = Instant::now();
        assert_eq!(overrides.effective("fan", start), None);
        assert!(!overrides.any_active(start));
        overrides.set("fan", 128, start);
        assert_eq!(
            overrides.effective("fan", start + Duration::from_secs(4)),
            Some(128)
        );
        assert!(overrides.any_active(start));
        assert_eq!(
            overrides.effective("fan", start + Duration::from_secs(6)),
            Some(255)
        );
        assert_eq!(
            overrides.effective("fan", start + Duration::from_secs(64)),
            Some(255)
        );
        assert_eq!(
            overrides.effective("fan", start + Duration::from_secs(66)),
            None
        );
        assert!(!overrides.any_active(start + Duration::from_secs(66)));
        assert!(overrides.device_ids().is_empty());
    }

    #[test]
    fn single_fans_keep_their_speeds_until_the_owner_is_gone() {
        let overrides = FanOverrides::default();
        let start = Instant::now();
        overrides.set_each("fan", [28, 255, 28, 28], start);
        assert_eq!(
            overrides.effective_each("fan", start + Duration::from_secs(4)),
            Some([28, 255, 28, 28])
        );
        assert_eq!(
            overrides.effective_each("fan", start + Duration::from_secs(6)),
            Some([255; 4])
        );
    }

    #[test]
    fn renewal_extends_deadline() {
        let overrides = FanOverrides::default();
        let start = Instant::now();
        overrides.set("fan", 100, start);
        overrides.set("fan", 110, start + Duration::from_secs(4));
        assert_eq!(
            overrides.effective("fan", start + Duration::from_secs(8)),
            Some(110)
        );
    }

    #[test]
    fn release_clears_at_once() {
        let overrides = FanOverrides::default();
        let start = Instant::now();
        overrides.set("a", 100, start);
        overrides.set("b", 100, start);
        overrides.release("a");
        assert_eq!(overrides.effective("a", start), None);
        assert_eq!(overrides.device_ids(), vec!["b".to_string()]);
        overrides.release("b");
        assert!(!overrides.any_active(start));
    }

    #[test]
    fn pump_and_aio_devices_are_not_overridable() {
        assert!(overridable(&device(serde_json::json!({}))));
        for extra in [
            serde_json::json!({"has_pump_control": true}),
            serde_json::json!({"has_pump": true}),
            serde_json::json!({"family": "WirelessAio"}),
            serde_json::json!({"family": "HydroShiftLcd"}),
            serde_json::json!({"family": "Galahad2Trinity"}),
            serde_json::json!({"has_fan": false}),
            serde_json::json!({"is_unbound_wireless": true}),
            serde_json::json!({"wireless_group_mac": "aa:bb:cc:dd:ee:01"}),
        ] {
            assert!(!overridable(&device(extra.clone())), "{extra}");
        }
    }

    fn config(ids: &[&str]) -> FanConfig {
        FanConfig {
            speeds: ids
                .iter()
                .map(|id| FanGroup {
                    device_id: Some((*id).into()),
                    temp_source: None,
                    speeds: std::array::from_fn(|_| FanSpeed::Curve("off".into())),
                })
                .collect(),
            ..FanConfig::default()
        }
    }

    #[test]
    fn override_adds_group_for_unconfigured_device() {
        let config = config(&["a"]);
        let groups = with_override_groups(&config, &["b".to_string()]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1].device_id.as_deref(), Some("b"));
    }

    #[test]
    fn does_not_duplicate_configured_group() {
        let config = config(&["a"]);
        let groups = with_override_groups(&config, &["a".to_string()]);
        assert_eq!(groups.len(), 1);
        assert!(matches!(
            with_override_groups(&config, &[]),
            std::borrow::Cow::Borrowed(_)
        ));
    }
}
