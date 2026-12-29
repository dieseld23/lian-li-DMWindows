//! Listening to the PC. The check of a microphone and the short listen of a
//! quick calibration hold a few speeds in turn, with everything else at its
//! slowest. The Sound part itself is in [`whole`].

use crate::conductor::{
    reading, AbortReason, Available, ClientInput, FanCommand, GroupInfo, Observation, Outcome,
    Output, PreflightError, PumpCommand,
};
use crate::cooldown::Cooldown;
use crate::hearing::overshoot_db;
use crate::limits::{
    soft_limit, HEAT_MID_PERCENT, IDLE_BUSY_CPU_PERCENT, IDLE_BUSY_GPU_PERCENT, LISTEN_RETRIES,
    LISTEN_TIMEOUT_SECONDS, MIC_CHECK_LOW_PERCENT, NOISY_SPREAD_DB, RUN_TIMEOUT_SECONDS,
    SOUND_BLOCK, SOUND_BLOCK_REPEATS, SOUND_LISTEN_SECONDS, SOUND_SETTLE_MAX_SECONDS,
    SOUND_SETTLE_MIN_SECONDS, SOUND_SHIFT_DB, SOUND_TAKE_SECONDS,
};
use crate::loudness::mic_usable;
use crate::sweep::RpmTrace;
use crate::vigil::Vigil;
use lianli_shared::tuning::{
    ListenRequest, LoudnessReport, MicrophoneSetup, SoundCheck, TempSensor, Tone, TuningFocus,
    TuningPhase, TuningPrompt, TuningReadings, TuningState, TuningStatus,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

mod gather;
mod whole;

pub use whole::{whole_seconds, Held, Piece, Playback, PlayedTake, WholePlan, WholeRun};

const SLOTS: usize = 4;
/// A slow speed counts as heard once it stands this far over the slowest.
const SLOW_HEARD_DB: f32 = 1.0;
/// Listens in a row without an answer before the microphone is given up on.
const SILENT_LISTENS: u8 = 3;
/// How close to its slowest speed a fan must come back before it is quiet.
const AT_REST: f32 = 1.15;
/// The share of its own range a pump may be away from the speed asked for.
/// Beyond it, a pump that holds its speed for a while is taken as arrived:
/// not every pump keeps to its published range.
const PUMP_NEAR: f32 = 0.08;
const PUMP_HOLDS_SECONDS: f64 = 6.0;
const PUMP_HOLDS_RPM: u16 = 130;
/// How much of the way to its new speed a fan must have come.
const WAY_THERE: f32 = 0.5;
/// A fan at rest may read this far over its slowest share of full speed.
const REST_OF_FULL: f32 = 1.6;

/// What runs faster than its slowest while the app listens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// Nothing does.
    Reference,
    Everything {
        percent: u8,
    },
    Group {
        group: usize,
        percent: u8,
    },
    Fan {
        group: usize,
        fan: usize,
        percent: u8,
    },
    Pump {
        percent: u8,
    },
    /// Every fan, and the pump as far along its own range.
    FansAndPump {
        percent: u8,
    },
    Pair {
        first: usize,
        second: usize,
        percent: u8,
    },
    /// Two groups that amplify each other, one of them a little faster.
    Apart {
        slower: usize,
        faster: usize,
        /// Of the slower one.
        percent: u8,
    },
    /// The graphics card's fans. Their speed is in the pump's place.
    Card {
        percent: u8,
    },
}

/// One measurement, with what the PC sounded like at its slowest around it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Take {
    pub part: Part,
    pub at_s: f32,
    pub rpm: Vec<Vec<u16>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_rpm: Option<u16>,
    pub level_db: f32,
    /// The level at the slowest, at the time of this measurement.
    pub reference_db: f32,
    #[serde(default)]
    pub bands_db: Vec<f32>,
    #[serde(default)]
    pub tones: Vec<Tone>,
    /// The level at each pitch, for drawing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spectrum_db: Vec<i8>,
    /// The room or the sound was not steady enough.
    #[serde(default)]
    pub unsure: bool,
    /// The fans or the pump did not get to the speed they were told, so this
    /// says nothing about that speed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missed: bool,
}

/// One steady speed, listened to closely.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldTake {
    pub part: Part,
    pub rpm: Vec<Vec<u16>>,
    /// Of the graphics card's fans where those are the part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_rpm: Option<u16>,
    pub level_db: f32,
    pub reference_db: f32,
    pub close_db: Vec<i16>,
    #[serde(default)]
    pub tones: Vec<Tone>,
    #[serde(default)]
    pub unsure: bool,
    /// What it runs at was reported after it was told to, and had changed.
    pub reached: bool,
    /// What the app keeps the recording under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<String>,
}

/// Everything a Sound part heard.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SoundRecord {
    pub created_unix: u64,
    pub groups: Vec<SoundGroup>,
    /// The PC at its slowest, each time it was listened to.
    pub references: Vec<Take>,
    pub takes: Vec<Take>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ramps: Vec<RampTake>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub played: Vec<PlayedTake>,
    /// The close look at steady speeds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<HeldTake>,
    /// When a close look at a part that was finished before was begun.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_unix: Option<u64>,
    /// When it was finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_unix: Option<u64>,
    /// What was finished, for a part that is stopped and gone on with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<Piece>,
    /// The graphics card was warm or busy, so its fans were left alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub card_skipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<MicrophoneSetup>,
}

/// One group sent from a slow speed to a fast one while the app listened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RampTake {
    pub group: usize,
    /// How long the way was given. Zero is a jump.
    pub seconds: u8,
    pub louder_db: f32,
    pub rpm_over: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundGroup {
    pub device_id: String,
    pub fan_count: u8,
    pub min_percent: u8,
    /// Its fans could be run one at a time.
    pub separate: bool,
    /// The slots whose fan never told what it did while it ran alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub silent: Vec<usize>,
}

/// How one part of the PC is meant to run during a measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Speeds {
    fans: Vec<[u8; SLOTS]>,
    pump: u8,
}

#[derive(Debug, Clone)]
enum Step {
    Settling {
        since: f64,
        traces: Vec<Option<RpmTrace>>,
    },
    Listening {
        request: ListenRequest,
        asked_at: f64,
        retries_left: u8,
        moved: bool,
        rpm: Vec<Vec<u16>>,
    },
}

/// A group listened to while it changes speed.
#[derive(Debug, Clone)]
struct Ramp {
    group: usize,
    /// Position in [`RAMP_SECONDS`].
    step: usize,
    /// What the same ramp gave before, when it is run again to be sure.
    before: Option<RampTake>,
    state: RampState,
}

#[derive(Debug, Clone)]
enum RampState {
    Resting {
        since: f64,
        trace: RpmTrace,
    },
    Running {
        request: ListenRequest,
        asked_at: f64,
        rpm: Vec<f32>,
    },
}

#[derive(Debug, Clone)]
enum Stage {
    /// Waits for the user to agree that a busy PC may be listened to.
    Asking,
    Measuring(Step),
    Cooldown(Cooldown),
    Done,
}

/// The Sound part, or the short check of a microphone, as a state machine.
/// Like the conductor it holds no clock and touches no hardware.
#[derive(Debug, Clone)]
pub struct SoundRun {
    run_id: u64,
    groups: Vec<GroupInfo>,
    available: Available,
    minimums: Vec<u8>,
    checking: bool,
    blocks: Vec<Vec<Part>>,
    block: usize,
    /// Position in the block: 0 is its first part. `None` is the reference
    /// before the first block.
    at: Option<usize>,
    opening: Option<Take>,
    heard: Vec<Take>,
    repeats: u8,
    record: SoundRecord,
    /// What each fan turns at when the PC is at its slowest, and the fastest
    /// it was seen at. Zero until known.
    rest_rpm: Vec<Vec<u16>>,
    fastest_rpm: Vec<Vec<u16>>,
    pump_trace: VecDeque<(f64, u16)>,
    stage: Option<Stage>,
    commanded: Option<Speeds>,
    vigil: Vigil,
    latest_rpm: Vec<Vec<u16>>,
    latest_pump_rpm: Option<u16>,
    next_listen_id: u32,
    silent_listens: u8,
    steps_done: u32,
    check: Option<SoundCheck>,
    aborted: Option<AbortReason>,
    final_status: Option<TuningStatus>,
}

fn check_blocks(minimums: &[u8]) -> Vec<Vec<Part>> {
    // A group whose own minimum is higher runs at that.
    let some_slower = minimums.iter().any(|least| *least < 100);
    let mut parts = vec![Part::Everything { percent: 100 }];
    if some_slower {
        let percent = MIC_CHECK_LOW_PERCENT;
        parts.insert(0, Part::Everything { percent });
    }
    vec![parts]
}

/// The most a quick calibration listens to beside the slowest.
const SHORT_PARTS: usize = SOUND_BLOCK + 1;

/// Every fan, each group at a medium speed and the pump, and each group at
/// full speed for as many as there is time for.
fn short_blocks(groups: usize, minimums: &[u8], pump: bool) -> Vec<Vec<Part>> {
    let each = |percent: u8| {
        (0..groups)
            .filter(move |group| minimums[*group] < percent)
            .map(move |group| Part::Group { group, percent })
    };
    let mut parts = vec![Part::Everything { percent: 100 }];
    parts.extend(each(HEAT_MID_PERCENT));
    parts.extend(pump.then_some(Part::Pump { percent: 100 }));
    parts.extend(each(100));
    parts.truncate(SHORT_PARTS);
    parts.chunks(SOUND_BLOCK).map(<[Part]>::to_vec).collect()
}

/// How long the listening of a quick calibration takes.
pub fn shortened_seconds(groups: &[GroupInfo], pump: bool) -> u32 {
    let minimums: Vec<u8> = groups
        .iter()
        .map(|group| group.firmware_min_percent)
        .collect();
    planned_seconds(&short_blocks(groups.len(), &minimums, pump))
}

fn planned_seconds(blocks: &[Vec<Part>]) -> u32 {
    let listens = 1 + blocks.iter().map(|block| block.len() + 1).sum::<usize>();
    listens as u32 * SOUND_TAKE_SECONDS
}

/// How long the check of a microphone takes.
pub fn check_seconds(groups: &[GroupInfo]) -> u32 {
    let minimums: Vec<u8> = groups
        .iter()
        .map(|group| group.firmware_min_percent)
        .collect();
    planned_seconds(&check_blocks(&minimums))
}

/// How far the fans went past where they ended up.
fn rpm_over(rpm: &[f32]) -> u16 {
    let mut last: Vec<f32> = rpm.iter().rev().take(3).copied().collect();
    last.sort_by(f32::total_cmp);
    let Some(settled) = last.get(last.len() / 2) else {
        return 0;
    };
    let highest = rpm.iter().copied().fold(0.0, f32::max);
    (highest - settled).max(0.0).round() as u16
}

fn ratio(rpm: u16, rest: u16) -> f32 {
    f32::from(rpm) / f32::from(rest.max(1))
}

impl SoundRun {
    fn new(
        run_id: u64,
        created_unix: u64,
        groups: Vec<GroupInfo>,
        available: Available,
        microphone: Option<MicrophoneSetup>,
        minimums: Option<Vec<u8>>,
    ) -> Result<Self, PreflightError> {
        if groups.is_empty() {
            return Err(PreflightError::NoGroups);
        }
        if available.sources.is_empty() {
            return Err(PreflightError::NoTemperature);
        }
        if !available.sources.contains_key(&TempSensor::Cpu) {
            return Err(PreflightError::CpuTemperatureMissing);
        }
        let found = minimums.filter(|found| found.len() == groups.len());
        let minimums: Vec<u8> = groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let least = group.firmware_min_percent.clamp(1, 100);
                found
                    .as_ref()
                    .map_or(least, |found| found[index].clamp(least, 100))
            })
            .collect();
        let record = SoundRecord {
            created_unix,
            groups: groups
                .iter()
                .zip(&minimums)
                .map(|(group, least)| SoundGroup {
                    device_id: group.device_id.clone(),
                    fan_count: group.fan_count,
                    min_percent: *least,
                    separate: false,
                    silent: Vec::new(),
                })
                .collect(),
            microphone,
            ..SoundRecord::default()
        };
        Ok(Self {
            run_id,
            checking: false,
            blocks: Vec::new(),
            block: 0,
            at: None,
            opening: None,
            heard: Vec::new(),
            repeats: 0,
            record,
            rest_rpm: Vec::new(),
            fastest_rpm: vec![Vec::new(); groups.len()],
            pump_trace: VecDeque::new(),
            stage: None,
            commanded: None,
            vigil: Vigil::default(),
            latest_rpm: vec![Vec::new(); groups.len()],
            latest_pump_rpm: None,
            next_listen_id: 1,
            silent_listens: 0,
            steps_done: 0,
            check: None,
            aborted: None,
            final_status: None,
            groups,
            available,
            minimums,
        })
    }

    /// Tells whether a microphone hears the fans at all, and keeps nothing.
    /// `minimums` are the slowest usable speeds, where a test found them.
    pub fn check(
        run_id: u64,
        created_unix: u64,
        groups: Vec<GroupInfo>,
        available: Available,
        microphone: Option<MicrophoneSetup>,
        minimums: Option<Vec<u8>>,
    ) -> Result<Self, PreflightError> {
        let mut run = Self::new(
            run_id,
            created_unix,
            groups,
            available,
            microphone,
            minimums,
        )?;
        run.checking = true;
        run.blocks = check_blocks(&run.minimums);
        Ok(run)
    }

    /// The few minutes of listening in a quick calibration. It repeats
    /// nothing, so a room that changed only marks its measurements.
    pub fn shortened(
        run_id: u64,
        created_unix: u64,
        groups: Vec<GroupInfo>,
        available: Available,
        microphone: Option<MicrophoneSetup>,
        minimums: Vec<u8>,
    ) -> Result<Self, PreflightError> {
        let mut run = Self::new(
            run_id,
            created_unix,
            groups,
            available,
            microphone,
            Some(minimums),
        )?;
        run.blocks = short_blocks(
            run.groups.len(),
            &run.minimums,
            run.available.pump.is_some(),
        );
        Ok(run)
    }

    /// The fans are held at full because something got warm.
    pub(crate) fn winding_down(&self) -> bool {
        matches!(self.stage, Some(Stage::Cooldown(_)))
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
        self.track(obs, now);
        let mut outcome = None;
        if !matches!(self.stage, Some(Stage::Cooldown(_))) {
            if let Some(reason) = self.abort_reason(obs, client) {
                self.aborted = Some(reason);
                // Only a PC that got too warm needs its fans held at full.
                let warm = matches!(
                    reason,
                    AbortReason::HardLimit(_)
                        | AbortReason::BoardLimit
                        | AbortReason::SensorLost(_)
                );
                self.stage = Some(if warm {
                    Stage::Cooldown(Cooldown::new(now))
                } else {
                    outcome = Some(Outcome::Aborted(reason));
                    Stage::Done
                });
            }
        }
        if outcome.is_none() {
            outcome = self.advance(obs, client, now);
        }
        let (fans, pump) = self.command();
        let status = self.status(obs, now);
        if outcome.is_some() {
            self.final_status = Some(status.clone());
        }
        Output {
            fans,
            pump,
            card: None,
            status,
            outcome,
        }
    }

    fn begin(&mut self, obs: &Observation, now: f64) {
        let sensors = self.available.sources.keys().copied();
        self.vigil = Vigil::new(sensors, self.groups.len(), now);
        let busy = obs
            .cpu_usage
            .is_some_and(|usage| usage > IDLE_BUSY_CPU_PERCENT)
            || obs
                .gpu_usage
                .is_some_and(|usage| usage > IDLE_BUSY_GPU_PERCENT);
        self.stage = Some(if busy {
            Stage::Asking
        } else {
            self.settle(now)
        });
    }

    fn track(&mut self, obs: &Observation, now: f64) {
        self.vigil.see(obs);
        self.latest_pump_rpm = obs.pump_rpm.or(self.latest_pump_rpm);
        if let Some(rpm) = self.latest_pump_rpm {
            self.pump_trace.push_back((now, rpm));
            while self
                .pump_trace
                .front()
                .is_some_and(|(at, _)| now - at > PUMP_HOLDS_SECONDS)
            {
                self.pump_trace.pop_front();
            }
        }
        for (group, rpm) in obs.rpm.iter().enumerate().take(self.groups.len()) {
            let Some(rpm) = rpm else { continue };
            self.latest_rpm[group].clone_from(rpm);
            let fastest = &mut self.fastest_rpm[group];
            fastest.resize(rpm.len(), 0);
            for (fastest, rpm) in fastest.iter_mut().zip(rpm) {
                *fastest = (*fastest).max(*rpm);
            }
            if let Some(Stage::Measuring(Step::Settling { traces, .. })) = &mut self.stage {
                if let Some(trace) = &mut traces[group] {
                    trace.push(rpm.clone(), now);
                }
            }
        }
    }

    // Nothing is loaded here, so a temperature that reaches even its soft
    // limit is not this part's doing, and slow fans must not stay with it.
    fn abort_reason(&self, obs: &Observation, client: &ClientInput) -> Option<AbortReason> {
        let watched = self
            .vigil
            .reason(obs, client, RUN_TIMEOUT_SECONDS, soft_limit);
        if watched.is_some() {
            return watched;
        }
        if obs.extras.iter().any(|extra| extra.celsius > extra.ceiling) {
            return Some(AbortReason::BoardLimit);
        }
        (self.silent_listens >= SILENT_LISTENS).then_some(AbortReason::MicrophoneLost)
    }

    /// The part being measured now. The reference closes every block.
    fn part(&self) -> Part {
        self.at
            .and_then(|at| self.blocks.get(self.block)?.get(at).copied())
            .unwrap_or(Part::Reference)
    }

    fn speeds(&self, part: Part) -> Speeds {
        let mut speeds = Speeds {
            fans: self.minimums.iter().map(|least| [*least; SLOTS]).collect(),
            pump: 0,
        };
        match part {
            Part::Everything { percent } => {
                for (fans, least) in speeds.fans.iter_mut().zip(&self.minimums) {
                    *fans = [percent.max(*least); SLOTS];
                }
            }
            Part::Group { group, percent } => speeds.fans[group] = [percent; SLOTS],
            Part::Pump { percent } => speeds.pump = percent,
            // Only the Sound part itself runs these.
            Part::Reference
            | Part::Fan { .. }
            | Part::Pair { .. }
            | Part::Apart { .. }
            | Part::FansAndPump { .. }
            | Part::Card { .. } => {}
        }
        speeds
    }

    /// Sets the speeds of the current part and starts waiting for them. A
    /// group that keeps its speed is not waited for.
    fn settle(&mut self, now: f64) -> Stage {
        let speeds = self.speeds(self.part());
        let traces = speeds
            .fans
            .iter()
            .enumerate()
            .map(|(group, fans)| {
                let before = self.commanded.as_ref().map(|before| before.fans[group]);
                (before != Some(*fans)).then(RpmTrace::default)
            })
            .collect();
        self.commanded = Some(speeds);
        Stage::Measuring(Step::Settling { since: now, traces })
    }

    fn pump_near(&self, waited: f64) -> bool {
        let (Some(pump), Some(speeds)) = (&self.available.pump, &self.commanded) else {
            return true;
        };
        let Some(rpm) = self.latest_pump_rpm else {
            return false;
        };
        let span = f32::from(pump.max_rpm) - f32::from(pump.min_rpm);
        let wanted = f32::from(pump.min_rpm) + span * f32::from(speeds.pump) / 100.0;
        let near = (f32::from(rpm) - wanted).abs() <= PUMP_NEAR * span;
        near || (waited > PUMP_HOLDS_SECONDS + SOUND_SETTLE_MIN_SECONDS && self.pump_holds())
    }

    fn pump_holds(&self) -> bool {
        let speeds = || self.pump_trace.iter().map(|(_, rpm)| *rpm);
        speeds()
            .max()
            .zip(speeds().min())
            .is_some_and(|(high, low)| high - low <= PUMP_HOLDS_RPM)
    }

    /// How many times its slowest speed a fan turns at `percent`, at least,
    /// once it has come far enough. Speed follows the percent about evenly.
    fn enough(&self, group: usize, percent: u8) -> f32 {
        let least = f32::from(self.minimums[group]);
        1.0 + WAY_THERE * (f32::from(percent) / least - 1.0)
    }

    fn rests(&self, group: usize, fan: usize, rpm: u16) -> bool {
        let of = |table: &[Vec<u16>]| {
            let known = table.get(group).and_then(|fans| fans.get(fan)).copied();
            f32::from(known.unwrap_or(0))
        };
        let (rest, fastest) = (of(&self.rest_rpm), of(&self.fastest_rpm));
        let share = f32::from(self.minimums[group]) / 100.0;
        // A fan that never told its slowest speed cannot be held to it.
        rest == 0.0 || f32::from(rpm) <= (rest * AT_REST).max(fastest * share * REST_OF_FULL)
    }

    /// A group sent to its slowest needs no waiting for once it reads that.
    fn came_to_rest(&self, group: usize) -> bool {
        let Some(speeds) = &self.commanded else {
            return false;
        };
        let least = self.minimums[group];
        let known = self
            .rest_rpm
            .get(group)
            .is_some_and(|rest| !rest.is_empty() && !rest.contains(&0));
        known
            && speeds.fans[group].iter().all(|percent| *percent == least)
            && !self.latest_rpm[group].is_empty()
            && self.latest_rpm[group]
                .iter()
                .enumerate()
                .all(|(fan, rpm)| self.rests(group, fan, *rpm))
    }

    /// Whether every fan is where it was sent: back at its slowest, or
    /// clearly above that.
    fn moved(&self) -> bool {
        let Some(speeds) = &self.commanded else {
            return false;
        };
        if self.rest_rpm.is_empty() {
            return true;
        }
        let lone = match self.part() {
            Part::Fan { group, .. } => Some(group),
            _ => None,
        };
        let known = self.latest_rpm.iter().zip(&self.rest_rpm).enumerate();
        known
            .filter(|(group, _)| Some(*group) != lone)
            .all(|(group, (rpm, rest))| {
                let percent = speeds.fans[group][0];
                let sped_up = percent > self.minimums[group];
                rpm.iter().zip(rest).enumerate().all(|(fan, (rpm, rest))| {
                    if sped_up {
                        *rest == 0 || ratio(*rpm, *rest) >= self.enough(group, percent)
                    } else {
                        self.rests(group, fan, *rpm)
                    }
                })
            })
    }

    fn advance(&mut self, obs: &Observation, client: &ClientInput, now: f64) -> Option<Outcome> {
        match self.stage.take()? {
            Stage::Asking => {
                self.stage = Some(if client.action.is_some() {
                    self.settle(now)
                } else {
                    Stage::Asking
                });
                None
            }
            Stage::Cooldown(mut cooldown) => {
                if cooldown.is_over(&self.vigil.temperatures, obs) {
                    self.stage = Some(Stage::Done);
                    return self.aborted.map(Outcome::Aborted);
                }
                self.stage = Some(Stage::Cooldown(cooldown));
                None
            }
            Stage::Done => {
                self.stage = Some(Stage::Done);
                None
            }
            Stage::Measuring(Step::Settling { since, traces }) => {
                let waited = now - since;
                let steady = traces
                    .iter()
                    .enumerate()
                    .filter_map(|(group, trace)| Some((group, trace.as_ref()?)))
                    .all(|(group, trace)| trace.steady(now) || self.came_to_rest(group));
                let ready = waited >= SOUND_SETTLE_MIN_SECONDS
                    && steady
                    && self.moved()
                    && self.pump_near(waited);
                self.stage = Some(if ready || waited >= SOUND_SETTLE_MAX_SECONDS {
                    self.after_settling(ready, now)
                } else {
                    Stage::Measuring(Step::Settling { since, traces })
                });
                None
            }
            Stage::Measuring(Step::Listening {
                mut request,
                mut asked_at,
                mut retries_left,
                moved,
                rpm,
            }) => {
                let report = client
                    .loudness
                    .as_ref()
                    .filter(|report| report.step_id == request.step_id);
                let patience = f64::from(SOUND_LISTEN_SECONDS) + LISTEN_TIMEOUT_SECONDS;
                let again = match report {
                    Some(report) if report.spread_db > NOISY_SPREAD_DB && retries_left > 0 => {
                        self.silent_listens = 0;
                        retries_left -= 1;
                        true
                    }
                    Some(report) => {
                        self.silent_listens = 0;
                        let mut take = self.take(report, rpm, now);
                        take.unsure = report.spread_db > NOISY_SPREAD_DB;
                        take.missed = !moved;
                        return self.took(take, now);
                    }
                    None if now - asked_at > patience => {
                        self.silent_listens += 1;
                        true
                    }
                    None => false,
                };
                if again {
                    request.step_id = self.next_listen_id;
                    self.next_listen_id += 1;
                    asked_at = now;
                }
                self.stage = Some(Stage::Measuring(Step::Listening {
                    request,
                    asked_at,
                    retries_left,
                    moved,
                    rpm,
                }));
                None
            }
        }
    }

    fn after_settling(&mut self, moved: bool, now: f64) -> Stage {
        let (device_id, pwm_percent) = match self.part() {
            Part::Group { group, percent } => (self.groups[group].device_id.clone(), percent),
            Part::Everything { percent } => (String::new(), percent),
            _ => (String::new(), 0),
        };
        let step_id = self.next_listen_id;
        self.next_listen_id += 1;
        Stage::Measuring(Step::Listening {
            request: ListenRequest {
                step_id,
                device_id,
                pwm_percent,
                seconds: Some(SOUND_LISTEN_SECONDS),
                series: false,
                moments: false,
                close: None,
            },
            asked_at: now,
            retries_left: LISTEN_RETRIES,
            moved,
            rpm: self.latest_rpm.clone(),
        })
    }

    fn take(&self, report: &LoudnessReport, rpm: Vec<Vec<u16>>, now: f64) -> Take {
        Take {
            part: self.part(),
            at_s: (now - self.vigil.started) as f32,
            rpm,
            pump_rpm: self
                .latest_pump_rpm
                .filter(|_| self.available.pump.is_some()),
            level_db: report.level_db,
            reference_db: report.level_db,
            bands_db: report.bands_db.clone(),
            tones: report.tones.clone(),
            spectrum_db: Vec::new(),
            unsure: false,
            missed: false,
        }
    }

    /// Learns what the fans turn at when they rest. A fan that reads nothing
    /// keeps what is known of it.
    fn rested(&mut self, take: &Take) {
        if self.rest_rpm.is_empty() {
            self.rest_rpm.clone_from(&take.rpm);
        } else if !take.missed {
            for (known, rpm) in self.rest_rpm.iter_mut().zip(&take.rpm) {
                known.resize(rpm.len(), 0);
                for (known, rpm) in known.iter_mut().zip(rpm).filter(|(_, rpm)| **rpm > 0) {
                    *known = *rpm;
                }
            }
        }
    }

    /// Files a measurement and moves on to the next one.
    fn took(&mut self, take: Take, now: f64) -> Option<Outcome> {
        self.steps_done += 1;
        if take.part != Part::Reference {
            self.heard.push(take);
            self.at = self.at.map(|at| at + 1);
            self.stage = Some(self.settle(now));
            return None;
        }
        self.rested(&take);
        self.record.references.push(take.clone());
        let Some(opening) = self.opening.replace(take.clone()) else {
            self.at = Some(0);
            self.stage = Some(self.settle(now));
            return None;
        };
        let shifted = (take.level_db - opening.level_db).abs() > SOUND_SHIFT_DB
            || opening.unsure
            || take.unsure;
        if shifted && self.checking && self.repeats < SOUND_BLOCK_REPEATS {
            self.repeats += 1;
            let again = self.blocks[self.block].len() as u32 + 1;
            self.steps_done = self.steps_done.saturating_sub(again);
            self.heard.clear();
            self.at = Some(0);
            self.stage = Some(self.settle(now));
            return None;
        }
        self.repeats = 0;
        let span = (take.at_s - opening.at_s).max(1.0);
        for mut heard in std::mem::take(&mut self.heard) {
            let along = ((heard.at_s - opening.at_s) / span).clamp(0.0, 1.0);
            // A room that jumped did so at one moment, not little by little.
            heard.reference_db = if !shifted {
                opening.level_db + along * (take.level_db - opening.level_db)
            } else if along < 0.5 {
                opening.level_db
            } else {
                take.level_db
            };
            heard.unsure |= shifted;
            self.record.takes.push(heard);
        }
        if self.checking {
            self.stage = Some(Stage::Done);
            self.check = self.judge(shifted);
            return Some(match self.check {
                Some(_) => Outcome::Checked,
                None => Outcome::Aborted(AbortReason::MicrophoneLost),
            });
        }
        if self.block == 0 && !self.hears_fans() {
            self.aborted = Some(AbortReason::NotHeard);
            self.stage = Some(Stage::Done);
            return Some(Outcome::Aborted(AbortReason::NotHeard));
        }
        self.block += 1;
        while self
            .blocks
            .get(self.block)
            .is_some_and(|parts| parts.is_empty())
        {
            self.block += 1;
        }
        if self.block >= self.blocks.len() {
            self.stage = Some(Stage::Done);
            return Some(Outcome::Sounded(Box::new(self.record.clone())));
        }
        self.at = Some(0);
        self.stage = Some(self.settle(now));
        None
    }

    fn everything_at(&self, wanted: impl Fn(u8) -> bool) -> Option<&Take> {
        self.record
            .takes
            .iter()
            .find(|take| matches!(take.part, Part::Everything { percent } if wanted(percent)))
    }

    fn hears_fans(&self) -> bool {
        self.everything_at(|percent| percent == 100)
            .is_some_and(|full| mic_usable(full.level_db, full.reference_db))
    }

    fn judge(&self, shifted: bool) -> Option<SoundCheck> {
        let full = self.everything_at(|percent| percent == 100)?;
        let low = self.everything_at(|percent| percent < 100).unwrap_or(full);
        Some(SoundCheck {
            slowest_db: low.reference_db,
            low_db: low.level_db,
            full_db: full.level_db,
            hears_fans: mic_usable(full.level_db, full.reference_db),
            hears_slow_fans: low.level_db - low.reference_db >= SLOW_HEARD_DB,
            unsteady: shifted,
        })
    }

    fn command(&self) -> (FanCommand, PumpCommand) {
        match &self.stage {
            Some(Stage::Cooldown(_)) => (FanCommand::Full, PumpCommand::Full),
            Some(Stage::Asking) => (
                FanCommand::Percent(vec![100; self.groups.len()]),
                PumpCommand::Leave,
            ),
            Some(Stage::Measuring(_)) => match &self.commanded {
                Some(speeds) => (
                    FanCommand::Each(speeds.fans.clone()),
                    if self.available.pump.is_some() {
                        PumpCommand::Percent(speeds.pump)
                    } else {
                        PumpCommand::Leave
                    },
                ),
                None => (FanCommand::Full, PumpCommand::Leave),
            },
            Some(Stage::Done) | None => (FanCommand::Release, PumpCommand::Leave),
        }
    }

    fn focus(&self) -> Option<TuningFocus> {
        let id = |group: usize| self.groups[group].device_id.clone();
        matches!(self.stage, Some(Stage::Measuring(_))).then(|| match self.part() {
            Part::Reference => TuningFocus::Quiet,
            Part::Everything { .. } => TuningFocus::Everything,
            Part::Group { group, .. } => TuningFocus::Group {
                device_id: id(group),
            },
            Part::Fan { group, fan, .. } => TuningFocus::Fan {
                device_id: id(group),
                fan: fan as u8,
            },
            Part::Pair { first, second, .. } => TuningFocus::Pair {
                first: id(first),
                second: id(second),
            },
            Part::Apart { slower, faster, .. } => TuningFocus::Pair {
                first: id(slower),
                second: id(faster),
            },
            Part::Pump { .. } => TuningFocus::Pump,
            Part::FansAndPump { .. } => TuningFocus::FansAndPump,
            Part::Card { .. } => TuningFocus::Card,
        })
    }

    fn status(&self, obs: &Observation, now: f64) -> TuningStatus {
        let step_count = planned_seconds(&self.blocks) / SOUND_TAKE_SECONDS;
        let state = match (&self.stage, self.aborted) {
            (Some(Stage::Done), Some(_)) => TuningState::Aborted,
            (Some(Stage::Done), None) => TuningState::Finished,
            _ => TuningState::Running,
        };
        TuningStatus {
            state,
            run_id: Some(self.run_id),
            phase: Some(match self.stage {
                Some(Stage::Cooldown(_)) => TuningPhase::Cooldown,
                _ => TuningPhase::Sound,
            }),
            step: (self.steps_done + 1).min(step_count),
            step_count,
            eta_seconds: (state == TuningState::Running).then(|| match self.stage {
                Some(Stage::Cooldown(cooldown)) => cooldown.left(now) as u32,
                _ => step_count.saturating_sub(self.steps_done) * SOUND_TAKE_SECONDS,
            }),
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
            listen: match &self.stage {
                Some(Stage::Measuring(Step::Listening { request, .. })) => Some(request.clone()),
                _ => None,
            },
            prompt: matches!(self.stage, Some(Stage::Asking)).then_some(TuningPrompt::IdleBusy),
            focus: self.focus(),
            sound_check: self.check,
            cooling: matches!(self.stage, Some(Stage::Cooldown(_)))
                .then(|| self.vigil.temperatures.warmest(now))
                .flatten(),
            error: self.aborted.map(AbortReason::english),
            error_ui: self.aborted.map(AbortReason::ui),
            ..TuningStatus::default()
        }
    }
}

#[cfg(test)]
mod tests;
