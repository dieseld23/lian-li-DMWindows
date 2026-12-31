//! The files an AI works from. Pure text: no radio address, serial number,
//! drive model or path leaves the PC in them.

use crate::curves::{bare_curve, cpu_coolers, full_speed_at, pump_protected, response_for};
use crate::limits::{board_ceiling, protection_floor, APART_PERCENT, PROTECT_WITHIN_SECONDS};
use crate::loudness::{power_to_db, slowest_worth_running, total_db_over_floor};
use crate::profile::{ExtraKind, PhaseNote, RunRecord, SoundSample};
use crate::spectrum::BAND_CENTRES_HZ;
use crate::sweep::interpolate;
use lianli_shared::cooling_answer::{
    AnswerGroup, AnswerLeg, AnswerMode, AnswerResponse, CoolingAnswer, ANSWER_FORMAT,
};
use lianli_shared::pc_description::{
    Bother, FanPosition, GroupDescription, PcDescription, RadiatorOf,
};
use lianli_shared::tuning::{
    CoolingMode, CoolingProfile, FanRole, GroupSetting, HeatSource, LoudnessSource, ModePlan,
    PartSound, PumpProfile, Quantity, RoomReadings, SoundProfile, SteadyPoint, TempSensor, Tone,
    TuningPart, TuningPhase,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fmt::Write as _;

const TEMPLATE: &str = include_str!("instructions.md");

pub struct ExportInput<'a> {
    pub record: &'a RunRecord,
    /// The finished Pump part, where there is one.
    pub pump_part: Option<&'a RunRecord>,
    pub profile: &'a CoolingProfile,
    pub description: &'a PcDescription,
    pub rooms: &'a BTreeMap<TuningPart, RoomReadings>,
    pub cpu: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ExportFile {
    pub name: String,
    pub text: String,
}

/// What each group is called in an export: the user's own label, or a letter.
pub fn labels(profile: &CoolingProfile, description: &PcDescription) -> Vec<String> {
    let mut taken: Vec<String> = Vec::new();
    for (index, group) in profile.groups.iter().enumerate() {
        let own = description
            .group(&group.device_id)
            .map(|known| scrub(&known.label))
            .filter(|label| !label.is_empty());
        let letter = char::from(b'A' + (index % 26) as u8);
        let base = own.unwrap_or_else(|| format!("Group {letter}"));
        let mut label = base.clone();
        let mut copy = 2;
        while taken.iter().any(|other| other.eq_ignore_ascii_case(&label)) {
            label = format!("{base} {copy}");
            copy += 1;
        }
        taken.push(label);
    }
    taken
}

/// Which groups the owner put on the CPU cooler's radiator.
pub fn on_cpu_radiator(profile: &CoolingProfile, description: &PcDescription) -> Vec<bool> {
    let on_it = |known: &GroupDescription| known.radiator == Some(RadiatorOf::CpuCooler);
    let groups = profile.groups.iter();
    groups
        .map(|group| description.group(&group.device_id).is_some_and(on_it))
        .collect()
}

pub fn build(input: &ExportInput<'_>) -> Vec<ExportFile> {
    let labels = labels(input.profile, input.description);
    let guess = app_guess(input.profile, &labels);
    let pc = describe(input, &labels);
    let pretty = |value: &Value| serde_json::to_string_pretty(value).unwrap_or_default();
    let example = serde_json::to_value(&guess).unwrap_or_default();
    let instructions = TEMPLATE
        .replace("{{rules}}", &rules(input, &labels))
        .replace("{{pc}}", pc.trim())
        .replace("{{tables}}", tables(input, &labels).trim())
        .replace(
            "{{example}}",
            &example_text(&labels, tested_pump(input).is_some()),
        )
        .replace("{{format}}", ANSWER_FORMAT)
        .replace("{{sensors}}", &sensors(input.profile).join(", "))
        .replace(
            "{{parts}}",
            &match public_parts(input.record) {
                parts if parts.is_empty() => "none on this PC".into(),
                parts => parts
                    .iter()
                    .map(|part| format!("`{part}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
            },
        )
        .replace(
            "{{groups}}",
            &labels
                .iter()
                .map(|label| format!("`{label}`"))
                .collect::<Vec<_>>()
                .join(", "),
        );
    [
        ("INSTRUCTIONS.md", instructions),
        ("pc.md", format!("# This PC\n\n{}", pc.trim())),
        ("summary.json", pretty(&summary(input, &labels))),
        ("answer_app.json", pretty(&example)),
    ]
    .into_iter()
    .map(|(name, text)| ExportFile {
        name: name.into(),
        text,
    })
    .collect()
}

/// The app's own modes as an answer.
pub fn app_guess(profile: &CoolingProfile, labels: &[String]) -> CoolingAnswer {
    let mut modes = BTreeMap::new();
    for plan in &profile.modes {
        let mut groups = BTreeMap::new();
        for (index, ((setting, label), group)) in plan
            .groups
            .iter()
            .zip(labels)
            .zip(&profile.groups)
            .enumerate()
        {
            let (sensor, points) = match setting {
                GroupSetting::Curve { sensor, points } => (*sensor, points.clone()),
                GroupSetting::Constant { percent } => {
                    let level = f32::from(*percent);
                    (TempSensor::Cpu, vec![(0.0, level), (100.0, level)])
                }
                // Nothing was measured that this group answers to, so all it
                // is given is protection.
                GroupSetting::Untouched => {
                    let slowest = slowest_worth_running(group, profile.floor_power);
                    match bare_curve(profile, slowest) {
                        GroupSetting::Curve { sensor, points } => (sensor, points),
                        _ => continue,
                    }
                }
            };
            let own = plan.group_responses.get(index).copied().flatten();
            let response = own
                .or_else(|| response_for(plan, profile.cpu_limit, sensor))
                .map(AnswerResponse::Exact);
            groups.insert(
                label.clone(),
                AnswerGroup {
                    legs: vec![AnswerLeg {
                        sensor: sensor_name(sensor).into(),
                        points: points
                            .into_iter()
                            .map(|(celsius, percent)| (tenth(celsius), tenth(percent)))
                            .collect(),
                    }],
                    response,
                },
            );
        }
        let pump = plan
            .pump
            .as_ref()
            .zip(profile.pump.as_ref())
            .map(|(setting, pump)| pump_guess(plan, setting, pump, profile.cpu_limit));
        let mode = AnswerMode {
            groups,
            pump,
            explanation: "The app's own guess, from fixed rules.".into(),
        };
        modes.insert(
            plan.mode.name().to_string(),
            serde_json::to_value(mode).unwrap_or_default(),
        );
    }
    CoolingAnswer {
        format: ANSWER_FORMAT.into(),
        title: "The app's own guess".into(),
        modes,
        ..CoolingAnswer::default()
    }
}

fn pump_guess(
    plan: &ModePlan,
    setting: &GroupSetting,
    pump: &PumpProfile,
    cpu_limit: Option<f32>,
) -> AnswerGroup {
    let (sensor, points) = match setting {
        GroupSetting::Curve { sensor, points } => (*sensor, pump_protected(points, *sensor, pump)),
        _ => (TempSensor::Cpu, vec![(0.0, 100.0), (100.0, 100.0)]),
    };
    AnswerGroup {
        legs: vec![AnswerLeg {
            sensor: sensor_name(sensor).into(),
            points: points
                .into_iter()
                .map(|(celsius, percent)| (tenth(celsius), tenth(percent)))
                .collect(),
        }],
        response: response_for(plan, cpu_limit, sensor).map(AnswerResponse::Exact),
    }
}

fn tenth(value: f32) -> f32 {
    (value * 10.0).round() / 10.0
}

fn sensor_name(sensor: TempSensor) -> &'static str {
    match sensor {
        TempSensor::Cpu => "cpu",
        TempSensor::Gpu => "gpu",
        TempSensor::Liquid => "liquid",
    }
}

fn sensors(profile: &CoolingProfile) -> Vec<String> {
    profile
        .sources
        .keys()
        .map(|sensor| format!("`{}`", sensor_name(*sensor)))
        .collect()
}

/// Takes device ids, radio addresses and file paths out of text the user or a
/// device supplied, and keeps it on one line.
fn scrub(text: &str) -> String {
    let private = |word: &str| {
        let pairs = word
            .split(|letter: char| !letter.is_ascii_alphanumeric())
            .filter(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit()))
            .count();
        let lower = word.to_ascii_lowercase();
        pairs >= 5
            || lower.contains(":\\")
            || lower.contains("\\users\\")
            || lower.contains("/home/")
            || ["wireless:", "hid:", "hidraw:"]
                .iter()
                .any(|id| lower.contains(id))
    };
    text.split_whitespace()
        .map(|word| if private(word) { "[removed]" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

fn or_unknown(text: &str) -> String {
    let text = scrub(text);
    if text.is_empty() {
        "not given".into()
    } else {
        text
    }
}

fn describe(input: &ExportInput<'_>, labels: &[String]) -> String {
    let pc = input.description;
    let mut out = String::new();
    let cpu = if pc.cpu.is_empty() {
        input.cpu.unwrap_or("")
    } else {
        &pc.cpu
    };
    for (what, text) in [
        ("CPU", cpu),
        ("CPU cooler", pc.cooler.as_str()),
        ("Graphics card", &pc.graphics_card),
        ("Case", &pc.case),
        ("In the way of the air", &pc.obstructions),
        ("Where the microphone stood", &pc.microphone_place),
        ("The owner's comments", &pc.comments),
    ] {
        let _ = writeln!(out, "- {what}: {}", or_unknown(text));
    }
    if let Some(limit) = input.profile.cpu_limit {
        let _ = writeln!(
            out,
            "- The CPU holds itself at about {limit:.1} °C under full load by giving up power."
        );
    }
    out.push_str("\n### Fan groups\n\n");
    for (group, label) in input.profile.groups.iter().zip(labels) {
        let known = pc.group(&group.device_id).cloned().unwrap_or_default();
        let direction = match known.role {
            Some(FanRole::Intake) => "blows air into the case",
            Some(FanRole::Exhaust) => "blows air out of the case",
            None => "direction not given",
        };
        let place = match known.position {
            Some(FanPosition::Front) => "front",
            Some(FanPosition::Top) => "top",
            Some(FanPosition::Rear) => "rear",
            Some(FanPosition::Bottom) => "bottom",
            Some(FanPosition::Side) => "side",
            Some(FanPosition::Other) => "somewhere else, see the notes",
            None => "position not given",
        };
        let radiator = match known.radiator {
            Some(RadiatorOf::CpuCooler) => ", through the CPU cooler's radiator",
            Some(RadiatorOf::GraphicsCard) => ", through the graphics card's radiator",
            None => "",
        };
        let size = known
            .size_mm
            .map_or(String::new(), |size| format!(", {size} mm"));
        let _ = writeln!(
            out,
            "- **{label}**: {} fans, {}{size}. Position: {place}; {direction}{radiator}. Slowest reliable speed {}%. Notes: {}",
            group.fan_count,
            or_unknown(if known.fan_model.is_empty() {
                &group.name
            } else {
                &known.fan_model
            }),
            group.min_percent,
            or_unknown(&known.notes),
        );
    }
    out.push_str("\n### What the owner wants\n\n");
    let wants = &pc.wants;
    let limit = |value: Option<f32>| {
        value.map_or("no wish given".to_string(), |celsius| {
            format!("at most {celsius:.0} °C")
        })
    };
    let _ = writeln!(out, "- CPU: {}", limit(wants.cpu_max_c));
    let _ = writeln!(out, "- Graphics card: {}", limit(wants.gpu_max_c));
    let bother = match wants.bothered_by {
        Some(Bother::SteadyNoise) => "steady noise bothers them more than changes in it",
        Some(Bother::ChangingNoise) => "changing noise bothers them more than a steady level",
        None => "no preference given between steady and changing noise",
    };
    let _ = writeln!(out, "- Noise: {bother}");
    for (mode, text) in &wants.per_mode {
        let _ = writeln!(out, "- {}: {}", mode.name(), scrub(text));
    }
    out
}

fn rules(input: &ExportInput<'_>, labels: &[String]) -> String {
    let profile = input.profile;
    let mut out = String::new();
    let on_radiator = on_cpu_radiator(profile, input.description);
    let coolers: Vec<&str> = cpu_coolers(profile, &on_radiator)
        .into_iter()
        .zip(labels)
        .filter_map(|(cools, label)| cools.then_some(label.as_str()))
        .collect();
    let _ = writeln!(
        out,
        "- The CPU depends on these groups, so each must follow `cpu` or `liquid` in every mode: {}. So must the pump. A mode that breaks this is refused.",
        coolers.join(", ")
    );
    let _ = writeln!(
        out,
        "- When a load suddenly makes its sensor hot, a curve must be near the speeds below within {PROTECT_WITHIN_SECONDS:.0} seconds. A slower `response` is quickened."
    );
    for (group, label) in profile.groups.iter().zip(labels) {
        let _ = writeln!(
            out,
            "- {label} never runs below {}%, not even at idle.",
            slowest_worth_running(group, profile.floor_power)
        );
    }
    for sensor in profile.sources.keys() {
        let (from, knots) = protection_floor(*sensor);
        let _ = writeln!(
            out,
            "- A curve that follows `{}` reaches 100% by {:.0} °C. From {from:.0} °C it rises at least in a straight line to {:.0}% at {:.0} °C and {:.0}% at {:.0} °C.",
            sensor_name(*sensor),
            full_speed_at(profile, *sensor),
            knots[0].1,
            knots[0].0,
            knots[1].1,
            knots[1].0,
        );
    }
    out.push_str("- Above those starting temperatures no curve is slower than the slowest speed the test held at that temperature without reaching a limit.\n");
    out.push_str("- A speed at which a board or drive temperature passed its ceiling is not used where it was seen.\n");
    out.push_str("- A mode that breaks the format, slows down as it gets hotter, or leaves out a group is refused. The others still count.\n");
    out.push_str("- A temperature that cannot be read means 100% at once, whatever the curve.\n");
    out
}

fn load_name(kind: Option<ExtraKind>, point: &SteadyPoint, full_threads: u32) -> String {
    let threads = point.load_threads.unwrap_or(full_threads);
    match (kind, point.source) {
        (Some(ExtraKind::LightLoad), _) => format!("CPU light, {threads} threads"),
        (Some(ExtraKind::MediumLoad), _) => format!("CPU medium, {threads} threads"),
        (Some(ExtraKind::IntakeFast), _) => {
            format!("intakes fast, exhausts slow; CPU {threads} threads")
        }
        (Some(ExtraKind::ExhaustFast), _) => {
            format!("exhausts fast, intakes slow; CPU {threads} threads")
        }
        (Some(ExtraKind::GameWithCpu), _) => format!("game plus CPU {threads} threads"),
        (Some(ExtraKind::Soak), _) => "game, after 15 minutes".into(),
        (Some(ExtraKind::PumpLightLoad), _) => format!("CPU light, {threads} threads"),
        (Some(ExtraKind::PumpMediumLoad), _) => format!("CPU medium, {threads} threads"),
        (None, None) => "idle".into(),
        (None, Some(HeatSource::Gpu)) => "game".into(),
        (None, Some(HeatSource::Cpu)) if point.load_threads.is_some() => {
            format!("CPU half, {threads} threads")
        }
        (None, Some(HeatSource::Cpu)) => format!("CPU full, {threads} threads"),
    }
}

/// Every settled point with its load, idle first, then as the test ran.
fn points(record: &RunRecord) -> Vec<(String, &SteadyPoint)> {
    let full = record.cpu_load_threads;
    let named = |kind, point: &SteadyPoint| load_name(kind, point, full);
    let mut list: Vec<(String, &SteadyPoint)> = Vec::new();
    list.extend(
        record
            .idle_min
            .iter()
            .map(|point| (named(None, point), point)),
    );
    list.extend(
        record
            .points
            .iter()
            .map(|point| (named(None, point), point)),
    );
    list.extend(
        record
            .reference_repeat
            .iter()
            .map(|point| (format!("{}, first point again", named(None, point)), point)),
    );
    list.extend(
        record
            .extra_points
            .iter()
            .map(|extra| (named(Some(extra.kind), &extra.point), &extra.point)),
    );
    list
}

/// The board and drive temperatures of the run, by the names they go by
/// outside this PC.
fn public_parts(record: &RunRecord) -> Vec<String> {
    let mut names: Vec<String> = record
        .points
        .iter()
        .flat_map(|point| point.extras.keys())
        .map(|name| public_board(record, name))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// What each group cools besides the CPU and the card.
fn parts_text(record: &RunRecord, profile: &CoolingProfile, labels: &[String]) -> String {
    if profile.helps.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n### What else each group cools\n\nHow much warmer a board sensor or drive ran with one group at 30% instead of 100%, worked out from the settled points above. Below 2 °C nothing is listed, because two equal runs differ by that much.\n\n| Group | Part | Warmer | Under | Hottest it got |\n|---|---|---|---|---|\n",
    );
    for help in &profile.helps {
        let index = profile
            .groups
            .iter()
            .position(|group| group.device_id == help.device_id);
        let Some(label) = index.and_then(|index| labels.get(index)) else {
            continue;
        };
        let load = match help.source {
            HeatSource::Cpu => "CPU load",
            HeatSource::Gpu => "graphics load",
        };
        let _ = writeln!(
            out,
            "| {label} | {} | {:.1} °C | {load} | {:.0} °C |",
            public_board(record, &help.part),
            help.degrees,
            help.hottest_c
        );
    }
    out.push('\n');
    out
}

pub(crate) fn public_board(record: &RunRecord, name: &str) -> String {
    if board_ceiling(name).is_some() {
        return name.replace('|', " ");
    }
    let known = record.drives.iter().position(|drive| drive == name);
    known.map_or("A drive".into(), |index| format!("Drive {}", index + 1))
}

fn figure(value: Option<f32>) -> String {
    value.map_or("-".into(), |value| format!("{value:.1}"))
}

fn part_name(part: TuningPart) -> &'static str {
    match part {
        TuningPart::Game => "Game part",
        TuningPart::Pump => "Pump part",
        TuningPart::Sound | TuningPart::SoundCheck => "Sound part",
        TuningPart::Quick => "Quick calibration",
        TuningPart::Modes => "Modes part",
        TuningPart::Whole | TuningPart::FansCpu => "Fans and CPU part",
    }
}

/// The parts another program probably disturbed, by what the CPU drew.
fn disturbances(profile: &CoolingProfile) -> Vec<String> {
    let findings = profile.findings.iter();
    findings
        .filter_map(|finding| {
            let what = match finding.code.as_str() {
                "loadUnsteady" => "the same CPU load drew",
                "loadHigher" => "medium CPU load drew more than in another part,",
                _ => return None,
            };
            let watts = |name: &str| finding.ui.params.get(name);
            Some(format!(
                "Another program was probably busy during the {}: {what} {} W against {} W. Compare its watts and temperatures with other rows only with care.",
                part_name(finding.part?),
                watts("high")?,
                watts("low")?,
            ))
        })
        .collect()
}

fn tables(input: &ExportInput<'_>, labels: &[String]) -> String {
    let (record, profile) = (input.record, input.profile);
    let mut out = String::new();

    out.push_str("### Room temperature, as the owner read it\n\n");
    if input.rooms.is_empty() {
        out.push_str("Not given.\n");
    }
    for (part, room) in input.rooms {
        let _ = writeln!(
            out,
            "- {}: {} °C at the start, {} °C at the end",
            part_name(*part),
            figure(room.start_c),
            figure(room.end_c)
        );
    }
    if let Some(drift) = profile.room_drift {
        let _ = writeln!(
            out,
            "- The first full-load point read {drift:+.1} °C when it was repeated at the end of the CPU step."
        );
    }

    out.push_str("\n### What the PC reads at idle with every fan at 100%\n\n");
    for (quantity, value) in &record.baseline {
        let _ = writeln!(out, "- {}: {value:.1}", quantity_name(*quantity));
    }
    for (source, watts) in &record.idle_power {
        let _ = writeln!(out, "- {} power: {watts:.1} W", source_name(*source));
    }

    out.push_str("\n### Settled points\n\nTemperatures in °C, fan speeds in percent. Noise is what the case fans make at those speeds, in dB above the quietest this PC can be, added up from the loudness of each group; the graphics card's own fans come on top.\n\n| Load | ");
    for label in labels {
        let _ = write!(out, "{label} | ");
    }
    out.push_str("Noise | CPU | Graphics card | Liquid | Watts of what was loaded | Card's fan % | Board and drives | Remarks |\n|");
    for _ in 0..labels.len() + 9 {
        out.push_str("---|");
    }
    out.push('\n');
    for (load, point) in points(record) {
        let _ = write!(out, "| {load} | ");
        for speed in &point.speeds {
            let _ = write!(out, "{speed} | ");
        }
        let at = |quantity| figure(point.values.get(&quantity).copied());
        let board: Vec<String> = point
            .extras
            .iter()
            .map(|(name, celsius)| format!("{} {celsius:.0}", public_board(record, name)))
            .collect();
        let mut remarks = Vec::new();
        if point.limit_reached {
            remarks.push("limit");
        }
        if point.blocked {
            remarks.push("a board or drive was too hot");
        }
        if point.low_confidence {
            remarks.push("unsure");
        }
        let _ = writeln!(
            out,
            "{:.1} | {} | {} | {} | {} | {} | {} | {} |",
            noise_db(profile, &point.speeds),
            at(Quantity::Cpu),
            at(Quantity::Gpu),
            at(Quantity::Liquid),
            figure(point.power_w),
            at(Quantity::GpuFan),
            board.join(", "),
            remarks.join(", "),
        );
    }
    let has_game = record
        .points
        .iter()
        .any(|point| point.source == Some(HeatSource::Gpu));
    if !has_game {
        out.push_str("\nThe Game part of the test has not been run, so nothing here shows the PC under a game. Base gaming on the description and be careful: say in its explanation that it was not measured.\n");
    }

    out.push_str("\n### Fan sweeps\n\n");
    for (group, label) in profile.groups.iter().zip(labels) {
        let how = match group.loudness {
            LoudnessSource::Measured => "measured with a microphone",
            LoudnessSource::Estimated => "estimated from fan speed",
        };
        let _ = writeln!(
            out,
            "**{label}**, loudness {how}:\n\n| % | rpm of each fan | dB above the quietest |\n|---|---|---|"
        );
        for step in &group.steps {
            let rpm: Vec<String> = step.rpm.iter().map(u16::to_string).collect();
            let _ = writeln!(
                out,
                "| {} | {} | {:.1} |",
                step.pwm_percent,
                rpm.join(" / "),
                above_quietest(profile.floor_power, step.excess_power)
            );
        }
        for band in &group.hum_bands {
            let _ = writeln!(
                out,
                "\nIt hums between {}% and {}%: keep out of that range.",
                band.low_percent, band.high_percent
            );
        }
        out.push('\n');
    }

    out.push_str(&parts_text(record, profile, labels));
    out.push_str(&tried(profile, labels));
    out.push_str(&sounds(record, labels, profile.sound.is_some()));
    if let Some(sound) = &profile.sound {
        out.push_str(&part_by_part(sound, labels));
    }
    out.push_str(&pump_text(input, labels));
    if let Some(text) = bursts(profile) {
        let _ = writeln!(out, "### Load switched on and off\n\n{text}");
    }
    let mut notes: Vec<String> = record.phase_notes.iter().filter_map(note_text).collect();
    if record.fans_together {
        notes.push("This was a quick calibration: the groups only changed speed together, each load point ran for a minute and a half, and what one group does by itself is not known. The app shares the effect evenly between them.".into());
    }
    notes.extend(disturbances(profile));
    if !notes.is_empty() {
        out.push_str("\n### Things that happened during the test\n\n");
        for note in notes {
            let _ = writeln!(out, "- {note}");
        }
    }
    out
}

/// What the modes on offer did when they were followed on this PC.
fn tried(profile: &CoolingProfile, labels: &[String]) -> String {
    if profile.checks.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n### The present modes as they were tried\n\nEach mode was followed as it would run, for several minutes at each load. Lost power is what the CPU gave up against every fan and the pump at 100%, measured in the same test. Trust these rows over anything worked out: where a figure is far from the expected one beside it, the expectation is wrong there.\n\n| Mode | CPU load | ",
    );
    for label in labels {
        let _ = write!(out, "{label} | ");
    }
    out.push_str(
        "Pump % | CPU | Lost power (expected) | dB above the quietest (expected) | Remarks |\n|",
    );
    for _ in 0..labels.len() + 7 {
        out.push_str("---|");
    }
    out.push('\n');
    let pair = |measured: Option<f32>, expected: Option<f32>| match (measured, expected) {
        (None, _) => "-".to_string(),
        (Some(measured), None) => format!("{measured:.1}"),
        (Some(measured), Some(expected)) => format!("{measured:.1} ({expected:.1})"),
    };
    for check in &profile.checks {
        let speeds: Vec<String> = check.speeds.iter().map(u8::to_string).collect();
        let _ = writeln!(
            out,
            "| {:?} | {:?} | {} | {} | {:.1} | {} | {} | {} |",
            check.mode,
            check.load,
            speeds.join(" | "),
            check
                .pump_percent
                .map_or("-".into(), |percent| percent.to_string()),
            check.cpu_c,
            pair(check.lost_power_percent, check.expected_lost_percent),
            pair(check.loudness_db, check.expected_loudness_db),
            match (check.limit_reached, check.unsure) {
                (true, _) => "too hot, stopped",
                (_, true) => "unsure",
                _ => "",
            }
        );
    }
    out.push('\n');
    out
}

/// How loud the case fans are together at these speeds.
fn noise_db(profile: &CoolingProfile, speeds: &[u8]) -> f32 {
    let excess: Vec<f32> = speeds
        .iter()
        .zip(&profile.groups)
        .map(|(percent, group)| {
            let steps = group.steps.iter();
            let known: Vec<(f32, f32)> = steps
                .map(|step| (f32::from(step.pwm_percent), step.excess_power))
                .collect();
            interpolate(&known, f32::from(*percent)).max(0.0)
        })
        .collect();
    total_db_over_floor(profile.floor_power, &excess)
}

/// One held pump speed.
struct PumpRow {
    load: String,
    fans: Vec<u8>,
    percent: u8,
    values: BTreeMap<Quantity, f32>,
    watts: Option<f32>,
    limit_reached: bool,
    unsure: bool,
}

fn pump_rows(record: &RunRecord) -> Vec<PumpRow> {
    let threads = record.cpu_load_threads;
    let of = |load: String, percent: u8, point: &SteadyPoint| PumpRow {
        load,
        fans: point.speeds.clone(),
        percent,
        values: point.values.clone(),
        watts: point.power_w,
        limit_reached: point.limit_reached,
        unsure: point.low_confidence,
    };
    let idle_fans = record
        .idle_min
        .as_ref()
        .map_or(Vec::new(), |point| point.speeds.clone());
    // The pump is slowed at the fan speeds of the part's first loaded point.
    let held_fans = record
        .points
        .first()
        .map_or(Vec::new(), |point| point.speeds.clone());
    let slowed = |idle: bool| {
        let fans = if idle {
            idle_fans.clone()
        } else {
            held_fans.clone()
        };
        record
            .pump_points
            .iter()
            .filter(move |point| point.idle == idle)
            .map(move |point| PumpRow {
                load: if idle {
                    "idle".into()
                } else {
                    format!("CPU full, {threads} threads")
                },
                fans: fans.clone(),
                percent: point.percent,
                values: point.values.clone(),
                watts: point.power_w,
                limit_reached: point.limit_reached,
                unsure: point.low_confidence,
            })
    };
    let at_full = record.points.first().into_iter();
    at_full
        .map(|point| of(load_name(None, point, threads), 100, point))
        .chain(slowed(false))
        .chain(record.extra_points.iter().filter_map(|extra| {
            let load = load_name(Some(extra.kind), &extra.point, threads);
            Some(of(load, extra.pump_percent?, &extra.point))
        }))
        .chain(
            record
                .idle_min
                .iter()
                .map(|point| of("idle".into(), 100, point)),
        )
        .chain(slowed(true))
        .collect()
}

/// The Pump part, with the profile's word on the pump it describes.
fn tested_pump<'a>(input: &ExportInput<'a>) -> Option<(&'a RunRecord, &'a PumpProfile)> {
    input.pump_part.zip(input.profile.pump.as_ref())
}

fn pump_rpm(pump: &PumpProfile, percent: u8) -> f32 {
    let span = f32::from(pump.max_rpm) - f32::from(pump.min_rpm);
    f32::from(pump.min_rpm) + f32::from(percent) / 100.0 * span
}

fn pump_text(input: &ExportInput<'_>, labels: &[String]) -> String {
    let Some((record, pump)) = tested_pump(input) else {
        return "### The pump\n\nIt was not tested. Leave `pump` out of your answer.\n\n".into();
    };
    let mut out = format!(
        "### The pump\n\nPump percent is a share of its own speed range: 0% is {} rpm, the slowest it runs, and 100% is {} rpm. It never stops. This part was measured by itself, so compare its rows with each other and not with the tables above, where the pump was held at 100% under load.\n\n| Load | ",
        pump.min_rpm, pump.max_rpm
    );
    for label in labels {
        let _ = write!(out, "{label} | ");
    }
    out.push_str("Pump % | Pump rpm | CPU | Liquid | Watts of what was loaded | Remarks |\n|");
    for _ in 0..labels.len() + 7 {
        out.push_str("---|");
    }
    out.push('\n');
    for row in pump_rows(record) {
        let _ = write!(out, "| {} | ", row.load);
        for speed in &row.fans {
            let _ = write!(out, "{speed} | ");
        }
        let remarks: Vec<&str> = [(row.limit_reached, "limit"), (row.unsure, "unsure")]
            .into_iter()
            .filter_map(|(is, word)| is.then_some(word))
            .collect();
        let at = |quantity| figure(row.values.get(&quantity).copied());
        let _ = writeln!(
            out,
            "{} | {:.0} | {} | {} | {} | {} |",
            row.percent,
            pump_rpm(pump, row.percent),
            at(Quantity::Cpu),
            at(Quantity::Liquid),
            figure(row.watts),
            remarks.join(", "),
        );
    }
    for (low, high) in &pump.whine {
        let _ = writeln!(
            out,
            "\nThe pump whines between {low}% and {high}%: step across that range."
        );
    }
    out.push_str(&match sound_table(record, labels) {
        Some(table) => format!("\nHeard at each pump speed, with 0 dB the quietest moment of this part:\n\n{table}\n"),
        None => "\nNo microphone listened to the pump in this part, so where the Sound part was not run nothing is known about its loudness or whine.\n\n".into(),
    });
    out
}

/// What was heard, by what the PC was doing and how fast its fans ran.
struct Sound {
    situation: &'static str,
    speeds: Vec<u8>,
    pump: Option<u8>,
    levels: Vec<f32>,
    bands: Vec<Vec<f32>>,
    tones: Vec<Tone>,
}

fn situation(sample: &SoundSample) -> &'static str {
    match sample.phase {
        TuningPhase::GpuHeat | TuningPhase::Soak => "game",
        TuningPhase::CpuHeat => "CPU load",
        TuningPhase::Pump if sample.loaded => "CPU load",
        TuningPhase::Burst => "CPU load on and off",
        _ => "no load",
    }
}

fn heard(record: &RunRecord) -> Vec<Sound> {
    let mut list: Vec<Sound> = Vec::new();
    for sample in record.sounds.iter().filter(|sample| sample.usable) {
        let doing = situation(sample);
        let known = list.iter_mut().find(|sound| {
            sound.situation == doing
                && sound.speeds == sample.speeds
                && sound.pump == sample.pump_percent
        });
        let sound = match known {
            Some(sound) => sound,
            None => {
                list.push(Sound {
                    situation: doing,
                    speeds: sample.speeds.clone(),
                    pump: sample.pump_percent,
                    levels: Vec::new(),
                    bands: Vec::new(),
                    tones: Vec::new(),
                });
                list.last_mut().expect("just added")
            }
        };
        sound.levels.push(sample.level_db);
        sound.bands.push(sample.bands_db.clone());
        sound.tones.extend(sample.tones.iter().copied());
    }
    list
}

fn mean(values: impl Iterator<Item = f32>) -> Option<f32> {
    let (sum, count) = values.fold((0.0, 0u32), |(sum, count), value| (sum + value, count + 1));
    (count > 0).then(|| sum / count as f32)
}

/// Tones heard in at least half of the windows, so a passing noise is not
/// taken for the PC's own.
fn lasting(sound: &Sound) -> Vec<(f32, f32)> {
    let mut groups: Vec<Vec<Tone>> = Vec::new();
    for tone in &sound.tones {
        let near = |group: &&mut Vec<Tone>| (group[0].hz - tone.hz).abs() < 0.03 * tone.hz;
        match groups.iter_mut().find(near) {
            Some(group) => group.push(*tone),
            None => groups.push(vec![*tone]),
        }
    }
    let mut lasting: Vec<(f32, f32)> = groups
        .into_iter()
        .filter(|group| 2 * group.len() >= sound.levels.len())
        .filter_map(|group| {
            Some((
                mean(group.iter().map(|tone| tone.hz))?,
                mean(group.iter().map(|tone| tone.prominence_db))?,
            ))
        })
        .collect();
    lasting.sort_by(|a, b| b.1.total_cmp(&a.1));
    lasting.truncate(5);
    lasting
}

fn sounds(record: &RunRecord, labels: &[String], part_by_part: bool) -> String {
    match sound_table(record, labels) {
        Some(table) => format!(
            "\n### Sound\n\nHeard by a microphone in one place. Levels are A-weighted, in decibels above the quietest moment of the test. A tone is a pitch that stands out; it is what people notice as a hum or a whine. Keep fans off speeds where one appears, and tell the owner when it is there at every speed, since that points to the pump or the graphics card. The pump column says what the pump was held at while it was heard: at 100% it adds its own noise to the row. A dash means it was left to its own setting.\n\n{table}\n"
        ),
        None if part_by_part => "\n### Sound under load\n\nNo microphone listened while the PC was loaded. How loud everything is was measured by itself, below, and holds under load as well.\n\n".into(),
        None => "\n### Sound\n\nNo microphone listened, so loudness is estimated from fan speed and nothing is known about tones or the graphics card's own noise.\n\n".into(),
    }
}

/// As the profile has it, with the groups by name: their ids are radio
/// addresses.
fn sound_parts(sound: &SoundProfile, labels: &[String]) -> Value {
    json!({
        "groups": sound.groups.iter().zip(labels).map(|(group, label)| json!({
            "name": label,
            "whole": group.whole,
            "fans": group.fans,
        })).collect::<Vec<_>>(),
        "pump": sound.pump,
        "room_below_db": sound.room_below_db,
        "steady_tones": sound.steady_tones,
        "ramps": sound.ramps.iter().map(|ramp| json!({
            "name": sound.groups.iter().position(|group| group.device_id == ramp.device_id).and_then(|index| labels.get(index)),
            "percent_per_second": ramp.percent_per_second.map(tenth),
            "louder_db": tenth(ramp.louder_db),
            "rpm_over": ramp.rpm_over,
        })).collect::<Vec<_>>(),
        "microphone": sound.microphone,
    })
}

/// The Sound part: every fan, group and pump speed by itself.
fn part_by_part(sound: &SoundProfile, labels: &[String]) -> String {
    let mut out = String::from(
        "\n### Sound, one part at a time\n\nMeasured with nothing loaded, everything but the named part at its slowest, and corrected for changes of the room. The figures are how many decibels louder the part made the PC than the PC at its slowest. The loudness of the groups in the tables above comes from here. A tone of a part is a pitch that follows its speed; the times per turn tell what it is (a fan with 9 blades hums at 9 per turn).\n\n| Part | ",
    );
    let mut percents: Vec<u8> = sound
        .groups
        .iter()
        .flat_map(|group| group.fans.iter().chain([&group.whole]))
        .chain(&sound.pump)
        .flat_map(|part| part.steps.iter().map(|step| step.percent))
        .collect();
    percents.sort_unstable();
    percents.dedup();
    for percent in &percents {
        let _ = write!(out, "{percent}% | ");
    }
    out.push_str("Its own tones |\n|---|");
    for _ in 0..=percents.len() {
        out.push_str("---|");
    }
    out.push('\n');
    let mut row = |name: &str, part: &PartSound| {
        let _ = write!(out, "| {name} | ");
        for percent in &percents {
            let step = part.steps.iter().find(|step| step.percent == *percent);
            let _ = match step {
                Some(step) => write!(
                    out,
                    "{:.1}{} | ",
                    step.added_db,
                    if step.unsure { " (unsure)" } else { "" }
                ),
                None => write!(out, "- | "),
            };
        }
        let tones: Vec<String> = part
            .tones
            .iter()
            .map(|tone| {
                format!(
                    "{:.1} per turn, up to {:.0} Hz (+{:.0})",
                    tone.per_turn, tone.hz, tone.prominence_db
                )
            })
            .collect();
        let _ = writeln!(out, "{} |", tones.join("; "));
    };
    for (group, label) in sound.groups.iter().zip(labels) {
        row(label, &group.whole);
        for (index, fan) in group.fans.iter().enumerate() {
            row(&format!("{label}, fan {} alone", index + 1), fan);
        }
    }
    if let Some(pump) = &sound.pump {
        row("Pump (percent of its own range)", pump);
    }
    if let Some(card) = &sound.card {
        row("Graphics card's fans (not for you to set)", card);
    }
    out.push('\n');
    if let Some(slowest) = sound.slowest_dbfs {
        let _ = writeln!(
            out,
            "- The PC at its slowest read {slowest:.1} dBFS, A-weighted. The microphone is not calibrated, so only differences mean anything."
        );
    }
    let name = |id: &String| {
        let at = sound.groups.iter().position(|group| group.device_id == *id);
        at.and_then(|index| labels.get(index)).cloned()
    };
    for clash in &sound.clashes {
        let mut parts: Vec<String> = clash.device_ids.iter().filter_map(name).collect();
        parts.extend(
            clash
                .pump
                .then(|| "the pump, as far along its own range".into()),
        );
        let _ = writeln!(
            out,
            "- Amplified: {} at one percent, between {}% and {}%, are up to {:.1} dB louder than their own noises add up to. {}",
            parts.join(" and "),
            clash.low_percent,
            clash.high_percent,
            clash.louder_db,
            match clash.apart_db {
                Some(apart) => format!("With one of them {APART_PERCENT}% faster it is up to {apart:.1} dB."),
                None => "A few percent apart they may not be.".into(),
            }
        );
    }
    for played in &sound.played {
        let _ = writeln!(
            out,
            "- The app's {:?} mode at a CPU temperature of {} °C was played: {:.1} dB louder than the slowest{}, where its parts add up to {:.1} dB.",
            played.mode,
            played.cpu_c,
            played.added_db,
            if played.unsure { " (unsure)" } else { "" },
            played.expected_db
        );
    }
    for ramp in &sound.ramps {
        let label = sound
            .groups
            .iter()
            .position(|group| group.device_id == ramp.device_id)
            .and_then(|index| labels.get(index));
        let Some(label) = label else { continue };
        let how = ramp
            .percent_per_second
            .map_or("in one jump".into(), |rate| {
                format!("at {rate:.0}% per second")
            });
        let _ = writeln!(
            out,
            "- {label} speeding up {how}: up to {:.1} dB louder on the way than once there, {} rpm past its final speed.",
            ramp.louder_db, ramp.rpm_over
        );
    }
    if !sound.ramps.is_empty() {
        out.push_str("\nWhere speeding up is louder than arriving, keep `up_percent_per_second` at or below a rate that was quiet.\n\n");
    }
    if let Some(below) = sound.room_below_db {
        let _ = writeln!(
            out,
            "The room by itself is about {:.0} dB under the PC at its slowest.",
            -below
        );
    }
    if !sound.steady_tones.is_empty() {
        let tones: Vec<String> = sound
            .steady_tones
            .iter()
            .map(|tone| format!("{:.0} Hz (+{:.0})", tone.hz, tone.prominence_db))
            .collect();
        let _ = writeln!(
            out,
            "Tones that were there whatever the fans and the pump did, so no curve can avoid them: {}.",
            tones.join(", ")
        );
    }
    out
}

fn sound_table(record: &RunRecord, labels: &[String]) -> Option<String> {
    let heard = heard(record);
    let quietest = heard
        .iter()
        .filter_map(|sound| mean(sound.levels.iter().copied()))
        .reduce(f32::min)?;
    let mut out = String::from("| Situation | ");
    for label in labels {
        let _ = write!(out, "{label} % | ");
    }
    out.push_str("Pump % | dB above the quietest | Tones (Hz, dB above their surroundings) |\n|");
    for _ in 0..labels.len() + 4 {
        out.push_str("---|");
    }
    out.push('\n');
    for sound in &heard {
        let speeds: Vec<String> = sound.speeds.iter().map(u8::to_string).collect();
        let tones: Vec<String> = lasting(sound)
            .iter()
            .map(|(hz, above)| format!("{hz:.0} (+{above:.0})"))
            .collect();
        let level = mean(sound.levels.iter().copied()).unwrap_or(quietest) - quietest;
        let _ = writeln!(
            out,
            "| {} | {} | {} | {level:.1} | {} |",
            sound.situation,
            speeds.join(" | "),
            sound.pump.map_or("-".into(), |percent| percent.to_string()),
            tones.join(", ")
        );
    }
    Some(out)
}

fn sound_data(record: &RunRecord) -> Value {
    let list: Vec<Value> = heard(record)
        .iter()
        .map(|sound| {
            let bands: Vec<f32> = (0..BAND_CENTRES_HZ.len())
                .filter_map(|band| {
                    mean(
                        sound
                            .bands
                            .iter()
                            .filter_map(|heard| heard.get(band))
                            .copied(),
                    )
                })
                .map(tenth)
                .collect();
            json!({
                "situation": sound.situation,
                "speeds": sound.speeds,
                "pump_percent": sound.pump,
                "level_db": mean(sound.levels.iter().copied()).map(tenth),
                "windows": sound.levels.len(),
                "bands_db": bands,
                "tones": lasting(sound).iter().map(|(hz, above)| json!({
                    "hz": tenth(*hz),
                    "prominence_db": tenth(*above),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({ "band_centres_hz": BAND_CENTRES_HZ, "heard": list })
}

fn above_quietest(floor: f32, excess: f32) -> f32 {
    if floor <= 0.0 {
        return 0.0;
    }
    power_to_db(floor + excess.max(0.0)) - power_to_db(floor)
}

fn bursts(profile: &CoolingProfile) -> Option<String> {
    let trace = profile.burst.as_ref()?;
    let range = |loaded: bool| {
        let readings = trace
            .samples
            .iter()
            .filter(|sample| sample.loaded == loaded)
            .map(|sample| sample.cpu_c);
        (
            readings.clone().fold(f32::MAX, f32::min),
            readings.fold(f32::MIN, f32::max),
        )
    };
    let (idle, loaded) = (range(false), range(true));
    let mut text = format!(
        "With the fans held at 60%, the CPU read {:.0} to {:.0} °C while its load was off and {:.0} to {:.0} °C while it was on, changing within a second or two. The app replayed this against each mode's curve:\n\n",
        idle.0, idle.1, loaded.0, loaded.1
    );
    for plan in &profile.modes {
        if let Some(figures) = plan.response_figures {
            let _ = writeln!(
                text,
                "- {}: fans changed direction {} times in {:.0} minutes with its response, {} times without one.",
                plan.mode.name(),
                figures.changes,
                figures.minutes,
                figures.before_changes
            );
        }
    }
    Some(text)
}

fn note_text(note: &PhaseNote) -> Option<String> {
    Some(match note {
        PhaseNote::CpuHalved { probe_c } => format!(
            "The CPU reached {probe_c:.0} °C at full load with every fan at 100%, so \"full\" here is half of its threads."
        ),
        PhaseNote::CpuSkipped { probe_c } => {
            format!("The CPU step was skipped: it reached {probe_c:.0} °C with every fan at 100%.")
        }
        PhaseNote::LimitAtFullSpeed {
            source, celsius, ..
        } => format!(
            "Under {} load something reached its limit ({celsius:.0} °C) with every fan at 100%.",
            source_name(*source)
        ),
        PhaseNote::GpuSkipped => "No game was started.".into(),
        PhaseNote::GpuUnsteady => "The game's load on the graphics card was not steady.".into(),
        PhaseNote::SinceFullTest { warmer_percent } => format!(
            "A later quick calibration found the CPU warming {warmer_percent:+.0}% per watt against the full test."
        ),
        PhaseNote::LimitSinceFullTest => "A later quick calibration reached a limit that this test did not at the same speeds.".into(),
        PhaseNote::FanDead { group, fan } => format!(
            "A later quick calibration saw fan {} of group {} stand still at 100%.",
            fan + 1,
            group + 1
        ),
        PhaseNote::PumpNotFollowing => return None,
    })
}

fn quantity_name(quantity: Quantity) -> &'static str {
    match quantity {
        Quantity::Cpu => "CPU °C",
        Quantity::Gpu => "Graphics card °C",
        Quantity::Liquid => "Liquid °C",
        Quantity::GpuFan => "Graphics card's own fan %",
    }
}

fn source_name(source: HeatSource) -> &'static str {
    match source {
        HeatSource::Cpu => "CPU",
        HeatSource::Gpu => "graphics card",
    }
}

fn summary(input: &ExportInput<'_>, labels: &[String]) -> Value {
    let (record, profile) = (input.record, input.profile);
    let groups: Vec<Value> = profile
        .groups
        .iter()
        .zip(labels)
        .map(|(group, label)| {
            json!({
                "label": label,
                "fans": group.fan_count,
                "min_percent": group.min_percent,
                "sweep": group.steps.iter().map(|step| json!({
                    "percent": step.pwm_percent,
                    "rpm": step.rpm,
                    "db_above_quietest": tenth(above_quietest(profile.floor_power, step.excess_power)),
                    "measured": step.measured,
                })).collect::<Vec<_>>(),
                "hum_bands": group.hum_bands,
            })
        })
        .collect();
    let settled: Vec<Value> = points(record)
        .into_iter()
        .map(|(load, point)| {
            let board: BTreeMap<String, f32> = point
                .extras
                .iter()
                .map(|(name, celsius)| (public_board(record, name), tenth(*celsius)))
                .collect();
            json!({
                "load": load,
                "speeds": point.speeds,
                "noise_db": tenth(noise_db(profile, &point.speeds)),
                "values": point.values.iter().map(|(quantity, value)| (quantity, tenth(*value))).collect::<BTreeMap<_, _>>(),
                "watts": point.power_w.map(tenth),
                "threads": point.load_threads,
                "board": board,
                "limit_reached": point.limit_reached,
                "board_too_hot": point.blocked,
                "unsure": point.low_confidence,
            })
        })
        .collect();
    json!({
        "groups": groups,
        "baseline": record.baseline,
        "idle_watts": record.idle_power,
        "settled_points": settled,
        "cpu_limit_c": profile.cpu_limit.map(tenth),
        "room_drift_c": profile.room_drift.map(tenth),
        "rooms": input.rooms,
        "sound": sound_data(record),
        "sound_parts": profile.sound.as_ref().map(|sound| sound_parts(sound, labels)),
        "pump": tested_pump(input).map(|(record, pump)| json!({
            "min_rpm": pump.min_rpm,
            "max_rpm": pump.max_rpm,
            "whine": pump.whine,
            "unheard_up_to": pump.unheard_up_to,
            "points": pump_rows(record).iter().map(|row| json!({
                "load": row.load,
                "speeds": row.fans,
                "pump_percent": row.percent,
                "values": row.values.iter().map(|(quantity, value)| (quantity, tenth(*value))).collect::<BTreeMap<_, _>>(),
                "watts": row.watts.map(tenth),
                "limit_reached": row.limit_reached,
                "unsure": row.unsure,
            })).collect::<Vec<_>>(),
            "sound": sound_data(record),
        })),
        "modes_tried": profile.checks,
        "bursts": profile.modes.iter().filter_map(|plan| {
            Some((plan.mode, plan.response_figures?))
        }).collect::<BTreeMap<_, _>>(),
    })
}

/// A shortened answer: one mode with the first two groups shown in full.
fn example_text(labels: &[String], with_pump: bool) -> String {
    let leg = |sensor: &str, points: &[(f32, f32)]| AnswerLeg {
        sensor: sensor.into(),
        points: points.to_vec(),
    };
    let groups: BTreeMap<String, AnswerGroup> = labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let group = AnswerGroup {
                legs: vec![leg(
                    "cpu",
                    &[
                        (40.0, 15.0),
                        (60.0, 25.0),
                        (70.0, 40.0),
                        (80.0, 60.0),
                        (90.0, 100.0),
                    ],
                )],
                response: Some(if index == 0 {
                    AnswerResponse::Exact(lianli_shared::fan_response::CurveResponse {
                        guard_celsius: None,
                        ..lianli_shared::fan_response::ResponsePreset::Smooth.response()
                    })
                } else {
                    AnswerResponse::Preset("smooth".into())
                }),
            };
            (label.clone(), group)
        })
        .collect();
    let quiet = AnswerMode {
        groups,
        pump: with_pump.then(|| AnswerGroup {
            legs: vec![leg("cpu", &[(50.0, 0.0), (75.0, 30.0), (90.0, 100.0)])],
            response: Some(AnswerResponse::Preset("smooth".into())),
        }),
        explanation: "Two or three sentences for the owner.".into(),
    };
    let answer = CoolingAnswer {
        format: ANSWER_FORMAT.into(),
        title: "A short name for this set".into(),
        modes: BTreeMap::from([(
            CoolingMode::Quiet.name().to_string(),
            serde_json::to_value(quiet).unwrap_or_default(),
        )]),
        advice: vec!["One change to the PC per line".into()],
        measure_next: Vec::new(),
    };
    serde_json::to_string_pretty(&answer).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::Checker;
    use crate::profile::testkit::hardware_run;
    use crate::profile::{build_profile, ExtraPoint};

    struct Rig {
        record: RunRecord,
        pump_part: Option<RunRecord>,
        profile: CoolingProfile,
        description: PcDescription,
        rooms: BTreeMap<TuningPart, RoomReadings>,
    }

    impl Rig {
        fn new() -> Self {
            let mut record = hardware_run();
            for (index, id) in [
                "aa:bb:cc:dd:ee:01",
                "aa:bb:cc:dd:ee:02",
                "aa:bb:cc:dd:ee:03",
            ]
            .iter()
            .enumerate()
            {
                record.groups[index].device_id = format!("wireless:{id}");
            }
            record.drives = vec!["Samsung SSD 990 PRO S6Z1NJ0W".into()];
            record.points[1]
                .extras
                .insert("Samsung SSD 990 PRO S6Z1NJ0W".into(), 52.0);
            record.points[1].extras.insert("MOS".into(), 61.0);
            let mut light = record.points[1].clone();
            light.load_threads = Some(2);
            record.extra_points.push(ExtraPoint {
                kind: ExtraKind::LightLoad,
                point: light,
                pump_percent: None,
            });
            let mut profile = build_profile(record.clone());
            profile.cpu_limit = Some(85.25);
            let group = |id: &str, label: &str, role| GroupDescription {
                device_id: format!("wireless:{id}"),
                label: label.into(),
                role,
                ..GroupDescription::default()
            };
            let description = PcDescription {
                groups: vec![
                    group("aa:bb:cc:dd:ee:01", "Rear", Some(FanRole::Intake)),
                    group("aa:bb:cc:dd:ee:03", "rear", None),
                ],
                comments:
                    "Card above wireless:aa:bb:cc:dd:ee:03, notes in C:\\Users\\Someone\\pc.txt"
                        .into(),
                ..PcDescription::default()
            };
            Self {
                record,
                pump_part: None,
                profile,
                description,
                rooms: BTreeMap::from([(
                    TuningPart::FansCpu,
                    RoomReadings {
                        start_c: Some(21.5),
                        end_c: None,
                    },
                )]),
            }
        }

        fn files(&self) -> BTreeMap<String, String> {
            build(&ExportInput {
                record: &self.record,
                pump_part: self.pump_part.as_ref(),
                profile: &self.profile,
                description: &self.description,
                rooms: &self.rooms,
                cpu: Some("AMD Ryzen 7 9800X3D"),
            })
            .into_iter()
            .map(|file| (file.name, file.text))
            .collect()
        }
    }

    fn heard(record: &RunRecord) -> crate::sound::SoundRecord {
        use crate::sound::{Part, SoundGroup, SoundRecord, Take};
        let take = |part: Part, added: f32| Take {
            part,
            at_s: 0.0,
            rpm: record
                .groups
                .iter()
                .map(|group| vec![900; usize::from(group.fan_count)])
                .collect(),
            pump_rpm: Some(2400),
            level_db: -70.0 + added,
            reference_db: -70.0,
            bands_db: Vec::new(),
            tones: Vec::new(),
            spectrum_db: Vec::new(),
            unsure: false,
            missed: false,
        };
        SoundRecord {
            created_unix: 1,
            groups: record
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
            references: vec![take(Part::Reference, 0.0)],
            takes: vec![
                take(
                    Part::Group {
                        group: 1,
                        percent: 45,
                    },
                    7.5,
                ),
                take(
                    Part::Fan {
                        group: 1,
                        fan: 2,
                        percent: 60,
                    },
                    4.25,
                ),
                take(Part::Pump { percent: 14 }, 0.2),
            ],
            ..SoundRecord::default()
        }
    }

    #[test]
    fn every_part_that_was_listened_to_is_in_the_export_by_name() {
        let mut rig = Rig::new();
        let sound = heard(&rig.record);
        rig.profile =
            crate::profile::build_profile_with_parts(rig.record.clone(), None, Some(&sound));
        let files = rig.files();
        let row = |start: &str| {
            files["INSTRUCTIONS.md"]
                .lines()
                .find(|line| line.starts_with(start))
                .unwrap_or_else(|| panic!("no row {start}"))
                .to_owned()
        };
        let labels = labels(&rig.profile, &rig.description);
        assert!(
            files["INSTRUCTIONS.md"].contains(&format!("| {} | - | 7.5 |", labels[1]))
                || files["INSTRUCTIONS.md"].contains("| 7.5 |")
        );
        assert!(row(&format!("| {}, fan 3 alone", labels[1])).contains("4.2"));
        assert!(row("| Pump (percent").contains("0.2"));
        let summary: Value = serde_json::from_str(&files["summary.json"]).unwrap();
        assert_eq!(summary["sound_parts"]["groups"][1]["name"], labels[1]);
        assert!(!files["INSTRUCTIONS.md"].contains("loudness is estimated"));

        // The same load at faster fans is cooler, and louder.
        let mut settled: Vec<(u64, f64)> = summary["settled_points"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|point| {
                let speeds = point["speeds"].as_array()?;
                let sum = speeds.iter().filter_map(Value::as_u64).sum();
                Some((sum, point["noise_db"].as_f64()?))
            })
            .collect();
        settled.sort_by_key(|point| point.0);
        let (slowest, fastest) = (settled[0], settled[settled.len() - 1]);
        assert!(
            fastest.0 > slowest.0 && fastest.1 > slowest.1 + 3.0,
            "{settled:?}"
        );
    }

    #[test]
    fn the_export_carries_no_address_serial_drive_model_or_path() {
        let mut rig = Rig::new();
        let sound = heard(&rig.record);
        rig.profile.sound = Some(crate::sound_map::sound_profile(&sound));
        let files = rig.files();
        assert_eq!(files.len(), 4);
        for (name, text) in &files {
            let lower = text.to_ascii_lowercase();
            for private in [
                "wireless:",
                "aa:bb",
                "0416:",
                "samsung",
                "s6z1nj0w",
                "someone",
                "users",
            ] {
                assert!(!lower.contains(private), "{name} contains {private}");
            }
        }
        assert!(files["INSTRUCTIONS.md"].contains("Drive 1 52"));
        assert!(files["INSTRUCTIONS.md"].contains("MOS 61"));
    }

    #[test]
    fn the_modes_as_they_were_tried_stand_beside_what_was_expected() {
        use lianli_shared::tuning::{CheckedLoad, ModeCheck};
        let mut rig = Rig::new();
        assert!(!rig.files()["INSTRUCTIONS.md"].contains("as they were tried"));
        rig.profile.checks = vec![ModeCheck {
            mode: CoolingMode::Quiet,
            load: CheckedLoad::Full,
            speeds: vec![60, 70, 55],
            pump_percent: Some(65),
            cpu_c: 85.2,
            lost_power_percent: Some(2.4),
            expected_lost_percent: Some(1.8),
            loudness_db: Some(9.1),
            expected_loudness_db: None,
            limit_reached: false,
            unsure: false,
        }];
        let files = rig.files();
        let row = "| Quiet | Full | 60 | 70 | 55 | 65 | 85.2 | 2.4 (1.8) | 9.1 |  |";
        assert!(files["INSTRUCTIONS.md"].contains(row));
        assert!(files["summary.json"].contains("modes_tried"));
    }

    #[test]
    fn what_was_heard_is_given_by_speed_with_only_the_tones_that_last() {
        use crate::profile::SoundSample;
        let mut rig = Rig::new();
        assert!(rig.files()["INSTRUCTIONS.md"].contains("No microphone listened"));
        let sample = |speed: u8, level_db: f32, tones: &[f32], usable| SoundSample {
            at_s: 1.0,
            phase: TuningPhase::CpuHeat,
            step: 1,
            speeds: vec![speed; 3],
            pump_percent: None,
            loaded: true,
            level_db,
            usable,
            bands_db: vec![level_db; 24],
            tones: tones
                .iter()
                .map(|hz| Tone {
                    hz: *hz,
                    prominence_db: 12.0,
                })
                .collect(),
        };
        rig.record.sounds = vec![
            sample(30, -60.0, &[], true),
            sample(60, -51.0, &[241.0], true),
            sample(60, -49.0, &[239.0, 3000.0], true),
            sample(60, -50.0, &[240.0], true),
            sample(60, -10.0, &[500.0], false),
        ];
        let files = rig.files();
        let row = files["INSTRUCTIONS.md"]
            .lines()
            .find(|line| line.starts_with("| CPU load | 60"))
            .expect("a row for 60%")
            .to_owned();
        assert_eq!(row, "| CPU load | 60 | 60 | 60 | - | 10.0 | 240 (+12) |");
        let summary: Value = serde_json::from_str(&files["summary.json"]).unwrap();
        assert_eq!(summary["sound"]["heard"][1]["windows"], 3);
    }

    #[test]
    fn labels_come_from_the_user_or_the_alphabet_and_never_repeat() {
        let rig = Rig::new();
        assert_eq!(
            labels(&rig.profile, &rig.description),
            ["Rear", "Group B", "rear 2"]
        );
    }

    #[test]
    fn the_instructions_alone_name_every_group_sensor_and_mode_and_leave_no_gap() {
        let rig = Rig::new();
        let files = rig.files();
        let text = &files["INSTRUCTIONS.md"];
        assert!(!text.contains("{{"), "an unfilled placeholder is left");
        let guess: CoolingAnswer = serde_json::from_str(&files["answer_app.json"]).unwrap();
        for (mode, value) in &guess.modes {
            assert!(text.contains(mode.as_str()));
            let mode: AnswerMode = serde_json::from_value(value.clone()).unwrap();
            for (label, group) in &mode.groups {
                assert!(text.contains(&format!("`{label}`")), "{label}");
                assert!(text.contains(&format!("`{}`", group.legs[0].sensor)));
            }
        }
        for wanted in [
            "CPU light, 2 threads",
            "AMD Ryzen 7 9800X3D",
            "21.5 °C at the start",
            "holds itself at about 85.2",
            "The Game part of the test has not been run",
            ANSWER_FORMAT,
        ] {
            assert!(text.contains(wanted), "missing: {wanted}");
        }
    }

    #[test]
    fn the_apps_guess_keeps_to_the_slowest_speeds_the_rules_state() {
        let mut rig = Rig::new();
        // The rear fans cool nothing here, so no mode sets them.
        rig.record.points[1] = SteadyPoint {
            speeds: rig.record.points[1].speeds.clone(),
            ..rig.record.points[0].clone()
        };
        rig.record.floor_db = Some(-60.0);
        rig.record.groups[0].levels_db = (0..9)
            .map(|step| Some(if step <= 3 { -60.0 } else { -40.0 }))
            .collect();
        rig.profile = build_profile(rig.record.clone());
        assert_eq!(rig.profile.modes[0].groups[0], GroupSetting::Untouched);
        let files = rig.files();
        assert!(files["INSTRUCTIONS.md"].contains("Rear never runs below 40%"));
        let guess: CoolingAnswer = serde_json::from_str(&files["answer_app.json"]).unwrap();
        for (name, mode) in guess.modes {
            let mode: AnswerMode = serde_json::from_value(mode).unwrap();
            let points = &mode.groups["Rear"].legs[0].points;
            assert!(
                points.iter().all(|point| point.1 >= 40.0),
                "{name}: {points:?}"
            );
        }
    }

    #[test]
    fn the_apps_guess_and_the_example_both_pass_the_check() {
        let rig = Rig::new();
        let files = rig.files();
        let labels = labels(&rig.profile, &rig.description);
        let checker = Checker {
            record: &rig.record,
            pump_part: rig.pump_part.as_ref(),
            profile: &rig.profile,
            labels: &labels,
            on_cpu_radiator: &on_cpu_radiator(&rig.profile, &rig.description),
        };
        let guess = checker.check(&files["answer_app.json"], 1).unwrap();
        let modes: Vec<CoolingMode> = guess.modes.iter().map(|plan| plan.mode).collect();
        assert_eq!(modes, CoolingMode::BUILT);
        assert!(
            !guess.notes.iter().any(|note| note.refused),
            "{:?}",
            guess.notes
        );

        let example = checker.check(&files["INSTRUCTIONS.md"], 1).unwrap();
        assert_eq!(example.modes.len(), 2);
        assert!(!example.notes.iter().any(|note| note.refused));
    }

    #[test]
    fn a_tested_pump_is_shown_by_speed_and_asked_for_in_the_answer() {
        let mut rig = Rig::new();
        assert!(rig.files()["INSTRUCTIONS.md"].contains("Leave `pump` out of your answer"));

        let mut part = hardware_run();
        part.pump = Some(crate::conductor::PumpInfo {
            device_id: "hid:0416:7398:1".into(),
            min_rpm: 2200,
            max_rpm: 3800,
        });
        let mut slowed = part.points[0].values.clone();
        *slowed.get_mut(&Quantity::Cpu).unwrap() += 0.5;
        part.pump_points = vec![crate::profile::PumpPoint {
            percent: 0,
            rpm: Some(2210),
            idle: false,
            values: slowed,
            gap: None,
            power_w: part.points[0].power_w,
            limit_reached: false,
            low_confidence: false,
        }];
        let mut light = part.points[1].clone();
        light.load_threads = Some(2);
        part.extra_points = vec![ExtraPoint {
            kind: ExtraKind::PumpLightLoad,
            point: light,
            pump_percent: Some(50),
        }];
        rig.profile =
            crate::profile::build_profile_with_parts(rig.record.clone(), Some(&part), None);
        rig.pump_part = Some(part);
        let files = rig.files();
        let text = &files["INSTRUCTIONS.md"];
        assert!(!text.contains("0416"));
        for wanted in ["| 0 | 2200 |", "| 50 | 3000 |", "\"pump\": {"] {
            assert!(text.contains(wanted), "missing: {wanted}");
        }

        let labels = labels(&rig.profile, &rig.description);
        let checker = Checker {
            record: &rig.record,
            pump_part: rig.pump_part.as_ref(),
            profile: &rig.profile,
            labels: &labels,
            on_cpu_radiator: &on_cpu_radiator(&rig.profile, &rig.description),
        };
        for file in ["answer_app.json", "INSTRUCTIONS.md"] {
            let set = checker.check(&files[file], 1).unwrap();
            assert!(!set.notes.iter().any(|note| note.refused));
            assert!(set.modes.iter().all(|plan| plan.pump.is_some()), "{file}");
        }
    }

    #[test]
    fn a_slowed_pump_is_shown_with_the_fan_speeds_it_was_measured_at() {
        let mut rig = Rig::new();
        let mut part = hardware_run();
        part.pump = Some(crate::conductor::PumpInfo {
            device_id: "hid:0416:7398:1".into(),
            min_rpm: 2200,
            max_rpm: 3800,
        });
        part.points.truncate(1);
        part.points[0].speeds = vec![60; part.groups.len()];
        part.pump_points = vec![crate::profile::PumpPoint {
            percent: 50,
            rpm: Some(3000),
            idle: false,
            values: part.points[0].values.clone(),
            gap: None,
            power_w: part.points[0].power_w,
            limit_reached: false,
            low_confidence: false,
        }];
        rig.profile =
            crate::profile::build_profile_with_parts(rig.record.clone(), Some(&part), None);
        let threads = part.cpu_load_threads;
        rig.pump_part = Some(part);
        let files = rig.files();
        let fans = "60 | ".repeat(rig.record.groups.len());
        let row = format!("| CPU full, {threads} threads | {fans}50 | 3000 |");
        assert!(files["INSTRUCTIONS.md"].contains(&row), "missing: {row}");

        let summary: Value = serde_json::from_str(&files["summary.json"]).unwrap();
        let points = summary["pump"]["points"].as_array().unwrap();
        let slowed = points.iter().find(|point| point["pump_percent"] == 50);
        assert_eq!(
            slowed.unwrap()["speeds"],
            json!(vec![60; rig.record.groups.len()])
        );
    }

    #[test]
    fn a_part_that_another_program_disturbed_is_named_for_the_ai() {
        let mut rig = Rig::new();
        assert!(!rig.files()["INSTRUCTIONS.md"].contains("Another program was probably busy"));
        let ui = lianli_shared::ui_message::UiMessage::new("daemon.tuning.finding.loadUnsteady");
        rig.profile
            .findings
            .push(lianli_shared::tuning::CoolingFinding {
                code: "loadUnsteady".into(),
                message: String::new(),
                ui: ui.param("low", 127).param("high", 137),
                device_id: None,
                part: Some(TuningPart::Pump),
            });
        let text = &rig.files()["INSTRUCTIONS.md"];
        assert!(
            text.contains("busy during the Pump part: the same CPU load drew 137 W against 127 W.")
        );
    }

    #[test]
    fn the_summary_is_sound_json_with_every_settled_point() {
        let rig = Rig::new();
        let summary: Value = serde_json::from_str(&rig.files()["summary.json"]).unwrap();
        let expected = rig.record.points.len()
            + rig.record.extra_points.len()
            + usize::from(rig.record.idle_min.is_some())
            + usize::from(rig.record.reference_repeat.is_some());
        assert_eq!(
            summary["settled_points"].as_array().unwrap().len(),
            expected
        );
        assert_eq!(summary["groups"][0]["label"], "Rear");
        assert_eq!(summary["cpu_limit_c"].as_f64().unwrap().round(), 85.0);
    }
}
