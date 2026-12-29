//! Tries the modes on the PC itself: each one's curves are followed at full
//! and at medium CPU load, as the daemon would follow them, and what that
//! gives is set against every fan at full speed.

use crate::conductor::{
    reading, AbortReason, Available, ClientInput, Dwell, FanCommand, GroupInfo, Observation,
    Outcome, Output, PreflightError, PumpCommand, Signal,
};
use crate::cooldown::Cooldown;
use crate::curves::{protected, pump_protected, response_for};
use crate::limits::*;
use crate::optimize::{predict_with_pump, Plant};
use crate::profile::plant;
use crate::vigil::Vigil;
use lianli_shared::fan_response::{fitted, CurveResponse, ResponseState};
use lianli_shared::tuning::{
    CheckedLoad, CoolingMode, CoolingProfile, GroupSetting, LegSource, ListenRequest,
    LoudnessSource, ModeCheck, ModePlan, Quantity, TempSensor, TuningAction, TuningFocus,
    TuningPhase, TuningPrompt, TuningReadings, TuningState, TuningStatus,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The share of the load threads that is medium load, as in the Fans and CPU part.
const MEDIUM_SHARE: u32 = 4;
/// Fans that follow a curve reach their speeds within this.
const LISTEN_AFTER_SECONDS: f64 = 120.0;
/// The slowest the PC runs is listened to for this long.
const QUIET_SECONDS: f64 = 60.0;
const QUIET_FROM_SECONDS: f64 = 20.0;
const USUAL_STEP_SECONDS: u32 = 340;
/// A drive takes minutes to cool.
const PART_RECOVERY_SECONDS: f64 = 600.0;

/// One stretch at one load, with the speeds the PC settled at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriedStep {
    /// None is every fan and the pump at full speed.
    pub mode: Option<CoolingMode>,
    pub load: CheckedLoad,
    pub speeds: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_percent: Option<u8>,
    pub cpu_c: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_w: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_db: Option<f32>,
    pub at_s: f32,
    #[serde(default)]
    pub limit_reached: bool,
    #[serde(default)]
    pub unsure: bool,
}

/// Everything a check of the modes measured, with the curves it tried.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriedModes {
    pub created_unix: u64,
    /// The fans it ran on.
    pub groups: Vec<(String, u8)>,
    pub plans: Vec<ModePlan>,
    pub steps: Vec<TriedStep>,
    /// The PC with every fan at its slowest and nothing loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quietest_db: Option<f32>,
}

impl TriedModes {
    /// Whether any mode ran at all.
    pub fn says_something(&self) -> bool {
        self.steps.iter().any(|step| step.mode.is_some())
    }
}

fn same_curves(a: &ModePlan, b: &ModePlan) -> bool {
    (&a.groups, &a.pump, &a.also) == (&b.groups, &b.pump, &b.also)
}

/// What the check says of the modes on offer. A mode whose curves have
/// changed since is left out: it was not that one that was tried.
pub fn checks(tried: &TriedModes, profile: &CoolingProfile) -> Vec<ModeCheck> {
    let model = plant(profile);
    let full = vec![100u8; profile.groups.len()];
    let mut groups = profile.groups.iter();
    let measured_noise = groups.all(|group| group.loudness == LoudnessSource::Measured);
    let still_offered = |mode: CoolingMode| {
        let of = |plans: &[ModePlan]| plans.iter().find(|plan| plan.mode == mode).cloned();
        let (then, now) = (of(&tried.plans), of(profile.offered()));
        then.zip(now)
            .is_some_and(|(then, now)| same_curves(&then, &now))
    };
    let steps = tried.steps.iter();
    steps
        .filter_map(|step| {
            let mode = step.mode.filter(|mode| still_offered(*mode))?;
            let at_full_load = step.load == CheckedLoad::Full;
            let kept = reference_power(tried, step).zip(step.power_w);
            let pump = step.pump_percent.map_or(100.0, f32::from);
            let foreseen = |model: &Plant, speeds: &[u8], pump: f32| {
                predict_with_pump(model, (1.0, 0.0), speeds, pump)
            };
            let expected = foreseen(&model, &step.speeds, pump);
            let best = foreseen(&model, &full, 100.0).lost_power_percent;
            let limited = profile.cpu_limit.is_some();
            Some(ModeCheck {
                mode,
                load: step.load,
                speeds: step.speeds.clone(),
                pump_percent: step.pump_percent,
                cpu_c: step.cpu_c,
                lost_power_percent: kept
                    .filter(|_| at_full_load && !step.limit_reached)
                    .map(|(reference, own)| 100.0 * (1.0 - own / reference)),
                expected_lost_percent: (at_full_load && limited)
                    .then_some(expected.lost_power_percent - best),
                loudness_db: step
                    .level_db
                    .zip(tried.quietest_db)
                    .map(|(level, quietest)| (level - quietest).max(0.0)),
                expected_loudness_db: measured_noise.then_some(expected.loudness_db),
                limit_reached: step.limit_reached,
                unsure: step.unsure,
            })
        })
        .collect()
}

/// What the CPU drew with every fan at full speed at the time of a step:
/// between the readings before and after it, since the room moves.
fn reference_power(tried: &TriedModes, step: &TriedStep) -> Option<f32> {
    let reference = |later: bool| {
        let same = tried.steps.iter().filter(move |other| {
            other.mode.is_none()
                && other.load == step.load
                && !other.limit_reached
                && (other.at_s > step.at_s) == later
        });
        let nearest = same.min_by(|a, b| {
            let away = |other: &TriedStep| (other.at_s - step.at_s).abs();
            away(a).total_cmp(&away(b))
        })?;
        Some((nearest.at_s, nearest.power_w?))
    };
    match (reference(false), reference(true)) {
        (Some((from, first)), Some((to, last))) => {
            Some(first + (last - first) * (step.at_s - from) / (to - from))
        }
        (one, other) => one.or(other).map(|(_, watts)| watts),
    }
}

/// The temperatures a mode cannot do without.
fn followed(plan: &ModePlan) -> Vec<TempSensor> {
    let settings = plan.groups.iter().chain(&plan.pump);
    let curves = settings.filter_map(|setting| match setting {
        GroupSetting::Curve { sensor, .. } => Some(*sensor),
        _ => None,
    });
    let legs = plan.also.iter().flatten();
    let legs = legs.filter_map(|leg| match &leg.follows {
        LegSource::Sensor(sensor) => Some(*sensor),
        LegSource::Part(_) => None,
    });
    curves.chain(legs).collect()
}

/// A curve as the daemon follows it.
#[derive(Debug, Clone)]
struct Leg {
    follows: LegSource,
    points: Vec<(f32, f32)>,
    response: CurveResponse,
    state: ResponseState,
    percent: f32,
    /// Seconds without a reading.
    unread_s: f32,
}

/// One group, or the pump, on its way through a mode.
#[derive(Debug, Clone)]
struct Channel {
    legs: Vec<Leg>,
    /// The speed where no curve asks for one.
    least: u8,
}

impl Channel {
    fn leg(follows: LegSource, points: &[(f32, f32)], response: CurveResponse) -> Leg {
        Leg {
            follows,
            points: points.to_vec(),
            response: fitted(&response, points),
            state: ResponseState::default(),
            percent: 0.0,
            unread_s: f32::INFINITY,
        }
    }

    fn held(percent: u8) -> Self {
        Self {
            legs: Vec::new(),
            least: percent,
        }
    }

    /// The speed now. A sensor that has not been read yet, or not for as long
    /// as the daemon waits, asks for full speed.
    fn step(&mut self, obs: &Observation, seconds: f32) -> u8 {
        let mut fastest = f32::from(self.least);
        for leg in &mut self.legs {
            let celsius = match &leg.follows {
                LegSource::Sensor(sensor) => reading(obs, *sensor),
                LegSource::Part(name) => {
                    let named = obs.extras.iter().find(|extra| extra.name == *name);
                    named.map(|extra| extra.celsius)
                }
            };
            match celsius {
                Some(celsius) => {
                    let asked = leg.state.step(&leg.response, &leg.points, celsius, seconds);
                    leg.percent = asked.percent;
                    leg.unread_s = 0.0;
                }
                // The daemon lets go of a part it cannot read.
                None if matches!(leg.follows, LegSource::Part(_)) => leg.percent = 0.0,
                None => {
                    leg.unread_s += seconds;
                    if leg.unread_s >= SENSOR_LOSS_SECONDS as f32 {
                        leg.percent = 100.0;
                    }
                }
            }
            fastest = fastest.max(leg.percent);
        }
        fastest.round().clamp(0.0, 100.0) as u8
    }
}

/// Fans, then the pump where the mode sets it.
fn channels(plan: &ModePlan, profile: &CoolingProfile) -> (Vec<Channel>, Option<Channel>) {
    let response = |own: Option<CurveResponse>, sensor| {
        let usual = || response_for(plan, profile.cpu_limit, sensor);
        own.or_else(usual).unwrap_or(FOLLOWS_AT_ONCE)
    };
    let following = |sensor: TempSensor, points: &[(f32, f32)], own, least| Channel {
        legs: vec![Channel::leg(
            LegSource::Sensor(sensor),
            points,
            response(own, sensor),
        )],
        least,
    };
    let groups = plan.groups.iter().zip(&profile.groups).enumerate();
    let fans = groups
        .map(|(index, (setting, group))| {
            let own = plan.group_responses.get(index).copied().flatten();
            let least = group.min_percent;
            let mut fan = match setting {
                GroupSetting::Constant { percent } => Channel::held(*percent),
                GroupSetting::Untouched => Channel::held(HEAT_MID_PERCENT.max(least)),
                GroupSetting::Curve { sensor, points } => {
                    following(*sensor, &protected(points, *sensor, least), own, least)
                }
            };
            let mut same = fan.legs.first().map_or(FOLLOWS_AT_ONCE, |leg| leg.response);
            same.guard_celsius = None;
            for leg in plan.also.get(index).into_iter().flatten() {
                fan.legs
                    .push(Channel::leg(leg.follows.clone(), &leg.points, same));
            }
            fan
        })
        .collect();
    let pump = plan.pump.as_ref().map(|setting| match setting {
        GroupSetting::Curve { sensor, points } => {
            let raised = profile.pump.as_ref().map_or_else(
                || points.clone(),
                |pump| pump_protected(points, *sensor, pump),
            );
            following(*sensor, &raised, plan.pump_response, 0)
        }
        GroupSetting::Constant { percent } => Channel::held(*percent),
        GroupSetting::Untouched => Channel::held(100),
    });
    (fans, pump)
}

const FOLLOWS_AT_ONCE: CurveResponse = CurveResponse {
    rise_seconds: 0.0,
    fall_seconds: 0.0,
    band_degrees: 0.0,
    up_percent_per_second: 100.0,
    down_percent_per_second: 100.0,
    hold_seconds: 0.0,
    guard_celsius: None,
};

/// How long a check of this many modes takes.
pub fn estimated_seconds(modes: usize, use_microphone: bool) -> u32 {
    let quiet = if use_microphone { QUIET_SECONDS } else { 0.0 };
    let steps = plan_steps(&vec![CoolingMode::Quiet; modes]).len() as u32;
    (BASELINE_MIN_SECONDS + quiet + COOLDOWN_SECONDS) as u32 + steps * USUAL_STEP_SECONDS
}

/// Full load first, between two readings with every fan at full, and then
/// medium load, where only the temperature and the noise are asked for.
fn plan_steps(modes: &[CoolingMode]) -> Vec<(Option<CoolingMode>, CheckedLoad)> {
    let at = |load| modes.iter().map(move |mode| (Some(*mode), load));
    let mut steps = vec![(None, CheckedLoad::Full)];
    steps.extend(at(CheckedLoad::Full));
    steps.push((None, CheckedLoad::Full));
    steps.extend(at(CheckedLoad::Medium));
    steps
}

/// What the fans and the pump were told in one second.
#[derive(Debug, Clone)]
struct Speeds {
    at: f64,
    fans: Vec<u8>,
    pump: u8,
}

/// One step of the plan while it runs.
#[derive(Debug, Clone)]
struct Trying {
    index: usize,
    /// Since when the app has been asked for load it has not started yet.
    waiting_since: Option<f64>,
    dwell: Dwell,
    fans: Vec<Channel>,
    pump: Option<Channel>,
    speeds: Vec<Speeds>,
    levels: Vec<f32>,
}

#[derive(Debug, Clone)]
enum Stage {
    /// Waits for the user to agree that a busy PC may be measured.
    Asking,
    Rest(Dwell),
    Quietest {
        since: f64,
        levels: Vec<f32>,
    },
    Trying(Box<Trying>),
    /// A mode that met a limit: every fan at full until the PC has cooled.
    Recovering {
        since: f64,
        next: usize,
    },
    Ending(Cooldown),
    Done,
}

/// The check as a state machine. Like the conductor it holds no clock and
/// touches no hardware.
#[derive(Debug, Clone)]
pub struct ModesRun {
    run_id: u64,
    groups: Vec<GroupInfo>,
    available: Available,
    profile: CoolingProfile,
    use_microphone: bool,
    /// What the app loads at full, zero for every thread.
    load_threads: u32,
    idle: Option<(f32, f32)>,
    record: TriedModes,
    steps: Vec<(Option<CoolingMode>, CheckedLoad)>,
    stage: Option<Stage>,
    vigil: Vigil,
    listen: Option<(ListenRequest, f64)>,
    next_listen_id: u32,
    latest_rpm: Vec<Vec<u16>>,
    /// Board and drive sensors over their ceiling with every fan at full.
    hot_anyway: BTreeSet<String>,
    aborted: Option<AbortReason>,
    final_status: Option<TuningStatus>,
}

fn middle(levels: &[f32]) -> Option<f32> {
    let mut levels = levels.to_vec();
    levels.sort_by(f32::total_cmp);
    levels.get(levels.len() / 2).copied()
}

impl ModesRun {
    /// `groups` stand in the profile's order.
    pub fn new(
        run_id: u64,
        created_unix: u64,
        groups: Vec<GroupInfo>,
        available: Available,
        profile: CoolingProfile,
        use_microphone: bool,
    ) -> Result<Self, PreflightError> {
        if groups.is_empty() {
            return Err(PreflightError::NoGroups);
        }
        if !available.sources.contains_key(&TempSensor::Cpu) {
            return Err(PreflightError::CpuTemperatureMissing);
        }
        let ids = |list: &[GroupInfo]| -> Vec<String> {
            list.iter().map(|group| group.device_id.clone()).collect()
        };
        let known: Vec<String> = profile
            .groups
            .iter()
            .map(|group| group.device_id.clone())
            .collect();
        let plans: Vec<ModePlan> = profile
            .offered()
            .iter()
            .filter(|plan| plan.mode != CoolingMode::Full && plan.groups.len() == groups.len())
            .cloned()
            .collect();
        if ids(&groups) != known || plans.is_empty() {
            return Err(PreflightError::NoFansPart);
        }
        // A curve that is not told its temperature asks for nothing, and the
        // CPU is about to be loaded.
        if !plans
            .iter()
            .flat_map(followed)
            .all(|sensor| available.sources.contains_key(&sensor))
        {
            return Err(PreflightError::ModeSensorMissing);
        }
        let modes: Vec<CoolingMode> = plans.iter().map(|plan| plan.mode).collect();
        let load_threads = Some(profile.cpu_load_threads)
            .filter(|threads| (1..available.logical_cores).contains(threads))
            .unwrap_or(0);
        Ok(Self {
            run_id,
            use_microphone,
            load_threads,
            idle: None,
            record: TriedModes {
                created_unix,
                groups: groups
                    .iter()
                    .map(|group| (group.device_id.clone(), group.fan_count))
                    .collect(),
                plans,
                steps: Vec::new(),
                quietest_db: None,
            },
            steps: plan_steps(&modes),
            stage: None,
            vigil: Vigil::default(),
            listen: None,
            next_listen_id: 1,
            latest_rpm: vec![Vec::new(); groups.len()],
            hot_anyway: BTreeSet::new(),
            aborted: None,
            final_status: None,
            groups,
            available,
            profile,
        })
    }

    pub fn tick(&mut self, obs: &Observation, client: &ClientInput) -> Output {
        if let Some(status) = &self.final_status {
            return Output {
                fans: FanCommand::Release,
                pump: PumpCommand::Leave,
                card: None,
                status: status.clone(),
                outcome: None,
            };
        }
        let now = obs.now_s;
        if self.stage.is_none() {
            self.begin(obs, now);
        }
        self.vigil.see(obs);
        for (latest, rpm) in self.latest_rpm.iter_mut().zip(&obs.rpm) {
            if let Some(rpm) = rpm {
                latest.clone_from(rpm);
            }
        }
        if !matches!(self.stage, Some(Stage::Ending(_) | Stage::Done)) {
            let reason = self
                .vigil
                .reason(obs, client, RUN_TIMEOUT_SECONDS, hard_limit);
            if let Some(reason) = reason {
                self.aborted = Some(reason);
                self.stage = Some(Stage::Ending(Cooldown::new(now)));
            }
        }
        let mut outcome = None;
        let full = (vec![100u8; self.groups.len()], 100u8);
        let mut speeds = full.clone();
        match self.stage.take().unwrap_or(Stage::Done) {
            Stage::Asking => {
                self.stage = Some(if client.action == Some(TuningAction::Continue) {
                    self.vigil.started = now;
                    Stage::Rest(Dwell::new(full.0, now))
                } else {
                    Stage::Asking
                });
            }
            Stage::Rest(mut dwell) => {
                dwell.sample(obs);
                self.stage = Some(if now - dwell.started < BASELINE_MIN_SECONDS {
                    Stage::Rest(dwell)
                } else {
                    let idle_c = dwell.means().get(&Quantity::Cpu).copied();
                    self.idle = idle_c.zip(dwell.mean_cpu_power());
                    if self.use_microphone {
                        Stage::Quietest {
                            since: now,
                            levels: Vec::new(),
                        }
                    } else {
                        self.trying(0, now)
                    }
                });
            }
            Stage::Quietest { since, mut levels } => {
                levels.extend(self.heard(client));
                if self.too_hot(obs) || now - since >= QUIET_SECONDS {
                    self.record.quietest_db = middle(&levels);
                    self.stage = Some(self.trying(0, now));
                } else {
                    if now - since >= QUIET_FROM_SECONDS {
                        self.listen_again(LISTEN_RUNNING_SECONDS, now);
                    }
                    let groups = self.profile.groups.iter();
                    speeds = (groups.map(|group| group.min_percent).collect(), 0);
                    self.stage = Some(Stage::Quietest { since, levels });
                }
            }
            Stage::Trying(trying) => {
                if let Some(asked) = self.advance(*trying, obs, client, now) {
                    speeds = asked;
                }
            }
            Stage::Recovering { since, next } => {
                let cooled = self.available.sources.keys().all(|sensor| {
                    reading(obs, *sensor)
                        .is_some_and(|value| value <= soft_limit(*sensor) - RECOVERY_MARGIN)
                });
                let mut parts = obs.extras.iter();
                let parts_cooled = parts.all(|extra| {
                    extra.celsius <= extra.ceiling - RECOVERY_MARGIN
                        || self.hot_anyway.contains(&extra.name)
                });
                self.stage = Some(if cooled && parts_cooled {
                    self.trying(next, now)
                } else if now - since > PART_RECOVERY_SECONDS {
                    // It stays this hot with every fan at full speed.
                    Stage::Ending(Cooldown::new(now))
                } else {
                    Stage::Recovering { since, next }
                });
            }
            Stage::Ending(mut cooldown) => {
                if cooldown.is_over(&self.vigil.temperatures, obs) {
                    outcome = Some(self.close());
                } else {
                    self.stage = Some(Stage::Ending(cooldown));
                }
            }
            Stage::Done => outcome = Some(self.close()),
        }
        let released = matches!(self.stage, Some(Stage::Done));
        let status = self.status(obs, now);
        if outcome.is_some() {
            self.final_status = Some(status.clone());
        }
        let has_pump = self.available.pump.is_some();
        Output {
            fans: if released {
                FanCommand::Release
            } else {
                FanCommand::Percent(speeds.0)
            },
            pump: if released || !has_pump {
                PumpCommand::Leave
            } else {
                PumpCommand::Percent(speeds.1)
            },
            card: None,
            status,
            outcome,
        }
    }

    fn close(&mut self) -> Outcome {
        self.stage = Some(Stage::Done);
        match self.aborted {
            Some(reason) => Outcome::Aborted(reason),
            None => Outcome::Tried(Box::new(self.record.clone())),
        }
    }

    fn begin(&mut self, obs: &Observation, now: f64) {
        let sensors = self.available.sources.keys().copied();
        self.vigil = Vigil::new(sensors, self.groups.len(), now);
        let over = |usage: Option<f32>, most: f32| usage.is_some_and(|usage| usage > most);
        let busy = over(obs.cpu_usage, IDLE_BUSY_CPU_PERCENT)
            || over(obs.gpu_usage, IDLE_BUSY_GPU_PERCENT);
        self.stage = Some(if busy {
            Stage::Asking
        } else {
            Stage::Rest(Dwell::new(vec![100; self.groups.len()], now))
        });
    }

    fn trying(&self, index: usize, now: f64) -> Stage {
        let Some((mode, _)) = self.steps.get(index) else {
            return Stage::Ending(Cooldown::new(now));
        };
        let plan = mode.and_then(|mode| self.record.plans.iter().find(|plan| plan.mode == mode));
        let (fans, pump) = match plan {
            Some(plan) => channels(plan, &self.profile),
            None => (
                vec![Channel::held(100); self.groups.len()],
                Some(Channel::held(100)),
            ),
        };
        Stage::Trying(Box::new(Trying {
            index,
            waiting_since: Some(now),
            dwell: Dwell::new(Vec::new(), now),
            fans,
            pump,
            speeds: Vec::new(),
            levels: Vec::new(),
        }))
    }

    /// A temperature past where a test lets the PC go.
    fn too_hot(&self, obs: &Observation) -> bool {
        let mut sensors = self.available.sources.keys();
        sensors.any(|sensor| reading(obs, *sensor).is_some_and(|c| c >= soft_limit(*sensor)))
            || self.hot_part(obs).is_some()
    }

    /// A board or drive temperature over its ceiling that faster fans would
    /// have kept cool.
    fn hot_part(&self, obs: &Observation) -> Option<String> {
        let mut over = obs
            .extras
            .iter()
            .filter(|extra| extra.celsius > extra.ceiling);
        let hot = over.find(|extra| !self.hot_anyway.contains(&extra.name))?;
        Some(hot.name.clone())
    }

    fn signal(&self) -> Signal {
        if self.available.sources.contains_key(&TempSensor::Liquid) {
            return Signal::Reading(Quantity::Liquid);
        }
        match self.idle {
            Some((idle_c, idle_w)) => Signal::CpuPerWatt { idle_c, idle_w },
            None => Signal::Reading(Quantity::Cpu),
        }
    }

    fn advance(
        &mut self,
        mut trying: Trying,
        obs: &Observation,
        client: &ClientInput,
        now: f64,
    ) -> Option<(Vec<u8>, u8)> {
        if trying.index == 0 {
            while let Some(name) = self.hot_part(obs) {
                self.hot_anyway.insert(name);
            }
        }
        if self.too_hot(obs) {
            trying.dwell.sample(obs);
            self.keep(&trying, true, now);
            self.stage = Some(Stage::Recovering {
                since: now,
                next: trying.index + 1,
            });
            return None;
        }
        if !client.cpu_load_running {
            let since = *trying.waiting_since.get_or_insert(now);
            if now - since > LOAD_START_SECONDS {
                self.aborted = Some(AbortReason::AppSilent);
                self.stage = Some(Stage::Ending(Cooldown::new(now)));
            } else {
                self.stage = Some(Stage::Trying(Box::new(trying)));
            }
            return None;
        }
        if trying.waiting_since.take().is_some() {
            trying.dwell = Dwell::new(Vec::new(), now);
        }
        trying.dwell.sample(obs);
        trying.levels.extend(self.heard(client));
        let elapsed = now - trying.dwell.started;
        if self.use_microphone && elapsed >= LISTEN_AFTER_SECONDS {
            self.listen_again(LISTEN_POINT_SECONDS, now);
        }
        let last = trying.speeds.last().map_or(now, |speeds| speeds.at);
        let seconds = (now - last) as f32;
        let fans: Vec<u8> = trying
            .fans
            .iter_mut()
            .map(|fan| fan.step(obs, seconds))
            .collect();
        let pump = trying.pump.as_mut();
        let pump = pump.map_or(100, |pump| pump.step(obs, seconds));
        trying.speeds.push(Speeds {
            at: now,
            fans: fans.clone(),
            pump,
        });
        let signal = self.signal();
        let least = match signal {
            Signal::CpuPerWatt { .. } => PER_WATT_POINT_MIN_SECONDS,
            Signal::Reading(_) => LONG_POINT_MIN_SECONDS,
        };
        if trying
            .dwell
            .done(now, signal, least, LONG_POINT_MAX_SECONDS)
        {
            self.keep(&trying, false, now);
            self.stage = Some(self.trying(trying.index + 1, now));
        } else {
            self.stage = Some(Stage::Trying(Box::new(trying)));
        }
        Some((fans, pump))
    }

    fn keep(&mut self, trying: &Trying, limit_reached: bool, now: f64) {
        let (mode, load) = self.steps[trying.index];
        let window = f64::from(POWER_WINDOW_SECONDS);
        let recent: Vec<&Speeds> = trying
            .speeds
            .iter()
            .filter(|speeds| now - speeds.at <= window)
            .collect();
        let usual = |pick: &dyn Fn(&Speeds) -> u8| {
            let sum: f32 = recent.iter().map(|at| f32::from(pick(at))).sum();
            (sum / recent.len().max(1) as f32).round() as u8
        };
        let (Some(cpu_c), false) = (trying.dwell.cpu_over_power_window(), recent.is_empty()) else {
            return;
        };
        self.record.steps.push(TriedStep {
            mode,
            load,
            speeds: (0..self.groups.len())
                .map(|group| usual(&|speeds| speeds.fans[group]))
                .collect(),
            pump_percent: self
                .available
                .pump
                .as_ref()
                .map(|_| usual(&|speeds| speeds.pump)),
            cpu_c,
            power_w: trying.dwell.mean_cpu_power(),
            level_db: middle(&trying.levels),
            at_s: (now - self.vigil.started) as f32,
            limit_reached,
            unsure: !limit_reached && trying.dwell.unsettled(self.signal()),
        });
    }

    /// Asks the app to listen every so often. Nothing waits for the answer.
    fn listen_again(&mut self, every: f64, now: f64) {
        let due = self
            .listen
            .as_ref()
            .is_none_or(|(_, asked_at)| now - asked_at >= every);
        if due {
            let request = ListenRequest {
                step_id: self.next_listen_id,
                device_id: String::new(),
                pwm_percent: 0,
                seconds: None,
                series: false,
                moments: false,
                close: None,
            };
            self.next_listen_id += 1;
            self.listen = Some((request, now));
        }
    }

    /// What was heard of the last listen, where the room was steady.
    fn heard(&self, client: &ClientInput) -> Option<f32> {
        let (request, _) = self.listen.as_ref()?;
        let report = client.loudness.as_ref()?;
        (report.step_id == request.step_id && report.spread_db <= NOISY_SPREAD_DB)
            .then_some(report.level_db)
    }

    fn status(&self, obs: &Observation, now: f64) -> TuningStatus {
        let before = 1 + u32::from(self.use_microphone);
        let step_count = before + self.steps.len() as u32;
        let state = match (&self.stage, self.aborted) {
            (Some(Stage::Done), Some(_)) => TuningState::Aborted,
            (Some(Stage::Done), None) => TuningState::Finished,
            _ => TuningState::Running,
        };
        let (phase, step, trying) = match &self.stage {
            Some(Stage::Asking | Stage::Rest(_)) => (TuningPhase::Baseline, 1, None),
            Some(Stage::Quietest { .. }) => (TuningPhase::Sound, 2, None),
            Some(Stage::Trying(trying)) => {
                let at = before + trying.index as u32 + 1;
                (TuningPhase::Modes, at, Some(trying))
            }
            Some(Stage::Recovering { next, .. }) => {
                (TuningPhase::Modes, before + *next as u32, None)
            }
            _ => (TuningPhase::Cooldown, step_count, None),
        };
        let total = estimated_seconds(self.record.plans.len(), self.use_microphone);
        let left = match &self.stage {
            Some(Stage::Ending(cooldown)) => cooldown.left(now),
            _ => f64::from(total) - (now - self.vigil.started),
        };
        let load = trying.map(|trying| self.steps[trying.index].1);
        let every = match self.load_threads {
            0 => self.available.logical_cores,
            threads => threads,
        };
        let listens = matches!(self.stage, Some(Stage::Quietest { .. } | Stage::Trying(_)));
        TuningStatus {
            state,
            run_id: Some(self.run_id),
            phase: Some(phase),
            step: step.min(step_count),
            step_count,
            eta_seconds: (state == TuningState::Running).then_some(left.max(0.0) as u32),
            readings: TuningReadings {
                cpu_c: reading(obs, TempSensor::Cpu),
                liquid_c: reading(obs, TempSensor::Liquid),
                gpu_c: reading(obs, TempSensor::Gpu),
                liquid_estimated: false,
                cpu_percent: obs.cpu_usage,
                gpu_percent: obs.gpu_usage,
                rpm: self
                    .groups
                    .iter()
                    .zip(&self.latest_rpm)
                    .map(|(group, rpm)| (group.device_id.clone(), rpm.clone()))
                    .collect(),
            },
            wants_cpu_load: trying.is_some(),
            cpu_load_threads: match load {
                Some(CheckedLoad::Medium) => (every / MEDIUM_SHARE).max(1),
                _ => self.load_threads,
            },
            listen: self
                .listen
                .as_ref()
                .filter(|_| listens)
                .map(|(request, _)| request.clone()),
            prompt: matches!(self.stage, Some(Stage::Asking)).then_some(TuningPrompt::IdleBusy),
            focus: trying.map(|trying| {
                let (mode, load) = self.steps[trying.index];
                TuningFocus::Trial {
                    mode: mode.unwrap_or(CoolingMode::Full),
                    load,
                }
            }),
            cooling: match &self.stage {
                Some(Stage::Ending(_)) => self.vigil.temperatures.warmest(now),
                _ => None,
            },
            error: self.aborted.map(AbortReason::english),
            error_ui: self.aborted.map(AbortReason::ui),
            ..TuningStatus::default()
        }
    }
}

#[cfg(test)]
mod tests;
