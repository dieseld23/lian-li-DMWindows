use lianli_shared::aio::PumpCurve;
use lianli_shared::config::AppConfig;
use lianli_shared::fan::{CurveLeg, FanConfig, FanCurve, FanGroup, FanSpeed, PUMP_CURVE_KEY};
use lianli_shared::ipc::DeviceInfo;
use lianli_shared::tuning::{CoolingMode, CoolingProfile, GroupSetting, LegSource, ModePlan};
use lianli_tuning::curves::{protected, pump_protected, response_for};
use lianli_tuning::limits::percent_to_pwm;
use std::collections::HashSet;

/// What the curves of a mode start with, as its name is shown in English.
fn prefix(mode: CoolingMode) -> &'static str {
    match mode {
        CoolingMode::Quiet => "Quiet: ",
        CoolingMode::Normal => "Balanced: ",
        CoolingMode::Gaming => "Gaming: ",
        CoolingMode::Performance => "Performance: ",
        CoolingMode::Full => "Full: ",
    }
}

/// The longest curve name the app accepts.
const NAME_CHARS: usize = 64;

/// Tells a curve an AI's answer gave from one the app worked out.
const FROM_ANSWER: &str = " (AI)";

/// The fan curve a calibrated group follows in a mode, by the group's label.
/// A curve of that name which no mode wrote is the user's, so another name
/// is found beside it.
fn curve_name(config: &AppConfig, mode: CoolingMode, label: &str, from_answer: bool) -> String {
    let start = prefix(mode);
    let named = |copy: usize| {
        let mut end = if copy > 1 {
            format!(" {copy}")
        } else {
            String::new()
        };
        if from_answer {
            end.push_str(FROM_ANSWER);
        }
        let room = NAME_CHARS - start.len() - end.len();
        let short: String = label.chars().take(room).collect();
        format!("{start}{}{end}", short.trim_end())
    };
    let taken = |name: &str| {
        let mut curves = config.fan_curves.iter();
        curves.any(|curve| curve.name == name && !curve.from_mode)
    };
    (1..100)
        .map(named)
        .find(|name| !taken(name))
        .unwrap_or_else(|| named(1))
}

/// Curves were numbered by group before they were named after their mode.
fn is_numbered(name: &str) -> bool {
    name.strip_prefix("Tuned ")
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a mode gave a curve this name.
pub fn is_mode_curve(name: &str) -> bool {
    is_numbered(name)
        || CoolingMode::ALL
            .into_iter()
            .any(|mode| name.starts_with(prefix(mode)))
}

/// The curve a calibrated group follows now, where a mode put it there.
fn assigned<'a>(config: &'a AppConfig, device_id: &str) -> Option<&'a str> {
    let fans = config.fans.as_ref()?;
    let group = fans
        .speeds
        .iter()
        .find(|group| group.device_id.as_deref() == Some(device_id))?;
    let FanSpeed::Curve(name) = &group.speeds[0] else {
        return None;
    };
    let curve = config.fan_curves.iter().find(|curve| curve.name == *name)?;
    let written = is_numbered(name) || (curve.from_mode && is_mode_curve(name));
    written.then_some(name)
}

/// Whether the modes on offer come from an answer.
fn from_answer(profile: &CoolingProfile) -> bool {
    profile
        .imported
        .as_ref()
        .is_some_and(|set| !set.modes.is_empty())
}

fn referenced_curves(config: &AppConfig) -> HashSet<&str> {
    let groups = config.fans.iter().flat_map(|fans| &fans.speeds);
    let fan_slots = groups.flat_map(|group| group.speeds.iter());
    let aio_slots = config.aio.values().flat_map(|aio| {
        aio.fan_speeds
            .iter()
            .chain(std::iter::once(&aio.pump_speed))
    });
    fan_slots
        .chain(aio_slots)
        .filter_map(|speed| match speed {
            FanSpeed::Curve(name) => Some(name.as_str()),
            FanSpeed::Constant(_) => None,
        })
        .collect()
}

/// The configuration with one mode's curves and assignments written in.
/// Everything the profile does not cover is left as it is. `labels` name the
/// groups, in profile order.
pub fn apply_mode(
    config: &AppConfig,
    profile: &CoolingProfile,
    mode: CoolingMode,
    labels: &[String],
) -> AppConfig {
    let names: Vec<String> = (0..profile.groups.len())
        .map(|index| match labels.get(index) {
            Some(label) => curve_name(config, mode, label, from_answer(profile)),
            None => curve_name(config, mode, &(index + 1).to_string(), from_answer(profile)),
        })
        .collect();
    apply_as(config, profile, mode, &names)
}

fn apply_as(
    config: &AppConfig,
    profile: &CoolingProfile,
    mode: CoolingMode,
    names: &[String],
) -> AppConfig {
    let mut applied = config.clone();
    let before: HashSet<&str> = profile
        .groups
        .iter()
        .filter_map(|group| assigned(config, &group.device_id))
        .collect();
    let Some(plan) = profile.offered().iter().find(|plan| plan.mode == mode) else {
        return applied;
    };
    for (index, (group, setting)) in profile.groups.iter().zip(&plan.groups).enumerate() {
        let speed = match setting {
            GroupSetting::Curve { sensor, points } => {
                let Some(source) = profile.sources.get(sensor) else {
                    continue;
                };
                let curve = FanCurve {
                    name: names[index].clone(),
                    temp_source: Some(source.clone()),
                    temp_command: String::new(),
                    curve: protected(points, *sensor, group.min_percent),
                    response: plan
                        .group_responses
                        .get(index)
                        .copied()
                        .flatten()
                        .or_else(|| response_for(plan, profile.cpu_limit, *sensor)),
                    also: further_legs(profile, plan, index),
                    from_mode: true,
                };
                match applied
                    .fan_curves
                    .iter_mut()
                    .find(|existing| existing.name == curve.name)
                {
                    Some(existing) => *existing = curve,
                    None => applied.fan_curves.push(curve),
                }
                FanSpeed::Curve(names[index].clone())
            }
            GroupSetting::Constant { percent } => FanSpeed::Constant(percent_to_pwm(*percent)),
            GroupSetting::Untouched => continue,
        };
        let fans = applied.fans.get_or_insert_with(FanConfig::default);
        let position = fans
            .speeds
            .iter()
            .position(|existing| existing.device_id.as_deref() == Some(group.device_id.as_str()));
        let slots = match position {
            Some(position) => &mut fans.speeds[position],
            None => {
                fans.speeds.push(FanGroup {
                    device_id: Some(group.device_id.clone()),
                    temp_source: None,
                    speeds: std::array::from_fn(|_| FanSpeed::Constant(0)),
                });
                fans.speeds.last_mut().expect("pushed above")
            }
        };
        // A group's own sensor would win over the one the mode's curve was
        // drawn for.
        slots.temp_source = None;
        let wired = !group.device_id.starts_with("wireless:");
        for (index, slot) in slots.speeds.iter_mut().enumerate() {
            if index < usize::from(group.fan_count) {
                *slot = speed.clone();
            } else if slot.is_off() || (wired && slot.is_mb_sync()) {
                // One such slot makes the fan controller skip the whole group,
                // and the Fans page does not show slots beyond the fan count.
                *slot = FanSpeed::Constant(0);
            }
        }
    }

    apply_pump(&mut applied, profile, plan);

    // Only what the groups followed until now is cleared away. Any other
    // curve is the user's, whatever its name.
    let unused: HashSet<String> = {
        let referenced = referenced_curves(&applied);
        config
            .fan_curves
            .iter()
            .map(|curve| curve.name.as_str())
            .filter(|name| before.contains(name) || is_numbered(name))
            .filter(|name| !referenced.contains(name))
            .map(str::to_owned)
            .collect()
    };
    applied
        .fan_curves
        .retain(|curve| !unused.contains(&curve.name));
    applied
}

/// The other temperatures a group answers to in a mode. One whose sensor is
/// not known on this PC is left out.
fn further_legs(profile: &CoolingProfile, plan: &ModePlan, group: usize) -> Vec<CurveLeg> {
    let legs = plan.also.get(group).map(Vec::as_slice).unwrap_or_default();
    legs.iter()
        .filter_map(|leg| {
            let (source, required) = match &leg.follows {
                LegSource::Sensor(sensor) => (profile.sources.get(sensor)?, true),
                LegSource::Part(part) => (profile.part_sources.get(part)?, false),
            };
            Some(CurveLeg {
                source: source.clone(),
                curve: leg.points.clone(),
                required,
            })
        })
        .collect()
}

/// Gives the pump the mode's setting. A pump that was handed to its own or
/// the motherboard's control since the test stays there.
fn apply_pump(config: &mut AppConfig, profile: &CoolingProfile, plan: &ModePlan) {
    let (Some(setting), Some(pump)) = (&plan.pump, &profile.pump) else {
        return;
    };
    let Some(aio) = config.aio.get_mut(&pump.device_id) else {
        return;
    };
    if aio.pump_speed.is_off() || aio.pump_speed.is_mb_sync() {
        return;
    }
    match setting {
        GroupSetting::Curve { sensor, points } => {
            let Some(source) = profile.sources.get(sensor) else {
                return;
            };
            aio.pump_curve = Some(PumpCurve {
                temp_source: Some(source.clone()),
                curve: pump_protected(points, *sensor, pump),
                response: plan
                    .pump_response
                    .or_else(|| response_for(plan, profile.cpu_limit, *sensor)),
            });
            aio.pump_speed = FanSpeed::Curve(PUMP_CURVE_KEY.into());
        }
        // The only fixed pump speed a mode has is full, which is the same
        // whether read as a duty or as a share of the range.
        GroupSetting::Constant { .. } => aio.pump_speed = FanSpeed::Constant(u8::MAX),
        GroupSetting::Untouched => {}
    }
}

fn same_pumps(a: &AppConfig, b: &AppConfig) -> bool {
    a.aio.iter().all(|(id, pump)| {
        b.aio.get(id).is_some_and(|other| {
            pump.pump_speed == other.pump_speed && pump.pump_curve == other.pump_curve
        })
    })
}

/// The mode the configuration currently matches, if it still matches one.
pub fn active_mode(config: &AppConfig, profile: &CoolingProfile) -> Option<CoolingMode> {
    profile
        .offered()
        .iter()
        .filter(|plan| {
            plan.groups
                .iter()
                .any(|setting| !matches!(setting, GroupSetting::Untouched))
        })
        .find(|plan| {
            // A group renamed since keeps its curve's name until a mode is
            // chosen again, and the mode is active all the same.
            let names: Vec<String> = profile
                .groups
                .iter()
                .enumerate()
                .map(|(index, group)| {
                    assigned(config, &group.device_id)
                        .filter(|name| name.starts_with(prefix(plan.mode)) || is_numbered(name))
                        .map_or_else(
                            || {
                                let label = (index + 1).to_string();
                                curve_name(config, plan.mode, &label, from_answer(profile))
                            },
                            str::to_owned,
                        )
                })
                .collect();
            let applied = apply_as(config, profile, plan.mode, &names);
            applied.fans == config.fans
                && applied.fan_curves == config.fan_curves
                && same_pumps(&applied, config)
        })
        .map(|plan| plan.mode)
}

/// Whether a calibrated group now has a different number of fans. A group
/// that is merely offline does not make the profile stale.
pub fn is_stale(profile: &CoolingProfile, devices: &[DeviceInfo]) -> bool {
    profile.groups.iter().any(|group| {
        devices
            .iter()
            .find(|device| device.device_id == group.device_id)
            .is_some_and(|device| {
                device
                    .fan_count
                    .is_some_and(|count| count != group.fan_count)
            })
    })
}

#[cfg(test)]
pub(crate) mod testkit {
    use lianli_shared::sensors::{NvidiaMetric, SensorSource};
    use lianli_shared::tuning::*;
    use std::collections::BTreeMap;

    fn group(device_id: &str, fan_count: u8) -> GroupProfile {
        GroupProfile {
            device_id: device_id.into(),
            name: "UNI FAN TL Wireless".into(),
            fan_count,
            min_percent: 11,
            chosen_min: None,
            stalls_at: None,
            steps: Vec::new(),
            hum_bands: Vec::new(),
            loudness: LoudnessSource::Estimated,
        }
    }

    fn curves(offset: f32) -> Vec<GroupSetting> {
        vec![
            GroupSetting::Curve {
                sensor: TempSensor::Liquid,
                points: vec![(30.0, 20.0 + offset), (45.0, 100.0)],
            },
            GroupSetting::Curve {
                sensor: TempSensor::Gpu,
                points: vec![(45.0, 25.0 + offset), (80.0, 100.0)],
            },
            GroupSetting::Untouched,
        ]
    }

    pub fn profile() -> CoolingProfile {
        let mode = |mode, groups| ModePlan {
            mode,
            groups,
            pump: None,
            predictions: Vec::new(),
            response: None,
            response_figures: None,
            group_responses: Vec::new(),
            pump_response: None,
            also: Vec::new(),
        };
        CoolingProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            created_unix: 1_798_000_000,
            depth: TuningDepth::Quick,
            groups: vec![
                group("wireless:aa", 2),
                group("wireless:bb", 3),
                group("wireless:cc", 3),
            ],
            sources: BTreeMap::from([
                (
                    TempSensor::Liquid,
                    SensorSource::WirelessCoolant {
                        device_id: "hydroshift:1".into(),
                    },
                ),
                (
                    TempSensor::Gpu,
                    SensorSource::NvidiaGpu {
                        gpu_index: 0,
                        metric: NvidiaMetric::Temp,
                    },
                ),
            ]),
            cpu_side: Some(TempSensor::Liquid),
            cpu_gap: None,
            loop_from_pauses: false,
            cpu_limit: None,
            gaming_cpu_gap: None,
            cpu_load_threads: 16,
            baseline: BTreeMap::new(),
            floor_power: 1.0,
            exponent: 0.8,
            idle_fraction: BTreeMap::new(),
            heat_watts: Default::default(),
            fits: Vec::new(),
            points: Vec::new(),
            modes: vec![
                mode(CoolingMode::Quiet, curves(0.0)),
                mode(CoolingMode::Normal, curves(10.0)),
                mode(CoolingMode::Performance, curves(30.0)),
                mode(
                    CoolingMode::Full,
                    vec![
                        GroupSetting::Constant { percent: 100 },
                        GroupSetting::Constant { percent: 100 },
                        GroupSetting::Untouched,
                    ],
                ),
            ],
            findings: Vec::new(),
            pump: None,
            room_drift: None,
            part_load: None,
            burst: None,
            sound: None,
            loads: Vec::new(),
            helps: Vec::new(),
            checks: Vec::new(),
            part_sources: BTreeMap::new(),
            part_dates: BTreeMap::new(),
            imported: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::profile;
    use super::*;
    use lianli_shared::aio::AioConfig;
    use lianli_shared::config::AppConfig;
    use lianli_shared::fan::{FanConfig, FanCurve, FanGroup, FanSpeed};
    use lianli_shared::fan_response::{CurveResponse, ResponsePreset};
    use lianli_shared::sensors::SensorSource;
    use lianli_shared::tuning::{CoolingMode, TempSensor};

    fn apply(config: &AppConfig, profile: &CoolingProfile, mode: CoolingMode) -> AppConfig {
        apply_mode(
            config,
            profile,
            mode,
            &["Rear", "Bottom", "Side"].map(String::from),
        )
    }

    fn group<'a>(config: &'a AppConfig, id: &str) -> &'a FanGroup {
        config
            .fans
            .as_ref()
            .unwrap()
            .speeds
            .iter()
            .find(|group| group.device_id.as_deref() == Some(id))
            .unwrap()
    }

    fn user_config() -> AppConfig {
        let mut config = AppConfig::default();
        config.fan_curves.push(FanCurve {
            name: "My curve".into(),
            temp_source: Some(SensorSource::CpuUsage),
            temp_command: String::new(),
            curve: vec![(30.0, 30.0), (80.0, 100.0)],
            response: None,
            also: Vec::new(),
            from_mode: false,
        });
        config.fans = Some(FanConfig {
            speeds: vec![
                FanGroup {
                    device_id: Some("wireless:aa".into()),
                    temp_source: None,
                    speeds: [
                        FanSpeed::Constant(128),
                        FanSpeed::Constant(128),
                        FanSpeed::Constant(0),
                        FanSpeed::Constant(77),
                    ],
                },
                FanGroup {
                    device_id: Some("other".into()),
                    temp_source: None,
                    speeds: std::array::from_fn(|_| FanSpeed::Curve("My curve".into())),
                },
                FanGroup {
                    device_id: Some("wireless:cc".into()),
                    temp_source: None,
                    speeds: std::array::from_fn(|_| FanSpeed::Constant(90)),
                },
            ],
            ..FanConfig::default()
        });
        config
            .aio
            .insert("hydroshift:1".into(), AioConfig::default());
        config
    }

    #[test]
    fn apply_writes_curves_and_assignments() {
        let applied = apply(&AppConfig::default(), &profile(), CoolingMode::Quiet);
        let names: Vec<&str> = applied
            .fan_curves
            .iter()
            .map(|curve| curve.name.as_str())
            .collect();
        assert_eq!(names, vec!["Quiet: Rear", "Quiet: Bottom"]);
        assert_eq!(
            applied.fan_curves[0].temp_source,
            Some(SensorSource::WirelessCoolant {
                device_id: "hydroshift:1".into()
            })
        );
        assert_eq!(
            applied.fan_curves[0].curve,
            vec![(30.0, 20.0), (45.0, 100.0)]
        );
        let first = group(&applied, "wireless:aa");
        assert_eq!(first.speeds[0], FanSpeed::Curve("Quiet: Rear".into()));
        assert_eq!(first.speeds[1], FanSpeed::Curve("Quiet: Rear".into()));
        assert_eq!(first.speeds[2], FanSpeed::Constant(0));
        let second = group(&applied, "wireless:bb");
        assert!(second.speeds[..3]
            .iter()
            .all(|speed| *speed == FanSpeed::Curve("Quiet: Bottom".into())));
    }

    #[test]
    fn a_mode_saved_before_responses_existed_writes_its_starting_response_with_each_curve() {
        for (mode, start) in [
            (CoolingMode::Quiet, ResponsePreset::Smooth),
            (CoolingMode::Performance, ResponsePreset::Fast),
        ] {
            let applied = apply(&AppConfig::default(), &profile(), mode);
            assert_eq!(applied.fan_curves.len(), 2);
            assert!(applied
                .fan_curves
                .iter()
                .all(|curve| curve.response == Some(start.response())));
        }
    }

    #[test]
    fn a_cpu_curve_is_written_with_the_response_tuned_for_its_mode() {
        let tuned = CurveResponse {
            rise_seconds: 30.0,
            guard_celsius: Some(87.25),
            ..ResponsePreset::Smooth.response()
        };
        let mut profile = profile();
        profile
            .sources
            .insert(TempSensor::Cpu, SensorSource::CpuUsage);
        profile.cpu_limit = Some(85.25);
        let quiet = &mut profile.modes[0];
        quiet.response = Some(tuned);
        quiet.groups[0] = GroupSetting::Curve {
            sensor: TempSensor::Cpu,
            points: vec![(40.0, 20.0), (90.0, 100.0)],
        };

        let applied = apply(&AppConfig::default(), &profile, CoolingMode::Quiet);

        let response = |name: &str| {
            let curve = applied.fan_curves.iter().find(|curve| curve.name == name);
            curve.unwrap().response
        };
        assert_eq!(response("Quiet: Rear"), Some(tuned));
        assert_eq!(
            response("Quiet: Bottom"),
            Some(ResponsePreset::Smooth.response())
        );
    }

    #[test]
    fn imported_modes_stand_in_for_the_built_ones_and_bring_their_own_responses() {
        use lianli_shared::tuning::ImportedSet;
        let mut profile = profile();
        let mut gaming = profile.modes[1].clone();
        gaming.mode = CoolingMode::Gaming;
        let own = ResponsePreset::Fast.response();
        gaming.group_responses = vec![Some(own), None, None];
        profile.imported = Some(ImportedSet {
            modes: vec![gaming],
            ..ImportedSet::default()
        });

        let mut config = user_config();
        config.fans.as_mut().unwrap().speeds[0].temp_source = Some(SensorSource::CpuUsage);
        let applied = apply(&config, &profile, CoolingMode::Gaming);
        let curve = |name: &str| {
            let found = applied.fan_curves.iter().find(|curve| curve.name == name);
            found.unwrap().clone()
        };
        assert_eq!(curve("Gaming: Rear (AI)").response, Some(own));
        assert_eq!(
            curve("Gaming: Bottom (AI)").response,
            Some(ResponsePreset::Balanced.response())
        );
        assert_eq!(group(&applied, "wireless:aa").temp_source, None);
        assert_eq!(active_mode(&applied, &profile), Some(CoolingMode::Gaming));
        // A built mode is not on offer while an answer's modes are.
        let quiet = apply(&config, &profile, CoolingMode::Quiet);
        assert_eq!(quiet.fan_curves, config.fan_curves);
        assert_eq!(quiet.fans, config.fans);
    }

    #[test]
    fn a_mode_saved_before_the_protection_floor_is_raised_to_it_when_applied() {
        let mut profile = profile();
        profile
            .sources
            .insert(TempSensor::Cpu, SensorSource::CpuUsage);
        profile.modes[0].groups[0] = GroupSetting::Curve {
            sensor: TempSensor::Cpu,
            points: vec![(44.6, 11.0), (86.2, 11.0), (90.0, 100.0)],
        };
        let applied = apply(&AppConfig::default(), &profile, CoolingMode::Quiet);
        let curve = &applied.fan_curves[0].curve;
        assert!(lianli_shared::fan::interpolate_curve(curve, 80.0) >= 59.9);
        assert_eq!(active_mode(&applied, &profile), Some(CoolingMode::Quiet));
    }

    #[test]
    fn a_mode_sets_the_tested_pump_and_a_changed_pump_curve_leaves_the_mode() {
        use lianli_shared::tuning::PumpProfile;
        let mut profile = profile();
        profile.pump = Some(PumpProfile {
            device_id: "hydroshift:1".into(),
            min_rpm: 2200,
            max_rpm: 3800,
            costs: Vec::new(),
            idle_cost: None,
            whine: Vec::new(),
            unheard_up_to: None,
        });
        let points = vec![(30.0, 0.0), (38.0, 40.0), (45.0, 100.0)];
        profile.modes[0].pump = Some(GroupSetting::Curve {
            sensor: TempSensor::Liquid,
            points: points.clone(),
        });
        profile.modes[3].pump = Some(GroupSetting::Constant { percent: 100 });
        let set_to = |speed: FanSpeed| {
            let mut config = user_config();
            config.aio.get_mut("hydroshift:1").unwrap().pump_speed = speed;
            config
        };
        let config = set_to(FanSpeed::Constant(128));

        let mut quiet = apply(&config, &profile, CoolingMode::Quiet);
        let pump = &quiet.aio["hydroshift:1"];
        assert!(pump.pump_speed.is_pump_curve());
        let curve = pump.pump_curve.as_ref().unwrap();
        assert_eq!(curve.curve, points);
        assert_eq!(
            curve.temp_source.as_ref(),
            profile.sources.get(&TempSensor::Liquid)
        );
        assert_eq!(curve.response, Some(ResponsePreset::Smooth.response()));
        assert_eq!(active_mode(&quiet, &profile), Some(CoolingMode::Quiet));

        let full = apply(&quiet, &profile, CoolingMode::Full);
        assert_eq!(full.aio["hydroshift:1"].pump_speed, FanSpeed::Constant(255));
        assert_eq!(active_mode(&full, &profile), Some(CoolingMode::Full));
        // Normal says nothing about the pump, so it keeps what it had.
        let normal = apply(&full, &profile, CoolingMode::Normal);
        assert_eq!(
            normal.aio["hydroshift:1"].pump_speed,
            FanSpeed::Constant(255)
        );

        let own = &mut quiet.aio.get_mut("hydroshift:1").unwrap().pump_curve;
        own.as_mut().unwrap().curve[0].1 = 20.0;
        assert_eq!(active_mode(&quiet, &profile), None);

        let synced = set_to(FanSpeed::Curve("__mb_sync__".into()));
        let applied = apply(&synced, &profile, CoolingMode::Quiet);
        assert!(applied.aio["hydroshift:1"].pump_speed.is_mb_sync());
    }

    #[test]
    fn apply_preserves_everything_else() {
        let before = user_config();
        let applied = apply(&before, &profile(), CoolingMode::Normal);
        let json = |value: &dyn erased::Json| value.json();
        assert_eq!(
            json(group(&applied, "other")),
            json(group(&before, "other"))
        );
        assert_eq!(
            json(group(&applied, "wireless:cc")),
            json(group(&before, "wireless:cc")),
            "an untouched group must stay as the user has it"
        );
        assert_eq!(json(&applied.fan_curves[0]), json(&before.fan_curves[0]));
        assert_eq!(json(&applied.aio), json(&before.aio));
        assert_eq!(
            group(&applied, "wireless:aa").speeds[3],
            FanSpeed::Constant(77)
        );
        assert_eq!(
            applied.fans.as_ref().unwrap().hysteresis_pwm,
            before.fans.as_ref().unwrap().hysteresis_pwm
        );
    }

    mod erased {
        pub trait Json {
            fn json(&self) -> String;
        }
        impl<T: serde::Serialize> Json for T {
            fn json(&self) -> String {
                serde_json::to_string(self).unwrap()
            }
        }
    }

    #[test]
    fn taking_over_a_group_clears_device_mode_from_its_hidden_slots() {
        let mut config = user_config();
        let fans = config.fans.as_mut().unwrap();
        fans.speeds[0].speeds = std::array::from_fn(|_| FanSpeed::Curve("off".into()));
        fans.speeds[1].speeds = std::array::from_fn(|_| FanSpeed::Curve("__mb_sync__".into()));
        let applied = apply(&config, &profile(), CoolingMode::Quiet);
        let taken = group(&applied, "wireless:aa");
        assert_eq!(taken.speeds[0], FanSpeed::Curve("Quiet: Rear".into()));
        assert!(
            taken.speeds.iter().all(|speed| !speed.is_off()),
            "a leftover Device slot would make the fan controller skip the whole group: {taken:?}"
        );
        assert_eq!(taken.speeds[3], FanSpeed::Constant(0));
        assert_eq!(
            json_of(group(&applied, "other")),
            json_of(group(&config, "other")),
            "a group the profile does not cover keeps its motherboard sync"
        );
        assert_eq!(active_mode(&applied, &profile()), Some(CoolingMode::Quiet));
    }

    fn json_of<T: serde::Serialize>(value: &T) -> String {
        serde_json::to_string(value).unwrap()
    }

    #[test]
    fn full_mode_is_constant_255_and_drops_unused_tuned_curves() {
        let quiet = apply(&user_config(), &profile(), CoolingMode::Quiet);
        let full = apply(&quiet, &profile(), CoolingMode::Full);
        let first = group(&full, "wireless:aa");
        assert_eq!(first.speeds[0], FanSpeed::Constant(255));
        assert_eq!(first.speeds[1], FanSpeed::Constant(255));
        assert_eq!(first.speeds[3], FanSpeed::Constant(77));
        let names: Vec<&str> = full
            .fan_curves
            .iter()
            .map(|curve| curve.name.as_str())
            .collect();
        assert_eq!(names, vec!["My curve"]);
    }

    #[test]
    fn curves_take_the_name_of_the_mode_and_the_group() {
        let names = |config: &AppConfig| -> Vec<String> {
            config
                .fan_curves
                .iter()
                .map(|curve| curve.name.clone())
                .collect()
        };
        let mut before = user_config();
        before.fan_curves.push(FanCurve {
            name: "Tuned 2".into(),
            ..before.fan_curves[0].clone()
        });
        let mut own = before.fan_curves[0].clone();
        own.name = "Quiet: for the evening".into();
        before.fan_curves.push(own);
        let quiet = apply(&before, &profile(), CoolingMode::Quiet);
        let mine = "Quiet: for the evening";
        assert_eq!(
            names(&quiet),
            ["My curve", mine, "Quiet: Rear", "Quiet: Bottom"]
        );
        let balanced = apply(&quiet, &profile(), CoolingMode::Normal);
        assert_eq!(
            names(&balanced),
            ["My curve", mine, "Balanced: Rear", "Balanced: Bottom"],
            "a curve the user made stays, whatever it is called"
        );
    }

    #[test]
    fn a_mode_brings_its_further_temperatures_where_their_sensors_are_known() {
        use lianli_shared::tuning::PlanLeg;
        let mut profile = profile();
        let leg = |follows| PlanLeg {
            follows,
            points: vec![(50.0, 11.0), (60.0, 100.0)],
        };
        profile.modes[0].also = vec![
            vec![
                leg(LegSource::Part("MOS".into())),
                leg(LegSource::Part("A drive that is gone".into())),
                leg(LegSource::Sensor(TempSensor::Gpu)),
            ],
            Vec::new(),
        ];
        let board = SensorSource::CpuUsage;
        profile.part_sources = [("MOS".to_string(), board.clone())].into();
        let applied = apply(&user_config(), &profile, CoolingMode::Quiet);
        let rear = applied
            .fan_curves
            .iter()
            .find(|curve| curve.name == "Quiet: Rear")
            .unwrap();
        let found: Vec<(&SensorSource, bool)> = rear
            .also
            .iter()
            .map(|leg| (&leg.source, leg.required))
            .collect();
        let gpu = &profile.sources[&TempSensor::Gpu];
        assert_eq!(found, [(&board, false), (gpu, true)]);
        assert_eq!(active_mode(&applied, &profile), Some(CoolingMode::Quiet));
    }

    #[test]
    fn a_curve_the_user_made_is_neither_removed_nor_overwritten() {
        let mut before = user_config();
        let mut own = before.fan_curves[0].clone();
        own.name = "Quiet: Rear".into();
        own.curve = vec![(30.0, 33.0), (70.0, 77.0)];
        before.fan_curves.push(own.clone());
        let mut night = own.clone();
        night.name = "Quiet: night".into();
        before.fan_curves.push(night.clone());
        let fans = before.fans.as_mut().unwrap();
        fans.speeds[0].speeds[0] = FanSpeed::Curve(night.name.clone());
        let quiet = apply(&before, &profile(), CoolingMode::Quiet);
        assert_eq!(active_mode(&quiet, &profile()), Some(CoolingMode::Quiet));
        let balanced = apply(&quiet, &profile(), CoolingMode::Normal);
        for config in [&quiet, &balanced] {
            assert!(config.fan_curves.contains(&own));
            assert!(config.fan_curves.contains(&night));
        }
        assert!(quiet
            .fan_curves
            .iter()
            .any(|curve| curve.name == "Quiet: Rear 2"));
        assert!(!balanced
            .fan_curves
            .iter()
            .any(|curve| curve.name == "Quiet: Rear 2"));
    }

    #[test]
    fn a_group_renamed_later_does_not_end_the_mode() {
        let labels = ["Back", "Floor", "Side"].map(String::from);
        let config = apply_mode(&user_config(), &profile(), CoolingMode::Quiet, &labels);
        assert_eq!(active_mode(&config, &profile()), Some(CoolingMode::Quiet));
    }

    #[test]
    fn active_mode_found_then_lost() {
        let mut config = apply(&user_config(), &profile(), CoolingMode::Quiet);
        assert_eq!(active_mode(&config, &profile()), Some(CoolingMode::Quiet));
        let normal = apply(&config, &profile(), CoolingMode::Normal);
        assert_eq!(active_mode(&normal, &profile()), Some(CoolingMode::Normal));
        config
            .fan_curves
            .iter_mut()
            .find(|curve| curve.name == "Quiet: Rear")
            .unwrap()
            .curve[0]
            .1 = 55.0;
        assert_eq!(active_mode(&config, &profile()), None);
        assert_eq!(active_mode(&user_config(), &profile()), None);
    }

    #[test]
    fn reapplying_replaces_managed_curves_without_duplicates() {
        let once = apply(&user_config(), &profile(), CoolingMode::Quiet);
        let twice = apply(&once, &profile(), CoolingMode::Performance);
        assert_eq!(twice.fan_curves.len(), 3);
        let tuned = twice
            .fan_curves
            .iter()
            .find(|curve| curve.name == "Performance: Rear")
            .unwrap();
        assert_eq!(tuned.curve[0], (30.0, 50.0));
        assert_eq!(
            apply(&twice, &profile(), CoolingMode::Performance).fan_curves,
            twice.fan_curves
        );
    }

    #[test]
    fn stale_only_on_fan_count_change() {
        let device = |id: &str, fan_count: u8| -> lianli_shared::ipc::DeviceInfo {
            serde_json::from_value(serde_json::json!({
                "device_id": id, "family": "Tlv2Led", "name": "UNI FAN TL Wireless", "has_lcd": false,
                "has_fan": true, "has_pump": false, "has_rgb": true, "mb_sync_support": false,
                "fan_count": fan_count
            }))
            .unwrap()
        };
        let profile = profile();
        assert!(!is_stale(&profile, &[]));
        assert!(!is_stale(
            &profile,
            &[device("wireless:aa", 2), device("wireless:bb", 3)]
        ));
        assert!(is_stale(&profile, &[device("wireless:aa", 3)]));
    }
}
