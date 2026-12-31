use crate::curves::group_effect;
use crate::limits::{
    soft_limit, COOLS_WORSE_PERCENT, CPU_LIMIT_BAND, PUMP_NOTHING_MEASURABLE, RAMP_LOUD_DB,
};
use crate::loudness::{slowest_worth_running, unheard_up_to};
use crate::optimize::{predict_at, predict_with_pump, Plant};
use crate::profile::{MicRejection, PhaseNote, RunRecord, DRIFT_CORRECTABLE};
use crate::sound_map::quiet_ramp;
use crate::sweep::slow_fans;
use crate::thermal::feature;
use lianli_shared::tuning::{
    CoolingFinding, CoolingProfile, GroupProfile, GroupSetting, HeatSource, ModePlan, PartSound,
    Quantity, TempSensor, TuningPart,
};
use lianli_shared::ui_message::UiMessage;

const EFFECT_THRESHOLD: f32 = 1.0;
const LITTLE_GAIN_DEGREES: f32 = 0.5;
const LITTLE_GAIN_FROM_PERCENT: u8 = 45;
const LOW_CONFIDENCE_DEGREES: f32 = 2.0;
const ROOM_DRIFT_WORTH_SAYING: f32 = 1.0;
const PART_LOAD_WORTH_SAYING: f32 = 0.15;
const LOUDEST_BY_DB: f32 = 2.0;
const FAN_LOUDER_DB: f32 = 4.0;
const FAN_TONE_DB: f32 = 12.0;
/// Fans of a group that all got to full speed turn at least this alike.
const SAME_SPEED: f32 = 0.85;
const SAME_ORDER: f32 = 0.03;
/// Unsure sound measurements are worth a word once they are more than one in
/// this many.
const UNSURE_ONE_IN: usize = 5;

fn finding(
    code: &str,
    message: String,
    ui: UiMessage,
    group: Option<&GroupProfile>,
) -> CoolingFinding {
    CoolingFinding {
        code: code.into(),
        message,
        ui,
        device_id: group.map(|group| group.device_id.clone()),
        part: None,
    }
}

/// The part of the test that a finding comes from. What was heard counts as
/// the Sound part's wherever something listened by itself.
fn part_of(code: &str, record: &RunRecord, heard: bool) -> TuningPart {
    let fans = if record.fans_together {
        TuningPart::Quick
    } else {
        TuningPart::FansCpu
    };
    match code {
        "coolsWorse" | "coolsTheSame" | "hotSinceFullTest" | "fanDead" | "quickOnly" => {
            TuningPart::Quick
        }
        "gpuLoadUnsteady" | "ineffectiveGroup" => TuningPart::Game,
        "humBand" | "inaudibleBelow" | "inaudibleChosen" | "inaudibleKept" if heard => {
            TuningPart::Sound
        }
        _ if code.starts_with("sound") => TuningPart::Sound,
        _ if code.starts_with("pump") => TuningPart::Pump,
        _ => fans,
    }
}

fn key(code: &str) -> UiMessage {
    UiMessage::new(format!("daemon.tuning.finding.{code}"))
}

fn sensor_name(sensor: TempSensor) -> &'static str {
    match sensor {
        TempSensor::Cpu => "CPU",
        TempSensor::Liquid => "liquid",
        TempSensor::Gpu => "GPU",
    }
}

fn sensor_key(sensor: TempSensor) -> &'static str {
    match sensor {
        TempSensor::Cpu => "cpu",
        TempSensor::Liquid => "liquid",
        TempSensor::Gpu => "gpu",
    }
}

fn pump_findings(
    record: &RunRecord,
    profile: &CoolingProfile,
    plant: &Plant,
) -> Vec<CoolingFinding> {
    let mut list = Vec::new();
    let Some(pump) = &profile.pump else {
        // A run with a sound CPU step and no pump points only held the pump.
        let cpu_ran = record
            .points
            .iter()
            .any(|point| point.source == Some(HeatSource::Cpu));
        if record.phase_notes.contains(&PhaseNote::PumpNotFollowing) {
            list.push(finding(
                "pumpSkippedNotFollowing",
                "The pump did not reach full speed when asked to, so it was left as it is and not tuned".into(),
                key("pumpSkippedNotFollowing"),
                None,
            ));
        } else if record.pump.is_some() && !cpu_ran {
            list.push(finding(
                "pumpSkippedNoCpuStep",
                "The CPU step gave no usable result, so the pump was not tuned".into(),
                key("pumpSkippedNoCpuStep"),
                None,
            ));
        }
        return list;
    };
    for barred in pump.costs.iter().filter(|cost| cost.limit_reached) {
        let percent = barred.percent;
        list.push(finding(
            "pumpLimit",
            format!("With the pump at {percent}% of its range a temperature limit was reached under full load, so no mode runs the pump that slowly under load"),
            key("pumpLimit").param("percent", percent.to_string()),
            None,
        ));
    }
    let full: Vec<u8> = vec![100; plant.groups.len()];
    let at = |percent: f32| predict_with_pump(plant, (1.0, 0.0), &full, percent);
    let (slow, fast) = (at(0.0), at(100.0));
    let degrees = slow.temp_cost - fast.temp_cost;
    let power = slow.lost_power_percent - fast.lost_power_percent;
    let idle = pump.idle_cost.unwrap_or(0.0);
    if degrees + power < PUMP_NOTHING_MEASURABLE && idle < PUMP_NOTHING_MEASURABLE {
        // Where a slow pump is no quieter either, no mode runs it that slow.
        if pump.unheard_up_to.is_none() {
            list.push(finding(
                "pumpFree",
                "Slowing the pump to its minimum costs nothing measurable, so every mode but Full runs it slow".into(),
                key("pumpFree"),
                None,
            ));
        }
    } else if plant.cpu_limit.is_some() && power >= PUMP_NOTHING_MEASURABLE {
        list.push(finding(
            "pumpTunedPower",
            format!("Slowing the pump to its minimum costs the CPU about {power:.0}% of its power at full load. Each mode runs the pump as slowly as it allows itself"),
            key("pumpTunedPower").param("percent", format!("{power:.0}")),
            None,
        ));
    } else {
        list.push(finding(
            "pumpTunedDegrees",
            format!("Slowing the pump to its minimum costs about {degrees:.0} °C at full load. Each mode runs the pump as slowly as it allows itself"),
            key("pumpTunedDegrees").param("celsius", format!("{degrees:.0}")),
            None,
        ));
    }
    list
}

/// Which groups the board and the drives depend on, one finding per group.
fn part_findings(profile: &CoolingProfile, plant: &Plant, list: &mut Vec<CoolingFinding>) {
    for (index, group) in profile.groups.iter().enumerate() {
        let theirs: Vec<_> = profile
            .helps
            .iter()
            .filter(|help| help.most && help.device_id == group.device_id)
            .collect();
        let Some(strongest) = theirs.first() else {
            continue;
        };
        let parts: Vec<&str> = theirs.iter().map(|help| help.part.as_str()).collect();
        let parts = parts.join(", ");
        let (side, card) = group_effect(plant, index);
        let slowed = feature(plant.rpm_ratio(index, 30));
        let slowest = feature(plant.rpm_ratio(index, group.min_percent)).max(f32::EPSILON);
        let mostly = strongest.degrees > (side.max(card) * slowed / slowest) + 1.0;
        let (code, english) = if mostly {
            (
                "partsMostly",
                format!(
                    "{} cools other parts more than the CPU: {parts}. Up to {:.0} °C warmer with these fans slow. Every mode lets them answer to those parts too",
                    group.name, strongest.degrees
                ),
            )
        } else {
            (
                "partsToo",
                format!(
                    "{} also cools: {parts}. Up to {:.0} °C warmer with these fans slow. Every mode lets them answer to those parts too",
                    group.name, strongest.degrees
                ),
            )
        };
        list.push(finding(
            code,
            english,
            key(code)
                .param("group", &group.name)
                .param("parts", parts)
                .param("celsius", format!("{:.0}", strongest.degrees)),
            Some(group),
        ));
    }
}

fn sound_findings(profile: &CoolingProfile, list: &mut Vec<CoolingFinding>) {
    let Some(sound) = &profile.sound else {
        return;
    };
    let at_full = |part: &PartSound| {
        part.steps
            .iter()
            .find(|step| step.percent == 100 && !step.unsure)
            .copied()
    };
    let known = |device_id: &str| {
        profile
            .groups
            .iter()
            .find(|group| group.device_id == device_id)
    };

    let mut parts: Vec<(Option<&GroupProfile>, f32)> = sound
        .groups
        .iter()
        .filter_map(|group| Some((known(&group.device_id), at_full(&group.whole)?.added_db)))
        .filter(|(group, _)| group.is_some())
        .collect();
    if let Some(step) = sound.pump.as_ref().and_then(at_full) {
        parts.push((None, step.added_db));
    }
    parts.sort_by(|a, b| b.1.total_cmp(&a.1));
    if let [(loudest, added), (_, next), ..] = parts[..] {
        if added - next >= LOUDEST_BY_DB {
            let (code, name) = match loudest {
                Some(group) => ("soundLoudestGroup", group.name.as_str()),
                None => ("soundLoudestPump", "The pump"),
            };
            let mut ui = key(code).param("db", format!("{added:.0}"));
            if let Some(group) = loudest {
                ui = ui.param("group", &group.name);
            }
            list.push(finding(
                code,
                format!("{name} is the loudest part at full speed: it makes the PC {added:.0} dB louder than at its slowest"),
                ui,
                loudest,
            ));
        }
    }

    for group in &sound.groups {
        let Some(owner) = known(&group.device_id) else {
            continue;
        };
        // A fan that was slow to follow, or to say so, sounds unlike the
        // others for no fault of its own.
        let full: Option<Vec<u16>> = group
            .fans
            .iter()
            .map(|fan| at_full(fan).map(|step| step.rpm))
            .collect();
        let alike = full.is_some_and(|rpm| {
            let slowest = rpm.iter().copied().min().map_or(0.0, f32::from);
            let fastest = rpm.iter().copied().max().map_or(0.0, f32::from);
            slowest >= SAME_SPEED * fastest
        });
        for (index, _) in group.fans.iter().enumerate().filter(|(_, fan)| fan.unheard) {
            let number = index + 1;
            list.push(finding(
                "soundFanUnheard",
                format!(
                    "Fan {number} of {} never reported its full speed while it ran alone, so nothing is said about how it sounds. Run the Sound part again to hear it",
                    owner.name
                ),
                key("soundFanUnheard")
                    .param("fan", number)
                    .param("group", &owner.name),
                Some(owner),
            ));
        }
        for (index, fan) in group.fans.iter().enumerate().filter(|_| alike) {
            let number = index + 1;
            let others = || {
                group
                    .fans
                    .iter()
                    .enumerate()
                    .filter(move |(other, _)| *other != index)
                    .map(|(_, other)| other)
            };
            let twins: Vec<f32> = others()
                .filter_map(at_full)
                .map(|step| step.added_db)
                .collect();
            let loudest_twin = twins.iter().copied().reduce(f32::max);
            if let Some((own, twin)) = at_full(fan).zip(loudest_twin) {
                let by = own.added_db - twin;
                if by >= FAN_LOUDER_DB {
                    list.push(finding(
                        "soundFanLouder",
                        format!(
                            "Fan {number} of {} sounds {by:.0} dB louder than the others in its group. It may be nearest to the microphone, or worn",
                            owner.name
                        ),
                        key("soundFanLouder")
                            .param("fan", number)
                            .param("group", &owner.name)
                            .param("db", format!("{by:.0}")),
                        Some(owner),
                    ));
                }
            }
            let own = fan.tones.iter().find(|tone| {
                tone.prominence_db >= FAN_TONE_DB
                    && others().next().is_some()
                    && !others().any(|other| {
                        other
                            .tones
                            .iter()
                            .any(|twin| (twin.per_turn / tone.per_turn - 1.0).abs() < SAME_ORDER)
                    })
            });
            if let Some(tone) = own {
                list.push(finding(
                    "soundFanTone",
                    format!(
                        "Fan {number} of {} makes a tone the others do not, near {:.0} Hz at full speed. That can be a worn bearing or something touching it",
                        owner.name, tone.hz
                    ),
                    key("soundFanTone")
                        .param("fan", number)
                        .param("group", &owner.name)
                        .param("hz", format!("{:.0}", tone.hz)),
                    Some(owner),
                ));
            }
        }
    }

    for group in &profile.groups {
        let theirs = || {
            sound
                .ramps
                .iter()
                .filter(|ramp| ramp.device_id == group.device_id)
        };
        let Some(jump) = theirs()
            .find(|ramp| ramp.percent_per_second.is_none() && ramp.louder_db >= RAMP_LOUD_DB)
        else {
            continue;
        };
        let louder = format!("{:.0}", jump.louder_db);
        let (code, english) = if quiet_ramp(sound, &group.device_id).is_some() {
            (
                "rampFixed",
                format!("{} gets {louder} dB louder than its final speed for a moment when it speeds up at once. Speeding up more slowly avoids it, so Quiet and Balanced do", group.name),
            )
        } else {
            (
                "rampAlways",
                format!("{} gets {louder} dB louder than its final speed for a moment when it speeds up, even slowly", group.name),
            )
        };
        list.push(finding(
            code,
            english,
            key(code).param("group", &group.name).param("db", louder),
            Some(group),
        ));
    }

    for clash in &sound.clashes {
        let names: Vec<&str> = clash
            .device_ids
            .iter()
            .filter_map(|id| {
                let mut groups = profile.groups.iter();
                groups.find(|group| group.device_id == *id)
            })
            .map(|group| group.name.as_str())
            .collect();
        let (low, high) = (clash.low_percent, clash.high_percent);
        let louder = format!("{:.0}", clash.louder_db);
        let range = |message: UiMessage| {
            message
                .param("low", low)
                .param("high", high)
                .param("db", &louder)
        };
        match names[..] {
            [first, second] if !clash.pump => list.push(finding(
                if clash.kept_apart { "soundAmplifiedKept" } else { "soundAmplified" },
                format!(
                    "{first} and {second} amplify each other between {low}% and {high}%: together they are {louder} dB louder than their noises add up to{}",
                    if clash.kept_apart { ". Quiet and Balanced keep them at different speeds there" } else { "" }
                ),
                range(
                    key(if clash.kept_apart { "soundAmplifiedKept" } else { "soundAmplified" })
                        .param("first", first)
                        .param("second", second)
                        .param("firstId", &clash.device_ids[0])
                        .param("secondId", &clash.device_ids[1]),
                ),
                None,
            )),
            _ => list.push(finding(
                "soundAmplifiedPump",
                format!("The fans and the pump amplify each other while the fans run between {low}% and {high}%: together they are {louder} dB louder than their noises add up to"),
                range(key("soundAmplifiedPump")),
                None,
            )),
        }
    }

    if sound.card_skipped {
        list.push(finding(
            "soundCardSkipped",
            "The graphics card was warm or busy, so its fans were not listened to. Run the Sound part again when it is cool and idle".into(),
            key("soundCardSkipped"),
            None,
        ));
    }
    let card = sound.card.as_ref().and_then(|card| {
        let sure = card.steps.iter().filter(|step| !step.unsure);
        let slowest = sure.clone().min_by_key(|step| step.percent)?;
        let full = sure.max_by_key(|step| step.percent)?;
        Some((slowest, full))
    });
    if let Some((slowest, full)) = card {
        list.push(finding(
            "soundCard",
            format!("The graphics card's fans make the PC {:.0} dB louder at {}% and {:.0} dB at full speed", slowest.added_db, slowest.percent, full.added_db),
            key("soundCard")
                .param("db", format!("{:.0}", slowest.added_db))
                .param("percent", slowest.percent)
                .param("full", format!("{:.0}", full.added_db)),
            None,
        ));
    }

    if let Some(percent) = profile.pump.as_ref().and_then(|pump| pump.unheard_up_to) {
        list.push(finding(
            "soundPumpUnheard",
            format!("The pump cannot be heard up to {percent}% of its range, so no mode slows it below that"),
            key("soundPumpUnheard").param("percent", percent),
            None,
        ));
    }

    let steps = || {
        sound
            .groups
            .iter()
            .flat_map(|group| group.fans.iter().chain([&group.whole]))
            .chain(&sound.pump)
            .flat_map(|part| &part.steps)
    };
    let (unsure, total) = (steps().filter(|step| step.unsure).count(), steps().count());
    if unsure * UNSURE_ONE_IN > total {
        list.push(finding(
            "soundUnsure",
            format!("The room was too noisy or changed during {unsure} of {total} sound measurements. Run the Sound part again when it is quieter"),
            key("soundUnsure")
                .param("count", unsure)
                .param("total", total),
            None,
        ));
    }
}

/// What the measurements show directly. No judgement that needs a history or specs.
pub fn findings(
    record: &RunRecord,
    profile: &CoolingProfile,
    plant: &Plant,
) -> Vec<CoolingFinding> {
    let mut list = Vec::new();

    for note in &record.phase_notes {
        match *note {
            PhaseNote::CpuHalved { probe_c } => list.push(finding(
                "cpuLoadHalved",
                format!("The CPU reached {probe_c:.0} °C with every fan at full speed, so the CPU calibration ran on half the cores"),
                key("cpuLoadHalved").param("celsius", format!("{probe_c:.0}")),
                None,
            )),
            PhaseNote::CpuSkipped { probe_c } => list.push(finding(
                "cpuPhaseSkipped",
                format!("The CPU reached {probe_c:.0} °C at full fan speed even on half the cores, so the CPU calibration was skipped"),
                key("cpuPhaseSkipped").param("celsius", format!("{probe_c:.0}")),
                None,
            )),
            PhaseNote::LimitAtFullSpeed { sensor, celsius, .. } => list.push(finding(
                "limitAtFullSpeed",
                format!("The {} reached {celsius:.0} °C with every fan at full speed, so that part of the calibration ended early", sensor_name(sensor)),
                key("limitAtFullSpeed")
                    .param("sensor", sensor_key(sensor))
                    .param("celsius", format!("{celsius:.0}")),
                None,
            )),
            PhaseNote::GpuUnsteady => list.push(finding(
                "gpuLoadUnsteady",
                "The graphics load was unsteady, so the graphics card results are less reliable".into(),
                key("gpuLoadUnsteady"),
                None,
            )),
            PhaseNote::SinceFullTest { warmer_percent } if warmer_percent >= COOLS_WORSE_PERCENT => {
                list.push(finding(
                    "coolsWorse",
                    format!("The CPU now warms {warmer_percent:.0}% more for the same power than in the full calibration. Look for dust and fans that turn slowly, and if that does not help run the Fans and CPU part again"),
                    key("coolsWorse").param("percent", format!("{warmer_percent:.0}")),
                    None,
                ));
            }
            PhaseNote::SinceFullTest { .. } => list.push(finding(
                "coolsTheSame",
                "The quick calibration found no clear change in cooling since the full calibration".into(),
                key("coolsTheSame"),
                None,
            )),
            PhaseNote::LimitSinceFullTest => list.push(finding(
                "hotSinceFullTest",
                "The quick calibration reached a temperature limit that the full calibration did not at the same fan speeds. Look for dust, stopped fans and a pump that is not running, then run the Fans and CPU part again".into(),
                key("hotSinceFullTest"),
                None,
            )),
            PhaseNote::FanDead { group, fan } => {
                let Some(group) = profile.groups.get(group) else {
                    continue;
                };
                list.push(finding(
                    "fanDead",
                    format!("Fan {} of {} did not turn even at full speed in the quick calibration. Check it and its cable", fan + 1, group.name),
                    key("fanDead")
                        .param("group", &group.name)
                        .param("fan", fan + 1),
                    Some(group),
                ));
            }
            PhaseNote::GpuSkipped | PhaseNote::PumpNotFollowing => {}
        }
    }
    if record.fans_together {
        list.push(finding(
            "quickOnly",
            "These modes come from a quick calibration. It treats all fan groups alike and only estimates where temperatures settle. The full calibration, starting with Fans and CPU, finds what each group does".into(),
            key("quickOnly"),
            None,
        ));
    }

    for point in record.points.iter().filter(|point| point.limit_reached) {
        let nearest = [TempSensor::Cpu, TempSensor::Liquid, TempSensor::Gpu]
            .into_iter()
            .filter_map(|sensor| {
                let value = *point.values.get(&Quantity::from(sensor))?;
                Some((sensor, value, soft_limit(sensor) - value))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2));
        if let Some((sensor, celsius, _)) = nearest {
            list.push(finding(
                "limitReached",
                format!("The {} reached {celsius:.0} °C during the calibration with fans at {:?}%, so no mode runs them that slowly under full load", sensor_name(sensor), point.speeds),
                key("limitReached")
                    .param("sensor", sensor_key(sensor))
                    .param("celsius", format!("{celsius:.0}")),
                None,
            ));
        }
    }

    let slowest: Vec<u8> = plant.groups.iter().map(|group| group.min_percent).collect();
    if let Some(limit) = profile.cpu_limit {
        let lost = predict_at(plant, (1.0, 0.0), &slowest).lost_power_percent;
        list.push(finding(
            "cpuLimited",
            format!("The CPU holds itself at {limit:.0} °C under full load by giving up power, whatever the fans do. Slower fans cost it speed instead of temperature: about {lost:.0}% of its power with the fans at their slowest"),
            key("cpuLimited")
                .param("celsius", format!("{limit:.0}"))
                .param("percent", format!("{lost:.0}")),
            None,
        ));
    }
    let loaded: Vec<f32> = record
        .points
        .iter()
        .filter(|point| point.source == Some(HeatSource::Cpu) && !point.limit_reached)
        .filter_map(|point| point.values.get(&Quantity::Cpu).copied())
        .collect();
    let spread = loaded.iter().copied().fold(f32::MIN, f32::max)
        - loaded.iter().copied().fold(f32::MAX, f32::min);
    let nothing_to_judge_by =
        profile.cpu_side == Some(TempSensor::Cpu) && profile.cpu_limit.is_none();
    if nothing_to_judge_by && loaded.len() >= 3 && spread <= CPU_LIMIT_BAND {
        list.push(finding(
            "loopUnreadable",
            "The CPU stayed at one temperature at every fan speed and this PC reports nothing else to judge its cooling by, so the CPU results say little".into(),
            key("loopUnreadable"),
            None,
        ));
    }
    // The fan points ran at part load to stay under the CPU's limit. One
    // that reached it anyway shows the fans in watts again, which is noise.
    let part_load_at_limit = profile.cpu_limit.filter(|limit| {
        record.points.iter().any(|point| {
            point.source == Some(HeatSource::Cpu)
                && point.load_threads.is_some()
                && point
                    .values
                    .get(&Quantity::Cpu)
                    .is_some_and(|cpu| limit - cpu <= CPU_LIMIT_BAND)
        })
    });
    if let Some(limit) = part_load_at_limit {
        list.push(finding(
            "partLoadLimited",
            format!("Even at part load the CPU reached {limit:.0} °C, where it holds itself back, so what each fan group does could not be measured well. Run the calibration again when the room is cooler"),
            key("partLoadLimited").param("celsius", format!("{limit:.0}")),
            None,
        ));
    }
    if let Some(drift) = profile.room_drift {
        let size = format!("{:.1}", drift.abs());
        let told = if drift.abs() > DRIFT_CORRECTABLE {
            Some((
                "roomUnsteady",
                format!("The same fan speeds read {size} °C apart at the start and the end of the CPU calibration, too much to allow for. The CPU results are less reliable; run the calibration again when the room's temperature is steady"),
            ))
        } else if drift >= ROOM_DRIFT_WORTH_SAYING {
            Some((
                "roomWarmed",
                format!("The PC ran {size} °C warmer at the end of the CPU calibration than at its start at the same fan speeds, as a room warms during a long calibration. The results allow for it"),
            ))
        } else if drift <= -ROOM_DRIFT_WORTH_SAYING {
            Some((
                "roomCooled",
                format!("The PC ran {size} °C cooler at the end of the CPU calibration than at its start at the same fan speeds, as the room cooled. The results allow for it"),
            ))
        } else {
            None
        };
        if let Some((code, message)) = told {
            list.push(finding(
                code,
                message,
                key(code).param("celsius", size),
                None,
            ));
        }
    }
    if let Some(part) = profile.part_load {
        let per_watt = part.rise_share / part.heat_share - 1.0;
        let percent = format!("{:.0}", 100.0 * per_watt.abs());
        let threads = part.threads;
        let told = if per_watt >= PART_LOAD_WORTH_SAYING {
            Some((
                "partLoadHotter",
                format!("With {threads} threads busy the CPU ran {percent}% hotter for each watt than at full load. The predictions for lighter loads use that figure"),
            ))
        } else if per_watt <= -PART_LOAD_WORTH_SAYING {
            Some((
                "partLoadCooler",
                format!("With {threads} threads busy the CPU ran {percent}% cooler for each watt than at full load. The predictions for lighter loads use that figure"),
            ))
        } else {
            None
        };
        if let Some((code, message)) = told {
            list.push(finding(
                code,
                message,
                key(code)
                    .param("threads", threads.to_string())
                    .param("percent", percent),
                None,
            ));
        }
    }
    for limit in &record.board_limits {
        let (sensor, celsius) = (&limit.name, limit.celsius);
        if limit.speeds.iter().all(|speed| *speed == 100) {
            list.push(finding(
                "boardLimitFullSpeed",
                format!("{sensor} reached {celsius:.0} °C under load with every fan at full speed. The fans cannot bring it down; check the airflow around it"),
                key("boardLimitFullSpeed")
                    .param("sensor", sensor.clone())
                    .param("celsius", format!("{celsius:.0}")),
                None,
            ));
        } else {
            let speeds: Vec<String> = limit.speeds.iter().map(u8::to_string).collect();
            let speeds = speeds.join("/");
            list.push(finding(
                "boardLimit",
                format!("{sensor} reached {celsius:.0} °C under load with the fans at {speeds}%, so no mode runs them that slowly under full load"),
                key("boardLimit")
                    .param("sensor", sensor.clone())
                    .param("celsius", format!("{celsius:.0}"))
                    .param("speeds", speeds),
                None,
            ));
        }
    }

    list.extend(pump_findings(record, profile, plant));

    match record.mic_rejected {
        Some(MicRejection::NoDifference) => list.push(finding(
            "microphoneNoDifference",
            "The microphone was not used: full fan speed did not sound clearly louder than a low speed. It may be auto-levelled, too far away, or the room too noisy".into(),
            key("microphoneNoDifference"),
            None,
        )),
        Some(MicRejection::TooNoisy) => list.push(finding(
            "microphoneTooNoisy",
            "The microphone was not used: the room was too noisy or unsteady to measure".into(),
            key("microphoneTooNoisy"),
            None,
        )),
        Some(MicRejection::Unavailable) => list.push(finding(
            "microphoneUnavailable",
            "The microphone was not used: no readings arrived from it".into(),
            key("microphoneUnavailable"),
            None,
        )),
        None => {}
    }

    if record.aio_header_fans {
        list.push(finding(
            "aioHeaderFans",
            "Fans on the liquid cooler's own header are not tuned and may have skewed the results"
                .into(),
            key("aioHeaderFans"),
            None,
        ));
    }

    // An idle graphics card's temperature wanders by a degree or two with
    // no help from the fans, so under CPU load it says nothing about them.
    let idle_card = |fit: &&lianli_shared::tuning::ThermalFit| {
        fit.source == HeatSource::Cpu && matches!(fit.quantity, Quantity::Gpu | Quantity::GpuFan)
    };
    let worst = profile
        .fits
        .iter()
        .filter(|fit| !idle_card(fit))
        .filter_map(|fit| fit.residual)
        .fold(0.0f32, f32::max);
    if worst > LOW_CONFIDENCE_DEGREES {
        list.push(finding(
            "lowConfidence",
            format!("The fan groups do not act independently (the check point was off by {worst:.1} °C), so the results are less reliable. A thorough run measures more points"),
            key("lowConfidence").param("celsius", format!("{worst:.1}")),
            None,
        ));
    }

    let any_fit = !profile.fits.is_empty();
    for (index, (group, raw)) in profile.groups.iter().zip(&record.groups).enumerate() {
        for fan in slow_fans(&raw.sweep) {
            list.push(finding(
                "slowFan",
                format!(
                    "Fan {} of {} runs much slower than its neighbours or is not spinning",
                    fan + 1,
                    group.name
                ),
                key("slowFan")
                    .param("group", &group.name)
                    .param("fan", fan + 1),
                Some(group),
            ));
        }
        if let Some(percent) = group.stalls_at {
            list.push(finding(
                "fansStopLow",
                format!(
                    "The fans of {} stop at {percent}% and slower, so every mode keeps them at {}% or faster",
                    group.name, group.min_percent
                ),
                key("fansStopLow")
                    .param("group", &group.name)
                    .param("percent", percent)
                    .param("min", group.min_percent),
                Some(group),
            ));
        }
        for band in &group.hum_bands {
            list.push(finding(
                "humBand",
                format!(
                    "{} hums between {} and {} rpm; the modes step across that range",
                    group.name, band.low_rpm, band.high_rpm
                ),
                key("humBand")
                    .param("group", &group.name)
                    .param("low", band.low_rpm)
                    .param("high", band.high_rpm),
                Some(group),
            ));
        }

        if let Some(percent) = unheard_up_to(group, profile.floor_power) {
            let sets = |plan: &ModePlan| {
                matches!(plan.groups.get(index), Some(GroupSetting::Curve { .. }))
            };
            let slowest = slowest_worth_running(group, profile.floor_power);
            let set = profile.modes.iter().any(sets);
            list.push(if set && group.chosen_min == Some(slowest) {
                finding(
                    "inaudibleChosen",
                    format!(
                        "{} is quieter than the room up to {percent}%. The modes keep it at {slowest}% or faster, as you set",
                        group.name
                    ),
                    key("inaudibleChosen")
                        .param("group", &group.name)
                        .param("percent", percent)
                        .param("slowest", slowest),
                    Some(group),
                )
            } else if set && group.chosen_min.is_none() {
                finding(
                    "inaudibleKept",
                    format!(
                        "{} is quieter than the room up to {percent}%, so the modes keep it at {slowest}% or faster",
                        group.name
                    ),
                    key("inaudibleKept")
                        .param("group", &group.name)
                        .param("percent", percent)
                        .param("slowest", slowest),
                    Some(group),
                )
            } else {
                finding(
                    "inaudibleBelow",
                    format!(
                        "{} is quieter than the room up to {percent}%; running it slower gains nothing",
                        group.name
                    ),
                    key("inaudibleBelow")
                        .param("group", &group.name)
                        .param("percent", percent),
                    Some(group),
                )
            });
        }

        if !any_fit {
            continue;
        }
        let (side, card) = group_effect(plant, index);
        let effect = side.max(card);
        if effect < EFFECT_THRESHOLD {
            if record.gpu_phase_ran {
                list.push(finding(
                    "ineffectiveGroup",
                    format!(
                        "{} changed no temperature by more than 1 °C, so every mode keeps it slow",
                        group.name
                    ),
                    key("ineffectiveGroup").param("group", &group.name),
                    Some(group),
                ));
            } else {
                list.push(finding(
                    "groupUntuned",
                    format!("{} had no effect on the CPU and was left as it is. Run the graphics step to tune it", group.name),
                    key("groupUntuned").param("group", &group.name),
                    Some(group),
                ));
            }
            continue;
        }
        let slowest = feature(plant.rpm_ratio(index, group.min_percent));
        let per_feature = if slowest > 0.0 { effect / slowest } else { 0.0 };
        let enough = group
            .steps
            .iter()
            .map(|step| step.pwm_percent)
            .filter(|percent| *percent >= LITTLE_GAIN_FROM_PERCENT && *percent < 100)
            .find(|percent| {
                per_feature * feature(plant.rpm_ratio(index, *percent)) < LITTLE_GAIN_DEGREES
            });
        if let Some(percent) = enough {
            list.push(finding(
                "littleGainAbove",
                format!(
                    "Running {} faster than {percent}% lowers temperatures by under half a degree",
                    group.name
                ),
                key("littleGainAbove")
                    .param("group", &group.name)
                    .param("percent", percent),
                Some(group),
            ));
        }
    }
    part_findings(profile, plant, &mut list);
    sound_findings(profile, &mut list);
    for finding in &mut list {
        finding.part = Some(part_of(&finding.code, record, profile.sound.is_some()));
    }
    list
}

#[cfg(test)]
mod tests {
    use crate::profile::testkit::{record, PERCENTS};
    use crate::profile::{build_profile, BoardLimit, MicRejection, PhaseNote, RunRecord};
    use lianli_shared::tuning::{CoolingFinding, CoolingProfile, HeatSource, Quantity, TempSensor};

    fn codes(findings: &[CoolingFinding]) -> Vec<&str> {
        findings
            .iter()
            .map(|finding| finding.code.as_str())
            .collect()
    }

    #[test]
    fn what_the_sound_part_heard_is_put_into_words() {
        use crate::sound::{Part, SoundGroup, SoundRecord, Take};
        use lianli_shared::tuning::Tone;

        let plain = record();
        let take = |part: Part, added_db: f32, tones: &[(f32, f32)]| Take {
            part,
            at_s: 0.0,
            rpm: vec![vec![2000; 3]; 3],
            pump_rpm: None,
            level_db: -70.0 + added_db,
            reference_db: -70.0,
            bands_db: Vec::new(),
            tones: tones
                .iter()
                .map(|(hz, prominence_db)| Tone {
                    hz: *hz,
                    prominence_db: *prominence_db,
                })
                .collect(),
            spectrum_db: Vec::new(),
            unsure: false,
            missed: false,
        };
        let fan = |fan: usize, added_db: f32, tones: &[(f32, f32)]| {
            [60, 100].map(|percent| {
                take(
                    Part::Fan {
                        group: 1,
                        fan,
                        percent,
                    },
                    added_db,
                    tones,
                )
            })
        };
        let group = |group: usize, added_db: f32| {
            take(
                Part::Group {
                    group,
                    percent: 100,
                },
                added_db,
                &[],
            )
        };
        let mut takes = vec![group(0, 9.0), group(1, 15.0), group(2, 6.0)];
        takes.extend(fan(0, 6.0, &[(300.0, 14.0)]));
        takes.extend(fan(1, 6.5, &[(300.0, 14.0)]));
        takes.extend(fan(2, 12.0, &[(300.0, 14.0), (180.0, 16.0)]));
        let sound = SoundRecord {
            created_unix: 1,
            groups: plain
                .groups
                .iter()
                .map(|group| SoundGroup {
                    device_id: group.device_id.clone(),
                    fan_count: group.fan_count,
                    min_percent: 20,
                    separate: true,
                    silent: Vec::new(),
                })
                .collect(),
            references: vec![take(Part::Reference, 0.0, &[])],
            takes,
            ..SoundRecord::default()
        };
        let profile = crate::profile::build_profile_with_parts(plain, None, Some(&sound));
        let about = |code: &str| -> Vec<(Option<&str>, Option<&str>)> {
            profile
                .findings
                .iter()
                .filter(|finding| finding.code == code)
                .map(|finding| {
                    (
                        finding.device_id.as_deref(),
                        finding.ui.params.get("fan").map(String::as_str),
                    )
                })
                .collect()
        };
        assert_eq!(about("soundLoudestGroup"), [(Some("wireless:01"), None)]);
        assert_eq!(about("soundFanLouder"), [(Some("wireless:01"), Some("3"))]);
        assert_eq!(about("soundFanTone"), [(Some("wireless:01"), Some("3"))]);
        assert_eq!(about("soundUnsure"), []);

        let mut behind = sound;
        for take in &mut behind.takes {
            if matches!(take.part, Part::Fan { .. }) {
                take.rpm[1][0] = 925;
            }
        }
        let profile = crate::profile::build_profile_with_parts(record(), None, Some(&behind));
        let blamed = |code: &str| profile.findings.iter().any(|finding| finding.code == code);
        assert!(blamed("soundLoudestGroup"));
        assert!(!blamed("soundFanLouder") && !blamed("soundFanTone"));
    }

    #[test]
    fn slow_fan_and_ineffective_group_are_reported() {
        let profile = build_profile(record());
        let slow = profile
            .findings
            .iter()
            .find(|finding| finding.code == "slowFan")
            .unwrap();
        assert_eq!(slow.device_id.as_deref(), Some("wireless:01"));
        assert_eq!(slow.ui.params["fan"], "3");
        let dead = profile
            .findings
            .iter()
            .find(|finding| finding.code == "ineffectiveGroup")
            .unwrap();
        assert_eq!(dead.device_id.as_deref(), Some("wireless:02"));
    }

    #[test]
    fn fans_that_stop_at_low_speed_are_reported_with_the_minimum_kept() {
        assert!(!codes(&build_profile(record()).findings).contains(&"fansStopLow"));

        let mut record = record();
        record.groups[0].stalled_at = Some(20);
        let profile = build_profile(record);
        let stop = profile
            .findings
            .iter()
            .find(|finding| finding.code == "fansStopLow")
            .unwrap();
        assert_eq!(stop.device_id.as_deref(), Some("wireless:00"));
        assert_eq!(stop.ui.params["percent"], "20");
        assert_eq!(
            stop.ui.params["min"],
            profile.groups[0].min_percent.to_string()
        );
    }

    #[test]
    fn only_a_group_the_modes_set_is_said_to_be_kept_at_a_speed() {
        let mut record = record();
        record.floor_db = Some(-50.0);
        record.groups[2].levels_db = PERCENTS
            .iter()
            .map(|percent| Some(if *percent <= 45 { -50.0 } else { -40.0 }))
            .collect();
        let unheard = |record: &RunRecord| {
            let profile = build_profile(record.clone());
            let mut found = profile.findings.into_iter().filter(|finding| {
                finding.code.starts_with("inaudible")
                    && finding.device_id.as_deref() == Some("wireless:02")
            });
            let only = found.next().unwrap();
            assert!(found.next().is_none());
            only
        };
        let kept = unheard(&record);
        assert_eq!(kept.code, "inaudibleKept");
        assert_eq!(kept.ui.params["percent"], "45");
        assert_eq!(kept.ui.params["slowest"], "40");

        record.groups[2].chosen_min = Some(30);
        let chosen = unheard(&record);
        assert_eq!(chosen.code, "inaudibleChosen");
        assert_eq!(chosen.ui.params["percent"], "45");
        assert_eq!(chosen.ui.params["slowest"], "30");

        // The fans need 20% to turn, so what they get is not what was set.
        record.groups[2].chosen_min = Some(5);
        assert_eq!(unheard(&record).code, "inaudibleBelow");
        record.groups[2].chosen_min = Some(30);

        record.gpu_phase_ran = false;
        let left_alone = unheard(&record);
        assert_eq!(left_alone.code, "inaudibleBelow");
        assert!(!left_alone.ui.params.contains_key("slowest"));
    }

    #[test]
    fn findings_carry_keys_and_params() {
        let mut record = record();
        record.phase_notes = vec![
            PhaseNote::CpuHalved { probe_c: 88.0 },
            PhaseNote::LimitAtFullSpeed {
                source: HeatSource::Gpu,
                sensor: TempSensor::Gpu,
                celsius: 83.5,
            },
            PhaseNote::GpuUnsteady,
        ];
        record.mic_rejected = Some(MicRejection::NoDifference);
        record.aio_header_fans = true;
        record.points[1].limit_reached = true;
        record.points[1].values.insert(Quantity::Liquid, 48.2);
        let profile = build_profile(record);
        for finding in &profile.findings {
            assert_eq!(
                finding.ui.key,
                format!("daemon.tuning.finding.{}", finding.code)
            );
            assert!(!finding.message.is_empty());
        }
        let codes = codes(&profile.findings);
        for code in [
            "cpuLoadHalved",
            "limitAtFullSpeed",
            "gpuLoadUnsteady",
            "microphoneNoDifference",
            "aioHeaderFans",
            "limitReached",
        ] {
            assert!(codes.contains(&code), "{code} missing from {codes:?}");
        }
        let limit = profile
            .findings
            .iter()
            .find(|finding| finding.code == "limitReached")
            .unwrap();
        assert_eq!(limit.ui.params["celsius"], "48");
    }

    #[test]
    fn group_left_untuned_when_gpu_step_was_skipped() {
        let mut record = record();
        record.gpu_phase_ran = false;
        record
            .points
            .retain(|point| point.source == Some(HeatSource::Cpu));
        record.phase_notes = vec![PhaseNote::GpuSkipped];
        let profile = build_profile(record);
        let codes = codes(&profile.findings);
        assert!(codes.contains(&"groupUntuned"));
        assert!(!codes.contains(&"ineffectiveGroup"));
    }

    #[test]
    fn poor_fit_is_flagged_as_low_confidence() {
        let mut record = record();
        let check = record
            .points
            .iter_mut()
            .find(|point| point.speeds == [60, 60, 60])
            .unwrap();
        *check.values.get_mut(&Quantity::Liquid).unwrap() += 4.0;
        let profile = build_profile(record);
        assert!(codes(&profile.findings).contains(&"lowConfidence"));
    }

    #[test]
    fn an_idle_graphics_card_that_wanders_under_cpu_load_is_no_reason_for_doubt() {
        let mut record = record();
        let check = record
            .points
            .iter_mut()
            .find(|point| point.source == Some(HeatSource::Cpu) && point.speeds == [60, 60, 60])
            .unwrap();
        *check.values.get_mut(&Quantity::Gpu).unwrap() += 4.0;
        let profile = build_profile(record);
        assert!(!codes(&profile.findings).contains(&"lowConfidence"));
    }

    fn found<'a>(profile: &'a CoolingProfile, code: &str) -> Option<&'a CoolingFinding> {
        profile.findings.iter().find(|finding| finding.code == code)
    }

    /// The test record with a CPU that ends every load point at 68 °C: it
    /// keeps the share of its power at which the loop's rise and its own
    /// 17 °C over the loop still fit under that.
    fn held_at_68() -> RunRecord {
        let mut record = record();
        record.idle_power.insert(HeatSource::Cpu, 40.0);
        record.cpu_gap = Some(32.0);
        for point in &mut record.points {
            if point.source == Some(HeatSource::Cpu) {
                let slow = point.values[&Quantity::Liquid] - 36.0;
                let kept = 23.0 / (23.0 + slow);
                point
                    .values
                    .insert(Quantity::Liquid, 30.0 + kept * (6.0 + slow));
                point.values.insert(Quantity::Cpu, 68.0);
                point.power_w = Some(40.0 + 100.0 * kept);
            }
        }
        record
    }

    #[test]
    fn a_cpu_holding_itself_at_a_limit_is_reported_with_what_slow_fans_cost_it() {
        assert!(found(&build_profile(record()), "cpuLimited").is_none());

        let profile = build_profile(held_at_68());
        let limited = found(&profile, "cpuLimited").expect("cpuLimited");
        assert_eq!(limited.ui.key, "daemon.tuning.finding.cpuLimited");
        assert_eq!(limited.ui.params["celsius"], "68");
        let percent: f32 = limited.ui.params["percent"].parse().unwrap();
        assert!((5.0..40.0).contains(&percent), "{percent}");
    }

    #[test]
    fn a_cpu_stuck_at_one_temperature_with_no_loop_reading_is_reported() {
        let without_liquid = |mut record: RunRecord| {
            record.baseline.remove(&Quantity::Liquid);
            for point in &mut record.points {
                point.values.remove(&Quantity::Liquid);
            }
            record
        };
        let follows = build_profile(without_liquid(record()));
        assert!(found(&follows, "loopUnreadable").is_none());

        let with_watts = build_profile(without_liquid(held_at_68()));
        assert!(found(&with_watts, "loopUnreadable").is_none());
        assert!(found(&with_watts, "cpuLimited").is_some());

        let mut blind = without_liquid(held_at_68());
        for point in &mut blind.points {
            point.power_w = None;
        }
        let stuck = build_profile(blind);
        assert!(found(&stuck, "loopUnreadable").is_some());
        assert!(found(&stuck, "cpuLimited").is_none());
    }

    #[test]
    fn a_board_sensor_over_its_ceiling_is_reported_with_the_fan_speeds() {
        let mut record = record();
        record.board_limits = vec![
            BoardLimit {
                name: "MOS".into(),
                celsius: 104.2,
                speeds: vec![100, 100, 30],
            },
            BoardLimit {
                name: "Chipset A".into(),
                celsius: 81.0,
                speeds: vec![100, 100, 100],
            },
        ];
        let profile = build_profile(record);
        let slowed = found(&profile, "boardLimit").expect("boardLimit");
        assert_eq!(slowed.ui.params["sensor"], "MOS");
        assert_eq!(slowed.ui.params["celsius"], "104");
        assert_eq!(slowed.ui.params["speeds"], "100/100/30");
        let full = found(&profile, "boardLimitFullSpeed").expect("boardLimitFullSpeed");
        assert_eq!(full.ui.params["sensor"], "Chipset A");
        assert_eq!(full.ui.params["celsius"], "81");
    }

    /// The test record with its first CPU point measured again twenty
    /// minutes later, the liquid `warmer` by that many degrees.
    fn measured_again(warmer: f32) -> RunRecord {
        let mut record = record();
        record.points[0].at_s = Some(900.0);
        let mut again = record.points[0].clone();
        again.at_s = Some(2100.0);
        *again.values.get_mut(&Quantity::Liquid).unwrap() += warmer;
        record.reference_repeat = Some(again);
        record
    }

    #[test]
    fn a_room_that_warmed_or_cooled_during_the_cpu_step_is_reported() {
        let warmed = build_profile(measured_again(1.6));
        let finding = found(&warmed, "roomWarmed").expect("roomWarmed");
        assert_eq!(finding.ui.params["celsius"], "1.6");

        let cooled = build_profile(measured_again(-1.2));
        assert_eq!(
            found(&cooled, "roomCooled").unwrap().ui.params["celsius"],
            "1.2"
        );

        let steady = build_profile(measured_again(0.4));
        assert!(codes(&steady.findings)
            .iter()
            .all(|code| !code.starts_with("room")));

        let unsteady = build_profile(measured_again(4.5));
        assert_eq!(
            found(&unsteady, "roomUnsteady").unwrap().ui.params["celsius"],
            "4.5"
        );
        assert!(found(&unsteady, "roomWarmed").is_none());
    }

    #[test]
    fn a_cpu_that_does_not_keep_step_with_its_watts_at_part_load_is_reported() {
        let part_load = |watts: f32, cpu: f32| {
            let mut record = record();
            record.idle_power.insert(HeatSource::Cpu, 40.0);
            for point in &mut record.points {
                if point.source == Some(HeatSource::Cpu) {
                    point.power_w = Some(140.0);
                }
            }
            let mut point = record.points[0].clone();
            point.power_w = Some(watts);
            point.values.insert(Quantity::Liquid, 33.0);
            point.values.insert(Quantity::Cpu, cpu);
            record.part_load = Some((8, point));
            build_profile(record)
        };
        // Idle the CPU sits 15 °C over the liquid and at full load 35 °C:
        // half the watts with 14 of those 20 degrees is 40% more per watt.
        let hotter = part_load(90.0, 33.0 + 15.0 + 14.0);
        assert_eq!(
            found(&hotter, "partLoadHotter").unwrap().ui.params["percent"],
            "40"
        );
        let cooler = part_load(90.0, 33.0 + 15.0 + 7.0);
        assert_eq!(
            found(&cooler, "partLoadCooler").unwrap().ui.params["percent"],
            "30"
        );
        let in_step = part_load(90.0, 33.0 + 15.0 + 10.5);
        assert!(codes(&in_step.findings)
            .iter()
            .all(|code| !code.starts_with("partLoad")));
    }

    #[test]
    fn clean_run_has_no_warnings_about_limits_or_microphone() {
        let profile = build_profile(record());
        let codes = codes(&profile.findings);
        for code in [
            "limitReached",
            "cpuLimited",
            "loopUnreadable",
            "boardLimit",
            "boardLimitFullSpeed",
            "lowConfidence",
            "microphoneNoDifference",
            "cpuPhaseSkipped",
        ] {
            assert!(!codes.contains(&code), "{code} in {codes:?}");
        }
    }
}
