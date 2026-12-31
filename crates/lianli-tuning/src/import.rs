//! Turns an answer into modes. Nothing in an answer is trusted: every curve
//! is bounded here before it can reach a fan.

use crate::curves::{cpu_coolers, full_speed_at, protected, pump_protected, response_for};
use crate::export::public_board;
use crate::limits::{
    protection_floor, response_start, HEAT_MID_PERCENT, PROTECT_WITHIN_SECONDS,
    RESPONSE_GUARD_ABOVE_LIMIT,
};
use crate::loudness::slowest_worth_running;
use crate::parts::{add_part_legs, part_full_at};
use crate::profile::{least_speeds, RunRecord};
use crate::replay::{judge, prompt_enough};
use lianli_shared::cooling_answer::{
    AnswerGroup, AnswerLeg, AnswerMode, CoolingAnswer, ANSWER_FORMAT, MAX_ANSWER_BYTES, MAX_LEGS,
    MAX_LEG_POINTS,
};
use lianli_shared::fan::interpolate_curve;
use lianli_shared::fan_response::{fitted, CurveResponse};
use lianli_shared::tuning::{
    CoolingMode, CoolingProfile, GroupSetting, ImportNote, ImportedSet, LegSource, ModePlan,
    PlanLeg, Quantity, SteadyPoint, TempSensor,
};
use lianli_shared::ui_message::UiMessage;
use std::collections::BTreeMap;

const MAX_LINES: usize = 10;
const MAX_LINE_CHARS: usize = 1_000;
const MAX_EXPLANATION_CHARS: usize = 4_000;
const MAX_NOTES: usize = 200;
const MEASURED_RAMP_DEGREES: f32 = 5.0;
/// Where a curve that never reaches full speed starts towards it, below its
/// full-speed temperature.
const CLIMB_DEGREES: f32 = 10.0;
/// The pump's name in notes. The app shows its own word for it.
const PUMP_LABEL: &str = "Pump";

/// Why an answer as a whole cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportRefusal {
    TooLarge,
    NotJson { detail: String },
    WrongFormat { found: String },
    NoModes,
}

struct Notes(Vec<ImportNote>);

impl Notes {
    fn add(&mut self, mode: Option<CoolingMode>, refused: bool, key: &str, english: String) {
        self.with(mode, refused, key, &[], english);
    }

    fn with(
        &mut self,
        mode: Option<CoolingMode>,
        refused: bool,
        key: &str,
        params: &[(&str, String)],
        english: String,
    ) {
        if self.0.len() >= MAX_NOTES {
            return;
        }
        let mut ui = UiMessage::new(format!("daemon.tuning.import.{key}"));
        for (name, value) in params {
            ui = ui.param(name, value);
        }
        self.0.push(ImportNote {
            mode,
            refused,
            message: english,
            ui,
        });
    }
}

/// What the check needs to know about the PC.
pub struct Checker<'a> {
    pub record: &'a RunRecord,
    /// The finished Pump part, where there is one.
    pub pump_part: Option<&'a RunRecord>,
    pub profile: &'a CoolingProfile,
    /// One per group, in profile order.
    pub labels: &'a [String],
    /// Which groups the owner put on the CPU cooler's radiator.
    pub on_cpu_radiator: &'a [bool],
}

/// Finds the JSON in an answer pasted whole, with prose and fences around it.
fn parse(text: &str) -> Result<CoolingAnswer, ImportRefusal> {
    if text.len() > MAX_ANSWER_BYTES {
        return Err(ImportRefusal::TooLarge);
    }
    let mut blocks: Vec<&str> = vec![text.trim()];
    blocks.extend(text.split("```").skip(1).step_by(2).map(|block| {
        let block = block.trim_start_matches(|letter: char| letter.is_ascii_alphanumeric());
        block.trim()
    }));
    if let (Some(first), Some(last)) = (text.find('{'), text.rfind('}')) {
        if first < last {
            blocks.push(&text[first..=last]);
        }
    }
    let mut detail = "no JSON object was found".to_string();
    let mut wrong = None;
    for block in blocks.into_iter().filter(|block| block.starts_with('{')) {
        match serde_json::from_str::<CoolingAnswer>(block) {
            Ok(answer) if answer.format == ANSWER_FORMAT => return Ok(answer),
            Ok(answer) => wrong = Some(answer.format),
            Err(error) => detail = error.to_string(),
        }
    }
    Err(match wrong {
        Some(found) => ImportRefusal::WrongFormat {
            found: short(&found, 60),
        },
        None => ImportRefusal::NotJson { detail },
    })
}

fn short(text: &str, chars: usize) -> String {
    text.trim().chars().take(chars).collect()
}

fn lines(list: Vec<String>) -> Vec<String> {
    list.into_iter()
        .map(|line| short(&line, MAX_LINE_CHARS))
        .filter(|line| !line.is_empty())
        .take(MAX_LINES)
        .collect()
}

fn sensor_named(name: &str) -> Option<TempSensor> {
    match name.trim().to_ascii_lowercase().as_str() {
        "cpu" => Some(TempSensor::Cpu),
        "gpu" => Some(TempSensor::Gpu),
        "liquid" => Some(TempSensor::Liquid),
        _ => None,
    }
}

type Refused = (&'static str, Vec<(&'static str, String)>, String);

impl Checker<'_> {
    pub fn check(&self, text: &str, now_unix: u64) -> Result<ImportedSet, ImportRefusal> {
        let answer = parse(text)?;
        let mut notes = Notes(Vec::new());
        let mut set = ImportedSet {
            title: short(&answer.title, 120),
            imported_unix: now_unix,
            advice: lines(answer.advice),
            measure_next: lines(answer.measure_next),
            answer: text.to_owned(),
            labels: self.labels.to_vec(),
            ..ImportedSet::default()
        };
        for (name, value) in answer.modes {
            let wanted = name.trim().to_ascii_lowercase();
            let Some(mode) = CoolingMode::ALL
                .into_iter()
                .find(|mode| mode.name() == wanted)
            else {
                let what = short(&name, 40);
                notes.with(
                    None,
                    false,
                    "unknownMode",
                    &[("name", what.clone())],
                    format!("The mode \"{what}\" is not one the app knows, so it was left out"),
                );
                continue;
            };
            // "Quiet" beside "quiet": the first that stood is the one kept.
            if set.modes.iter().any(|plan| plan.mode == mode) {
                continue;
            }
            let parsed = serde_json::from_value::<AnswerMode>(value);
            if mode == CoolingMode::Full {
                let forced = parsed.as_ref().map_or(true, |mode| !all_full(mode));
                if forced {
                    notes.add(
                        Some(mode),
                        false,
                        "fullForced",
                        "Full always runs every fan at 100%".into(),
                    );
                }
                continue;
            }
            let asked = match parsed {
                Ok(asked) => asked,
                Err(error) => {
                    let detail = short(&error.to_string(), 160);
                    notes.with(
                        Some(mode),
                        true,
                        "unreadableMode",
                        &[("detail", detail.clone())],
                        format!("This mode could not be read: {detail}"),
                    );
                    continue;
                }
            };
            match self.mode(mode, &asked, &mut notes) {
                Ok(plan) => {
                    set.explanations
                        .insert(mode, short(&asked.explanation, MAX_EXPLANATION_CHARS));
                    set.modes.push(plan);
                }
                Err((key, params, english)) => {
                    notes.with(Some(mode), true, key, &params, english);
                }
            }
        }
        if set.modes.is_empty() && notes.0.is_empty() {
            return Err(ImportRefusal::NoModes);
        }
        if !set.modes.is_empty() {
            let full = GroupSetting::Constant { percent: 100 };
            set.modes.push(ModePlan {
                mode: CoolingMode::Full,
                pump: self.profile.pump.as_ref().map(|_| full.clone()),
                groups: vec![full; self.profile.groups.len()],
                predictions: Vec::new(),
                response: None,
                response_figures: None,
                group_responses: Vec::new(),
                pump_response: None,
                also: Vec::new(),
            });
        }
        set.modes.sort_by_key(|plan| plan.mode);
        set.notes = notes.0;
        Ok(set)
    }

    fn mode(
        &self,
        mode: CoolingMode,
        asked: &AnswerMode,
        notes: &mut Notes,
    ) -> Result<ModePlan, Refused> {
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        for name in asked.groups.keys() {
            if !self.labels.iter().any(|label| same(label, name)) {
                let what = short(name, 60);
                notes.with(
                    Some(mode),
                    false,
                    "unknownGroup",
                    &[("group", what.clone())],
                    format!("There is no fan group called \"{what}\", so it was left out"),
                );
            }
        }
        // Held back until the mode is known to stand, so a refused one shows
        // only why.
        let mut changes = Notes(Vec::new());
        let mut groups = Vec::new();
        let mut group_responses = Vec::new();
        let mut also: Vec<Vec<PlanLeg>> = Vec::new();
        let coolers = cpu_coolers(self.profile, self.on_cpu_radiator);
        for (index, label) in self.labels.iter().enumerate() {
            let found = asked.groups.iter().find(|(name, _)| same(label, name));
            let Some((_, group)) = found else {
                return Err((
                    "missingGroup",
                    vec![("group", label.clone())],
                    format!("It says nothing about {label}"),
                ));
            };
            let ((sensor, asked), others) = self.legs(label, group, coolers[index])?;
            let points = self.curve(mode, index, label, sensor, asked, &mut changes);
            also.push(
                others
                    .into_iter()
                    .map(|(follows, asked)| {
                        let points = match &follows {
                            LegSource::Sensor(sensor) => {
                                self.curve(mode, index, label, *sensor, asked, &mut changes)
                            }
                            LegSource::Part(part) => self.part_leg(index, part, asked),
                        };
                        PlanLeg { follows, points }
                    })
                    .collect(),
            );
            group_responses.push(self.response(mode, label, group, sensor, &points, &mut changes));
            groups.push(GroupSetting::Curve { sensor, points });
        }
        let pump = self.pump(mode, asked, &mut changes)?;
        notes.0.extend(changes.0);
        let response_figures = self.figures(&groups, &group_responses);
        let (pump, pump_response) = pump.unzip();
        let mut plan = ModePlan {
            mode,
            groups,
            pump,
            predictions: Vec::new(),
            response: None,
            response_figures,
            group_responses,
            pump_response: pump_response.flatten(),
            also,
        };
        // What the app knows a group to cool, it cools in an answer too.
        add_part_legs(&mut plan, &self.profile.helps, &least_speeds(self.profile));
        Ok(plan)
    }

    /// A board or drive's curve, which must have the fans at full speed in
    /// time and never below what they run at.
    fn part_leg(&self, group: usize, part: &str, asked: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
        let group = &self.profile.groups[group];
        let min = f32::from(slowest_worth_running(group, self.profile.floor_power));
        let full_at = part_full_at(part);
        let mut points: Vec<(f32, f32)> = asked
            .into_iter()
            .map(|(celsius, percent)| (celsius, percent.max(min)))
            .collect();
        if interpolate_curve(&points, full_at) < 99.5 {
            points.retain(|point| point.0 < full_at - 0.05);
            points.push((full_at, 100.0));
        }
        points
    }

    /// The pump's curve, in percent of its speed range. Without one it gets
    /// the app's own for the mode: left alone, it would keep whatever the mode
    /// before this one gave it.
    fn pump(
        &self,
        mode: CoolingMode,
        asked: &AnswerMode,
        notes: &mut Notes,
    ) -> Result<Option<(GroupSetting, Option<CurveResponse>)>, Refused> {
        let (asked, pump) = match (&asked.pump, &self.profile.pump) {
            (None, None) => return Ok(None),
            (None, Some(_)) => {
                notes.add(
                    Some(mode),
                    false,
                    "pumpLeft",
                    "It says nothing about the pump, so the app's own setting is used".into(),
                );
                // The app has no Gaming mode of its own.
                let own = match mode {
                    CoolingMode::Gaming => CoolingMode::Normal,
                    other => other,
                };
                let plan = self.profile.modes.iter().find(|plan| plan.mode == own);
                return Ok(plan.and_then(|plan| {
                    let setting = plan.pump.clone()?;
                    let response = match &setting {
                        GroupSetting::Curve { sensor, .. } => {
                            response_for(plan, self.profile.cpu_limit, *sensor)
                        }
                        _ => None,
                    };
                    Some((setting, response))
                }));
            }
            (Some(_), None) => {
                notes.add(
                    Some(mode),
                    false,
                    "pumpNotTested",
                    "The pump has not been calibrated, so its curve was left out".into(),
                );
                return Ok(None);
            }
            (Some(asked), Some(pump)) => (asked, pump),
        };
        let label = PUMP_LABEL;
        let ((sensor, mut points), dropped) = self.legs(label, asked, true)?;
        for (follows, _) in &dropped {
            let name = match follows {
                LegSource::Sensor(sensor) => sensor_key(*sensor).to_owned(),
                LegSource::Part(part) => public_board(self.record, part),
            };
            notes.with(
                Some(mode),
                false,
                "legDropped",
                &[("group", label.into()), ("sensor", name.clone())],
                format!("{label} can follow one sensor, so its curve for {name} was left out"),
            );
        }
        self.reach_full(mode, label, sensor, &mut points, notes);
        let protected = pump_protected(&points, sensor, pump);
        if protected != points {
            points = protected;
            self.note_protection(mode, label, notes);
        }
        if self.raise_to_measured(&mut points, sensor, |celsius| {
            self.pump_floor(sensor, celsius)
        }) {
            self.note_measured(mode, label, notes);
        }
        never_falling(&mut points);
        let response = self.response(mode, label, asked, sensor, &points, notes);
        Ok(Some((GroupSetting::Curve { sensor, points }, response)))
    }

    /// The slowest the pump ran while this sensor was at least this hot
    /// without anything reaching a limit.
    fn pump_floor(&self, sensor: TempSensor, celsius: f32) -> Option<f32> {
        if celsius < protection_floor(sensor).0 {
            return None;
        }
        let record = self.pump_part.unwrap_or(self.record);
        let at_full = record
            .points
            .iter()
            .map(|point| (100, point.limit_reached, &point.values));
        let slowed = record
            .pump_points
            .iter()
            .map(|point| (point.percent, point.limit_reached, &point.values));
        let lighter = record.extra_points.iter().filter_map(|extra| {
            let point = &extra.point;
            Some((extra.pump_percent?, point.limit_reached, &point.values))
        });
        at_full
            .chain(slowed)
            .chain(lighter)
            .filter(|(_, limit, _)| !limit)
            .filter(|(_, _, values)| {
                values
                    .get(&Quantity::from(sensor))
                    .is_some_and(|value| *value >= celsius - 1.0)
            })
            .map(|(percent, _, _)| f32::from(percent))
            .reduce(f32::min)
    }

    fn note_protection(&self, mode: CoolingMode, label: &str, notes: &mut Notes) {
        notes.with(
            Some(mode),
            false,
            "raisedToProtection",
            &[("group", label.into())],
            format!("{label} was raised where it ran slowly while hot"),
        );
    }

    fn note_measured(&self, mode: CoolingMode, label: &str, notes: &mut Notes) {
        notes.with(
            Some(mode),
            false,
            "raisedToMeasured",
            &[("group", label.into())],
            format!("{label} was raised where it was slower than anything the calibration tried"),
        );
    }

    fn reach_full(
        &self,
        mode: CoolingMode,
        label: &str,
        sensor: TempSensor,
        points: &mut Vec<(f32, f32)>,
        notes: &mut Notes,
    ) {
        let full_at = full_speed_at(self.profile, sensor);
        if interpolate_curve(points, full_at) >= 99.5 {
            return;
        }
        // Kept as asked until the climb has to begin.
        let climb = full_at - CLIMB_DEGREES;
        let asked = interpolate_curve(points, climb);
        points.retain(|point| point.0 < full_at - 0.05);
        if points.last().is_none_or(|point| point.0 < climb) {
            points.push((climb, asked));
        }
        points.push((full_at, 100.0));
        notes.with(
            Some(mode),
            false,
            "extendedToFull",
            &[
                ("group", label.into()),
                ("celsius", format!("{full_at:.0}")),
            ],
            format!("{label} was made to reach 100% by {full_at:.0} °C"),
        );
    }

    /// The curve a group is led by, and the others it answers to as well.
    /// What the CPU depends on is led by the CPU or its liquid: following the
    /// graphics card alone, it would stand still while the CPU was at its
    /// hottest. A board or drive never leads, because its readings are slow
    /// and may be missing.
    #[allow(clippy::type_complexity)]
    fn legs(
        &self,
        label: &str,
        group: &AnswerGroup,
        cools_cpu: bool,
    ) -> Result<
        (
            (TempSensor, Vec<(f32, f32)>),
            Vec<(LegSource, Vec<(f32, f32)>)>,
        ),
        Refused,
    > {
        if group.legs.is_empty() || group.legs.len() > MAX_LEGS {
            return Err((
                "legCount",
                vec![("group", label.into())],
                format!("{label} needs between one and four curves"),
            ));
        }
        let mut legs = Vec::new();
        for leg in &group.legs {
            legs.push(self.leg(label, leg)?);
        }
        // The one that would cool the most when its own sensor is hot leads.
        let demand = |leg: usize| match &legs[leg].0 {
            LegSource::Sensor(sensor) => {
                let near_full = full_speed_at(self.profile, *sensor) - 5.0;
                Some(interpolate_curve(&legs[leg].1, near_full))
            }
            LegSource::Part(_) => None,
        };
        let gpu = LegSource::Sensor(TempSensor::Gpu);
        let lead = (0..legs.len())
            .filter(|leg| !cools_cpu || legs[*leg].0 != gpu)
            .filter_map(|leg| Some((leg, demand(leg)?)))
            .reduce(|best, next| if next.1 > best.1 { next } else { best });
        let Some((lead, _)) = lead else {
            if !cools_cpu {
                return Err((
                    "onlyParts",
                    vec![("group", label.into())],
                    format!("{label} follows only a board or drive. It must follow the CPU, the graphics card or the liquid as well"),
                ));
            }
            return Err((
                "cpuNotFollowed",
                vec![("group", label.into())],
                format!("The CPU depends on {label}, which does not follow its temperature"),
            ));
        };
        let (LegSource::Sensor(sensor), asked) = legs.remove(lead) else {
            unreachable!("only a sensor leads");
        };
        let same = LegSource::Sensor(sensor);
        legs.retain(|leg| leg.0 != same);
        Ok(((sensor, asked), legs))
    }

    /// A board or drive temperature by the name the export gives it.
    fn part_named(&self, name: &str) -> Option<String> {
        self.held_points()
            .flat_map(|point| point.extras.keys())
            .find(|part| public_board(self.record, part).eq_ignore_ascii_case(name.trim()))
            .cloned()
    }

    fn curve(
        &self,
        mode: CoolingMode,
        index: usize,
        label: &str,
        sensor: TempSensor,
        mut points: Vec<(f32, f32)>,
        notes: &mut Notes,
    ) -> Vec<(f32, f32)> {
        let group_params =
            |name: &'static str, value: String| vec![("group", label.to_string()), (name, value)];

        let group = &self.profile.groups[index];
        let min = slowest_worth_running(group, self.profile.floor_power);
        if points.iter().any(|point| point.1 < f32::from(min)) {
            for point in &mut points {
                point.1 = point.1.max(f32::from(min));
            }
            let (key, english) = if min <= group.min_percent {
                (
                    "raisedToMinimum",
                    format!("{label} was raised to {min}%, the slowest its fans run reliably"),
                )
            } else if group.chosen_min.is_some() {
                (
                    "raisedToChosen",
                    format!("{label} was raised to {min}%, the slowest speed you set for it"),
                )
            } else {
                (
                    "raisedToUnheard",
                    format!("{label} was raised to {min}%; it is no quieter below that"),
                )
            };
            notes.with(
                Some(mode),
                false,
                key,
                &group_params("percent", min.to_string()),
                english,
            );
        }

        self.reach_full(mode, label, sensor, &mut points, notes);
        let raised = protected(&points, sensor, min);
        if raised != points {
            points = raised;
            self.note_protection(mode, label, notes);
        }

        if self.raise_to_measured(&mut points, sensor, |celsius| {
            self.measured_floor(index, sensor, celsius)
        }) {
            self.note_measured(mode, label, notes);
        }
        if let Some((from, percent)) = self.board_floor(index, sensor) {
            points.push((from - 0.5, interpolate_curve(&points, from - 0.5)));
            points.push((from, interpolate_curve(&points, from)));
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            points.dedup_by(|a, b| (a.0 - b.0).abs() < 0.05);
            let lifted = self.raise(&mut points, |celsius| {
                (celsius >= from - 0.01).then_some(percent)
            });
            if lifted {
                notes.with(
                    Some(mode),
                    false,
                    "raisedToBoard",
                    &group_params("percent", format!("{percent:.0}")),
                    format!("{label} was raised to {percent:.0}% to keep a board or drive cool"),
                );
            }
        }
        never_falling(&mut points);
        points
    }

    fn leg(&self, label: &str, leg: &AnswerLeg) -> Result<(LegSource, Vec<(f32, f32)>), Refused> {
        let group = || ("group", label.to_string());
        let follows = match sensor_named(&leg.sensor) {
            Some(sensor) if self.profile.sources.contains_key(&sensor) => LegSource::Sensor(sensor),
            Some(sensor) => {
                return Err((
                    "sensorNotRead",
                    vec![group(), ("sensor", sensor_key(sensor).into())],
                    format!("{label} follows a temperature the calibration did not read"),
                ));
            }
            None => match self.part_named(&leg.sensor) {
                Some(part) => LegSource::Part(part),
                None => {
                    let name = short(&leg.sensor, 40);
                    return Err((
                        "unknownSensor",
                        vec![group(), ("name", name.clone())],
                        format!(
                            "{label} follows \"{name}\", which the calibration did not measure"
                        ),
                    ));
                }
            },
        };
        if !(2..=MAX_LEG_POINTS).contains(&leg.points.len()) {
            return Err((
                "pointCount",
                vec![group()],
                format!("{label} needs between 2 and 16 points"),
            ));
        }
        let sound = |point: &(f32, f32)| {
            (0.0..=110.0).contains(&point.0) && (0.0..=100.0).contains(&point.1)
        };
        if !leg.points.iter().all(sound) {
            return Err((
                "pointRange",
                vec![group()],
                format!("{label} has a point outside 0 to 110 °C or 0 to 100%"),
            ));
        }
        let mut points = leg.points.clone();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(pair) = points.windows(2).find(|pair| pair[1].1 < pair[0].1) {
            let celsius = format!("{:.0}", pair[1].0);
            return Err((
                "fallingCurve",
                vec![group(), ("celsius", celsius.clone())],
                format!("{label} slows down as it gets hotter, at {celsius} °C"),
            ));
        }
        points.dedup_by(|later, earlier| {
            let same = (later.0 - earlier.0).abs() < 0.05;
            if same {
                earlier.1 = earlier.1.max(later.1);
            }
            same
        });
        Ok((follows, points))
    }

    /// Lifts each point to the floor at its temperature. Returns whether any moved.
    fn raise(&self, points: &mut [(f32, f32)], floor: impl Fn(f32) -> Option<f32>) -> bool {
        let mut moved = false;
        for point in points {
            if let Some(floor) = floor(point.0).filter(|floor| *floor > point.1 + 0.01) {
                point.1 = floor;
                moved = true;
            }
        }
        moved
    }

    /// Lifts a curve to what the test measured. The rise begins a few degrees
    /// below where measurements count, so a curve whose nearest cooler point
    /// is far away is not sped up all the way down to it.
    fn raise_to_measured(
        &self,
        points: &mut Vec<(f32, f32)>,
        sensor: TempSensor,
        floor: impl Fn(f32) -> Option<f32>,
    ) -> bool {
        let from = protection_floor(sensor).0;
        let mut anchored = points.clone();
        for celsius in [from - MEASURED_RAMP_DEGREES, from] {
            anchored.push((celsius, interpolate_curve(points, celsius)));
        }
        anchored.sort_by(|a, b| a.0.total_cmp(&b.0));
        anchored.dedup_by(|a, b| (a.0 - b.0).abs() < 0.05);
        let lifted = self.raise(&mut anchored, floor);
        if lifted {
            *points = anchored;
        }
        lifted
    }

    fn held_points(&self) -> impl Iterator<Item = &SteadyPoint> {
        let record = self.record;
        record
            .points
            .iter()
            .chain(record.extra_points.iter().map(|extra| &extra.point))
            .chain(&record.idle_min)
    }

    /// The slowest this group ran while its sensor was at least this hot
    /// without anything reaching a limit. `None` where the test never got
    /// that hot, which says nothing about any speed.
    fn measured_floor(&self, group: usize, sensor: TempSensor, celsius: f32) -> Option<f32> {
        // Below where the protection floor begins nothing is at risk, and a
        // test has little to say about speeds there.
        if celsius < protection_floor(sensor).0 {
            return None;
        }
        self.held_points()
            .filter(|point| !point.limit_reached && !point.blocked)
            .filter(|point| {
                point
                    .values
                    .get(&Quantity::from(sensor))
                    .is_some_and(|value| *value >= celsius - 1.0)
            })
            .filter_map(|point| point.speeds.get(group))
            .map(|speed| f32::from(*speed))
            .reduce(f32::min)
    }

    /// Where a slow speed of this group let a board or drive temperature past
    /// its ceiling: the temperature its own sensor read there, and the next
    /// faster speed the test uses.
    fn board_floor(&self, group: usize, sensor: TempSensor) -> Option<(f32, f32)> {
        self.held_points()
            .filter(|point| point.blocked)
            .filter_map(|point| {
                let speed = *point.speeds.get(group).filter(|speed| **speed < 100)?;
                let celsius = *point.values.get(&Quantity::from(sensor))?;
                let next = if speed < HEAT_MID_PERCENT {
                    HEAT_MID_PERCENT
                } else {
                    100
                };
                Some((celsius, f32::from(next)))
            })
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }

    fn response(
        &self,
        mode: CoolingMode,
        label: &str,
        group: &AnswerGroup,
        sensor: TempSensor,
        points: &[(f32, f32)],
        notes: &mut Notes,
    ) -> Option<CurveResponse> {
        let guard = self
            .profile
            .cpu_limit
            .filter(|_| sensor == TempSensor::Cpu)
            .map(|limit| limit + RESPONSE_GUARD_ABOVE_LIMIT);
        let asked = group.response.as_ref().and_then(|asked| asked.response());
        let Some(asked) = asked else {
            if group.response.is_some() {
                notes.with(
                    Some(mode),
                    false,
                    "unknownResponse",
                    &[("group", label.into())],
                    format!("{label} asked for a response the app does not know, so the mode's usual one is used"),
                );
            }
            let (start, _) = response_start(mode)?;
            let tuned = self
                .profile
                .modes
                .iter()
                .find(|plan| plan.mode == mode)
                .and_then(|plan| plan.response)
                .filter(|_| sensor == TempSensor::Cpu);
            return Some(CurveResponse {
                guard_celsius: guard,
                ..tuned.unwrap_or_else(|| start.response())
            });
        };
        let own_guard = guard.or_else(|| {
            let without = CurveResponse {
                guard_celsius: None,
                ..asked
            };
            fitted(&without, points).guard_celsius
        });
        let too_late = asked
            .guard_celsius
            .zip(own_guard)
            .is_some_and(|(asked, own)| asked > own);
        let asked_guard = asked.guard_celsius.filter(|_| !too_late);
        // Judged with the guard it will run with, which can sit above the
        // temperature a CPU holds itself at and then never fires.
        let bounded = CurveResponse {
            guard_celsius: asked_guard.or(guard),
            ..fitted(&asked, points)
        };
        let bounded = prompt_enough(&bounded, points, sensor, PROTECT_WITHIN_SECONDS);
        let unchanged = CurveResponse {
            guard_celsius: asked.guard_celsius,
            ..bounded
        } == asked;
        if !unchanged || too_late {
            notes.with(
                Some(mode),
                false,
                "responseBounded",
                &[("group", label.into())],
                format!(
                    "{label} asked for a response outside the safe range, so it was brought inside"
                ),
            );
        }
        Some(CurveResponse {
            guard_celsius: asked_guard.or(guard),
            ..bounded
        })
    }

    /// What the mode's most active CPU curve does on the burst trace.
    fn figures(
        &self,
        groups: &[GroupSetting],
        responses: &[Option<CurveResponse>],
    ) -> Option<lianli_shared::tuning::ResponseFigures> {
        let trace = self.profile.burst.as_ref()?;
        let span = |points: &[(f32, f32)]| {
            points.last().map_or(0.0, |point| point.1) - points.first().map_or(0.0, |p| p.1)
        };
        groups
            .iter()
            .zip(responses)
            .filter_map(|(setting, response)| match setting {
                GroupSetting::Curve {
                    sensor: TempSensor::Cpu,
                    points,
                } => Some((points, (*response)?)),
                _ => None,
            })
            .max_by(|a, b| span(a.0).total_cmp(&span(b.0)))
            .map(|(points, response)| judge(&response, points, trace))
    }
}

fn never_falling(points: &mut [(f32, f32)]) {
    let mut highest = 0.0f32;
    for point in points {
        highest = highest.max(point.1);
        point.1 = highest;
    }
}

fn sensor_key(sensor: TempSensor) -> &'static str {
    match sensor {
        TempSensor::Cpu => "cpu",
        TempSensor::Gpu => "gpu",
        TempSensor::Liquid => "liquid",
    }
}

fn all_full(mode: &AnswerMode) -> bool {
    mode.groups
        .values()
        .flat_map(|group| &group.legs)
        .flat_map(|leg| &leg.points)
        .all(|point| point.1 >= 100.0)
}

/// Whether a stored answer still gives the same modes after a new test.
pub fn withdrawn(before: &ImportedSet, after: &ImportedSet) -> Vec<CoolingMode> {
    let kept: BTreeMap<CoolingMode, ()> = after.modes.iter().map(|plan| (plan.mode, ())).collect();
    before
        .modes
        .iter()
        .map(|plan| plan.mode)
        .filter(|mode| !kept.contains_key(mode))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::testkit::hardware_run;
    use crate::profile::{build_profile, ExtraKind, ExtraPoint};
    use lianli_shared::sensors::SensorSource;

    struct Rig {
        record: RunRecord,
        profile: CoolingProfile,
        labels: Vec<String>,
        on_radiator: Vec<bool>,
    }

    impl Rig {
        /// The third hardware run: three groups, no liquid reading, a CPU
        /// that holds itself near 85 °C.
        fn new() -> Self {
            let mut record = hardware_run();
            record
                .sources
                .insert(TempSensor::Gpu, SensorSource::CpuUsage);
            let mut rig = Self::of(record);
            // That run predates the point that finds the limit.
            rig.profile.cpu_limit = Some(85.25);
            rig
        }

        fn of(record: RunRecord) -> Self {
            Self {
                profile: build_profile(record.clone()),
                record,
                labels: ["Rear", "Radiator", "Bottom"].map(String::from).into(),
                on_radiator: vec![false, true, false],
            }
        }

        fn check(&self, text: &str) -> Result<ImportedSet, ImportRefusal> {
            Checker {
                record: &self.record,
                pump_part: None,
                profile: &self.profile,
                labels: &self.labels,
                on_cpu_radiator: &self.on_radiator,
            }
            .check(text, 1)
        }

        fn full_at(&self) -> f32 {
            full_speed_at(&self.profile, TempSensor::Cpu)
        }
    }

    const GOOD: &str = "[[40,20],[60,30],[70,45],[80,65],[90,100]]";

    fn curve(points: &str) -> String {
        format!(r#"{{"legs":[{{"sensor":"cpu","points":{points}}}]}}"#)
    }

    fn mode(rear: &str) -> String {
        let good = curve(GOOD);
        format!(
            r#"{{"groups":{{"Rear":{rear},"Radiator":{good},"Bottom":{good}}},"explanation":"why"}}"#
        )
    }

    fn answer(modes: &[(&str, String)]) -> String {
        let modes: Vec<String> = modes
            .iter()
            .map(|(name, mode)| format!(r#""{name}":{mode}"#))
            .collect();
        format!(
            r#"{{"format":"{ANSWER_FORMAT}","title":"Try","modes":{{{}}},"advice":["Clean the filter"]}}"#,
            modes.join(",")
        )
    }

    /// Checks one Normal mode whose Rear group is as given.
    fn rear(rig: &Rig, group: &str) -> ImportedSet {
        rig.check(&answer(&[("normal", mode(group))])).unwrap()
    }

    fn points(set: &ImportedSet, group: usize) -> &[(f32, f32)] {
        match &set.modes[0].groups[group] {
            GroupSetting::Curve { points, .. } => points,
            other => panic!("{other:?}"),
        }
    }

    fn keys(set: &ImportedSet) -> Vec<&str> {
        set.notes
            .iter()
            .map(|note| note.ui.key.rsplit('.').next().unwrap())
            .collect()
    }

    fn refused_for(set: &ImportedSet) -> &str {
        assert!(set.modes.is_empty(), "{:?}", set.modes);
        assert_eq!(set.notes.len(), 1, "{:?}", set.notes);
        assert!(set.notes[0].refused);
        assert_eq!(set.notes[0].mode, Some(CoolingMode::Normal));
        keys(set)[0]
    }

    #[test]
    fn a_sound_answer_becomes_five_modes() {
        let good = || mode(&curve(GOOD));
        let text = answer(&[
            ("quiet", good()),
            ("normal", good()),
            ("gaming", good()),
            ("performance", good()),
            ("full", mode(&curve("[[0,100],[100,100]]"))),
        ]);
        let set = Rig::new().check(&text).unwrap();
        let modes: Vec<CoolingMode> = set.modes.iter().map(|plan| plan.mode).collect();
        assert_eq!(modes, CoolingMode::ALL);
        assert_eq!(set.explanations[&CoolingMode::Gaming], "why");
        assert_eq!(set.advice, ["Clean the filter"]);
        assert!(set.modes[4]
            .groups
            .iter()
            .all(|group| *group == GroupSetting::Constant { percent: 100 }));
        assert!(!set.notes.iter().any(|note| note.refused));
    }

    #[test]
    fn a_curve_that_falls_refuses_its_mode_and_names_where() {
        let set = rear(&Rig::new(), &curve("[[40,60],[70,50],[90,100]]"));
        assert_eq!(refused_for(&set), "fallingCurve");
        assert_eq!(set.notes[0].ui.params["celsius"], "70");
        assert_eq!(set.notes[0].ui.params["group"], "Rear");
    }

    #[test]
    fn a_speed_under_the_minimum_is_raised_zero_included() {
        let rig = Rig::new();
        let min = f32::from(rig.profile.groups[0].min_percent);
        let set = rear(&rig, &curve("[[30,0],[55,0],[70,45],[80,65],[90,100]]"));
        assert!(points(&set, 0).iter().all(|point| point.1 >= min));
        assert!(keys(&set).contains(&"raisedToMinimum"));
    }

    #[test]
    fn a_speed_slower_than_the_fans_turn_unheard_is_raised() {
        let mut rig = Rig::new();
        let floor_power = rig.profile.floor_power;
        let group = &mut rig.profile.groups[0];
        group.loudness = lianli_shared::tuning::LoudnessSource::Measured;
        for step in &mut group.steps {
            step.measured = true;
            step.excess_power = if step.pwm_percent <= 45 {
                0.0
            } else {
                floor_power * 10.0
            };
        }
        for point in &mut rig.record.points {
            point.extras.insert("Chipset A".into(), 45.0);
        }
        let group = r#"{"legs":[
            {"sensor":"cpu","points":[[30,20],[55,30],[70,45],[80,65],[90,100]]},
            {"sensor":"Chipset A","points":[[50,5],[65,60]]}]}"#;
        let set = rear(&rig, group);
        assert_eq!(points(&set, 0)[0].1, 40.0);
        assert!(points(&set, 0).iter().all(|point| point.1 >= 40.0));
        assert_eq!(set.modes[0].also[0][0].points[0].1, 40.0);
        assert!(keys(&set).contains(&"raisedToUnheard"));
        assert!(!keys(&set).contains(&"raisedToMinimum"));

        rig.profile.groups[0].chosen_min = Some(25);
        let set = rear(&rig, group);
        assert_eq!(points(&set, 0)[0].1, 25.0);
        assert_eq!(points(&set, 0)[1].1, 30.0);
        assert_eq!(set.modes[0].also[0][0].points[0].1, 25.0);
        assert!(keys(&set).contains(&"raisedToChosen"));
        assert!(!keys(&set).contains(&"raisedToUnheard"));
    }

    #[test]
    fn a_curve_that_never_reaches_full_speed_is_made_to() {
        let mut rig = Rig::new();
        let limit = rig.profile.cpu_limit.expect("a limit in the hardware run");
        assert!((rig.full_at() - (limit + 5.0).min(90.0)).abs() < 0.11);
        let lazy = curve("[[40,40],[70,50],[100,80]]");
        for full_at in [rig.full_at(), 85.0] {
            let set = rear(&rig, &lazy);
            assert_eq!(interpolate_curve(points(&set, 0), full_at), 100.0);
            assert!(interpolate_curve(points(&set, 0), full_at - 8.0) < 90.0);
            assert!(keys(&set).contains(&"extendedToFull"));
            rig.profile.cpu_limit = None;
        }
    }

    #[test]
    fn slow_fans_on_a_hot_cpu_are_raised_to_the_protection_floor() {
        let set = rear(&Rig::new(), &curve("[[40,15],[84,15],[90,100]]"));
        let at = |celsius| interpolate_curve(points(&set, 0), celsius);
        assert!(
            at(70.0) >= 39.9 && at(80.0) >= 59.9,
            "{:?}",
            points(&set, 0)
        );
        assert!(keys(&set).contains(&"raisedToProtection"));
    }

    #[test]
    fn a_sensor_the_app_cannot_follow_or_did_not_read_refuses_the_mode() {
        let rig = Rig::new();
        let on = |sensor: &str| format!(r#"{{"legs":[{{"sensor":"{sensor}","points":{GOOD}}}]}}"#);
        assert_eq!(refused_for(&rear(&rig, &on("MOS"))), "unknownSensor");
        assert_eq!(refused_for(&rear(&rig, &on("liquid"))), "sensorNotRead");
    }

    #[test]
    fn an_unknown_group_is_reported_and_a_missing_one_refuses_only_its_mode() {
        let good = curve(GOOD);
        let extra = format!(
            r#"{{"groups":{{"rear ":{good},"Radiator":{good},"Bottom":{good},"Top":{good}}}}}"#
        );
        let short = format!(r#"{{"groups":{{"Rear":{good},"Radiator":{good}}}}}"#);
        let set = Rig::new()
            .check(&answer(&[("quiet", short), ("normal", extra)]))
            .unwrap();
        let modes: Vec<CoolingMode> = set.modes.iter().map(|plan| plan.mode).collect();
        assert_eq!(modes, [CoolingMode::Normal, CoolingMode::Full]);
        let missing = set.notes.iter().find(|note| note.refused).unwrap();
        assert_eq!(missing.mode, Some(CoolingMode::Quiet));
        assert_eq!(missing.ui.params["group"], "Bottom");
        assert!(keys(&set).contains(&"unknownGroup"));
    }

    #[test]
    fn a_board_limit_lifts_the_curve_from_the_temperature_it_was_seen_at() {
        let mut record = hardware_run();
        let slow = record
            .points
            .iter_mut()
            .find(|point| point.speeds[0] == 30)
            .expect("a point with the first group slow");
        // The same speed was fine for the CPU at another load, so only the
        // board speaks against it.
        let fine = ExtraPoint {
            kind: ExtraKind::MediumLoad,
            point: slow.clone(),
            pump_percent: None,
        };
        slow.blocked = true;
        slow.values.insert(Quantity::Cpu, 64.0);
        record.extra_points.push(fine);
        let rig = Rig::of(record);
        let set = rear(&rig, &curve(GOOD));
        let at = |celsius| interpolate_curve(points(&set, 0), celsius);
        assert!(at(64.0) >= 59.9, "{:?}", points(&set, 0));
        assert!(at(60.0) < 40.0, "{:?}", points(&set, 0));
        assert!(keys(&set).contains(&"raisedToBoard"));
    }

    #[test]
    fn a_speed_slower_than_the_test_held_at_that_temperature_is_raised() {
        let mut record = hardware_run();
        for point in &mut record.points {
            point.speeds[0] = point.speeds[0].max(55);
        }
        let rig = Rig::of(record);
        let set = rear(&rig, &curve("[[40,20],[68,37],[80,65],[90,100]]"));
        assert!(interpolate_curve(points(&set, 0), 68.0) >= 54.9);
        assert!(keys(&set).contains(&"raisedToMeasured"));
    }

    #[test]
    fn full_is_forced_and_said_so() {
        let text = answer(&[("normal", mode(&curve(GOOD))), ("full", mode(&curve(GOOD)))]);
        let set = Rig::new().check(&text).unwrap();
        assert!(keys(&set).contains(&"fullForced"));
        assert_eq!(
            set.modes[1].groups,
            vec![GroupSetting::Constant { percent: 100 }; 3]
        );
    }

    #[test]
    fn a_response_is_taken_bounded_named_or_filled_in() {
        let rig = Rig::new();
        let with = |response: &str| {
            let group =
                format!(r#"{{"legs":[{{"sensor":"cpu","points":{GOOD}}}],"response":{response}}}"#);
            rear(&rig, &group)
        };
        let of = |set: &ImportedSet| set.modes[0].group_responses[0].unwrap();
        let guard = rig.profile.cpu_limit.map(|limit| limit + 2.0);

        let named = with(r#""smooth""#);
        assert_eq!(of(&named).rise_seconds, 45.0);
        assert_eq!(of(&named).guard_celsius, guard);

        let wild = with(
            r#"{"rise_seconds":900,"fall_seconds":1,"band_degrees":2,"up_percent_per_second":5,"down_percent_per_second":1,"hold_seconds":30}"#,
        );
        // Two minutes would leave the fans slow on a hot CPU for three.
        assert!(of(&wild).rise_seconds < 75.0, "{:?}", of(&wild));
        assert!(of(&wild).fall_seconds <= 120.0);
        assert!(keys(&wild).contains(&"responseBounded"));

        // The answer may ask to act sooner than the app's guard, never later.
        let guarded = |celsius: f32| {
            with(&format!(
                r#"{{"rise_seconds":20,"fall_seconds":40,"band_degrees":2,"up_percent_per_second":5,"down_percent_per_second":1,"hold_seconds":30,"guard_celsius":{celsius}}}"#
            ))
        };
        assert_eq!(of(&guarded(80.0)).guard_celsius, Some(80.0));
        let late = guarded(99.0);
        assert_eq!(of(&late).guard_celsius, guard);
        assert!(keys(&late).contains(&"responseBounded"));

        assert!(keys(&with(r#""sleepy""#)).contains(&"unknownResponse"));
        let none = rear(&rig, &curve(GOOD));
        assert_eq!(of(&none).guard_celsius, guard);
    }

    #[test]
    fn a_group_answers_to_every_temperature_it_was_given() {
        let group = r#"{"legs":[
            {"sensor":"gpu","points":[[40,20],[80,100]]},
            {"sensor":"cpu","points":[[40,20],[70,45],[80,70],[90,100]]},
            {"sensor":"Chipset A","points":[[50,5],[65,60]]}]}"#;
        let mut rig = Rig::new();
        for point in &mut rig.record.points {
            point.extras.insert("Chipset A".into(), 45.0);
        }
        let set = rear(&rig, group);
        let plan = &set.modes[0];
        let follows: Vec<&LegSource> = plan.also[0].iter().map(|leg| &leg.follows).collect();
        let part = LegSource::Part("Chipset A".into());
        let led_by_cpu = matches!(
            plan.groups[0],
            GroupSetting::Curve {
                sensor: TempSensor::Cpu,
                ..
            }
        );
        let other = LegSource::Sensor(if led_by_cpu {
            TempSensor::Gpu
        } else {
            TempSensor::Cpu
        });
        assert_eq!(follows, [&other, &part]);
        let chipset = &plan.also[0][1].points;
        let min = f32::from(rig.profile.groups[0].min_percent);
        assert!(chipset.iter().all(|point| point.1 >= min), "{chipset:?}");
        assert_eq!(interpolate_curve(chipset, part_full_at("Chipset A")), 100.0);
        assert!(!keys(&set).contains(&"legDropped"));
    }

    #[test]
    fn a_board_or_drive_alone_cannot_lead_a_group() {
        let mut rig = Rig::new();
        for point in &mut rig.record.points {
            point.extras.insert("Chipset A".into(), 45.0);
        }
        let group = r#"{"legs":[{"sensor":"Chipset A","points":[[50,20],[65,60]]}]}"#;
        assert_eq!(refused_for(&rear(&rig, group)), "onlyParts");
    }

    #[test]
    fn what_the_app_knows_a_group_to_cool_is_added_to_an_answer() {
        let mut rig = Rig::new();
        rig.profile.helps = vec![lianli_shared::tuning::PartHelp {
            device_id: rig.profile.groups[0].device_id.clone(),
            part: "MOS".into(),
            degrees: 3.5,
            source: lianli_shared::tuning::HeatSource::Cpu,
            hottest_c: 51.0,
            most: true,
        }];
        let set = rear(&rig, &curve(GOOD));
        assert_eq!(
            set.modes[0].also[0][0].follows,
            LegSource::Part("MOS".into())
        );
        assert!(set.modes[0].also[1].is_empty());
    }

    #[test]
    fn what_the_cpu_depends_on_never_follows_the_graphics_card_alone() {
        let gpu = r#"{"sensor":"gpu","points":[[40,20],[70,90],[80,100]]}"#;
        let cpu = r#"{"sensor":"cpu","points":[[40,20],[80,60],[90,70]]}"#;
        let good = curve(GOOD);
        let with = |rig: &Rig, radiator: &str| {
            let mode = format!(
                r#"{{"groups":{{"Rear":{good},"Radiator":{{"legs":[{radiator}]}},"Bottom":{{"legs":[{gpu}]}}}}}}"#
            );
            rig.check(&answer(&[("gaming", mode)])).unwrap()
        };
        let mut rig = Rig::new();
        let both = with(&rig, &format!("{gpu},{cpu}"));
        let sensor = |group: usize| match &both.modes[0].groups[group] {
            GroupSetting::Curve { sensor, .. } => *sensor,
            other => panic!("{other:?}"),
        };
        assert_eq!((sensor(1), sensor(2)), (TempSensor::Cpu, TempSensor::Gpu));

        let refused = |rig: &Rig| {
            let set = with(rig, gpu);
            set.modes.is_empty() && keys(&set) == ["cpuNotFollowed"]
        };
        assert!(refused(&rig));
        // Without the owner's word the test's own figures say who cools the CPU.
        rig.on_radiator = vec![false; 3];
        let coolers = cpu_coolers(&rig.profile, &rig.on_radiator);
        assert!(coolers.contains(&true), "{:?}", rig.profile.fits);
        rig.profile.fits.clear();
        assert!(refused(&rig), "with nothing known every group counts");
    }

    #[test]
    fn a_mode_named_twice_is_taken_once() {
        let good = || mode(&curve(GOOD));
        let set = Rig::new()
            .check(&answer(&[("Quiet", good()), ("quiet", good())]))
            .unwrap();
        let quiet = set.modes.iter();
        assert_eq!(
            quiet.filter(|plan| plan.mode == CoolingMode::Quiet).count(),
            1
        );
    }

    #[test]
    fn points_out_of_range_too_few_or_too_many_refuse_the_mode() {
        let rig = Rig::new();
        let many: Vec<String> = (0..17).map(|step| format!("[{},50]", 30 + step)).collect();
        for (points, key) in [
            ("[[40,20],[90,130]]".to_string(), "pointRange"),
            ("[[40,20],[400,100]]".to_string(), "pointRange"),
            ("[[40,20]]".to_string(), "pointCount"),
            (format!("[{}]", many.join(",")), "pointCount"),
        ] {
            assert_eq!(refused_for(&rear(&rig, &curve(&points))), key);
        }
        assert_eq!(refused_for(&rear(&rig, r#"{"legs":[]}"#)), "legCount");
        assert_eq!(
            refused_for(&rear(&rig, r#"{"legs":"fast"}"#)),
            "unreadableMode"
        );
        assert_eq!(
            refused_for(&rear(&rig, &curve(r#"[[40,"NaN"],[90,100]]"#))),
            "unreadableMode"
        );
    }

    #[test]
    fn an_answer_is_found_inside_the_text_around_it() {
        let rig = Rig::new();
        let json = answer(&[("normal", mode(&curve(GOOD)))]);
        for text in [
            format!("Here you go:\n```json\n{json}\n```\nQuiet is {{slow}}."),
            format!("Sure. {json} Hope that helps."),
        ] {
            assert_eq!(rig.check(&text).unwrap().modes.len(), 2);
        }
    }

    #[test]
    fn an_answer_that_is_not_one_is_refused_as_a_whole() {
        let rig = Rig::new();
        assert!(matches!(
            rig.check("just some words"),
            Err(ImportRefusal::NotJson { .. })
        ));
        assert_eq!(
            rig.check(r#"{"format":"lianli-cooling-answer/9","modes":{}}"#),
            Err(ImportRefusal::WrongFormat {
                found: "lianli-cooling-answer/9".into()
            })
        );
        assert_eq!(rig.check(&answer(&[])), Err(ImportRefusal::NoModes));
        let huge = " ".repeat(MAX_ANSWER_BYTES + 1);
        assert_eq!(rig.check(&huge), Err(ImportRefusal::TooLarge));
    }

    /// A finished Pump part: at the pump's slowest, full load reached a limit.
    fn with_pump(rig: &mut Rig, min_rpm: u16) {
        use crate::profile::PumpPoint;
        use lianli_shared::tuning::PumpProfile;
        let hot = rig.record.points[0].values.clone();
        rig.record.pump_points = [(50, false), (0, true)]
            .map(|(percent, limit_reached)| PumpPoint {
                percent,
                rpm: None,
                idle: false,
                values: hot.clone(),
                gap: None,
                power_w: None,
                limit_reached,
                low_confidence: false,
            })
            .into();
        rig.profile.pump = Some(PumpProfile {
            device_id: "hydroshift:1".into(),
            min_rpm,
            max_rpm: 3800,
            costs: Vec::new(),
            idle_cost: None,
            whine: Vec::new(),
            unheard_up_to: None,
        });
    }

    fn pumped(rig: &Rig, pump: &str) -> ImportedSet {
        let good = mode(&curve(GOOD));
        let with = good.replacen('{', &format!(r#"{{"pump":{pump},"#), 1);
        rig.check(&answer(&[("normal", with)])).unwrap()
    }

    #[test]
    fn a_pump_curve_may_rest_at_its_slowest_and_is_made_safe_when_hot() {
        let mut rig = Rig::new();
        with_pump(&mut rig, 2200);
        for asked in [
            "[[40,0],[89,0]]",
            "[[0,0],[110,0]]",
            "[[50,0],[84,0],[90,100]]",
        ] {
            let set = pumped(&rig, &curve(asked));
            let Some(GroupSetting::Curve { sensor, points }) = &set.modes[0].pump else {
                panic!("{:?}", set.modes[0].pump);
            };
            assert_eq!(*sensor, TempSensor::Cpu);
            let at = |celsius| interpolate_curve(points, celsius);
            assert_eq!(at(45.0), 0.0, "{asked}");
            assert!(at(rig.full_at()) >= 99.9, "{asked}: {points:?}");
        }
        // Held at 0% the test reached a limit at this temperature.
        let hot = rig.record.points[0].values[&Quantity::Cpu];
        let set = pumped(&rig, &curve(&format!("[[50,0],[{hot},0],[90,100]]")));
        let Some(GroupSetting::Curve { points, .. }) = &set.modes[0].pump else {
            panic!("no pump curve");
        };
        assert!(interpolate_curve(points, hot) >= 49.9, "{points:?}");
        assert!(keys(&set).contains(&"raisedToMeasured"));
        assert_eq!(
            set.modes.last().unwrap().pump,
            Some(GroupSetting::Constant { percent: 100 })
        );
        assert!(set.modes[0].pump_response.is_some());
    }

    #[test]
    fn a_pump_that_can_run_very_slowly_keeps_the_share_of_full_speed_a_fan_must() {
        let mut rig = Rig::new();
        with_pump(&mut rig, 800);
        let set = pumped(&rig, &curve("[[50,0],[82,0],[90,100]]"));
        let Some(GroupSetting::Curve { points, .. }) = &set.modes[0].pump else {
            panic!("no pump curve");
        };
        let rpm = 800.0 + interpolate_curve(points, 80.0) / 100.0 * 3000.0;
        assert!(rpm >= 0.599 * 3800.0, "{rpm}");
    }

    #[test]
    fn a_pump_curve_is_left_out_when_untested_and_its_absence_is_said() {
        let mut rig = Rig::new();
        let set = pumped(&rig, &curve(GOOD));
        assert_eq!(set.modes[0].pump, None);
        assert!(keys(&set).contains(&"pumpNotTested"));
        with_pump(&mut rig, 2200);
        // Left alone, it would keep what the mode before this one gave it.
        let own = GroupSetting::Curve {
            sensor: TempSensor::Cpu,
            points: vec![(50.0, 0.0), (80.0, 40.0), (90.0, 100.0)],
        };
        let plans = &mut rig.profile.modes;
        let normal = plans
            .iter_mut()
            .find(|plan| plan.mode == CoolingMode::Normal);
        normal.unwrap().pump = Some(own.clone());
        let set = rear(&rig, &curve(GOOD));
        assert_eq!(set.modes[0].pump, Some(own.clone()));
        assert!(keys(&set).contains(&"pumpLeft"));
        let gaming = rig
            .check(&answer(&[("gaming", mode(&curve(GOOD)))]))
            .unwrap();
        assert_eq!(gaming.modes[0].pump, Some(own));
        let gpu = r#"{"legs":[{"sensor":"gpu","points":[[40,20],[80,100]]}]}"#;
        assert_eq!(refused_for(&pumped(&rig, gpu)), "cpuNotFollowed");
        let falling = pumped(&rig, &curve("[[40,60],[70,50],[90,100]]"));
        assert_eq!(refused_for(&falling), "fallingCurve");
    }

    #[test]
    fn whatever_is_asked_every_accepted_curve_is_safe() {
        let rig = Rig::new();
        let full_at = rig.full_at();
        for asked in [
            "[[0,0],[110,0]]",
            "[[89,0],[90,100]]",
            "[[20,0],[21,0],[22,1]]",
            "[[100,5],[105,6],[110,7]]",
            "[[50,100],[60,100]]",
        ] {
            let set = rear(&rig, &curve(asked));
            let points = points(&set, 0);
            assert!(
                points
                    .windows(2)
                    .all(|pair| pair[1].0 > pair[0].0 && pair[1].1 >= pair[0].1),
                "{asked}: {points:?}"
            );
            let at = |celsius| interpolate_curve(points, celsius);
            assert!(at(70.0) >= 39.9, "{asked}: {points:?}");
            assert!(at(80.0) >= 59.9, "{asked}: {points:?}");
            assert!(at(full_at) >= 99.9, "{asked}: {points:?}");
        }
    }
}
