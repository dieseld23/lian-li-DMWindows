use crate::burst::{burst_at, BURST_SECONDS};
use crate::cooldown::{Cooldown, Temperatures};
use crate::limits::*;
use crate::loudness::mic_usable;
use crate::mode_check::TriedModes;
use crate::plan::{
    cpu_extra_points, estimated_seconds, fans_extras, heat_points, raised_points, sweep_percents,
    FansExtras, Layout, Lighter, PUMP_PART_POINTS,
};
use crate::profile::{
    cpu_limit, cpu_side, BoardLimit, ExtraKind, ExtraPoint, GroupRecord, MicRejection, PhaseNote,
    PumpPoint, RunRecord, SoundSample,
};
use crate::quick::QuickRecord;
use crate::settle::estimate;
use crate::sound::SoundRecord;
use crate::sweep::{all_spin, min_spin_percent, RawSweepStep, RpmTrace};
use lianli_shared::sensors::SensorSource;
use lianli_shared::tuning::{
    BurstSample, BurstTrace, FanRole, HeatSource, ListenRequest, LoudnessReport, Quantity,
    SteadyPoint, TempSensor, TuningAction, TuningFocus, TuningOptions, TuningPart, TuningPhase,
    TuningPrompt, TuningReadings, TuningSpeeds, TuningState, TuningStatus,
};
use lianli_shared::ui_message::UiMessage;
use std::collections::BTreeMap;

const MEAN_WINDOW_SECONDS: f32 = 30.0;
const ASYMPTOTE_TRUST_DEGREES: f32 = 3.0;
const STILL_MOVING_BACK_SECONDS: f32 = 60.0;
const STILL_MOVING_DEGREES: f32 = 0.5;
const RPM_MOVED_FRACTION: f32 = 0.02;
const RPM_MOVED_FLOOR: f32 = 30.0;
const PER_WATT_BLOCK_SECONDS: f32 = 10.0;
const PER_WATT_BLOCK_SAMPLES: usize = 5;
const PER_WATT_MIN_WATTS: f32 = 5.0;
const PER_WATT_ARRIVED: f32 = 0.5;
const MAX_VALID_CELSIUS: f32 = 110.0;
const STAGE_HOPS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupInfo {
    pub device_id: String,
    pub name: String,
    pub fan_count: u8,
    pub firmware_min_percent: u8,
    pub role: Option<FanRole>,
}

/// Whether running the intakes fast and the exhausts slow, and the other way
/// round, says anything that raising one group at a time does not.
pub fn airflow_pair(groups: &[GroupInfo]) -> bool {
    [FanRole::Intake, FanRole::Exhaust].into_iter().all(|role| {
        let same = groups.iter().filter(|group| group.role == Some(role));
        same.count() >= 2
    })
}

/// What the PC offers the run.
#[derive(Debug, Clone, PartialEq)]
pub struct Available {
    pub sources: BTreeMap<TempSensor, SensorSource>,
    pub gpu_fan: bool,
    pub aio_header_fans: bool,
    /// The one pump the run may set, where there is exactly one.
    pub pump: Option<PumpInfo>,
    /// The graphics card's fans, where the user wants them heard.
    pub card: Option<CardInfo>,
    pub logical_cores: u32,
    /// The Sound part has said how fast the fans can turn unheard.
    pub heard: bool,
}

impl Available {
    pub fn layout(&self, groups: &[GroupInfo]) -> Layout {
        Layout {
            groups: groups.len(),
            long_cpu_points: !self.sources.contains_key(&TempSensor::Liquid),
            airflow_pair: airflow_pair(groups),
            heard: self.heard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardInfo {
    /// The slowest speed its driver lets anyone set.
    pub min_percent: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PumpInfo {
    pub device_id: String,
    pub min_rpm: u16,
    pub max_rpm: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PumpCommand {
    /// The pump keeps following its own saved setting.
    Leave,
    /// Percent of the pump's own speed range, which no value takes it outside.
    Percent(u8),
    Full,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Observation {
    /// Seconds on a monotonic clock.
    pub now_s: f64,
    pub cpu_c: Option<f32>,
    pub liquid_c: Option<f32>,
    pub gpu_c: Option<f32>,
    pub gpu_fan_percent: Option<f32>,
    pub gpu_power_w: Option<f32>,
    /// CPU package power.
    pub cpu_power_w: Option<f32>,
    pub pump_rpm: Option<u16>,
    /// The graphics card's fans, while the run may set them.
    pub card_rpm: Option<u16>,
    /// The graphics card does not take its fans back.
    pub card_stuck: bool,
    /// Other temperatures the run only holds to a ceiling.
    pub extras: Vec<ExtraReading>,
    pub cpu_usage: Option<f32>,
    pub gpu_usage: Option<f32>,
    /// Per group; `None` while the group is absent from telemetry.
    pub rpm: Vec<Option<Vec<u16>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExtraReading {
    pub name: String,
    pub celsius: f32,
    pub ceiling: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientInput {
    /// When the app last sent an update, on the observation clock.
    pub last_seen_s: Option<f64>,
    pub cpu_load_running: bool,
    pub loudness: Option<LoudnessReport>,
    pub action: Option<TuningAction>,
    pub cancel: bool,
    pub resumed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FanCommand {
    /// Percent per group.
    Percent(Vec<u8>),
    /// Percent per fan of each group, in slot order.
    Each(Vec<[u8; 4]>),
    Full,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortReason {
    Cancelled,
    HardLimit(TempSensor),
    SensorLost(TempSensor),
    AppSilent,
    DeviceLost,
    Resumed,
    Timeout,
    /// A motherboard or drive temperature passed its ceiling in a part where
    /// nothing is loaded.
    BoardLimit,
    /// The microphone stopped answering.
    MicrophoneLost,
    /// Every fan at full speed sounded no different from the slowest.
    NotHeard,
    CardStuck,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Completed(Box<RunRecord>),
    Sounded(Box<SoundRecord>),
    /// A Sound part that was stopped, with the pieces it had finished.
    Unfinished(Box<SoundRecord>, AbortReason),
    Quick(Box<QuickRecord>),
    Tried(Box<TriedModes>),
    /// A check that leaves nothing behind but its status.
    Checked,
    Aborted(AbortReason),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub fans: FanCommand,
    pub pump: PumpCommand,
    /// Percent for the graphics card's fans. None leaves them to the card.
    pub card: Option<u8>,
    pub status: TuningStatus,
    pub outcome: Option<Outcome>,
}

impl Output {
    /// What this drives the groups, the pump and the card at. A pump that is
    /// left alone has no speed of the test's.
    pub fn speeds(&self, device_ids: &[String]) -> Option<TuningSpeeds> {
        let percents: Vec<u8> = match &self.fans {
            FanCommand::Percent(percents) => percents.clone(),
            FanCommand::Each(fans) => fans
                .iter()
                .map(|fans| fans.iter().copied().max().unwrap_or(0))
                .collect(),
            FanCommand::Full => vec![100; device_ids.len()],
            FanCommand::Release => return None,
        };
        Some(TuningSpeeds {
            fans: device_ids.iter().cloned().zip(percents).collect(),
            pump: match self.pump {
                PumpCommand::Leave => None,
                PumpCommand::Percent(percent) => Some(percent.min(100)),
                PumpCommand::Full => Some(100),
            },
            card: self.card,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightError {
    NoGroups,
    NoTemperature,
    CpuTemperatureMissing,
    /// A Game part needs the minimum speeds a Fans and CPU part found.
    NoFansPart,
    /// A Game part needs the graphics card's temperature and load.
    NoGraphicsReading,
    /// A Pump part needs one pump that can be set and reports its speed.
    NoPump,
    /// A Sound part is nothing without one.
    NoMicrophone,
    /// A mode follows a temperature that cannot be read now.
    ModeSensorMissing,
}

/// What a Game part takes over from the Fans and CPU part before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSeed {
    /// One per group, in the run's group order.
    pub group_min: Vec<u8>,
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

impl AbortReason {
    pub fn english(self) -> String {
        match self {
            Self::Cancelled => "Calibration was cancelled".into(),
            Self::HardLimit(sensor) => format!(
                "Calibration stopped: the {} temperature reached its safety limit",
                sensor_name(sensor)
            ),
            Self::SensorLost(sensor) => format!(
                "Calibration stopped: the {} temperature stopped reporting",
                sensor_name(sensor)
            ),
            Self::AppSilent => "Calibration stopped: the app stopped responding".into(),
            Self::DeviceLost => "Calibration stopped: a fan group disappeared".into(),
            Self::Resumed => "Calibration stopped: the PC went to sleep".into(),
            Self::Timeout => "Calibration stopped: it ran for too long".into(),
            Self::BoardLimit => {
                "Calibration stopped: a motherboard or drive temperature reached its safety limit"
                    .into()
            }
            Self::MicrophoneLost => "Calibration stopped: the microphone stopped answering".into(),
            Self::CardStuck => {
                "Calibration stopped: the graphics card did not take control of its fans back"
                    .into()
            }
            Self::NotHeard => {
                "Calibration stopped: the microphone hears no difference between slow and fast fans"
                    .into()
            }
        }
    }

    pub fn ui(self) -> UiMessage {
        let (name, sensor) = match self {
            Self::Cancelled => ("cancelled", None),
            Self::HardLimit(sensor) => ("hardLimit", Some(sensor)),
            Self::SensorLost(sensor) => ("sensorLost", Some(sensor)),
            Self::AppSilent => ("appSilent", None),
            Self::DeviceLost => ("deviceLost", None),
            Self::Resumed => ("resumed", None),
            Self::Timeout => ("timeout", None),
            Self::BoardLimit => ("boardLimit", None),
            Self::MicrophoneLost => ("microphoneLost", None),
            Self::NotHeard => ("notHeard", None),
            Self::CardStuck => ("cardStuck", None),
        };
        let message = UiMessage::new(format!("daemon.tuning.abort.{name}"));
        match sensor {
            Some(sensor) => message.param("sensor", sensor_key(sensor)),
            None => message,
        }
    }
}

pub(crate) fn reading(obs: &Observation, sensor: TempSensor) -> Option<f32> {
    let value = match sensor {
        TempSensor::Cpu => obs.cpu_c,
        TempSensor::Liquid => obs.liquid_c,
        TempSensor::Gpu => obs.gpu_c,
    };
    value.filter(|value| value.is_finite() && *value > 0.0 && *value <= MAX_VALID_CELSIUS)
}

/// Readings collected while fans hold one set of speeds.
#[derive(Debug, Clone)]
pub(crate) struct Dwell {
    pub(crate) speeds: Vec<u8>,
    pub(crate) started: f64,
    pub(crate) series: BTreeMap<Quantity, Vec<(f32, f32)>>,
    power_sum: f32,
    power_count: u32,
    pub(crate) cpu_power: Vec<(f32, f32)>,
    /// `(seconds, CPU temperature, CPU watts)` where both were read.
    cpu_heat: Vec<(f32, f32, f32)>,
    /// Latest board and drive temperatures, each with its ceiling.
    pub(crate) extras: BTreeMap<String, (f32, f32)>,
}

/// What a point waits on before it counts as steady.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Signal {
    Reading(Quantity),
    /// The CPU's rise over idle for each watt over idle. A CPU holding
    /// itself at its limit keeps one temperature whatever the fans do, and
    /// only the power it is allowed still moves.
    CpuPerWatt {
        idle_c: f32,
        idle_w: f32,
    },
}

impl Dwell {
    pub(crate) fn new(speeds: Vec<u8>, now: f64) -> Self {
        Self {
            speeds,
            started: now,
            series: BTreeMap::new(),
            power_sum: 0.0,
            power_count: 0,
            cpu_power: Vec::new(),
            cpu_heat: Vec::new(),
            extras: BTreeMap::new(),
        }
    }

    pub(crate) fn sample(&mut self, obs: &Observation) {
        let at = (obs.now_s - self.started) as f32;
        let values = [
            (Quantity::Cpu, reading(obs, TempSensor::Cpu)),
            (Quantity::Liquid, reading(obs, TempSensor::Liquid)),
            (Quantity::Gpu, reading(obs, TempSensor::Gpu)),
            (Quantity::GpuFan, obs.gpu_fan_percent),
        ];
        for (quantity, value) in values {
            if let Some(value) = value {
                self.series.entry(quantity).or_default().push((at, value));
            }
        }
        if let Some(power) = obs.gpu_power_w {
            self.power_sum += power;
            self.power_count += 1;
        }
        if let Some(power) = obs.cpu_power_w {
            self.cpu_power.push((at, power));
            if let Some(celsius) = reading(obs, TempSensor::Cpu) {
                self.cpu_heat.push((at, celsius, power));
            }
        }
        for extra in obs.extras.iter().filter(|extra| extra.celsius.is_finite()) {
            let latest = (extra.celsius, extra.ceiling);
            match self.extras.get_mut(&extra.name) {
                Some(slot) => *slot = latest,
                None => {
                    self.extras.insert(extra.name.clone(), latest);
                }
            }
        }
    }

    /// The rise per watt in means over a few seconds, in degrees at the
    /// point's own mean power so the settling tolerance keeps its meaning.
    fn per_watt(&self, idle_c: f32, idle_w: f32) -> Vec<(f32, f32)> {
        let loaded: Vec<(f32, f32, f32)> = self
            .cpu_heat
            .iter()
            .map(|(at, celsius, watts)| (*at, celsius - idle_c, watts - idle_w))
            .filter(|sample| sample.2 >= PER_WATT_MIN_WATTS)
            .collect();
        if loaded.is_empty() {
            return Vec::new();
        }
        let usual = loaded.iter().map(|sample| sample.2).sum::<f32>() / loaded.len() as f32;
        loaded
            .chunk_by(|a, b| {
                (a.0 / PER_WATT_BLOCK_SECONDS).floor() == (b.0 / PER_WATT_BLOCK_SECONDS).floor()
            })
            .filter(|block| block.len() >= PER_WATT_BLOCK_SAMPLES)
            .map(|block| {
                let count = block.len() as f32;
                let mean =
                    |pick: fn(&(f32, f32, f32)) -> f32| block.iter().map(pick).sum::<f32>() / count;
                (
                    mean(|sample| sample.0),
                    mean(|sample| sample.1) * usual / mean(|sample| sample.2),
                )
            })
            .collect()
    }

    fn signal(&self, signal: Signal) -> Option<std::borrow::Cow<'_, [(f32, f32)]>> {
        match signal {
            Signal::Reading(key) => self
                .series
                .get(&key)
                .map(|series| std::borrow::Cow::Borrowed(series.as_slice())),
            Signal::CpuPerWatt { idle_c, idle_w } => {
                Some(std::borrow::Cow::Owned(self.per_watt(idle_c, idle_w)))
            }
        }
    }

    fn converged(&self, signal: Signal) -> bool {
        let Some(series) = self.signal(signal) else {
            return false;
        };
        let Some(heading) = estimate(&series).filter(|estimate| estimate.converged) else {
            return false;
        };
        // A point on the rise per watt records what was read over its last
        // minute, not where the reading was heading, so it has to have
        // arrived: the heat of a hotter point before it takes minutes to go.
        // Any other is recorded where it was heading, which a slow creep can
        // put degrees past what was ever read.
        let (window, apart) = match signal {
            Signal::CpuPerWatt { .. } => (POWER_WINDOW_SECONDS, PER_WATT_ARRIVED),
            Signal::Reading(_) => (MEAN_WINDOW_SECONDS, ASYMPTOTE_TRUST_DEGREES),
        };
        Self::mean_over(&series, window)
            .is_some_and(|recent| (heading.asymptote - recent).abs() <= apart)
    }

    /// Whether the step ended with the reading still clearly on the move.
    pub(crate) fn unsettled(&self, signal: Signal) -> bool {
        if self.converged(signal) {
            return false;
        }
        let Some(series) = self.signal(signal) else {
            return true;
        };
        let Some(last) = series.last().map(|sample| sample.0) else {
            return true;
        };
        let mean = |from: f32, to: f32| {
            let window: Vec<f32> = series
                .iter()
                .filter(|sample| sample.0 > last - from && sample.0 <= last - to)
                .map(|sample| sample.1)
                .collect();
            (!window.is_empty()).then(|| window.iter().sum::<f32>() / window.len() as f32)
        };
        match (
            mean(STILL_MOVING_BACK_SECONDS, STILL_MOVING_BACK_SECONDS - 15.0),
            mean(15.0, 0.0),
        ) {
            (Some(before), Some(now)) => (now - before).abs() > STILL_MOVING_DEGREES,
            _ => true,
        }
    }

    pub(crate) fn done(&self, now: f64, signal: Signal, min_s: f64, max_s: f64) -> bool {
        let elapsed = now - self.started;
        elapsed >= max_s || (elapsed >= min_s && self.converged(signal))
    }

    pub(crate) fn mean_over(series: &[(f32, f32)], seconds: f32) -> Option<f32> {
        let last = series.last()?.0;
        let recent: Vec<f32> = series
            .iter()
            .filter(|sample| sample.0 >= last - seconds)
            .map(|sample| sample.1)
            .collect();
        Some(recent.iter().sum::<f32>() / recent.len() as f32)
    }

    fn recent_mean(series: &[(f32, f32)]) -> Option<f32> {
        Self::mean_over(series, MEAN_WINDOW_SECONDS)
    }

    /// The CPU temperature over the same minute as its watts, so the two
    /// can be set against each other.
    pub(crate) fn cpu_over_power_window(&self) -> Option<f32> {
        Self::mean_over(self.series.get(&Quantity::Cpu)?, POWER_WINDOW_SECONDS)
    }

    pub(crate) fn means(&self) -> BTreeMap<Quantity, f32> {
        self.series
            .iter()
            .filter_map(|(quantity, series)| Some((*quantity, Self::recent_mean(series)?)))
            .collect()
    }

    // A temperature still moving when the step ends is taken from where its
    // curve is heading, while that stays close to the readings.
    pub(crate) fn steady_values(&self) -> BTreeMap<Quantity, f32> {
        self.series
            .iter()
            .filter_map(|(quantity, series)| {
                let mean = Self::recent_mean(series)?;
                let heading = estimate(series)
                    .filter(|estimate| (estimate.asymptote - mean).abs() <= ASYMPTOTE_TRUST_DEGREES)
                    .map(|estimate| estimate.asymptote);
                let value = match quantity {
                    Quantity::GpuFan => mean,
                    _ => heading.unwrap_or(mean),
                };
                Some((*quantity, value))
            })
            .collect()
    }

    /// As [`Self::steady_values`] for a PC at idle, where another program that
    /// is busy for some seconds must not count as heat of the PC's own.
    fn resting_values(&self) -> BTreeMap<Quantity, f32> {
        let mut values = self.steady_values();
        let Some(series) = self.series.get(&Quantity::Cpu) else {
            return values;
        };
        let lasted = series.last().map_or(0.0, |last| last.0);
        let window = POWER_WINDOW_SECONDS.min(lasted / 2.0);
        let recent = series.iter().filter(|(at, _)| *at >= lasted - window);
        let mut recent: Vec<f32> = recent.map(|(_, celsius)| *celsius).collect();
        recent.sort_by(f32::total_cmp);
        let mean = Self::mean_over(series, window);
        let usual = recent.get(recent.len() / 2).copied();
        if let Some((mean, usual)) = mean.zip(usual) {
            if (mean - usual).abs() > PUMP_COST_NOISE {
                values.insert(Quantity::Cpu, usual);
            }
        }
        values
    }

    fn mean_power(&self) -> Option<f32> {
        (self.power_count > 0).then(|| self.power_sum / self.power_count as f32)
    }

    /// Over the last minute: at its limit a CPU's power keeps falling as the loop warms.
    pub(crate) fn mean_cpu_power(&self) -> Option<f32> {
        let last = self.cpu_power.last()?.0;
        let recent: Vec<f32> = self
            .cpu_power
            .iter()
            .filter(|sample| sample.0 >= last - POWER_WINDOW_SECONDS)
            .map(|sample| sample.1)
            .collect();
        Some(recent.iter().sum::<f32>() / recent.len() as f32)
    }

    /// The mean power of what heats a point from `source`.
    fn heat_power(&self, source: HeatSource) -> Option<f32> {
        match source {
            HeatSource::Cpu => self.mean_cpu_power(),
            HeatSource::Gpu => self.mean_power(),
        }
    }

    fn at_full_speed(&self) -> bool {
        self.speeds.iter().all(|speed| *speed == 100)
    }
}

#[derive(Debug, Clone)]
struct Listen {
    request: ListenRequest,
    asked_at: f64,
    retries_left: u8,
}

enum Heard {
    Pending,
    Level(f32),
    TooNoisy,
    TimedOut,
}

impl Listen {
    fn new(step_id: u32, device_id: &str, pwm_percent: u8, now: f64) -> Self {
        Self {
            request: ListenRequest {
                step_id,
                device_id: device_id.into(),
                pwm_percent,
                seconds: None,
                series: false,
                moments: false,
                close: None,
            },
            asked_at: now,
            retries_left: LISTEN_RETRIES,
        }
    }

    fn poll(&mut self, client: &ClientInput, now: f64, next_id: &mut u32) -> Heard {
        let report = client
            .loudness
            .as_ref()
            .filter(|report| report.step_id == self.request.step_id);
        match report {
            Some(report) if report.spread_db <= NOISY_SPREAD_DB => Heard::Level(report.level_db),
            Some(_) if self.retries_left > 0 => {
                self.retries_left -= 1;
                self.request.step_id = *next_id;
                *next_id += 1;
                self.asked_at = now;
                Heard::Pending
            }
            Some(_) => Heard::TooNoisy,
            None if now - self.asked_at > LISTEN_TIMEOUT_SECONDS => Heard::TimedOut,
            None => Heard::Pending,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SweepTask {
    group: usize,
    percent: u8,
    /// A microphone check step, not recorded in the sweep.
    check: bool,
}

#[derive(Debug, Clone)]
struct Sweep {
    tasks: Vec<SweepTask>,
    index: usize,
    started: f64,
    rpm: RpmTrace,
    previous: Option<(usize, u8, f32)>,
    listen: Option<Listen>,
    check_levels: Vec<Option<f32>>,
}

/// The search for the slowest speed at which one group's fans turn.
#[derive(Debug, Clone)]
struct Floor {
    group: usize,
    percent: u8,
    started: f64,
    rpm: RpmTrace,
    previous: (u8, f32),
    stalled_at: Option<u8>,
}

#[derive(Debug, Clone)]
enum HeatState {
    Waiting {
        since: f64,
        busy_since: Option<f64>,
    },
    Point {
        dwell: Dwell,
        idle_since: Option<f64>,
    },
    Recovery {
        since: f64,
    },
    Paused {
        since: f64,
        busy_since: Option<f64>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// What the fan groups do.
    Fans,
    /// Every fan slow, to see whether the CPU holds itself at a limit.
    LimitProbe,
    /// The first point again, to see how far the room moved meanwhile.
    Reference,
    /// Half the threads, to see whether the CPU's rise keeps step with its power.
    PartLoad,
    Pump,
    /// Points for whoever reads the export. They enter no fit.
    Extra,
}

/// One point beyond the CPU and graphics steps, and the CPU threads it loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExtraAsk {
    kind: ExtraKind,
    threads: u32,
}

/// What a Game part does once the graphics step is over, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterGame {
    WithCpu,
    Soak,
    Settle,
    Done,
}

/// What follows the fan points of the CPU step, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowUp {
    Reference,
    PartLoad,
    PumpLoad,
    Extras,
    LimitProbe,
    PumpIdle,
    PumpSweep,
    Burst,
    Settle,
    Done,
}

/// The CPU load switched on and off with the fans held, to record how the
/// CPU's reading jumps.
#[derive(Debug, Clone)]
struct Burst {
    since: f64,
    samples: Vec<BurstSample>,
}

#[derive(Debug, Clone)]
struct Heat {
    source: HeatSource,
    purpose: Purpose,
    /// Each group in turn runs fast beside slow ones, after the first point.
    raising: bool,
    points: Vec<Vec<u8>>,
    /// The pump's percent at each point, when this is the pump's own stage.
    /// Empty for a fan phase, where the pump is held at full.
    pump: Vec<u8>,
    /// What each point is, when these are extra points. Empty otherwise.
    extras: Vec<ExtraAsk>,
    index: usize,
    state: HeatState,
    first_power: Option<f32>,
    retried: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Unchecked,
    Prompting,
    Open,
}

#[derive(Debug, Clone)]
enum Stage {
    Baseline {
        gate: Gate,
        dwell: Option<Dwell>,
    },
    Floor(Floor),
    IdleMinimum(Dwell),
    FloorListen(Listen),
    Sweep(Sweep),
    Heat(Heat),
    /// The idle reading with the pump at its minimum, once the loop has
    /// shed the load's heat.
    PumpIdle {
        since: f64,
        dwell: Option<Dwell>,
    },
    /// The pump stepped through its speeds to be listened to, with the fans
    /// at their slowest and nothing loaded.
    PumpSweep {
        index: usize,
        since: f64,
    },
    Burst(Burst),
    Soak {
        dwell: Dwell,
        idle_since: Option<f64>,
    },
    /// `resting_since` is set once the load is really gone.
    Settle {
        since: f64,
        resting_since: Option<f64>,
    },
    Cooldown {
        cooldown: Cooldown,
        outcome: Option<Outcome>,
    },
    Done,
}

/// What the last tick left the PC doing.
#[derive(Debug, Clone)]
struct Running {
    fans: FanCommand,
    pump: PumpCommand,
    /// Since when the fans and the pump have been told these speeds.
    since_s: f64,
    phase: TuningPhase,
    step: u32,
    loaded: bool,
}

/// One calibration run as a state machine. It holds no clock and touches no
/// hardware: each tick takes what was observed and returns what the fans
/// should do.
#[derive(Debug, Clone)]
pub struct Conductor {
    run_id: u64,
    groups: Vec<GroupInfo>,
    available: Available,
    options: TuningOptions,
    record: RunRecord,
    stage: Stage,
    started: Option<f64>,
    last_valid: BTreeMap<TempSensor, f64>,
    temperatures: Temperatures,
    last_present: Vec<f64>,
    latest_rpm: Vec<Vec<u16>>,
    listening: bool,
    /// A listen no step waits for: what the PC sounds like as it runs.
    ambient: Option<(ListenRequest, f64)>,
    running: Option<Running>,
    next_listen_id: u32,
    cpu_threads: u32,
    group_min: Vec<u8>,
    steps_done: u32,
    step_count: u32,
    aborted: Option<AbortReason>,
    unsteady_noted: bool,
    final_status: Option<TuningStatus>,
    follow_up: FollowUp,
    after_game: AfterGame,
    extras: FansExtras,
    pump_held_since: Option<f64>,
    pump_followed: bool,
    /// The pump did not follow, so the run leaves it alone.
    pump_dropped: bool,
    /// The pump was slowed under load, so its idle point follows.
    pump_load_ran: bool,
    latest_pump_rpm: Option<u16>,
}

impl Conductor {
    pub fn new(
        run_id: u64,
        created_unix: u64,
        groups: Vec<GroupInfo>,
        available: Available,
        mut options: TuningOptions,
        seed: Option<GameSeed>,
    ) -> Result<Self, PreflightError> {
        if groups.is_empty() {
            return Err(PreflightError::NoGroups);
        }
        if available.sources.is_empty() {
            return Err(PreflightError::NoTemperature);
        }
        let has = |sensor| available.sources.contains_key(&sensor);
        // The run loads every core with fans slowed, so the CPU itself must be watched.
        if !has(TempSensor::Cpu) {
            return Err(PreflightError::CpuTemperatureMissing);
        }
        options.include_gpu &=
            has(TempSensor::Gpu) && matches!(options.part, TuningPart::Whole | TuningPart::Game);
        if options.part == TuningPart::Pump {
            if available.pump.is_none() {
                return Err(PreflightError::NoPump);
            }
            options.include_pump = true;
        }

        let firmware_min = groups
            .iter()
            .map(|group| group.firmware_min_percent.clamp(1, 100));
        let seeded = matches!(options.part, TuningPart::Game | TuningPart::Pump);
        let group_min: Vec<u8> = if seeded {
            if options.part == TuningPart::Game && !options.include_gpu {
                return Err(PreflightError::NoGraphicsReading);
            }
            let seed = seed
                .filter(|seed| seed.group_min.len() == groups.len())
                .ok_or(PreflightError::NoFansPart)?;
            firmware_min
                .zip(seed.group_min)
                .map(|(firmware, found)| found.clamp(firmware, 100))
                .collect()
        } else {
            firmware_min.collect()
        };
        let extras = fans_extras(&options, available.layout(&groups));
        let step_count = step_count(&group_min, &options, &available, &extras);
        let record = RunRecord {
            depth: options.depth,
            created_unix,
            groups: groups
                .iter()
                .map(|group| GroupRecord {
                    device_id: group.device_id.clone(),
                    name: group.name.clone(),
                    fan_count: group.fan_count,
                    sweep: Vec::new(),
                    stalled_at: None,
                    levels_db: Vec::new(),
                    tones_db: Vec::new(),
                    chosen_min: None,
                })
                .collect(),
            sources: available.sources.clone(),
            baseline: BTreeMap::new(),
            idle_power: BTreeMap::new(),
            floor_db: None,
            mic_rejected: None,
            idle_min: None,
            points: Vec::new(),
            cpu_load_threads: available.logical_cores,
            cpu_gap: None,
            gaming_cpu_gap: None,
            phase_notes: Vec::new(),
            board_limits: Vec::new(),
            pump_points: Vec::new(),
            pump: available.pump.clone().filter(|_| options.include_pump),
            aio_header_fans: available.aio_header_fans,
            gpu_phase_ran: false,
            reference_repeat: None,
            part_load: None,
            burst: None,
            extra_points: Vec::new(),
            drives: Vec::new(),
            sounds: Vec::new(),
            fans_together: false,
            known_cpu_limit: None,
        };
        Ok(Self {
            run_id,
            last_present: vec![0.0; groups.len()],
            latest_rpm: vec![Vec::new(); groups.len()],
            temperatures: Temperatures::new(available.sources.keys().copied()),
            listening: options.use_microphone,
            ambient: None,
            running: None,
            step_count,
            groups,
            available,
            options,
            record,
            stage: Stage::Baseline {
                gate: Gate::Unchecked,
                dwell: None,
            },
            started: None,
            last_valid: BTreeMap::new(),
            next_listen_id: 1,
            cpu_threads: 0,
            group_min,
            steps_done: 0,
            aborted: None,
            unsteady_noted: false,
            final_status: None,
            follow_up: if options.part == TuningPart::Pump {
                FollowUp::PumpLoad
            } else {
                FollowUp::Reference
            },
            after_game: AfterGame::WithCpu,
            extras,
            pump_held_since: None,
            pump_followed: false,
            pump_dropped: false,
            pump_load_ran: false,
            latest_pump_rpm: None,
        })
    }

    pub fn tick(&mut self, obs: &Observation, client: &ClientInput) -> Output {
        if let (Stage::Done, Some(status)) = (&self.stage, &self.final_status) {
            return Output {
                fans: FanCommand::Release,
                pump: PumpCommand::Leave,
                card: None,
                status: status.clone(),
                outcome: None,
            };
        }
        let now = obs.now_s;
        let started = match self.started {
            Some(started) => started,
            None => {
                self.started = Some(now);
                self.last_present = vec![now; self.groups.len()];
                for sensor in self.available.sources.keys() {
                    self.last_valid.insert(*sensor, now);
                }
                now
            }
        };
        self.track(obs, now);
        if !matches!(self.stage, Stage::Cooldown { .. }) {
            if let Some(reason) = self.abort_reason(obs, client, now, started) {
                self.abort(reason, now);
            }
        }

        let mut outcome = None;
        let mut fans = FanCommand::Full;
        for _ in 0..STAGE_HOPS {
            if let Some(command) = self.advance(obs, client, now, &mut outcome) {
                fans = command;
                break;
            }
        }
        self.listen_along(now);
        let status = self.status(obs, now, started);
        self.keep_sound(client, now - started);
        let pump = self.pump_command(obs, now);
        self.running = status.phase.map(|phase| Running {
            since_s: match &self.running {
                Some(before) if before.fans == fans && before.pump == pump => before.since_s,
                _ => now - started,
            },
            fans: fans.clone(),
            pump,
            phase,
            step: status.step,
            loaded: status.wants_cpu_load,
        });
        if matches!(self.stage, Stage::Done) {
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

    /// Asks the app to listen every so often while a load point, the bursts,
    /// the soak or the cool-down recording runs. Nothing waits for the answer.
    fn listen_along(&mut self, now: f64) {
        let every = match &self.stage {
            _ if !self.listening => None,
            Stage::Heat(heat) if matches!(heat.state, HeatState::Point { .. }) => {
                Some(LISTEN_POINT_SECONDS)
            }
            Stage::Burst(_)
            | Stage::Soak { .. }
            | Stage::Settle { .. }
            | Stage::PumpSweep { .. }
            | Stage::PumpIdle { dwell: Some(_), .. } => Some(LISTEN_RUNNING_SECONDS),
            _ => None,
        };
        let Some(every) = every else {
            self.ambient = None;
            return;
        };
        let due = self
            .ambient
            .as_ref()
            .is_none_or(|(_, asked_at)| now - asked_at >= every);
        if due {
            let request = Listen::new(self.next_listen_id, "", 0, now).request;
            self.next_listen_id += 1;
            self.ambient = Some((request, now));
        }
    }

    /// Files a report under what the PC was doing before this tick: a step
    /// that waited for it has already moved on to the next speed.
    fn keep_sound(&mut self, client: &ClientInput, at_s: f64) {
        let (Some(heard), Some(running)) = (&client.loudness, &self.running) else {
            return;
        };
        let speeds = match &running.fans {
            FanCommand::Percent(speeds) => speeds.clone(),
            FanCommand::Full => vec![100; self.groups.len()],
            FanCommand::Each(_) | FanCommand::Release => return,
        };
        // A sweep step waits for its fans before it listens. Elsewhere a
        // listen can begin while they are still changing speed.
        let settled = matches!(running.phase, TuningPhase::Sweep | TuningPhase::IdleMinimum)
            || at_s - running.since_s >= SOUND_SETTLE_SECONDS;
        if self.record.sounds.len() < MAX_SOUNDS {
            self.record.sounds.push(SoundSample {
                at_s: at_s as f32,
                phase: running.phase,
                step: running.step,
                speeds,
                pump_percent: match running.pump {
                    PumpCommand::Leave => None,
                    PumpCommand::Percent(percent) => Some(percent),
                    PumpCommand::Full => Some(100),
                },
                loaded: running.loaded,
                level_db: heard.level_db,
                usable: settled && heard.spread_db <= NOISY_SPREAD_DB,
                bands_db: heard.bands_db.clone(),
                tones: heard.tones.clone(),
            });
        }
    }

    // Held at full, the pump cannot pass for an effect of the fans. A pump
    // that does not get there is let go, since nothing measured with it
    // could be trusted to describe a pump at full.
    fn pump_command(&mut self, obs: &Observation, now: f64) -> PumpCommand {
        let Some(top) = self
            .available
            .pump
            .as_ref()
            .filter(|_| self.options.include_pump && !self.pump_dropped)
            .map(|pump| f32::from(pump.max_rpm))
        else {
            return PumpCommand::Leave;
        };
        let wanted = match &self.stage {
            Stage::Done => return PumpCommand::Leave,
            Stage::Cooldown { .. } => return PumpCommand::Full,
            Stage::Heat(heat)
                if matches!(
                    heat.state,
                    HeatState::Waiting { .. } | HeatState::Point { .. }
                ) =>
            {
                heat.pump.get(heat.index).copied().unwrap_or(100)
            }
            Stage::PumpIdle { dwell: Some(_), .. } => 0,
            Stage::PumpSweep { index, .. } => PUMP_SWEEP_PERCENTS[*index],
            // At full it would drown the fans being listened to. Nothing is
            // loaded in these steps.
            Stage::FloorListen(_) | Stage::Sweep(_) if self.listening && self.pump_followed => 0,
            _ => 100,
        };
        let since = *self.pump_held_since.get_or_insert(now);
        if !self.pump_followed && now - since >= PUMP_FOLLOW_SECONDS {
            let reached = obs
                .pump_rpm
                .is_some_and(|rpm| f32::from(rpm) >= PUMP_FOLLOW_FRACTION * top);
            if !reached {
                self.pump_dropped = true;
                self.record.phase_notes.push(PhaseNote::PumpNotFollowing);
                return PumpCommand::Leave;
            }
            self.pump_followed = true;
        }
        PumpCommand::Percent(wanted)
    }

    /// Whether the pump turns well away from the speed it is held at, so that
    /// a point says little about that speed.
    fn pump_astray(&self, held_percent: Option<u8>) -> bool {
        let (Some(percent), Some(pump), Some(rpm)) =
            (held_percent, &self.available.pump, self.latest_pump_rpm)
        else {
            return false;
        };
        let span = f32::from(pump.max_rpm) - f32::from(pump.min_rpm);
        let expected = f32::from(pump.min_rpm) + f32::from(percent) / 100.0 * span;
        (f32::from(rpm) - expected).abs() > PUMP_ASTRAY_SHARE * span
    }

    /// Whether this run slows the pump. The Fans and CPU and Game parts only
    /// hold it at full, so that it does not pass for an effect of the fans.
    fn pump_tunable(&self) -> bool {
        self.options.include_pump
            && matches!(self.options.part, TuningPart::Whole | TuningPart::Pump)
            && self.available.pump.is_some()
            && self.pump_followed
            && !self.pump_dropped
    }

    fn track(&mut self, obs: &Observation, now: f64) {
        self.temperatures.see(obs);
        for sensor in self.available.sources.keys() {
            if reading(obs, *sensor).is_some() {
                self.last_valid.insert(*sensor, now);
            }
        }
        for extra in &obs.extras {
            let drive = board_ceiling(&extra.name).is_none();
            if drive && !self.record.drives.contains(&extra.name) {
                self.record.drives.push(extra.name.clone());
            }
        }
        self.latest_pump_rpm = obs.pump_rpm.or(self.latest_pump_rpm);
        for (group, rpm) in obs.rpm.iter().enumerate().take(self.groups.len()) {
            if let Some(rpm) = rpm {
                self.last_present[group] = now;
                self.latest_rpm[group] = rpm.clone();
            }
        }
    }

    fn abort_reason(
        &self,
        obs: &Observation,
        client: &ClientInput,
        now: f64,
        started: f64,
    ) -> Option<AbortReason> {
        if client.cancel {
            return Some(AbortReason::Cancelled);
        }
        if client.resumed {
            return Some(AbortReason::Resumed);
        }
        if now - started > RUN_TIMEOUT_SECONDS {
            return Some(AbortReason::Timeout);
        }
        if now - client.last_seen_s.unwrap_or(started) > APP_SILENCE_SECONDS {
            return Some(AbortReason::AppSilent);
        }
        if self
            .last_present
            .iter()
            .any(|seen| now - seen > DEVICE_LOSS_SECONDS)
        {
            return Some(AbortReason::DeviceLost);
        }
        let over = self.available.sources.keys().find(|sensor| {
            reading(obs, **sensor).is_some_and(|value| value >= hard_limit(**sensor))
        });
        if let Some(sensor) = over {
            return Some(AbortReason::HardLimit(*sensor));
        }
        // Only the baseline, at full fan speed, may carry on without a reading.
        if !matches!(self.stage, Stage::Baseline { .. }) {
            let gpu_loaded = match &self.stage {
                Stage::Heat(heat) => heat.source == HeatSource::Gpu,
                Stage::Soak { .. } => true,
                _ => false,
            };
            let lost = self.last_valid.iter().find(|(sensor, seen)| {
                let allowed = if **sensor == TempSensor::Gpu && !gpu_loaded {
                    IDLE_GPU_LOSS_SECONDS
                } else {
                    SENSOR_LOSS_SECONDS
                };
                now - **seen > allowed
            });
            if let Some((sensor, _)) = lost {
                return Some(AbortReason::SensorLost(*sensor));
            }
        }
        None
    }

    fn abort(&mut self, reason: AbortReason, now: f64) {
        self.aborted = Some(reason);
        self.stage = Stage::Cooldown {
            cooldown: Cooldown::new(now),
            outcome: Some(Outcome::Aborted(reason)),
        };
    }

    /// What a CPU load point waits on. Without a liquid reading the CPU's
    /// own temperature is all there is, and it is only worth waiting on
    /// together with the watts behind it.
    fn cpu_signal(&self) -> Signal {
        let idle = self
            .record
            .baseline
            .get(&Quantity::Cpu)
            .zip(self.record.idle_power.get(&HeatSource::Cpu));
        match idle {
            Some((idle_c, idle_w)) if !self.available.sources.contains_key(&TempSensor::Liquid) => {
                Signal::CpuPerWatt {
                    idle_c: *idle_c,
                    idle_w: *idle_w,
                }
            }
            _ => Signal::Reading(self.side_quantity()),
        }
    }

    fn side_quantity(&self) -> Quantity {
        if self.available.sources.contains_key(&TempSensor::Liquid) {
            Quantity::Liquid
        } else if self.available.sources.contains_key(&TempSensor::Cpu) {
            Quantity::Cpu
        } else {
            Quantity::Gpu
        }
    }

    fn minimums(&self) -> Vec<u8> {
        self.group_min.clone()
    }

    /// Starts the search at the first group from `from` whose fans all turned
    /// at full speed. A fan that is dead there would send the search to its cap
    /// and is reported from the sweep instead.
    fn next_floor(&mut self, from: usize, now: f64) -> Stage {
        for group in from..self.groups.len() {
            let full_rpm = &self.latest_rpm[group];
            if all_spin(full_rpm) {
                return Stage::Floor(Floor {
                    group,
                    percent: self.group_min[group],
                    started: now,
                    rpm: RpmTrace::default(),
                    previous: (100, mean(full_rpm)),
                    stalled_at: None,
                });
            }
            self.steps_done += 1;
        }
        self.step_count = step_count(
            &self.group_min,
            &self.options,
            &self.available,
            &self.extras,
        );
        Stage::IdleMinimum(Dwell::new(self.minimums(), now))
    }

    fn advance_floor(
        &mut self,
        mut floor: Floor,
        obs: &Observation,
        now: f64,
    ) -> Option<FanCommand> {
        let mut speeds = vec![100u8; self.groups.len()];
        speeds[floor.group] = floor.percent;
        if let Some(rpm) = obs.rpm.get(floor.group).cloned().flatten() {
            floor.rpm.push(rpm, now);
        }
        let previous = Some((floor.group, floor.previous.0, floor.previous.1));
        // A fan that stays stopped never follows the command, and that is the answer.
        if rpm_settled(
            floor.started,
            &floor.rpm,
            previous,
            floor.group,
            floor.percent,
            now,
            SWEEP_STEP_MAX_SECONDS,
        ) == Settle::Waiting
        {
            self.stage = Stage::Floor(floor);
            return Some(FanCommand::Percent(speeds));
        }
        let rpm = floor.rpm.last().cloned().unwrap_or_default();
        let turning = all_spin(&rpm);
        if !turning && floor.percent < FLOOR_SEARCH_MAX_PERCENT {
            floor.stalled_at = Some(floor.percent);
            floor.previous = (floor.percent, mean(&rpm));
            floor.percent = (floor.percent + FLOOR_STEP_PERCENT).min(FLOOR_SEARCH_MAX_PERCENT);
            floor.started = now;
            floor.rpm = RpmTrace::default();
            self.stage = Stage::Floor(floor);
            return None;
        }
        if !turning {
            floor.stalled_at = Some(floor.percent);
        }
        // Fans that had to be started get a margin: where they start drifts with wear and dust.
        let margin = if turning && floor.stalled_at.is_some() {
            FLOOR_MARGIN_PERCENT
        } else {
            0
        };
        self.group_min[floor.group] = (floor.percent + margin).min(100);
        self.record.groups[floor.group].stalled_at = floor.stalled_at;
        self.steps_done += 1;
        self.stage = self.next_floor(floor.group + 1, now);
        None
    }

    fn soft_hit(&self, obs: &Observation) -> Option<(TempSensor, f32)> {
        self.available.sources.keys().find_map(|sensor| {
            reading(obs, *sensor)
                .filter(|value| *value >= soft_limit(*sensor))
                .map(|value| (*sensor, value))
        })
    }

    fn cooled(&self, obs: &Observation) -> bool {
        self.available.sources.keys().all(|sensor| {
            reading(obs, *sensor)
                .is_some_and(|value| value <= soft_limit(*sensor) - RECOVERY_MARGIN)
        })
    }

    fn reject_microphone(&mut self, reason: MicRejection) {
        self.listening = false;
        self.record.mic_rejected = Some(reason);
        self.record.floor_db = None;
        for group in &mut self.record.groups {
            group.levels_db.iter_mut().for_each(|level| *level = None);
        }
    }

    fn new_sweep(&self, now: f64) -> Stage {
        let mut tasks = Vec::new();
        if self.listening {
            let low = MIC_CHECK_LOW_PERCENT.max(self.group_min[0]);
            for percent in [low, 100] {
                tasks.push(SweepTask {
                    group: 0,
                    percent,
                    check: true,
                });
            }
        }
        for (group, min) in self.minimums().into_iter().enumerate() {
            for percent in sweep_percents(min) {
                tasks.push(SweepTask {
                    group,
                    percent,
                    check: false,
                });
            }
        }
        Stage::Sweep(Sweep {
            tasks,
            index: 0,
            started: now,
            rpm: RpmTrace::default(),
            previous: None,
            listen: None,
            check_levels: Vec::new(),
        })
    }

    fn after_sweep(&mut self, now: f64) -> Stage {
        self.group_min = self
            .record
            .groups
            .iter()
            .zip(&self.group_min)
            .map(|(record, found)| min_spin_percent(&record.sweep).max(*found))
            .collect();
        self.new_heat(HeatSource::Cpu, now)
    }

    /// Whether each group is measured fast beside slow ones instead of slow
    /// beside fast ones: with no liquid reading, where only the CPU answers.
    fn raises_each_group(&self) -> bool {
        matches!(self.cpu_signal(), Signal::CpuPerWatt { .. })
    }

    fn new_heat(&self, source: HeatSource, now: f64) -> Stage {
        let raising = source == HeatSource::Cpu && self.raises_each_group();
        let points = if raising {
            raised_points(&self.group_min)
        } else {
            heat_points(&self.group_min, self.options.depth)
        };
        let mut stage = heat_stage(source, Purpose::Fans, points, now);
        if let Stage::Heat(heat) = &mut stage {
            heat.raising = raising;
        }
        stage
    }

    /// The same group slowed beside fast ones, to be measured in place of a
    /// point that slowed the others and met a limit. Nothing where there are
    /// no others, where it was planned already, or where no time is left.
    fn slowed_instead(&self, heat: &Heat) -> Option<Vec<u8>> {
        let speeds = heat.points.get(heat.index).filter(|_| heat.raising)?;
        if speeds.len() < 2 {
            return None;
        }
        let added = heat.points.len() - raised_points(&self.group_min).len();
        let layout = self.available.layout(&self.groups);
        let planned = f64::from(estimated_seconds(&self.options, layout));
        if planned + (added + 1) as f64 * LONG_POINT_MAX_SECONDS > RUN_TIMEOUT_SECONDS {
            return None;
        }
        let slow = self.at_least(HEAT_LOW_PERCENT);
        let mut fast = (0..speeds.len()).filter(|group| speeds[*group] > slow[*group]);
        let raised = fast.next().filter(|_| fast.next().is_none())?;
        let mut instead = vec![100; speeds.len()];
        instead[raised] = slow[raised];
        (!heat.points.contains(&instead)).then_some(instead)
    }

    /// The load threads a point of this stage runs with, when fewer than
    /// the run's full load.
    fn point_threads(&self, heat: &Heat) -> Option<u32> {
        match heat.purpose {
            Purpose::PartLoad => self.part_load_threads(),
            Purpose::Extra => heat.extras.get(heat.index).map(|ask| ask.threads),
            _ => None,
        }
    }

    /// Every fan as slow as a load point runs one, at full load. Where each
    /// group ran fast beside slow ones it is always measured: it is what
    /// those points are set against, and what shows a CPU holding itself at
    /// a limit. Otherwise it is measured when the CPU ended its
    /// hottest point near where the curves send every fan to full speed and
    /// nothing yet shows whether it holds itself there, so the modes can
    /// tell a CPU that would overheat from one that only gives up power.
    fn limit_probe(&self) -> Option<Vec<u8>> {
        let low: Vec<u8> = self
            .group_min
            .iter()
            .map(|min| (*min).max(HEAT_LOW_PERCENT))
            .collect();
        let loaded = || {
            self.record
                .points
                .iter()
                .filter(|point| point.source == Some(HeatSource::Cpu))
        };
        let hottest = loaded()
            .filter_map(|point| point.values.get(&Quantity::Cpu).copied())
            .reduce(f32::max)?;
        let untried = loaded().all(|point| {
            !point.limit_reached && (point.speeds != low || point.load_threads.is_some())
        });
        // Something already reached a limit with every fan at full speed:
        // slowing them all can only do worse.
        let hot_at_full_speed = self.record.phase_notes.iter().any(|note| {
            matches!(
                note,
                PhaseNote::LimitAtFullSpeed {
                    source: HeatSource::Cpu,
                    ..
                }
            )
        });
        let near_the_ceiling = hottest >= ceiling(TempSensor::Cpu) - CEILING_MARGIN
            && cpu_limit(&self.record, cpu_side(&self.record)).is_none();
        let wanted = self.raises_each_group() || near_the_ceiling;
        (untried && !hot_at_full_speed && wanted).then_some(low)
    }

    fn part_load_threads(&self) -> Option<u32> {
        let full = if self.cpu_threads == 0 {
            self.available.logical_cores
        } else {
            self.cpu_threads
        };
        (full >= 2).then_some(full / 2)
    }

    fn next_follow_up(&mut self, now: f64) -> Option<Stage> {
        let full = vec![100u8; self.groups.len()];
        let cpu = HeatSource::Cpu;
        loop {
            match self.follow_up {
                FollowUp::Reference => {
                    self.follow_up = FollowUp::PartLoad;
                    return Some(heat_stage(cpu, Purpose::Reference, vec![full], now));
                }
                FollowUp::PartLoad => {
                    self.follow_up = FollowUp::PumpLoad;
                    let measured = self.record.part_load.is_some();
                    if !measured && self.part_load_threads().is_some() {
                        return Some(heat_stage(cpu, Purpose::PartLoad, vec![full], now));
                    }
                }
                FollowUp::PumpLoad => {
                    self.follow_up = FollowUp::Extras;
                    if self.pump_tunable() {
                        self.pump_load_ran = true;
                        let held = if self.options.part == TuningPart::Pump {
                            self.at_least(HEAT_MID_PERCENT)
                        } else {
                            full
                        };
                        let points = vec![held; PUMP_LOAD_PERCENTS.len()];
                        let mut stage = heat_stage(cpu, Purpose::Pump, points, now);
                        if let Stage::Heat(heat) = &mut stage {
                            heat.pump = PUMP_LOAD_PERCENTS.to_vec();
                        }
                        return Some(stage);
                    }
                }
                FollowUp::Extras => {
                    self.follow_up = FollowUp::LimitProbe;
                    if self.options.part == TuningPart::FansCpu {
                        let (points, asks) = self.fans_part_extras();
                        return Some(extra_stage(cpu, points, asks, now));
                    }
                    if self.options.part == TuningPart::Pump && self.pump_tunable() {
                        return Some(self.pump_part_extras(now));
                    }
                }
                // The last point under load, because it is the hottest of
                // the run and its heat would linger in whatever was
                // measured after it.
                FollowUp::LimitProbe => {
                    self.follow_up = FollowUp::PumpIdle;
                    let probe = self.options.part != TuningPart::Pump;
                    if let Some(low) = self.limit_probe().filter(|_| probe) {
                        return Some(heat_stage(cpu, Purpose::LimitProbe, vec![low], now));
                    }
                }
                FollowUp::PumpIdle => {
                    self.follow_up = FollowUp::PumpSweep;
                    if self.pump_load_ran {
                        return Some(Stage::PumpIdle {
                            since: now,
                            dwell: None,
                        });
                    }
                }
                FollowUp::PumpSweep => {
                    self.follow_up = FollowUp::Burst;
                    if self.options.part == TuningPart::Pump && self.options.use_microphone {
                        if self.listening && self.pump_tunable() {
                            return Some(Stage::PumpSweep {
                                index: 0,
                                since: now,
                            });
                        }
                        self.steps_done += 1;
                    }
                }
                // A liquid reading is slow already, so curves that follow it
                // need no trace of the CPU's jumps.
                FollowUp::Burst => {
                    self.follow_up = FollowUp::Settle;
                    let wanted = self.options.part != TuningPart::Pump;
                    if wanted && !self.available.sources.contains_key(&TempSensor::Liquid) {
                        return Some(Stage::Burst(Burst {
                            since: now,
                            samples: Vec::with_capacity(BURST_SECONDS as usize),
                        }));
                    }
                }
                FollowUp::Settle => {
                    self.follow_up = FollowUp::Done;
                    if self.options.part == TuningPart::FansCpu {
                        return Some(Stage::Settle {
                            since: now,
                            resting_since: Some(now),
                        });
                    }
                }
                FollowUp::Done => return None,
            }
        }
    }

    /// The speeds and loads beyond the CPU step: hardest first, so no point
    /// starts in the heat of a harder one.
    fn fans_part_extras(&self) -> (Vec<Vec<u8>>, Vec<ExtraAsk>) {
        let full = match self.cpu_threads {
            0 => self.available.logical_cores,
            threads => threads,
        };
        let mut points = Vec::new();
        let mut asks = Vec::new();
        if self.extras.balance {
            for (kind, fast) in [
                (ExtraKind::IntakeFast, FanRole::Intake),
                (ExtraKind::ExhaustFast, FanRole::Exhaust),
            ] {
                let speeds =
                    self.groups
                        .iter()
                        .zip(&self.group_min)
                        .map(|(group, min)| match group.role {
                            Some(role) if role == fast => 100,
                            Some(_) => HEAT_LOW_PERCENT.max(*min),
                            None => HEAT_MID_PERCENT.max(*min),
                        });
                points.push(speeds.collect());
                asks.push(ExtraAsk {
                    kind,
                    threads: (full / 2).max(1),
                });
            }
        }
        for (kind, load, share) in [
            (ExtraKind::MediumLoad, Lighter::Medium, 4),
            (ExtraKind::LightLoad, Lighter::Light, 8),
        ] {
            for percent in self.extras.ladder(load) {
                points.push(self.at_least(percent));
                asks.push(ExtraAsk {
                    kind,
                    threads: (full / share).max(1),
                });
            }
        }
        (points, asks)
    }

    /// The pump at full, middle and minimum under medium and light load, with
    /// the fans held at the middle speed.
    fn pump_part_extras(&self, now: f64) -> Stage {
        let full = match self.cpu_threads {
            0 => self.available.logical_cores,
            threads => threads,
        };
        let mut asks = Vec::new();
        let mut pump = Vec::new();
        for percent in [100, 0] {
            asks.push(ExtraAsk {
                kind: ExtraKind::PumpMediumLoad,
                threads: (full / 4).max(1),
            });
            pump.push(percent);
        }
        let points = vec![self.at_least(HEAT_MID_PERCENT); asks.len()];
        let mut stage = extra_stage(HeatSource::Cpu, points, asks, now);
        if let Stage::Heat(heat) = &mut stage {
            heat.pump = pump;
        }
        stage
    }

    /// Every group at this speed, or at its own minimum where that is higher.
    fn at_least(&self, percent: u8) -> Vec<u8> {
        self.group_min
            .iter()
            .map(|min| (*min).max(percent))
            .collect()
    }

    /// What follows the graphics step of a Game part. A game that was never
    /// started, or that took the card to a limit at the middle speed, has
    /// nothing more to show under load.
    fn next_after_game(&mut self, now: f64) -> Option<Stage> {
        let middle = self.at_least(HEAT_MID_PERCENT);
        let playable = self
            .record
            .points
            .iter()
            .any(|point| point.speeds == middle && !point.limit_reached);
        if !playable && self.after_game != AfterGame::Done {
            self.after_game = AfterGame::Done;
            return None;
        }
        match self.after_game {
            AfterGame::WithCpu => {
                self.after_game = AfterGame::Soak;
                let ask = ExtraAsk {
                    kind: ExtraKind::GameWithCpu,
                    threads: (self.available.logical_cores / 2).max(1),
                };
                Some(extra_stage(HeatSource::Gpu, vec![middle], vec![ask], now))
            }
            AfterGame::Soak => {
                self.after_game = AfterGame::Settle;
                Some(Stage::Soak {
                    dwell: Dwell::new(middle, now),
                    idle_since: None,
                })
            }
            AfterGame::Settle => {
                self.after_game = AfterGame::Done;
                Some(Stage::Settle {
                    since: now,
                    resting_since: None,
                })
            }
            AfterGame::Done => None,
        }
    }

    fn after_heat(&mut self, source: HeatSource, now: f64) -> Stage {
        if source == HeatSource::Cpu {
            let measured = self
                .record
                .points
                .iter()
                .any(|point| point.source == Some(HeatSource::Cpu) && !point.limit_reached);
            if !measured {
                self.follow_up = FollowUp::Done;
            }
            if let Some(stage) = self.next_follow_up(now) {
                return stage;
            }
        } else if self.options.part == TuningPart::Game {
            if let Some(stage) = self.next_after_game(now) {
                return stage;
            }
        }
        if source == HeatSource::Cpu && self.options.include_gpu {
            self.new_heat(HeatSource::Gpu, now)
        } else {
            Stage::Cooldown {
                cooldown: Cooldown::new(now),
                outcome: None,
            }
        }
    }

    fn finish_record(&mut self) -> Outcome {
        let mut record = self.record.clone();
        let measured = record
            .points
            .iter()
            .filter(|point| point.source == Some(HeatSource::Gpu) && !point.limit_reached)
            .count();
        record.gpu_phase_ran = measured > self.groups.len();
        record.cpu_load_threads = if self.cpu_threads == 0 {
            self.available.logical_cores
        } else {
            self.cpu_threads
        };
        Outcome::Completed(Box::new(record))
    }

    /// Runs the current stage once. `None` means the stage changed and the new
    /// one should run in the same tick.
    fn advance(
        &mut self,
        obs: &Observation,
        client: &ClientInput,
        now: f64,
        outcome: &mut Option<Outcome>,
    ) -> Option<FanCommand> {
        let full = vec![100u8; self.groups.len()];
        match std::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Baseline { mut gate, dwell } => {
                if gate == Gate::Unchecked {
                    let busy = obs
                        .cpu_usage
                        .is_some_and(|usage| usage > IDLE_BUSY_CPU_PERCENT)
                        || obs
                            .gpu_usage
                            .is_some_and(|usage| usage > IDLE_BUSY_GPU_PERCENT);
                    gate = if busy { Gate::Prompting } else { Gate::Open };
                }
                if gate == Gate::Prompting {
                    if client.action.is_some() {
                        gate = Gate::Open;
                    } else {
                        self.stage = Stage::Baseline { gate, dwell: None };
                        return Some(FanCommand::Percent(full));
                    }
                }
                let mut dwell = dwell.unwrap_or_else(|| Dwell::new(full.clone(), now));
                dwell.sample(obs);
                let key = Signal::Reading(self.side_quantity());
                if dwell.done(now, key, BASELINE_MIN_SECONDS, BASELINE_MAX_SECONDS) {
                    self.record.baseline = dwell.means();
                    self.record.idle_power = [HeatSource::Cpu, HeatSource::Gpu]
                        .into_iter()
                        .filter_map(|source| Some((source, dwell.heat_power(source)?)))
                        .collect();
                    self.steps_done += 1;
                    self.stage = match self.options.part {
                        TuningPart::Game => self.new_heat(HeatSource::Gpu, now),
                        TuningPart::Pump => Stage::IdleMinimum(Dwell::new(self.minimums(), now)),
                        // The other parts have engines of their own.
                        TuningPart::Whole
                        | TuningPart::FansCpu
                        | TuningPart::Sound
                        | TuningPart::SoundCheck
                        | TuningPart::Quick
                        | TuningPart::Modes => self.next_floor(0, now),
                    };
                    return None;
                }
                self.stage = Stage::Baseline {
                    gate,
                    dwell: Some(dwell),
                };
                Some(FanCommand::Percent(full))
            }
            Stage::Floor(floor) => self.advance_floor(floor, obs, now),
            Stage::IdleMinimum(mut dwell) => {
                dwell.sample(obs);
                let key = Signal::Reading(self.side_quantity());
                if dwell.done(now, key, POINT_MIN_SECONDS, POINT_MAX_SECONDS) {
                    self.record.idle_min = Some(SteadyPoint {
                        source: None,
                        speeds: dwell.speeds.clone(),
                        values: dwell.resting_values(),
                        limit_reached: false,
                        low_confidence: dwell.unsettled(key),
                        power_w: dwell.mean_cpu_power(),
                        blocked: false,
                        extras: BTreeMap::new(),
                        at_s: None,
                        load_threads: None,
                    });
                    self.steps_done += 1;
                    self.stage = if self.options.part == TuningPart::Pump {
                        // What the slowed pump is set against, in this
                        // part's own room and at speeds a mode runs at.
                        let held = vec![self.at_least(HEAT_MID_PERCENT)];
                        heat_stage(HeatSource::Cpu, Purpose::Fans, held, now)
                    } else if self.listening {
                        let id = self.next_listen_id;
                        self.next_listen_id += 1;
                        Stage::FloorListen(Listen::new(id, "", 0, now))
                    } else {
                        self.new_sweep(now)
                    };
                    return None;
                }
                let speeds = dwell.speeds.clone();
                self.stage = Stage::IdleMinimum(dwell);
                Some(FanCommand::Percent(speeds))
            }
            Stage::FloorListen(mut listen) => {
                match listen.poll(client, now, &mut self.next_listen_id) {
                    Heard::Pending => {
                        self.stage = Stage::FloorListen(listen);
                        return Some(FanCommand::Percent(self.minimums()));
                    }
                    Heard::Level(level) => self.record.floor_db = Some(level),
                    Heard::TooNoisy => self.reject_microphone(MicRejection::TooNoisy),
                    Heard::TimedOut => self.reject_microphone(MicRejection::Unavailable),
                }
                self.stage = self.new_sweep(now);
                None
            }
            Stage::Sweep(sweep) => self.advance_sweep(sweep, obs, client, now),
            Stage::Heat(heat) => self.advance_heat(heat, obs, client, now),
            Stage::PumpIdle { since, dwell: None } => {
                let rested = now - since >= PUMP_IDLE_REST_SECONDS && self.cooled(obs);
                if rested || now - since > PUMP_IDLE_REST_SECONDS + GPU_RECOVERY_SECONDS {
                    self.stage = Stage::PumpIdle {
                        since,
                        dwell: Some(Dwell::new(self.minimums(), now)),
                    };
                    return None;
                }
                self.stage = Stage::PumpIdle { since, dwell: None };
                Some(FanCommand::Full)
            }
            // Nothing of the test's own is loaded here, so another program is.
            Stage::PumpIdle { dwell: Some(_), .. } | Stage::PumpSweep { .. }
                if self.soft_hit(obs).is_some() =>
            {
                self.steps_done += 1;
                self.end_heat(HeatSource::Cpu, now)
            }
            Stage::PumpIdle {
                since,
                dwell: Some(mut dwell),
            } => {
                dwell.sample(obs);
                let key = Signal::Reading(self.side_quantity());
                if dwell.done(now, key, POINT_MIN_SECONDS, POINT_MAX_SECONDS) {
                    self.record.pump_points.push(PumpPoint {
                        percent: 0,
                        rpm: self.latest_pump_rpm,
                        idle: true,
                        gap: None,
                        values: dwell.resting_values(),
                        power_w: dwell.mean_cpu_power(),
                        limit_reached: false,
                        low_confidence: dwell.unsettled(key),
                    });
                    self.steps_done += 1;
                    return self.end_heat(HeatSource::Cpu, now);
                }
                let speeds = dwell.speeds.clone();
                self.stage = Stage::PumpIdle {
                    since,
                    dwell: Some(dwell),
                };
                Some(FanCommand::Percent(speeds))
            }
            Stage::PumpSweep { index, since } => {
                if now - since < PUMP_SWEEP_HOLD_SECONDS {
                    self.stage = Stage::PumpSweep { index, since };
                    return Some(FanCommand::Percent(self.minimums()));
                }
                if index + 1 == PUMP_SWEEP_PERCENTS.len() {
                    self.steps_done += 1;
                    return self.end_heat(HeatSource::Cpu, now);
                }
                self.stage = Stage::PumpSweep {
                    index: index + 1,
                    since: now,
                };
                None
            }
            Stage::Burst(mut burst) => {
                let elapsed = now - burst.since;
                // A trace cut short cannot be replayed, so a limit ends the step without one.
                if self.soft_hit(obs).is_some() {
                    return self.end_heat(HeatSource::Cpu, now);
                }
                let Some(ask) = burst_at(elapsed) else {
                    self.record.burst = Some(BurstTrace {
                        samples: burst.samples,
                    });
                    self.steps_done += 1;
                    return self.end_heat(HeatSource::Cpu, now);
                };
                if let Some(cpu_c) = reading(obs, TempSensor::Cpu) {
                    burst.samples.push(BurstSample {
                        at_s: elapsed as f32,
                        cpu_c,
                        cpu_w: obs.cpu_power_w,
                        part: ask.part,
                        loaded: ask.loaded,
                    });
                }
                self.stage = Stage::Burst(burst);
                let held = self
                    .group_min
                    .iter()
                    .map(|min| (*min).max(HEAT_MID_PERCENT))
                    .collect();
                Some(FanCommand::Percent(held))
            }
            Stage::Soak {
                mut dwell,
                idle_since,
            } => {
                let limit = self.soft_hit(obs).is_some();
                let gaming = obs.gpu_usage.is_some_and(|usage| usage >= GPU_IDLE_PERCENT);
                let idle_since = (!gaming).then(|| idle_since.unwrap_or(now));
                let quit = idle_since.is_some_and(|from| now - from >= GPU_IDLE_HOLD_SECONDS);
                if gaming {
                    dwell.sample(obs);
                }
                if limit || quit || now - dwell.started >= SOAK_SECONDS {
                    let at_s = self.started.map(|started| (now - started) as f32);
                    let point =
                        extra_point(&dwell, HeatSource::Gpu, limit, quit && !limit, at_s, None);
                    self.record.extra_points.push(ExtraPoint {
                        kind: ExtraKind::Soak,
                        point,
                        pump_percent: None,
                    });
                    self.steps_done += 1;
                    return self.end_heat(HeatSource::Gpu, now);
                }
                let speeds = dwell.speeds.clone();
                self.stage = Stage::Soak { dwell, idle_since };
                Some(FanCommand::Percent(speeds))
            }
            Stage::Settle {
                since,
                resting_since,
            } => {
                let source = if self.options.part == TuningPart::Game {
                    HeatSource::Gpu
                } else {
                    HeatSource::Cpu
                };
                let loaded = source == HeatSource::Gpu
                    && obs.gpu_usage.is_some_and(|usage| usage >= GPU_IDLE_PERCENT);
                let resting_since = resting_since.or_else(|| (!loaded).then_some(now));
                let over = match resting_since {
                    Some(from) => now - from >= SETTLE_SECONDS,
                    None => now - since >= GAME_STOP_SECONDS,
                };
                if over {
                    self.steps_done += 1;
                    return self.end_heat(source, now);
                }
                self.stage = Stage::Settle {
                    since,
                    resting_since,
                };
                if self.soft_hit(obs).is_some() {
                    return Some(FanCommand::Full);
                }
                Some(FanCommand::Percent(self.at_least(HEAT_MID_PERCENT)))
            }
            Stage::Cooldown {
                mut cooldown,
                outcome: pending,
            } => {
                if !cooldown.is_over(&self.temperatures, obs) {
                    self.stage = Stage::Cooldown {
                        cooldown,
                        outcome: pending,
                    };
                    return Some(FanCommand::Full);
                }
                *outcome = Some(pending.unwrap_or_else(|| self.finish_record()));
                self.stage = Stage::Done;
                Some(FanCommand::Release)
            }
            Stage::Done => Some(FanCommand::Release),
        }
    }

    fn advance_sweep(
        &mut self,
        mut sweep: Sweep,
        obs: &Observation,
        client: &ClientInput,
        now: f64,
    ) -> Option<FanCommand> {
        while sweep
            .tasks
            .get(sweep.index)
            .is_some_and(|task| task.check && !self.listening)
        {
            sweep.index += 1;
        }
        let Some(task) = sweep.tasks.get(sweep.index).copied() else {
            self.stage = self.after_sweep(now);
            return None;
        };
        let mut speeds = self.minimums();
        speeds[task.group] = task.percent;

        let heard = match &mut sweep.listen {
            Some(listen) => match listen.poll(client, now, &mut self.next_listen_id) {
                Heard::Pending => {
                    self.stage = Stage::Sweep(sweep);
                    return Some(FanCommand::Percent(speeds));
                }
                Heard::Level(level) => Some(Some(level)),
                Heard::TooNoisy => {
                    if task.check {
                        self.reject_microphone(MicRejection::TooNoisy);
                    }
                    Some(None)
                }
                Heard::TimedOut => {
                    self.reject_microphone(MicRejection::Unavailable);
                    Some(None)
                }
            },
            None => None,
        };

        let level = match heard {
            Some(level) => level,
            None => {
                let rpm = obs.rpm.get(task.group).cloned().flatten();
                if let Some(rpm) = rpm {
                    sweep.rpm.push(rpm, now);
                }
                let settle = rpm_settled(
                    sweep.started,
                    &sweep.rpm,
                    sweep.previous,
                    task.group,
                    task.percent,
                    now,
                    SWEEP_STEP_STALE_SECONDS,
                );
                if settle == Settle::Waiting {
                    self.stage = Stage::Sweep(sweep);
                    return Some(FanCommand::Percent(speeds));
                }
                // A reading that never followed the command is the last
                // step's, not this one's. Full speed is kept all the same:
                // a fan that tops out earlier reads the same there.
                if settle == Settle::Stale && !task.check && task.percent < 100 {
                    self.steps_done += 1;
                    sweep.index += 1;
                    sweep.started = now;
                    sweep.rpm = RpmTrace::default();
                    self.stage = Stage::Sweep(sweep);
                    return None;
                }
                if self.listening {
                    let id = self.next_listen_id;
                    self.next_listen_id += 1;
                    let device = self.groups[task.group].device_id.clone();
                    sweep.listen = Some(Listen::new(id, &device, task.percent, now));
                    self.stage = Stage::Sweep(sweep);
                    return Some(FanCommand::Percent(speeds));
                }
                None
            }
        };

        let rpm = sweep.rpm.last().cloned().unwrap_or_default();
        if task.check {
            sweep.check_levels.push(level);
            if let [low, high] = sweep.check_levels[..] {
                let usable = low
                    .zip(high)
                    .is_some_and(|(low, high)| mic_usable(high, low));
                if !usable && self.listening {
                    self.reject_microphone(MicRejection::NoDifference);
                }
            }
        } else {
            let group = &mut self.record.groups[task.group];
            group.sweep.push(RawSweepStep {
                pwm_percent: task.percent,
                rpm: rpm.clone(),
            });
            group.levels_db.push(level.filter(|_| self.listening));
            self.steps_done += 1;
        }
        sweep.previous = Some((task.group, task.percent, mean(&rpm)));
        sweep.index += 1;
        sweep.started = now;
        sweep.rpm = RpmTrace::default();
        sweep.listen = None;
        self.stage = Stage::Sweep(sweep);
        None
    }

    fn end_heat(&mut self, source: HeatSource, now: f64) -> Option<FanCommand> {
        let next = self.after_heat(source, now);
        self.stage = next;
        None
    }

    fn record_point(
        &mut self,
        heat: &Heat,
        dwell: &Dwell,
        limit_reached: bool,
        low: bool,
        now: f64,
    ) {
        // The part-load point is only set against the full-load gap between
        // CPU and liquid, which is taken from the readings as they are.
        let mut values = if limit_reached || heat.purpose == Purpose::PartLoad {
            dwell.means()
        } else {
            dwell.steady_values()
        };
        let per_watt = heat.source == HeatSource::Cpu
            && matches!(self.cpu_signal(), Signal::CpuPerWatt { .. });
        if let Some(celsius) = dwell.cpu_over_power_window().filter(|_| per_watt) {
            values.insert(Quantity::Cpu, celsius);
        }
        let means = dwell.means();
        let over_liquid = |liquid: Option<&f32>| {
            means
                .get(&Quantity::Cpu)
                .zip(liquid)
                .map(|(cpu, liquid)| cpu - liquid)
        };
        let low = low || self.pump_astray(heat.pump.get(heat.index).copied());
        let own_stage = heat.purpose == Purpose::Pump;
        if let Some(percent) = heat.pump.get(heat.index).filter(|_| own_stage) {
            self.record.pump_points.push(PumpPoint {
                percent: *percent,
                rpm: self.latest_pump_rpm,
                idle: false,
                gap: over_liquid(means.get(&Quantity::Liquid)),
                values,
                power_w: dwell.heat_power(heat.source),
                limit_reached,
                low_confidence: low,
            });
            self.steps_done += 1;
            return;
        }
        let at_s = self.started.map(|started| (now - started) as f32);
        let load_threads = self.point_threads(heat);
        if let Some(ask) = heat.extras.get(heat.index) {
            let mut point = extra_point(dwell, heat.source, limit_reached, low, at_s, load_threads);
            point.values = values;
            self.record.extra_points.push(ExtraPoint {
                kind: ask.kind,
                point,
                pump_percent: heat.pump.get(heat.index).copied(),
            });
            self.steps_done += 1;
            return;
        }
        if matches!(heat.purpose, Purpose::Reference | Purpose::PartLoad) {
            let point = SteadyPoint {
                source: Some(heat.source),
                speeds: dwell.speeds.clone(),
                values,
                limit_reached,
                low_confidence: low,
                power_w: dwell.heat_power(heat.source),
                blocked: false,
                extras: dwell
                    .extras
                    .iter()
                    .map(|(name, (celsius, _))| (name.clone(), *celsius))
                    .collect(),
                at_s,
                load_threads,
            };
            if heat.purpose == Purpose::Reference {
                self.record.reference_repeat = Some(point);
            } else {
                self.record.part_load = self.part_load_threads().map(|threads| (threads, point));
            }
            self.steps_done += 1;
            return;
        }
        let first_of_pump = self.options.part == TuningPart::Pump;
        if (dwell.at_full_speed() || first_of_pump) && load_threads.is_none() {
            // Taken from the readings as they are: the two temperatures
            // drift together, so their difference needs no settling.
            let gap = over_liquid(means.get(&Quantity::Liquid));
            match heat.source {
                HeatSource::Cpu => self.record.cpu_gap = gap,
                HeatSource::Gpu => self.record.gaming_cpu_gap = gap,
            }
        }
        let mut blocked = false;
        let at_full = dwell.at_full_speed();
        for (name, (celsius, ceiling)) in &dwell.extras {
            if celsius <= ceiling {
                continue;
            }
            // A sensor that is too hot with every fan at full speed is not
            // something a faster setting would have kept cool.
            let hot_at_full =
                self.record.board_limits.iter().any(|limit| {
                    limit.name == *name && limit.speeds.iter().all(|speed| *speed == 100)
                });
            if hot_at_full {
                continue;
            }
            blocked |= !at_full;
            self.record.board_limits.push(BoardLimit {
                name: name.clone(),
                celsius: *celsius,
                speeds: dwell.speeds.clone(),
            });
        }
        let point = SteadyPoint {
            source: Some(heat.source),
            speeds: dwell.speeds.clone(),
            values,
            limit_reached,
            low_confidence: low,
            power_w: dwell.heat_power(heat.source),
            blocked,
            extras: dwell
                .extras
                .iter()
                .map(|(name, (celsius, _))| (name.clone(), *celsius))
                .collect(),
            at_s,
            load_threads,
        };
        self.record.points.push(point);
        self.steps_done += 1;
    }

    fn skip_slower_at_this_load(&mut self, heat: &mut Heat) {
        let kind = heat.extras.get(heat.index).map(|ask| ask.kind);
        heat.index += 1;
        while heat.index < heat.extras.len()
            && heat.extras.get(heat.index).map(|ask| ask.kind) == kind
        {
            heat.index += 1;
            self.steps_done += 1;
        }
    }

    // The CPU ran too close to its limit with every fan at full speed. Fans
    // cannot help, so the load is halved once, and the phase skipped after that.
    fn probe_failed(&mut self, mut heat: Heat, celsius: f32, now: f64) -> Option<FanCommand> {
        if self.cpu_threads == 0 && self.available.logical_cores >= 2 {
            self.cpu_threads = self.available.logical_cores / 2;
            self.record
                .phase_notes
                .push(PhaseNote::CpuHalved { probe_c: celsius });
            heat.state = HeatState::Recovery { since: now };
            self.stage = Stage::Heat(heat);
            return None;
        }
        self.record
            .phase_notes
            .push(PhaseNote::CpuSkipped { probe_c: celsius });
        self.record
            .points
            .retain(|point| point.source != Some(HeatSource::Cpu));
        self.end_heat(HeatSource::Cpu, now)
    }

    fn advance_heat(
        &mut self,
        mut heat: Heat,
        obs: &Observation,
        client: &ClientInput,
        now: f64,
    ) -> Option<FanCommand> {
        let source = heat.source;
        let Some(speeds) = heat.points.get(heat.index).cloned() else {
            // A last point that ended at a limit leaves the PC hot, and
            // whatever follows would start its measuring there.
            if let HeatState::Recovery { since } = heat.state {
                let given_up = source == HeatSource::Gpu && now - since > GPU_RECOVERY_SECONDS;
                if !self.cooled(obs) && !given_up {
                    self.stage = Stage::Heat(heat);
                    return Some(FanCommand::Full);
                }
            }
            return self.end_heat(source, now);
        };
        let busy = |percent: f32| obs.gpu_usage.is_some_and(|usage| usage >= percent);
        let key = match source {
            HeatSource::Cpu => self.cpu_signal(),
            HeatSource::Gpu => Signal::Reading(Quantity::Gpu),
        };
        let per_watt = matches!(key, Signal::CpuPerWatt { .. });
        let max_seconds = match source {
            HeatSource::Cpu if per_watt => LONG_POINT_MAX_SECONDS,
            HeatSource::Cpu => POINT_MAX_SECONDS,
            HeatSource::Gpu => GPU_POINT_MAX_SECONDS,
        };

        match heat.state.clone() {
            HeatState::Waiting { since, busy_since } => match source {
                HeatSource::Cpu => {
                    if client.cpu_load_running {
                        heat.state = HeatState::Point {
                            dwell: Dwell::new(speeds, now),
                            idle_since: None,
                        };
                        self.stage = Stage::Heat(heat);
                        return None;
                    }
                    if now - since > LOAD_START_SECONDS {
                        self.abort(AbortReason::AppSilent, now);
                        return None;
                    }
                    self.stage = Stage::Heat(heat);
                    Some(FanCommand::Percent(speeds))
                }
                HeatSource::Gpu => {
                    if client.action == Some(TuningAction::SkipPhase)
                        || now - since > GPU_WAIT_SECONDS
                    {
                        self.record.phase_notes.push(PhaseNote::GpuSkipped);
                        return self.end_heat(source, now);
                    }
                    let busy_since = busy(GPU_BUSY_PERCENT).then(|| busy_since.unwrap_or(now));
                    if busy_since.is_some_and(|from| now - from >= GPU_BUSY_HOLD_SECONDS) {
                        heat.state = HeatState::Point {
                            dwell: Dwell::new(speeds, now),
                            idle_since: None,
                        };
                        self.stage = Stage::Heat(heat);
                        return None;
                    }
                    heat.state = HeatState::Waiting { since, busy_since };
                    self.stage = Stage::Heat(heat);
                    Some(FanCommand::Percent(vec![100; self.groups.len()]))
                }
            },
            HeatState::Point {
                mut dwell,
                idle_since,
            } => {
                let extra = matches!(heat.purpose, Purpose::Reference | Purpose::PartLoad);
                if let Some((sensor, celsius)) = self.soft_hit(obs) {
                    // Neither says anything about a fan speed, so one that
                    // runs into a limit is left out.
                    if extra {
                        heat.index += 1;
                        heat.state = HeatState::Recovery { since: now };
                        self.stage = Stage::Heat(heat);
                        return None;
                    }
                    if heat.purpose == Purpose::Extra {
                        dwell.sample(obs);
                        self.record_point(&heat, &dwell, true, false, now);
                        self.skip_slower_at_this_load(&mut heat);
                        heat.state = HeatState::Recovery { since: now };
                        self.stage = Stage::Heat(heat);
                        return None;
                    }
                    if !heat.pump.is_empty() {
                        // The fans are already at full, so it is the slowed
                        // pump that took the PC here: this speed and any
                        // slower one are not for full load.
                        dwell.sample(obs);
                        self.record_point(&heat, &dwell, true, false, now);
                        self.steps_done += (heat.points.len() - heat.index - 1) as u32;
                        heat.index = heat.points.len();
                        heat.state = HeatState::Recovery { since: now };
                        self.stage = Stage::Heat(heat);
                        return None;
                    }
                    // The Pump part's first point holds the fans below full,
                    // and there is nothing without it.
                    let first_of_pump = self.options.part == TuningPart::Pump
                        && heat.purpose == Purpose::Fans
                        && sensor == TempSensor::Cpu;
                    if dwell.at_full_speed() || first_of_pump {
                        let probing = source == HeatSource::Cpu
                            && sensor == TempSensor::Cpu
                            && heat.purpose == Purpose::Fans
                            && heat.index == 0;
                        if probing {
                            return self.probe_failed(heat, celsius, now);
                        }
                        self.record.phase_notes.push(PhaseNote::LimitAtFullSpeed {
                            source,
                            sensor,
                            celsius,
                        });
                        return self.end_heat(source, now);
                    }
                    dwell.sample(obs);
                    self.record_point(&heat, &dwell, true, false, now);
                    if let Some(instead) = self.slowed_instead(&heat) {
                        heat.points.insert(heat.index + 1, instead);
                        self.step_count += 1;
                    }
                    heat.index += 1;
                    heat.retried = false;
                    heat.state = HeatState::Recovery { since: now };
                    self.stage = Stage::Heat(heat);
                    return None;
                }
                let mut idle_since = idle_since;
                match source {
                    HeatSource::Cpu if !client.cpu_load_running => {
                        heat.state = HeatState::Waiting {
                            since: now,
                            busy_since: None,
                        };
                        self.stage = Stage::Heat(heat);
                        return None;
                    }
                    HeatSource::Gpu => {
                        idle_since = (!busy(GPU_IDLE_PERCENT)).then(|| idle_since.unwrap_or(now));
                        if idle_since.is_some_and(|from| now - from >= GPU_IDLE_HOLD_SECONDS) {
                            heat.state = HeatState::Paused {
                                since: now,
                                busy_since: None,
                            };
                            self.stage = Stage::Heat(heat);
                            return None;
                        }
                    }
                    HeatSource::Cpu => {}
                }
                dwell.sample(obs);
                // What a slowed pump changes is small, so a pump point is given the
                // time for the previous point to stop showing in the loop.
                let min_seconds = if per_watt {
                    PER_WATT_POINT_MIN_SECONDS
                } else if !heat.pump.is_empty() {
                    LONG_POINT_MIN_SECONDS
                } else {
                    POINT_MIN_SECONDS
                };
                if !dwell.done(now, key, min_seconds, max_seconds) {
                    heat.state = HeatState::Point { dwell, idle_since };
                    self.stage = Stage::Heat(heat);
                    return Some(FanCommand::Percent(speeds));
                }

                let first_point =
                    source == HeatSource::Cpu && heat.purpose == Purpose::Fans && heat.index == 0;
                let probe = first_point
                    .then(|| dwell.means().get(&Quantity::Cpu).copied())
                    .flatten()
                    .filter(|celsius| *celsius >= soft_limit(TempSensor::Cpu) - CPU_PROBE_MARGIN);
                if let Some(celsius) = probe {
                    return self.probe_failed(heat, celsius, now);
                }
                // A full-speed point heading past a limit will not get cooler at
                // any slower point, so the phase ends before reaching it.
                if dwell.at_full_speed() && heat.purpose != Purpose::Extra {
                    let steady = dwell.steady_values();
                    let heading = self.available.sources.keys().find_map(|sensor| {
                        steady
                            .get(&Quantity::from(*sensor))
                            .filter(|value| **value >= soft_limit(*sensor))
                            .map(|value| (*sensor, *value))
                    });
                    if heading.is_some() && extra {
                        return self.end_heat(source, now);
                    }
                    if heading.is_some() && !heat.pump.is_empty() {
                        self.record_point(&heat, &dwell, true, false, now);
                        return self.end_heat(source, now);
                    }
                    if let Some((sensor, celsius)) = heading {
                        self.record.phase_notes.push(PhaseNote::LimitAtFullSpeed {
                            source,
                            sensor,
                            celsius,
                        });
                        return self.end_heat(source, now);
                    }
                }

                let mut low_confidence = dwell.unsettled(key);
                if source == HeatSource::Gpu {
                    match (heat.first_power, dwell.mean_power()) {
                        (None, power) => heat.first_power = power,
                        (Some(first), Some(power)) if first > 0.0 => {
                            let drifted = ((power - first) / first).abs() > GPU_POWER_DRIFT;
                            if drifted && !heat.retried {
                                heat.retried = true;
                                heat.state = HeatState::Point {
                                    dwell: Dwell::new(speeds, now),
                                    idle_since: None,
                                };
                                self.stage = Stage::Heat(heat);
                                return None;
                            }
                            if drifted {
                                low_confidence = true;
                                if !self.unsteady_noted {
                                    self.unsteady_noted = true;
                                    self.record.phase_notes.push(PhaseNote::GpuUnsteady);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.record_point(&heat, &dwell, false, low_confidence, now);
                heat.index += 1;
                heat.retried = false;
                match heat.points.get(heat.index).cloned() {
                    Some(next) => {
                        heat.state = HeatState::Point {
                            dwell: Dwell::new(next, now),
                            idle_since: None,
                        };
                        self.stage = Stage::Heat(heat);
                        None
                    }
                    None => self.end_heat(source, now),
                }
            }
            HeatState::Recovery { since } => {
                if self.cooled(obs) {
                    heat.state = match source {
                        HeatSource::Cpu => HeatState::Waiting {
                            since: now,
                            busy_since: None,
                        },
                        HeatSource::Gpu => HeatState::Point {
                            dwell: Dwell::new(speeds, now),
                            idle_since: None,
                        },
                    };
                    self.stage = Stage::Heat(heat);
                    return None;
                }
                if source == HeatSource::Gpu && now - since > GPU_RECOVERY_SECONDS {
                    return self.end_heat(source, now);
                }
                self.stage = Stage::Heat(heat);
                Some(FanCommand::Full)
            }
            HeatState::Paused { since, busy_since } => {
                if client.action == Some(TuningAction::SkipPhase) || now - since > GPU_WAIT_SECONDS
                {
                    return self.end_heat(source, now);
                }
                let busy_since = busy(GPU_BUSY_PERCENT).then(|| busy_since.unwrap_or(now));
                if busy_since.is_some_and(|from| now - from >= GPU_RESUME_HOLD_SECONDS) {
                    heat.state = HeatState::Point {
                        dwell: Dwell::new(speeds, now),
                        idle_since: None,
                    };
                    self.stage = Stage::Heat(heat);
                    return None;
                }
                heat.state = HeatState::Paused { since, busy_since };
                self.stage = Stage::Heat(heat);
                Some(FanCommand::Full)
            }
        }
    }

    fn focus(&self) -> Option<TuningFocus> {
        let group = match &self.stage {
            Stage::Floor(floor) => floor.group,
            Stage::Sweep(sweep) => {
                let task = sweep.tasks.get(sweep.index)?;
                if task.check {
                    return Some(TuningFocus::Everything);
                }
                task.group
            }
            _ => return None,
        };
        let device_id = self.groups.get(group)?.device_id.clone();
        Some(TuningFocus::Group { device_id })
    }

    fn status(&self, obs: &Observation, now: f64, started: f64) -> TuningStatus {
        let (phase, wants_cpu_load, listen, prompt) = match &self.stage {
            Stage::Baseline { gate, .. } => (
                TuningPhase::Baseline,
                false,
                None,
                (*gate == Gate::Prompting).then_some(TuningPrompt::IdleBusy),
            ),
            Stage::Floor(_) => (TuningPhase::MinimumSpeed, false, None, None),
            Stage::IdleMinimum(_) => (TuningPhase::IdleMinimum, false, None, None),
            Stage::FloorListen(listen) => (
                TuningPhase::IdleMinimum,
                false,
                Some(listen.request.clone()),
                None,
            ),
            Stage::Sweep(sweep) => (
                TuningPhase::Sweep,
                false,
                sweep.listen.as_ref().map(|listen| listen.request.clone()),
                None,
            ),
            Stage::Heat(heat) => {
                let loading = matches!(
                    heat.state,
                    HeatState::Waiting { .. } | HeatState::Point { .. }
                );
                match heat.source {
                    HeatSource::Cpu if !heat.pump.is_empty() => {
                        (TuningPhase::Pump, loading, None, None)
                    }
                    HeatSource::Cpu => (TuningPhase::CpuHeat, loading, None, None),
                    HeatSource::Gpu => {
                        let prompt = match heat.state {
                            HeatState::Waiting { .. } => Some(TuningPrompt::StartGpuLoad),
                            HeatState::Paused { .. } => Some(TuningPrompt::ResumeGpuLoad),
                            _ => None,
                        };
                        let with_cpu = !heat.extras.is_empty()
                            && matches!(heat.state, HeatState::Point { .. });
                        (TuningPhase::GpuHeat, with_cpu, None, prompt)
                    }
                }
            }
            Stage::PumpIdle { .. } | Stage::PumpSweep { .. } => {
                (TuningPhase::Pump, false, None, None)
            }
            Stage::Burst(burst) => {
                let loaded = burst_at(now - burst.since).is_some_and(|ask| ask.loaded);
                (TuningPhase::Burst, loaded, None, None)
            }
            Stage::Soak { .. } => (TuningPhase::Soak, false, None, None),
            Stage::Settle { resting_since, .. } => (
                TuningPhase::Settle,
                false,
                None,
                resting_since.is_none().then_some(TuningPrompt::StopGpuLoad),
            ),
            Stage::Cooldown { .. } | Stage::Done => {
                let gaming = self
                    .record
                    .points
                    .iter()
                    .any(|point| point.source == Some(HeatSource::Gpu));
                (
                    TuningPhase::Cooldown,
                    false,
                    None,
                    (gaming && !matches!(self.stage, Stage::Done))
                        .then_some(TuningPrompt::StopGpuLoad),
                )
            }
        };
        let state = match (&self.stage, self.aborted) {
            (Stage::Done, Some(_)) => TuningState::Aborted,
            (Stage::Done, None) => TuningState::Finished,
            _ => TuningState::Running,
        };
        let layout = self.available.layout(&self.groups);
        let total = f64::from(estimated_seconds(&self.options, layout));
        TuningStatus {
            state,
            run_id: Some(self.run_id),
            phase: Some(phase),
            step: (self.steps_done + 1).min(self.step_count),
            step_count: self.step_count,
            eta_seconds: (state == TuningState::Running).then(|| {
                // Once the run is winding down, all that is left is the
                // cool-down, however much of the plan was not reached.
                let left = match &self.stage {
                    Stage::Cooldown { cooldown, .. } => cooldown.left(now),
                    _ => total - (now - started),
                };
                left.max(0.0) as u32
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
            wants_cpu_load,
            cpu_load_threads: match &self.stage {
                Stage::Heat(heat) => self.point_threads(heat).unwrap_or(self.cpu_threads),
                Stage::Burst(burst)
                    if burst_at(now - burst.since).is_some_and(|ask| ask.few_cores) =>
                {
                    (self.available.logical_cores / 4).max(1)
                }
                _ => self.cpu_threads,
            },
            listen: listen.or_else(|| self.ambient.as_ref().map(|(request, _)| request.clone())),
            prompt,
            left_out: if self.options.part == TuningPart::FansCpu {
                self.extras.left_out.clone()
            } else {
                Vec::new()
            },
            sound_check: None,
            error: self.aborted.map(AbortReason::english),
            error_ui: self.aborted.map(AbortReason::ui),
            card_stuck: false,
            cooling: matches!(self.stage, Stage::Cooldown { .. })
                .then(|| self.temperatures.warmest(now))
                .flatten(),
            focus: self.focus(),
            again: false,
            speeds: None,
        }
    }
}

fn heat_stage(source: HeatSource, purpose: Purpose, points: Vec<Vec<u8>>, now: f64) -> Stage {
    Stage::Heat(Heat {
        source,
        purpose,
        raising: false,
        points,
        pump: Vec::new(),
        extras: Vec::new(),
        index: 0,
        state: HeatState::Waiting {
            since: now,
            busy_since: None,
        },
        first_power: None,
        retried: false,
    })
}

fn extra_stage(source: HeatSource, points: Vec<Vec<u8>>, extras: Vec<ExtraAsk>, now: f64) -> Stage {
    let mut stage = heat_stage(source, Purpose::Extra, points, now);
    if let Stage::Heat(heat) = &mut stage {
        heat.extras = extras;
    }
    stage
}

fn extra_point(
    dwell: &Dwell,
    source: HeatSource,
    limit_reached: bool,
    low_confidence: bool,
    at_s: Option<f32>,
    load_threads: Option<u32>,
) -> SteadyPoint {
    SteadyPoint {
        source: Some(source),
        speeds: dwell.speeds.clone(),
        values: dwell.means(),
        limit_reached,
        low_confidence,
        power_w: dwell.heat_power(source),
        blocked: dwell
            .extras
            .values()
            .any(|(celsius, ceiling)| celsius > ceiling),
        extras: dwell
            .extras
            .iter()
            .map(|(name, (celsius, _))| (name.clone(), *celsius))
            .collect(),
        at_s,
        load_threads,
    }
}

/// One step for the baseline, one for the idle point, one per group for the
/// minimum-speed search, then the sweep steps and the heat points.
fn step_count(
    group_min: &[u8],
    options: &TuningOptions,
    available: &Available,
    extras: &FansExtras,
) -> u32 {
    let sweep_steps: usize = group_min.iter().map(|min| sweep_percents(*min).len()).sum();
    let points = heat_points(group_min, options.depth).len();
    if options.part == TuningPart::Game {
        // The game with CPU load, the soak and the cool-down recording.
        return 1 + points as u32 + 3;
    }
    if options.part == TuningPart::Pump {
        return PUMP_PART_POINTS + 3 + u32::from(options.use_microphone);
    }
    let extra_points = if options.part == TuningPart::FansCpu {
        extras.points() + 1
    } else {
        0
    };
    let phases = if options.include_gpu { 2 } else { 1 };
    let pump_points = if options.include_pump && available.pump.is_some() {
        PUMP_LOAD_PERCENTS.len() + 1
    } else {
        0
    };
    let no_liquid_reading = !available.sources.contains_key(&TempSensor::Liquid);
    (2 + group_min.len() + sweep_steps + points * phases + pump_points) as u32
        + cpu_extra_points(no_liquid_reading)
        + u32::from(no_liquid_reading)
        + extra_points
}

fn mean(rpm: &[u16]) -> f32 {
    if rpm.is_empty() {
        return 0.0;
    }
    rpm.iter().map(|value| f32::from(*value)).sum::<f32>() / rpm.len() as f32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settle {
    Waiting,
    Settled,
    /// Time ran out with the reading where the last step left it.
    Stale,
}

// Telemetry lags the command, so a step is settled only once the readings
// have stopped changing and have moved the way the command asked.
pub(crate) fn rpm_settled(
    started: f64,
    rpm: &RpmTrace,
    previous: Option<(usize, u8, f32)>,
    group: usize,
    percent: u8,
    now: f64,
    max_seconds: f64,
) -> Settle {
    let elapsed = now - started;
    let moved = match (previous, rpm.last()) {
        (Some((before_group, before_percent, before)), Some(latest))
            if before_group == group && before_percent != percent =>
        {
            let latest = mean(latest);
            let step = (RPM_MOVED_FRACTION * before).max(RPM_MOVED_FLOOR);
            if percent > before_percent {
                latest > before + step
            } else {
                latest < before - step
            }
        }
        _ => true,
    };
    if elapsed >= max_seconds {
        return if moved {
            Settle::Settled
        } else {
            Settle::Stale
        };
    }
    if elapsed >= SWEEP_STEP_MIN_SECONDS && moved && rpm.steady(now) {
        Settle::Settled
    } else {
        Settle::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cooldown::{COOLDOWN_MAX_SECONDS, COOL_HOLD_SECONDS};
    use crate::profile::{build_profile, MicRejection, PhaseNote};
    use crate::sim::{Harness, Mic, PumpLeft, Truth, CORES, FIRMWARE_MIN};
    use lianli_shared::tuning::{
        BurstPart, CoolingMode, GroupSetting, HeatSource, Quantity, Scenario, SteadyPoint,
        TempSensor, TuningDepth, TuningOptions, TuningPhase, TuningPrompt, TuningState,
    };

    const LIMIT: f64 = 4.0 * 3600.0;

    fn options(use_microphone: bool, include_gpu: bool) -> TuningOptions {
        TuningOptions {
            part: TuningPart::Whole,
            depth: TuningDepth::Quick,
            use_microphone,
            include_gpu,
            include_pump: false,
            include_card: false,
            enhanced: false,
            microphone: None,
        }
    }

    /// A PC with a liquid sensor and a pump the run may set.
    fn pumped(include_pump: bool) -> Harness {
        let options = TuningOptions {
            include_pump,
            include_card: false,
            enhanced: false,
            ..options(false, false)
        };
        Harness::with_pump(Truth::three_groups(), options, true, false)
    }

    fn liquid_fit(harness: &mut Harness) -> lianli_shared::tuning::ThermalFit {
        let profile = build_profile(*completed(harness.run(LIMIT)));
        profile
            .fits
            .iter()
            .find(|fit| fit.source == HeatSource::Cpu && fit.quantity == Quantity::Liquid)
            .expect("a fit of the liquid under CPU load")
            .clone()
    }

    #[test]
    fn the_pump_is_held_at_full_while_fans_are_measured() {
        let mut harness = pumped(true);
        completed(harness.run(LIMIT));
        let (last, held) = harness.pump_commands.split_last().unwrap();
        assert!(held.len() > 600);
        for (status, command) in harness.statuses.iter().zip(held) {
            let expected = match status.phase {
                Some(TuningPhase::Pump) => continue,
                Some(TuningPhase::Cooldown) => PumpCommand::Full,
                _ => PumpCommand::Percent(100),
            };
            assert_eq!(*command, expected, "in {:?}", status.phase);
        }
        assert_eq!(*last, PumpCommand::Leave);
    }

    #[test]
    fn the_pump_stage_measures_middle_minimum_and_idle() {
        let mut harness = pumped(true);
        let record = completed(harness.run(LIMIT));
        let measured: Vec<(u8, bool, Option<u16>)> = record
            .pump_points
            .iter()
            .map(|point| (point.percent, point.idle, point.rpm))
            .collect();
        assert_eq!(
            measured,
            [
                (50, false, Some(3000)),
                (0, false, Some(2200)),
                (0, true, Some(2200))
            ]
        );
        assert!(record.pump_points.iter().all(|point| !point.limit_reached));
        // Under load the fans stay at full, so only the pump changes.
        let slowed = harness
            .statuses
            .iter()
            .zip(&harness.pump_commands)
            .zip(&harness.commands)
            .filter(|((status, pump), _)| {
                status.phase == Some(TuningPhase::Pump)
                    && status.wants_cpu_load
                    && **pump != PumpCommand::Percent(100)
            });
        let mut seconds = 0;
        for ((_, _), fans) in slowed {
            assert_eq!(*fans, FanCommand::Percent(vec![100, 100, 100]));
            seconds += 1;
        }
        assert!(seconds > 150, "{seconds}");
        // The simulator's pump at minimum lifts the CPU 4 °C over the loop and the loop 1 °C.
        let cpu = |index: usize| record.pump_points[index].values[&Quantity::Cpu];
        let reference = record.points[0].values[&Quantity::Cpu];
        assert!(
            (cpu(1) - reference - 5.0).abs() < 1.0,
            "{}",
            cpu(1) - reference
        );
        assert!(
            (cpu(0) - reference - 2.5).abs() < 0.6,
            "{}",
            cpu(0) - reference
        );
    }

    #[test]
    fn pump_points_never_enter_the_fan_fits() {
        let record = completed(pumped(true).run(LIMIT));
        let loaded = record
            .points
            .iter()
            .filter(|point| point.source == Some(HeatSource::Cpu))
            .count();
        assert_eq!(loaded, 5);
        assert!((record.cpu_gap.unwrap() - 35.0).abs() < 1.0);
    }

    #[test]
    fn a_limit_during_a_pump_point_sends_the_pump_to_full_and_ends_the_load_points() {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 45.0;
        let options = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            ..options(false, false)
        };
        let mut harness = Harness::with_pump(truth, options, true, false);
        harness.pump_cost = 9.0;
        let record = completed(harness.run(LIMIT));
        let measured: Vec<(u8, bool, bool)> = record
            .pump_points
            .iter()
            .map(|point| (point.percent, point.idle, point.limit_reached))
            .collect();
        assert_eq!(
            measured,
            [(50, false, false), (0, false, true), (0, true, false)]
        );
        let hit = harness
            .statuses
            .iter()
            .position(|status| status.readings.cpu_c.is_some_and(|cpu| cpu >= 90.0))
            .expect("the soft limit was reached");
        // The reading is the one before the tick that answers it.
        let answered = &harness.commands[hit..=hit + 1];
        assert!(answered.contains(&FanCommand::Full), "{answered:?}");
        assert_eq!(harness.pump_commands[hit + 1], PumpCommand::Percent(100));
    }

    #[test]
    fn a_limit_with_the_pump_slowed_is_not_blamed_on_the_lighter_load_after_it() {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 45.0;
        let seed = GameSeed {
            group_min: vec![FIRMWARE_MIN; 3],
        };
        let mut harness = Harness::pump_part(truth, part(TuningPart::Pump), seed);
        harness.pump_cost = 9.0;
        let record = completed(harness.run(LIMIT));
        assert!(record.pump_points.iter().any(|point| point.limit_reached));
        let lighter: Vec<(Option<u8>, bool)> = record
            .extra_points
            .iter()
            .map(|extra| (extra.pump_percent, extra.point.limit_reached))
            .collect();
        assert_eq!(lighter.len(), 2, "{lighter:?}");
        assert!(lighter.iter().all(|(_, limit)| !limit), "{lighter:?}");
        let last = harness.statuses.last().unwrap();
        assert_eq!(last.step, last.step_count);
    }

    #[test]
    fn the_pump_is_back_at_full_for_the_graphics_step() {
        let options = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            ..options(false, true)
        };
        let mut harness = Harness::with_pump(Truth::three_groups(), options, true, true);
        let record = completed(harness.run(LIMIT));
        assert_eq!(record.pump_points.len(), 3);
        let gaming: Vec<&PumpCommand> = harness
            .statuses
            .iter()
            .zip(&harness.pump_commands)
            .filter(|(status, _)| status.phase == Some(TuningPhase::GpuHeat))
            .map(|(_, command)| command)
            .collect();
        assert!(gaming.len() > 300);
        assert!(gaming
            .iter()
            .all(|command| **command == PumpCommand::Percent(100)));
    }

    #[test]
    fn a_run_without_the_pump_step_has_no_pump_phase() {
        let mut harness = pumped(false);
        let record = completed(harness.run(LIMIT));
        assert!(record.pump_points.is_empty());
        assert!(harness
            .statuses
            .iter()
            .all(|status| status.phase != Some(TuningPhase::Pump)));
    }

    fn pump_profile(harness: &mut Harness) -> lianli_shared::tuning::CoolingProfile {
        build_profile(*completed(harness.run(LIMIT)))
    }

    /// The pump's percent in a mode, at a CPU temperature.
    fn pump_at(
        profile: &lianli_shared::tuning::CoolingProfile,
        mode: CoolingMode,
        celsius: f32,
    ) -> f32 {
        let plan = profile.modes.iter().find(|plan| plan.mode == mode).unwrap();
        match plan.pump.as_ref().expect("a pump setting") {
            GroupSetting::Curve { sensor, points } => {
                assert_eq!(*sensor, TempSensor::Cpu);
                lianli_shared::fan::interpolate_curve(points, celsius)
            }
            GroupSetting::Constant { percent } => f32::from(*percent),
            GroupSetting::Untouched => panic!("the pump was left untouched"),
        }
    }

    #[test]
    fn the_pumps_cost_is_recovered() {
        let profile = pump_profile(&mut pumped(true));
        let pump = profile.pump.as_ref().expect("a pump profile");
        assert_eq!((pump.min_rpm, pump.max_rpm), (2200, 3800));
        let cost = |percent: u8| {
            let found = pump
                .costs
                .iter()
                .find(|cost| cost.percent == percent)
                .unwrap();
            (found.cpu_rise, found.loop_rise + found.cpu_rise)
        };
        // The simulator: 4 °C more over the loop at minimum, and 1 °C more loop.
        let (over_loop, total) = cost(0);
        assert!((over_loop - 4.0).abs() < 0.8, "{over_loop}");
        assert!((total - 5.0).abs() < 1.0, "{total}");
        let (over_loop, total) = cost(50);
        assert!((over_loop - 2.0).abs() < 0.5, "{over_loop}");
        assert!((total - 2.5).abs() < 0.7, "{total}");
        assert!(pump.idle_cost.unwrap().abs() < 0.5, "{:?}", pump.idle_cost);
    }

    #[test]
    fn a_program_that_was_busy_while_the_pump_idled_does_not_count_against_the_pump() {
        let whole = *completed(pumped(true).run(LIMIT));
        busy_idle_counts_for_little(whole);
        busy_idle_counts_for_little(*pump_part_run().1);
    }

    fn busy_idle_counts_for_little(mut record: crate::profile::RunRecord) {
        let clean = build_profile(record.clone()).pump.unwrap();
        let idle = record.pump_points.iter_mut().find(|point| point.idle);
        *idle.unwrap().values.get_mut(&Quantity::Cpu).unwrap() += 16.0;
        let spoiled = build_profile(record).pump.unwrap();
        let slowest = clean.costs.iter().find(|cost| cost.percent == 0).unwrap();
        let most = slowest.loop_rise + slowest.cpu_rise;
        let cost = spoiled.idle_cost.unwrap();
        assert!(cost > 0.0 && cost < most / 2.0, "{cost} against {most}");
    }

    #[test]
    fn seconds_of_load_from_elsewhere_do_not_move_what_an_idle_pc_reads() {
        let mut dwell = Dwell::new(vec![11; 3], 0.0);
        for second in 0..300 {
            let busy = (220..250).contains(&second);
            dwell.sample(&Observation {
                now_s: f64::from(second),
                cpu_c: Some(if busy { 85.0 } else { 50.5 }),
                ..Observation::default()
            });
        }
        assert_eq!(dwell.resting_values()[&Quantity::Cpu], 50.5);
    }

    /// `(second it changed, CPU temperature)`, as an idle PC read after a load.
    const RESTING: [(u32, f32); 49] = [
        (0, 42.9),
        (4, 43.0),
        (5, 43.1),
        (6, 43.5),
        (16, 44.0),
        (17, 43.9),
        (18, 43.8),
        (19, 43.6),
        (23, 43.5),
        (26, 43.8),
        (28, 43.6),
        (36, 43.9),
        (40, 43.8),
        (42, 43.9),
        (46, 44.1),
        (50, 44.0),
        (56, 44.2),
        (57, 44.1),
        (59, 44.2),
        (60, 44.1),
        (64, 44.2),
        (70, 44.4),
        (75, 44.5),
        (77, 44.9),
        (78, 44.8),
        (79, 44.6),
        (87, 44.8),
        (90, 44.6),
        (97, 44.9),
        (107, 45.0),
        (110, 44.9),
        (113, 45.0),
        (117, 45.2),
        (119, 45.1),
        (127, 45.4),
        (130, 45.2),
        (134, 45.9),
        (136, 45.8),
        (137, 45.9),
        (138, 45.8),
        (139, 45.6),
        (140, 45.5),
        (144, 45.4),
        (147, 45.6),
        (149, 45.5),
        (155, 45.4),
        (156, 45.5),
        (158, 45.8),
        (159, 45.6),
    ];

    #[test]
    fn a_point_is_neither_ended_nor_recorded_far_from_what_was_read() {
        let mut dwell = Dwell::new(vec![11; 3], 0.0);
        let signal = Signal::Reading(Quantity::Cpu);
        for second in 0..160u32 {
            let (_, celsius) = RESTING.iter().rev().find(|(at, _)| *at <= second).unwrap();
            dwell.sample(&Observation {
                now_s: f64::from(second),
                cpu_c: Some(*celsius),
                ..Observation::default()
            });
            let heading = estimate(&dwell.series[&Quantity::Cpu]);
            let far = heading.is_some_and(|heading| (heading.asymptote - celsius).abs() > 4.0);
            assert!(!(far && dwell.converged(signal)), "ended at {second} s");
        }
        let recorded = dwell.resting_values()[&Quantity::Cpu];
        assert!(
            (recorded - 45.6).abs() <= ASYMPTOTE_TRUST_DEGREES,
            "{recorded}"
        );
    }

    #[test]
    fn quiet_runs_the_pump_slower_than_performance_and_full_runs_it_at_full() {
        let profile = pump_profile(&mut pumped(true));
        let at_load = |mode: CoolingMode| {
            let plan = profile.modes.iter().find(|plan| plan.mode == mode).unwrap();
            let row = plan
                .predictions
                .iter()
                .find(|row| row.scenario == Scenario::CpuHeavy)
                .unwrap();
            f32::from(row.pump_percent.expect("a pump speed under load"))
        };
        let (quiet, normal, performance) = (
            at_load(CoolingMode::Quiet),
            at_load(CoolingMode::Normal),
            at_load(CoolingMode::Performance),
        );
        assert!(quiet + 20.0 <= normal, "{quiet} {normal}");
        assert!(normal + 10.0 <= performance, "{normal} {performance}");
        assert!(performance <= 100.0);
        assert!((10.0..40.0).contains(&quiet), "{quiet}");
        assert_eq!(at_load(CoolingMode::Full), 100.0);
        // Idle costs nothing in the simulator, so the pump idles at its minimum.
        assert_eq!(pump_at(&profile, CoolingMode::Normal, 40.0), 0.0);
        assert_eq!(pump_at(&profile, CoolingMode::Normal, 86.0), 100.0);
    }

    #[test]
    fn a_pump_that_costs_nothing_runs_at_minimum() {
        let mut harness = pumped(true);
        harness.pump_cost = 0.4;
        let profile = pump_profile(&mut harness);
        // Where each mode's own fans leave the CPU.
        let settled = |mode: CoolingMode, scenario: Scenario| {
            profile
                .modes
                .iter()
                .find(|plan| plan.mode == mode)
                .and_then(|plan| plan.predictions.iter().find(|row| row.scenario == scenario))
                .and_then(|row| row.pump_percent)
        };
        for mode in [
            CoolingMode::Quiet,
            CoolingMode::Normal,
            CoolingMode::Performance,
        ] {
            assert_eq!(settled(mode, Scenario::CpuHeavy), Some(0), "{mode:?}");
            assert_eq!(settled(mode, Scenario::Idle), Some(0), "{mode:?}");
        }
        assert_eq!(settled(CoolingMode::Full, Scenario::CpuHeavy), Some(100));
    }

    #[test]
    fn a_self_limiting_cpu_pays_for_a_slow_pump_in_power() {
        let options = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            ..options(false, false)
        };
        let mut harness = Harness::with_pump(Truth::three_groups(), options, false, true);
        harness.cpu_limit = Some(68.0);
        let profile = pump_profile(&mut harness);
        let plant = crate::profile::plant(&profile);
        let full = [100, 100, 100];
        let slow = crate::optimize::predict_with_pump(&plant, (1.0, 0.0), &full, 0.0);
        let fast = crate::optimize::predict_with_pump(&plant, (1.0, 0.0), &full, 100.0);
        assert!((slow.temps[&TempSensor::Cpu] - 68.0).abs() < 0.6);
        // The simulator's CPU keeps 23 / (26 + 5) of its load with the pump
        // at minimum against 23 / 26 at full: about 12% of its power.
        let lost = slow.lost_power_percent - fast.lost_power_percent;
        assert!((7.0..17.0).contains(&lost), "{lost}");
        let quiet = pump_at(&profile, CoolingMode::Quiet, 68.0);
        assert!(quiet > 30.0, "a slow pump costs power here: {quiet}");
    }

    fn finding<'a>(
        profile: &'a lianli_shared::tuning::CoolingProfile,
        code: &str,
    ) -> Option<&'a lianli_shared::tuning::CoolingFinding> {
        profile.findings.iter().find(|finding| finding.code == code)
    }

    #[test]
    fn the_results_say_what_a_slow_pump_costs() {
        let profile = pump_profile(&mut pumped(true));
        let cost = finding(&profile, "pumpTunedDegrees").expect("pumpTunedDegrees");
        assert_eq!(cost.part, Some(TuningPart::Pump));
        let of_the_fans = profile
            .findings
            .iter()
            .filter(|finding| finding.device_id.is_some());
        assert!(of_the_fans.clone().count() > 0);
        assert!(of_the_fans
            .into_iter()
            .all(|finding| finding.part == Some(TuningPart::FansCpu)));
        let celsius: f32 = cost.ui.params["celsius"].parse().unwrap();
        assert!((4.0..=6.0).contains(&celsius), "{celsius}");
        assert!(finding(&profile, "pumpFree").is_none());

        let mut free = pumped(true);
        free.pump_cost = 0.4;
        let profile = pump_profile(&mut free);
        assert!(finding(&profile, "pumpFree").is_some());
        assert!(finding(&profile, "pumpTunedDegrees").is_none());

        let untuned = pump_profile(&mut pumped(false));
        assert!(untuned
            .findings
            .iter()
            .all(|finding| !finding.code.starts_with("pump")));
    }

    #[test]
    fn a_self_limiting_cpus_pump_cost_is_given_in_power() {
        let options = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            ..options(false, false)
        };
        let mut harness = Harness::with_pump(Truth::three_groups(), options, false, true);
        harness.cpu_limit = Some(68.0);
        let profile = pump_profile(&mut harness);
        let cost = finding(&profile, "pumpTunedPower").expect("pumpTunedPower");
        let percent: f32 = cost.ui.params["percent"].parse().unwrap();
        assert!((7.0..=17.0).contains(&percent), "{percent}");
    }

    #[test]
    fn a_pump_that_was_not_tuned_says_why() {
        let mut stuck = pumped(true);
        stuck.pump_stuck = true;
        stuck.pump_left = PumpLeft::Flat(30);
        let profile = pump_profile(&mut stuck);
        assert!(finding(&profile, "pumpSkippedNotFollowing").is_some());
        assert_eq!(profile.pump, None);

        let mut truth = Truth::three_groups();
        truth.cpu_gap = 45.0;
        let options = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            ..options(false, false)
        };
        let mut hot = Harness::with_pump(truth, options, true, false);
        hot.pump_cost = 9.0;
        let profile = pump_profile(&mut hot);
        let barred = finding(&profile, "pumpLimit").expect("pumpLimit");
        assert_eq!(barred.ui.params["percent"], "0");
    }

    #[test]
    fn a_run_that_left_the_pump_alone_gives_no_pump_setting() {
        let profile = pump_profile(&mut pumped(false));
        assert_eq!(profile.pump, None);
        assert!(profile.modes.iter().all(|plan| plan.pump.is_none()));
    }

    #[test]
    fn fan_fits_do_not_depend_on_the_users_pump_curve() {
        let fit = |include_pump: bool, left: PumpLeft| {
            let mut harness = pumped(include_pump);
            harness.pump_left = left;
            liquid_fit(&mut harness)
        };
        let (flat, steep) = (fit(true, PumpLeft::Flat(20)), fit(true, PumpLeft::Steep));
        assert!(
            (flat.base_rise - steep.base_rise).abs() < 0.1,
            "{flat:?} {steep:?}"
        );

        // Left on its own curve, the same pump does move the fan results.
        let (flat, steep) = (fit(false, PumpLeft::Flat(20)), fit(false, PumpLeft::Steep));
        assert!(
            (flat.base_rise - steep.base_rise).abs() > 0.2,
            "{flat:?} {steep:?}"
        );
    }

    #[test]
    fn a_pump_left_untuned_is_never_commanded() {
        let mut harness = pumped(false);
        completed(harness.run(LIMIT));
        assert!(harness
            .pump_commands
            .iter()
            .all(|command| *command == PumpCommand::Leave));
    }

    fn pump_part_run() -> (Harness, Box<crate::profile::RunRecord>) {
        let seed = GameSeed {
            group_min: vec![FIRMWARE_MIN; 3],
        };
        let mut harness = Harness::pump_part(Truth::three_groups(), part(TuningPart::Pump), seed);
        let record = completed(harness.run(LIMIT));
        (harness, record)
    }

    #[test]
    fn the_pump_part_measures_two_loads_and_idle_and_says_what_slowing_costs() {
        let (harness, record) = pump_part_run();
        assert_eq!(
            phases(&harness),
            [
                TuningPhase::Baseline,
                TuningPhase::IdleMinimum,
                TuningPhase::CpuHeat,
                TuningPhase::Pump,
                TuningPhase::Cooldown
            ]
        );
        let at_full: Vec<(u8, bool)> = record
            .pump_points
            .iter()
            .map(|point| (point.percent, point.idle))
            .collect();
        assert_eq!(at_full, [(50, false), (0, false), (0, true)]);
        let lighter: Vec<(ExtraKind, Option<u8>)> = record
            .extra_points
            .iter()
            .map(|extra| (extra.kind, extra.pump_percent))
            .collect();
        let medium = ExtraKind::PumpMediumLoad;
        assert_eq!(lighter, [(medium, Some(100)), (medium, Some(0))]);
        assert!(record
            .extra_points
            .iter()
            .all(|extra| extra.point.speeds == [60, 60, 60]));
        let last = harness.statuses.last().unwrap();
        assert_eq!(last.step, last.step_count);

        // The simulator's pump costs 4 °C over the loop and 1 °C of loop.
        let profile = crate::profile::build_profile_with_parts(*fans_part(), Some(&record), None);
        let pump = profile.pump.as_ref().expect("a pump profile");
        let slowest = pump.costs.iter().find(|cost| cost.percent == 0).unwrap();
        let total = slowest.loop_rise + slowest.cpu_rise;
        assert!((total - 5.0).abs() < 1.2, "{total}");
        assert!(profile.modes.iter().all(|plan| plan.pump.is_some()));
    }

    #[test]
    fn a_whine_is_found_between_two_quieter_pump_speeds_and_no_mode_settles_in_it() {
        let seed = GameSeed {
            group_min: vec![FIRMWARE_MIN; 3],
        };
        let options = TuningOptions {
            use_microphone: true,
            ..part(TuningPart::Pump)
        };
        let mut harness = Harness::pump_part(Truth::three_groups(), options, seed);
        harness.pump_whines_at = Some(43.0);
        let record = completed(harness.run(LIMIT));
        let last = harness.statuses.last().unwrap();
        assert_eq!(last.step, last.step_count);
        let heard: std::collections::BTreeSet<u8> = record
            .sounds
            .iter()
            .filter(|sound| sound.usable && !sound.loaded)
            .filter_map(|sound| sound.pump_percent)
            .collect();
        assert!(PUMP_SWEEP_PERCENTS
            .iter()
            .all(|percent| heard.contains(percent)));

        let profile = crate::profile::build_profile_with_parts(*fans_part(), Some(&record), None);
        assert_eq!(profile.pump.as_ref().unwrap().whine, [(29, 57)]);
        for plan in &profile.modes {
            if let Some(lianli_shared::tuning::GroupSetting::Curve { points, .. }) = &plan.pump {
                assert!(
                    points
                        .iter()
                        .all(|point| point.1 <= 29.0 || point.1 >= 57.0),
                    "{points:?}"
                );
            }
        }
    }

    #[test]
    fn a_pump_that_does_not_follow_in_its_part_is_reported_and_left_alone() {
        let (_, good) = pump_part_run();
        let mut stuck = *good;
        stuck.pump_points.clear();
        stuck.phase_notes.push(PhaseNote::PumpNotFollowing);
        let codes = |part: Option<&crate::profile::RunRecord>| -> Vec<String> {
            let profile = crate::profile::build_profile_with_parts(*fans_part(), part, None);
            assert!(profile.modes.iter().all(|plan| plan.pump.is_none()));
            profile
                .findings
                .into_iter()
                .map(|finding| finding.code)
                .filter(|code| code.starts_with("pump"))
                .collect()
        };
        assert_eq!(codes(Some(&stuck)), ["pumpSkippedNotFollowing"]);
        assert!(codes(None).is_empty());
    }

    #[test]
    fn the_fans_part_only_holds_the_pump_at_full() {
        let options = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            ..part(TuningPart::FansCpu)
        };
        let mut harness = Harness::with_pump(Truth::three_groups(), options, false, true);
        let record = completed(harness.run(LIMIT));
        assert!(record.pump_points.is_empty());
        assert!(!phases(&harness).contains(&TuningPhase::Pump));
        let findings = crate::profile::build_profile((*record).clone()).findings;
        assert!(findings
            .iter()
            .all(|finding| !finding.code.starts_with("pump")));
        assert!(harness.pump_commands.iter().all(|command| matches!(
            command,
            PumpCommand::Percent(100) | PumpCommand::Full | PumpCommand::Leave
        )));
    }

    #[test]
    fn the_pump_is_quiet_while_the_fans_are_listened_to_with_no_load() {
        let options = TuningOptions {
            include_pump: true,
            include_card: false,
            enhanced: false,
            use_microphone: true,
            ..part(TuningPart::FansCpu)
        };
        let mut harness = Harness::with_pump(Truth::three_groups(), options, false, true);
        completed(harness.run(LIMIT));
        for (status, command) in harness.statuses.iter().zip(&harness.pump_commands) {
            match status.phase {
                Some(TuningPhase::Sweep) => assert_eq!(*command, PumpCommand::Percent(0)),
                Some(TuningPhase::CpuHeat | TuningPhase::Burst) => {
                    assert_eq!(*command, PumpCommand::Percent(100));
                }
                _ => {}
            }
        }
    }

    #[test]
    fn a_pump_part_without_a_pump_is_refused_and_a_cancelled_one_ends_at_full() {
        let seed = || GameSeed {
            group_min: vec![FIRMWARE_MIN; 3],
        };
        let mut harness = Harness::pump_part(Truth::three_groups(), part(TuningPart::Pump), seed());
        heat_phase_start(&mut harness, TuningPhase::Pump);
        harness.cancel_at = Some(harness.now + 30.0);
        assert_abort(&mut harness, AbortReason::Cancelled);
        let cooling = harness
            .statuses
            .iter()
            .zip(&harness.pump_commands)
            .filter(|(status, _)| {
                status.phase == Some(TuningPhase::Cooldown) && status.state == TuningState::Running
            });
        assert!(cooling.clone().count() >= COOL_HOLD_SECONDS as usize);
        assert!(cooling
            .into_iter()
            .all(|(_, command)| *command == PumpCommand::Full));
    }

    #[test]
    fn a_pump_that_does_not_follow_is_released_and_reported() {
        let mut harness = pumped(true);
        harness.pump_stuck = true;
        harness.pump_left = PumpLeft::Flat(30);
        let record = completed(harness.run(LIMIT));
        assert!(record.phase_notes.contains(&PhaseNote::PumpNotFollowing));
        assert_eq!(harness.pump_commands[10], PumpCommand::Percent(100));
        assert!(harness.pump_commands[30..]
            .iter()
            .all(|command| *command == PumpCommand::Leave));
    }

    #[test]
    fn an_output_says_what_it_drives_everything_at() {
        let ids = ["rear".to_string(), "front".to_string()];
        let output = |fans, pump, card| Output {
            fans,
            pump,
            card,
            status: TuningStatus::default(),
            outcome: None,
        };
        let speeds = |output: Output| output.speeds(&ids).unwrap();
        let one_fan = speeds(output(
            FanCommand::Each(vec![[20, 65, 20, 20], [14; 4]]),
            PumpCommand::Percent(0),
            Some(30),
        ));
        assert_eq!(one_fan.fans["rear"], 65);
        assert_eq!(one_fan.fans["front"], 14);
        assert_eq!((one_fan.pump, one_fan.card), (Some(0), Some(30)));
        let full = speeds(output(FanCommand::Full, PumpCommand::Leave, None));
        assert!(full.fans.values().all(|percent| *percent == 100));
        assert_eq!((full.pump, full.card), (None, None));
        let over = output(FanCommand::Release, PumpCommand::Leave, None);
        assert_eq!(over.speeds(&ids), None);
    }

    #[test]
    fn the_fans_stay_at_full_until_the_heat_of_the_test_is_gone() {
        let cooldown = |phase: TuningPhase, more: f64| {
            let mut harness = pumped(true);
            heat_phase_start(&mut harness, phase);
            harness.cancel_at = Some(harness.now + more);
            assert_abort(&mut harness, AbortReason::Cancelled);
            let mut cooling: Vec<TuningStatus> = harness.statuses.clone();
            cooling.retain(|status| status.phase == Some(TuningPhase::Cooldown));
            cooling
        };
        let idle = cooldown(TuningPhase::Baseline, 30.0);
        let hot = cooldown(TuningPhase::CpuHeat, 200.0);
        assert!(
            idle.len() <= COOL_HOLD_SECONDS as usize + 2,
            "{}",
            idle.len()
        );
        assert!(hot.len() > idle.len() && hot.len() < 180, "{}", hot.len());
        let goal = hot[0].cooling.expect("it began warm");
        assert!(goal.goal_c < 60.0, "{goal:?}");
        let last = hot.last().unwrap();
        assert_eq!(last.cooling, None);
        assert!(last.readings.cpu_c.unwrap() <= 60.0, "{:?}", last.readings);
    }

    #[test]
    fn every_abort_sets_the_pump_to_full() {
        let mut harness = pumped(true);
        harness.cancel_at = Some(400.0);
        assert!(matches!(harness.run(LIMIT), Outcome::Aborted(_)));
        let cooling: Vec<&PumpCommand> = harness
            .statuses
            .iter()
            .zip(&harness.pump_commands)
            .filter(|(status, _)| status.phase == Some(TuningPhase::Cooldown))
            .map(|(_, command)| command)
            .collect();
        assert!(cooling.len() >= COOL_HOLD_SECONDS as usize);
        assert!(cooling[..cooling.len() - 1]
            .iter()
            .all(|command| **command == PumpCommand::Full));
    }

    fn completed(outcome: Outcome) -> Box<crate::profile::RunRecord> {
        match outcome {
            Outcome::Completed(record) => record,
            other => panic!("not completed: {other:?}"),
        }
    }

    fn phases(harness: &Harness) -> Vec<TuningPhase> {
        let mut seen = Vec::new();
        for phase in harness.statuses.iter().filter_map(|status| status.phase) {
            if seen.last() != Some(&phase) {
                seen.push(phase);
            }
        }
        seen
    }

    fn assert_abort(harness: &mut Harness, expected: AbortReason) {
        let start = harness.statuses.len();
        let outcome = harness.run(LIMIT);
        assert!(
            matches!(outcome, Outcome::Aborted(reason) if reason == expected),
            "{outcome:?}"
        );
        let aborting = harness.statuses[start..]
            .iter()
            .position(|status| status.phase == Some(TuningPhase::Cooldown))
            .map(|index| index + start)
            .expect("no cool-down after the abort");
        let full: Vec<&FanCommand> = harness.commands[aborting..harness.commands.len() - 1]
            .iter()
            .collect();
        assert!(
            full.len() >= COOL_HOLD_SECONDS as usize,
            "cool-down lasted {} ticks",
            full.len()
        );
        assert!(full.iter().all(|command| **command == FanCommand::Full));
        assert_eq!(harness.commands.last(), Some(&FanCommand::Release));
        assert!(harness.statuses[aborting..]
            .iter()
            .all(|status| !status.wants_cpu_load));
        let last = harness.statuses.last().unwrap();
        assert_eq!(last.state, TuningState::Aborted);
        assert!(last
            .error_ui
            .as_ref()
            .unwrap()
            .key
            .starts_with("daemon.tuning.abort."));
    }

    fn heat_phase_start(harness: &mut Harness, phase: TuningPhase) {
        while harness.statuses.last().and_then(|status| status.phase) != Some(phase) {
            assert!(harness.tick().is_none());
            assert!(harness.now < LIMIT);
        }
    }

    #[test]
    fn preflight_names_what_is_missing() {
        let group = || GroupInfo {
            device_id: "wireless:00".into(),
            name: "Group".into(),
            fan_count: 3,
            firmware_min_percent: 11,
            role: None,
        };
        let available = |sources: Vec<TempSensor>| Available {
            sources: sources
                .into_iter()
                .map(|sensor| (sensor, lianli_shared::sensors::SensorSource::CpuUsage))
                .collect(),
            gpu_fan: false,
            aio_header_fans: false,
            pump: None,
            card: None,
            logical_cores: 16,
            heard: false,
        };
        let new =
            |groups, available| Conductor::new(1, 0, groups, available, options(false, true), None);
        assert_eq!(
            new(vec![], available(vec![TempSensor::Cpu])).err(),
            Some(PreflightError::NoGroups)
        );
        assert_eq!(
            new(vec![group()], available(vec![])).err(),
            Some(PreflightError::NoTemperature)
        );
        for sensors in [
            vec![TempSensor::Gpu],
            vec![TempSensor::Liquid],
            vec![TempSensor::Liquid, TempSensor::Gpu],
        ] {
            assert_eq!(
                new(vec![group()], available(sensors)).err(),
                Some(PreflightError::CpuTemperatureMissing),
                "full CPU load must not run without a CPU temperature"
            );
        }
        assert!(new(vec![group()], available(vec![TempSensor::Cpu])).is_ok());
    }

    #[test]
    fn simulated_quick_run_completes() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, true));
        let record = completed(harness.run(LIMIT));
        assert!(
            harness.now < 50.0 * 60.0,
            "run took {:.0} min",
            harness.now / 60.0
        );
        assert_eq!(
            phases(&harness),
            vec![
                TuningPhase::Baseline,
                TuningPhase::MinimumSpeed,
                TuningPhase::IdleMinimum,
                TuningPhase::Sweep,
                TuningPhase::CpuHeat,
                TuningPhase::GpuHeat,
                TuningPhase::Cooldown,
            ]
        );
        assert!(time_in(&harness, TuningPhase::MinimumSpeed) <= 60);
        assert!(record.groups.iter().all(|group| group.stalled_at.is_none()));
        assert_eq!(
            record.idle_min.as_ref().unwrap().speeds,
            vec![FIRMWARE_MIN; 3]
        );
        for command in &harness.commands {
            if let FanCommand::Percent(speeds) = command {
                assert!(
                    speeds.iter().all(|speed| *speed >= FIRMWARE_MIN),
                    "{speeds:?}"
                );
            }
        }
        assert!(record.gpu_phase_ran);
        assert!((record.idle_power[&HeatSource::Cpu] - 40.0).abs() < 1.0);
        assert!((record.idle_power[&HeatSource::Gpu] - 30.0).abs() < 1.0);
        for point in &record.points {
            let expected = match point.source {
                Some(HeatSource::Cpu) => 150.0,
                Some(HeatSource::Gpu) => 300.0,
                None => 40.0,
            };
            let power = point.power_w.expect("every point carries its watts");
            assert!((power - expected).abs() < 5.0, "{power} W at {point:?}");
        }
        assert!((record.idle_min.as_ref().unwrap().power_w.unwrap() - 40.0).abs() < 1.0);
        assert_eq!(record.cpu_load_threads, CORES);
        assert!((record.cpu_gap.unwrap() - 35.0).abs() < 1.0);

        let profile = build_profile(*record);
        let fit = |source, quantity| {
            profile
                .fits
                .iter()
                .find(|fit| fit.source == source && fit.quantity == quantity)
                .unwrap()
        };
        let side = fit(HeatSource::Cpu, Quantity::Liquid);
        assert!((side.base_rise - 6.0).abs() < 1.0, "{side:?}");
        assert!((side.sensitivity[0] - 4.0).abs() < 1.0, "{side:?}");
        assert!(side.sensitivity[2] < 1.0, "{side:?}");
        let card = fit(HeatSource::Gpu, Quantity::Gpu);
        assert!((card.sensitivity[1] - 5.0).abs() < 1.5, "{card:?}");
        assert!((profile.idle_fraction[&HeatSource::Cpu] - 0.2).abs() < 0.1);
        assert_eq!(profile.modes.len(), 4);
        let last = harness.statuses.last().unwrap();
        assert_eq!(last.state, TuningState::Finished);
        assert_eq!(harness.commands.last(), Some(&FanCommand::Release));
    }

    fn time_in(harness: &Harness, phase: TuningPhase) -> usize {
        harness
            .statuses
            .iter()
            .filter(|status| status.phase == Some(phase))
            .count()
    }

    #[test]
    fn stalled_fans_raise_the_group_minimum_to_where_they_start() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        harness.stall[0] = (20, 22);
        let record = completed(harness.run(LIMIT));
        assert_eq!(
            phases(&harness)[..3],
            [
                TuningPhase::Baseline,
                TuningPhase::MinimumSpeed,
                TuningPhase::IdleMinimum
            ]
        );
        assert_eq!(record.groups[0].stalled_at, Some(20));
        assert_eq!(record.groups[1].stalled_at, None);
        assert_eq!(
            record.idle_min.as_ref().unwrap().speeds,
            vec![25, FIRMWARE_MIN, FIRMWARE_MIN]
        );
        let searched = harness
            .statuses
            .iter()
            .position(|status| status.phase == Some(TuningPhase::IdleMinimum))
            .unwrap();
        for command in &harness.commands[searched..] {
            if let FanCommand::Percent(speeds) = command {
                assert!(speeds[0] >= 25, "{speeds:?}");
            }
        }

        let profile = build_profile(*record);
        let minimums: Vec<u8> = profile
            .groups
            .iter()
            .map(|group| group.min_percent)
            .collect();
        assert_eq!(minimums, vec![25, FIRMWARE_MIN, FIRMWARE_MIN]);
        assert_eq!(profile.groups[0].stalls_at, Some(20));
        for plan in &profile.modes {
            match &plan.groups[0] {
                GroupSetting::Curve { points, .. } => {
                    assert!(!points.is_empty());
                    assert!(points.iter().all(|point| point.1 >= 25.0), "{points:?}");
                }
                GroupSetting::Constant { percent } => assert!(*percent >= 25),
                GroupSetting::Untouched => panic!("the radiator group was left untuned"),
            }
        }
    }

    #[test]
    fn a_fan_that_is_dead_at_full_speed_is_not_searched_for() {
        let mut harness = Harness::new(Truth::one_group(), options(false, false));
        harness.dead_fan = Some(0);
        heat_phase_start(&mut harness, TuningPhase::IdleMinimum);
        assert!(time_in(&harness, TuningPhase::MinimumSpeed) <= 2);
        assert_eq!(
            harness.commands.last(),
            Some(&FanCommand::Percent(vec![FIRMWARE_MIN]))
        );
    }

    #[test]
    fn the_search_for_a_running_speed_gives_up_at_half_speed() {
        let mut harness = Harness::new(Truth::one_group(), options(false, false));
        harness.stall[0] = (70, 70);
        heat_phase_start(&mut harness, TuningPhase::IdleMinimum);
        assert!(
            time_in(&harness, TuningPhase::MinimumSpeed)
                <= 14 * (SWEEP_STEP_MAX_SECONDS as usize + 1)
        );
        assert_eq!(
            harness.commands.last(),
            Some(&FanCommand::Percent(vec![50]))
        );
    }

    /// A PC with no liquid reading and a CPU that gives up power to stay
    /// at 68 °C. At full fans it keeps 0.885 of its
    /// load, so the fit's reference heat is that share of the simulator's.
    fn limited() -> Harness {
        let mut harness = Harness::with(Truth::three_groups(), options(false, false), false, true);
        harness.cpu_limit = Some(68.0);
        harness
    }

    const KEPT_AT_FULL_FANS: f32 = 0.885;

    fn cpu_fit(
        profile: &lianli_shared::tuning::CoolingProfile,
    ) -> &lianli_shared::tuning::ThermalFit {
        profile
            .fits
            .iter()
            .find(|fit| fit.source == HeatSource::Cpu && fit.quantity == Quantity::Cpu)
            .expect("a fit of the CPU under its own load")
    }

    /// The simulator's CPU rises 26 degrees over idle at full load and full
    /// fans: 6 in the loop and 20 over it.
    fn assert_cpu_fit_matches_the_simulator(profile: &lianli_shared::tuning::CoolingProfile) {
        let fit = cpu_fit(profile);
        assert!(
            (fit.base_rise - KEPT_AT_FULL_FANS * 26.0).abs() < 1.5,
            "{fit:?}"
        );
        let radiator = KEPT_AT_FULL_FANS * 4.0;
        assert!(
            (fit.sensitivity[0] - radiator).abs() < 0.2 * radiator,
            "{fit:?}"
        );
        assert!(fit.sensitivity[1] < 1.0, "{fit:?}");
        assert!(fit.sensitivity[2] < 0.5, "{fit:?}");
    }

    #[test]
    fn a_cpu_at_its_limit_still_shows_what_each_group_does() {
        let mut harness = limited();
        let record = completed(harness.run(LIMIT));
        let full_load: Vec<&SteadyPoint> = record
            .points
            .iter()
            .filter(|point| point.load_threads.is_none())
            .collect();
        assert_eq!(full_load.len(), 6);
        for point in full_load {
            let cpu = point.values[&Quantity::Cpu];
            assert!((cpu - 68.0).abs() < 0.5, "the CPU sits at its limit: {cpu}");
        }
        assert_cpu_fit_matches_the_simulator(&build_profile(*record));
    }

    #[test]
    fn without_a_liquid_reading_each_group_runs_fast_beside_slow_ones_at_full_load() {
        let mut harness = limited();
        let record = completed(harness.run(LIMIT));
        let plan: Vec<&[u8]> = record
            .points
            .iter()
            .map(|point| &point.speeds[..])
            .collect();
        assert_eq!(
            plan,
            [
                [100, 100, 100],
                [100, 30, 30],
                [30, 100, 30],
                [30, 30, 100],
                [60, 60, 60],
                [30, 30, 30],
            ]
        );
        assert!(record
            .points
            .iter()
            .all(|point| point.load_threads.is_none()));
        // At its limit the CPU answers with watts: the radiator group gives
        // back what the slow speeds cost, the others next to nothing.
        let watts = |index: usize| record.points[index].power_w.unwrap();
        let cost = watts(0) - watts(5);
        assert!(cost > 8.0, "{cost}");
        assert!(
            watts(1) - watts(5) > 0.7 * cost,
            "{} of {cost}",
            watts(1) - watts(5)
        );
        assert!(
            watts(3) - watts(5) < 0.2 * cost,
            "{} of {cost}",
            watts(3) - watts(5)
        );

        let mut unlimited = limited();
        unlimited.cpu_limit = None;
        let profile = build_profile(*completed(unlimited.run(LIMIT)));
        let fit = cpu_fit(&profile);
        assert!((fit.base_rise - 26.0).abs() < 1.5, "{fit:?}");
        assert!((fit.sensitivity[0] - 4.0).abs() < 0.8, "{fit:?}");
        assert!(
            fit.sensitivity[1] < 1.0 && fit.sensitivity[2] < 0.5,
            "{fit:?}"
        );
    }

    #[test]
    fn a_board_sensor_that_overheats_keeps_every_group_off_its_slow_speed_until_one_is_to_blame() {
        let mut harness = limited();
        harness.cpu_limit = None;
        harness.hot_board = Some((2, 30));
        harness.hot_board_needs_full_load = true;
        let mut record = completed(harness.run(LIMIT));
        let loaded = |record: &crate::profile::RunRecord| {
            let plant = crate::profile::plant(&build_profile(record.clone()));
            crate::optimize::best_speeds_at(&plant, (1.0, 0.0), 1.0)
        };
        // It stayed cool with the others slow and the third group fast.
        let third = loaded(&record);
        assert!(third[2] > 30 && third[1] <= 30, "{third:?}");

        record.points.retain(|point| point.speeds != [30, 30, 100]);
        let any = loaded(&record);
        assert!(any.iter().all(|speed| *speed > 30), "{any:?}");
        let plant = crate::profile::plant(&build_profile(*record));
        let lighter = crate::optimize::best_speeds_at(&plant, (0.5, 0.0), 1.0);
        assert!(lighter.iter().any(|speed| *speed <= 30), "{lighter:?}");
    }

    #[test]
    fn the_first_point_is_measured_again_before_every_fan_is_slowed() {
        let mut harness = limited();
        harness.cpu_limit = None;
        harness.room_warming = 3.0;
        let record = completed(harness.run(LIMIT));
        let again = record.reference_repeat.as_ref().expect("a repeat");
        let slow = record.points.last().unwrap();
        assert_eq!(slow.speeds, vec![30, 30, 30]);
        assert!(again.at_s.unwrap() < slow.at_s.unwrap());
        // Three degrees an hour over the half hour between the two readings
        // of the first point. Taken straight after the hottest point of the
        // run instead, the repeat would also carry that point's heat.
        let hours = (again.at_s.unwrap() - record.points[0].at_s.unwrap()) / 3600.0;
        let drift = build_profile(*record).room_drift.expect("a drift");
        assert!((drift - 3.0 * hours).abs() < 0.4, "{drift} over {hours} h");
    }

    #[test]
    fn fan_points_at_half_load_from_an_earlier_version_that_met_the_limit_are_reported() {
        let mut record = *completed(limited().run(LIMIT));
        assert!(finding(&build_profile(record.clone()), "partLoadLimited").is_none());
        for point in &mut record.points[1..5] {
            point.load_threads = Some(CORES / 2);
        }
        let profile = build_profile(record);
        let told = finding(&profile, "partLoadLimited").expect("partLoadLimited");
        assert_eq!(told.ui.params["celsius"], "68");
    }

    #[test]
    fn a_cpu_that_reached_a_limit_at_full_fan_speed_is_not_then_tried_with_every_fan_slow() {
        let mut harness = limited();
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        while harness.conductor.record.points.len() < 2 {
            assert!(harness.tick().is_none());
        }
        assert!(harness.conductor.limit_probe().is_some());
        harness
            .conductor
            .record
            .phase_notes
            .push(PhaseNote::LimitAtFullSpeed {
                source: HeatSource::Cpu,
                sensor: TempSensor::Cpu,
                celsius: 90.5,
            });
        assert_eq!(harness.conductor.limit_probe(), None);
    }

    #[test]
    fn a_pc_with_a_liquid_reading_keeps_its_fan_points_at_full_load() {
        let record =
            completed(Harness::new(Truth::three_groups(), options(false, false)).run(LIMIT));
        assert_eq!(record.points.len(), 5);
        assert!(record
            .points
            .iter()
            .all(|point| point.load_threads.is_none()));
        assert!(record.part_load.is_some());
    }

    #[test]
    fn the_cpu_limit_is_found_on_a_cpu_that_holds_itself_back() {
        let profile = build_profile(*completed(limited().run(LIMIT)));
        assert!(!profile.loop_from_pauses);
        assert_eq!(profile.cpu_side, Some(TempSensor::Cpu));
        let limit = profile.cpu_limit.expect("a limit");
        assert!((limit - 68.0).abs() < 0.5, "{limit}");
    }

    #[test]
    fn no_limit_is_claimed_when_the_cpu_temperature_follows_the_fans() {
        let mut harness = limited();
        harness.cpu_limit = None;
        let profile = build_profile(*completed(harness.run(LIMIT)));
        assert_eq!(profile.cpu_limit, None);
    }

    #[test]
    fn lost_power_is_predicted_at_the_limit() {
        let profile = build_profile(*completed(limited().run(LIMIT)));
        let plant = crate::profile::plant(&profile);
        // The simulator's CPU settles where loop plus die rise meet its limit.
        let kept = |percent: f32| {
            let slow = (4.0 + 0.3) * crate::thermal::feature(percent / 100.0);
            (68.0 - 30.0 - 15.0) / (20.0 + 6.0 + slow)
        };
        let watts = |percent: f32| 40.0 + 110.0 * kept(percent);
        let truth = 100.0 * (watts(100.0) - watts(45.0)) / watts(100.0);
        let prediction = crate::optimize::predict_at(&plant, (1.0, 0.0), &[45, 45, 45]);
        assert!(truth > 7.0, "{truth}");
        assert!(
            (prediction.lost_power_percent - truth).abs() < 3.0,
            "predicted {} against {truth}",
            prediction.lost_power_percent
        );
        assert!((prediction.temps[&TempSensor::Cpu] - 68.0).abs() < 0.5);
        let full = crate::optimize::predict_at(&plant, (1.0, 0.0), &[100, 100, 100]);
        assert!(full.lost_power_percent.abs() < 1.0, "{full:?}");
    }

    #[test]
    fn quiet_runs_slower_than_performance_at_the_limit_and_neither_is_forced_to_full() {
        let profile = build_profile(*completed(limited().run(LIMIT)));
        let limit = profile.cpu_limit.unwrap();
        let radiator_speed_at = |mode: CoolingMode, celsius: f32| {
            let plan = profile.modes.iter().find(|plan| plan.mode == mode).unwrap();
            match &plan.groups[0] {
                GroupSetting::Curve { sensor, points } => {
                    assert_eq!(*sensor, TempSensor::Cpu);
                    lianli_shared::fan::interpolate_curve(points, celsius)
                }
                other => panic!("{other:?}"),
            }
        };
        let quiet = radiator_speed_at(CoolingMode::Quiet, limit);
        let performance = radiator_speed_at(CoolingMode::Performance, limit);
        assert!(quiet + 10.0 <= performance, "{quiet} against {performance}");
        assert!(quiet <= 90.0, "{quiet}");
        for near in [limit - 2.0, limit + 0.5] {
            let there = radiator_speed_at(CoolingMode::Quiet, near);
            // The protection floor may lift a slow curve a little here.
            assert!((there - quiet).abs() < 2.0, "{there} against {quiet}");
        }
        assert_eq!(radiator_speed_at(CoolingMode::Quiet, limit + 5.0), 100.0);
    }

    #[test]
    fn fans_never_run_as_slowly_as_where_a_board_sensor_overheated() {
        let mut harness = limited();
        harness.hot_board = Some((2, 30));
        let record = completed(harness.run(LIMIT));
        let blocked: Vec<&SteadyPoint> =
            record.points.iter().filter(|point| point.blocked).collect();
        let speeds: Vec<&Vec<u8>> = blocked.iter().map(|point| &point.speeds).collect();
        assert_eq!(
            speeds,
            [&vec![100, 30, 30], &vec![30, 100, 30], &vec![30, 30, 30]]
        );
        assert_eq!(blocked[0].extras["MOS"], 104.0);
        let profile = build_profile(*record);
        let plant = crate::profile::plant(&profile);
        let speeds = crate::optimize::best_speeds_at(&plant, (1.0, 0.0), 1.0);
        assert!(speeds[2] > 30, "{speeds:?}");
        assert!(crate::optimize::best_speeds_at(&plant, (0.5, 0.0), 1.0)[2] <= 30);
    }

    #[test]
    fn a_games_cpu_temperature_is_predicted_without_a_loop_reading() {
        let mut harness = Harness::with(Truth::three_groups(), options(false, true), false, true);
        let profile = build_profile(*completed(harness.run(LIMIT)));
        let plant = crate::profile::plant(&profile);
        let gaming = crate::optimize::predict(&plant, Scenario::Gaming, &[100, 100, 100]);
        // The simulator's CPU under graphics load: loop 33, plus 15, plus 5.
        let cpu = gaming.temps[&TempSensor::Cpu];
        assert!((cpu - 53.0).abs() < 2.0, "{cpu}");
    }

    fn swept(record: &crate::profile::RunRecord, group: usize) -> Vec<u8> {
        let mut percents: Vec<u8> = record.groups[group]
            .sweep
            .iter()
            .map(|step| step.pwm_percent)
            .collect();
        percents.sort_unstable();
        percents
    }

    #[test]
    fn a_sweep_step_whose_speed_reading_never_moved_is_left_out() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        harness.stale_rpm = Some((1, 55, 45));
        let record = completed(harness.run(LIMIT));
        assert_eq!(
            swept(&record, 1),
            vec![FIRMWARE_MIN, 25, 35, 45, 65, 75, 85, 100]
        );
        assert_eq!(swept(&record, 0).len(), 9);
    }

    #[test]
    fn the_full_speed_step_is_kept_when_a_fan_tops_out_below_it() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        harness.stale_rpm = Some((1, 100, 85));
        let record = completed(harness.run(LIMIT));
        assert_eq!(swept(&record, 1).last(), Some(&100));
    }

    #[test]
    fn the_first_point_taken_again_keeps_its_board_temperatures() {
        let mut harness = limited();
        harness.hot_board = Some((2, 5));
        let record = completed(harness.run(LIMIT));
        let again = record.reference_repeat.expect("the first point again");
        assert!(again.extras.contains_key("MOS"), "{:?}", again.extras);
    }

    #[test]
    fn a_group_that_only_cools_a_part_is_given_a_curve_to_carry_it() {
        let mut harness = limited();
        harness.hot_board = Some((2, 5));
        let mut record = *completed(harness.run(LIMIT));
        let group = record.groups[2].device_id.clone();
        for point in &mut record.points {
            let warm = if point.speeds[2] < 50 { 60.0 } else { 45.0 };
            point.extras.insert("MOS".into(), warm);
        }
        record.reference_repeat = None;
        let profile = build_profile(record);
        let helped = |help: &&lianli_shared::tuning::PartHelp| help.device_id == group && help.most;
        assert!(
            profile.helps.iter().any(|help| helped(&help)),
            "{:?}",
            profile.helps
        );
        for plan in profile
            .modes
            .iter()
            .filter(|plan| plan.mode != CoolingMode::Full)
        {
            assert!(!plan.also[2].is_empty(), "{:?}", plan.mode);
            assert!(matches!(plan.groups[2], GroupSetting::Curve { .. }));
        }
    }

    #[test]
    fn each_mode_says_how_much_cpu_power_it_gives_up_at_the_limit() {
        let profile = build_profile(*completed(limited().run(LIMIT)));
        let lost = |mode: CoolingMode, scenario: Scenario| {
            profile
                .modes
                .iter()
                .find(|plan| plan.mode == mode)
                .and_then(|plan| plan.predictions.iter().find(|row| row.scenario == scenario))
                .and_then(|row| row.lost_power_percent)
        };
        for mode in CoolingMode::BUILT {
            let given_up = lost(mode, Scenario::CpuHeavy).expect("a figure");
            assert!(
                given_up < 2.0,
                "{mode:?} costs {given_up}% of the CPU's power"
            );
        }
        assert!(lost(CoolingMode::Quiet, Scenario::CpuHeavy).unwrap() > 0.5);
        assert!(lost(CoolingMode::Full, Scenario::CpuHeavy).unwrap().abs() < 1.0);
        assert_eq!(lost(CoolingMode::Quiet, Scenario::Idle), Some(0.0));

        let mut free = limited();
        free.cpu_limit = None;
        let profile = build_profile(*completed(free.run(LIMIT)));
        assert!(profile
            .modes
            .iter()
            .flat_map(|plan| &plan.predictions)
            .all(|row| row.lost_power_percent.is_none()));
    }

    #[test]
    fn a_sensor_too_hot_at_any_fan_speed_bars_no_combination() {
        let mut harness = limited();
        harness.hot_board = Some((2, 100));
        let record = completed(harness.run(LIMIT));
        assert!(record.points.iter().all(|point| !point.blocked));
        assert_eq!(record.board_limits.len(), 1, "{:?}", record.board_limits);
        assert_eq!(record.board_limits[0].speeds, vec![100, 100, 100]);
    }

    #[test]
    fn a_load_point_lasts_five_to_eight_minutes() {
        let mut harness = limited();
        completed(harness.run(LIMIT));
        let mut seconds: BTreeMap<u32, usize> = BTreeMap::new();
        for status in &harness.statuses {
            if status.phase == Some(TuningPhase::CpuHeat) {
                *seconds.entry(status.step).or_default() += 1;
            }
        }
        // Five fan points, the first again, half load, every fan slow.
        assert_eq!(seconds.len(), 8, "{seconds:?}");
        for (step, lasted) in seconds {
            assert!(
                (298..=500).contains(&lasted),
                "point {step} lasted {lasted} s"
            );
        }
    }

    #[test]
    fn the_load_is_never_paused_during_the_cpu_step() {
        let mut harness = limited();
        completed(harness.run(LIMIT));
        assert!(harness
            .statuses
            .iter()
            .filter(|status| status.phase == Some(TuningPhase::CpuHeat))
            .all(|status| status.wants_cpu_load));
        assert!(harness
            .statuses
            .iter()
            .all(|status| status.readings.liquid_c.is_none() && !status.readings.liquid_estimated));
    }

    /// A CPU that reaches 82 °C with every fan at full speed and holds
    /// itself at 85 °C, which no single slowed group takes it to.
    fn just_under_its_limit() -> Harness {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 46.0;
        truth.cpu_side = vec![1.5, 1.5, 1.5];
        let mut harness = Harness::with(truth, options(false, false), false, true);
        harness.cpu_limit = Some(85.0);
        harness
    }

    #[test]
    fn a_cpu_close_to_its_limit_is_tried_with_every_fan_slow_to_find_it() {
        let record = completed(just_under_its_limit().run(LIMIT));
        assert_eq!(record.points.last().unwrap().speeds, vec![30, 30, 30]);
        let limit = build_profile(*record).cpu_limit.expect("a limit");
        assert!((limit - 85.0).abs() < 0.5, "{limit}");
    }

    #[test]
    fn a_limit_just_above_where_curves_reach_full_speed_still_lets_quiet_run_slower() {
        let profile = build_profile(*completed(just_under_its_limit().run(LIMIT)));
        let plant = crate::profile::plant(&profile);
        let quiet = crate::optimize::best_speeds(&plant, Scenario::CpuHeavy, 1.0);
        let performance = crate::optimize::best_speeds(&plant, Scenario::CpuHeavy, 0.1);
        assert!(quiet.iter().all(|speed| *speed <= 60), "{quiet:?}");
        assert!(
            performance
                .iter()
                .zip(&quiet)
                .all(|(fast, slow)| fast > slow),
            "{performance:?} against {quiet:?}"
        );
        let at_quiet = crate::optimize::predict(&plant, Scenario::CpuHeavy, &quiet);
        assert!((at_quiet.temps[&TempSensor::Cpu] - 85.0).abs() < 0.6);
        assert!(at_quiet.lost_power_percent > 1.0, "{at_quiet:?}");
    }

    /// As [`just_under_its_limit`], but nothing holds the CPU back, so with
    /// every fan slow it runs into the 90 °C soft limit.
    fn overheats_with_every_fan_slow(include_pump: bool) -> Harness {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 46.0;
        truth.cpu_side = vec![2.0, 2.0, 2.0];
        let options = TuningOptions {
            include_pump,
            include_card: false,
            enhanced: false,
            ..options(false, false)
        };
        Harness::with_pump(truth, options, false, true)
    }

    #[test]
    fn a_last_point_that_ends_at_a_limit_is_cooled_off_before_what_follows() {
        let record = completed(overheats_with_every_fan_slow(false).run(LIMIT));
        let probe = record.points.last().unwrap();
        assert_eq!(probe.speeds, vec![30, 30, 30]);
        assert!(probe.limit_reached);
        let again = record
            .reference_repeat
            .as_ref()
            .expect("the first point again");
        let first = record.points[0].values[&Quantity::Cpu];
        assert!(
            (again.values[&Quantity::Cpu] - first).abs() < 1.0,
            "{again:?}"
        );
        assert!(record.part_load.is_some());

        let record = completed(overheats_with_every_fan_slow(true).run(LIMIT));
        let pump: Vec<(u8, bool)> = record
            .pump_points
            .iter()
            .filter(|point| !point.idle)
            .map(|point| (point.percent, point.limit_reached))
            .collect();
        assert_eq!(pump, [(50, false), (0, false)]);
    }

    #[test]
    fn a_cpu_at_its_limit_is_predicted_there_whatever_part_load_showed() {
        let mut harness = just_under_its_limit();
        harness.truth.part_load_extra = 4.0;
        let profile = build_profile(*completed(harness.run(LIMIT)));
        let part = profile.part_load.expect("a part-load point");
        assert!(part.rise_share > part.heat_share + 0.05, "{part:?}");
        let limit = profile.cpu_limit.expect("a limit");
        let plant = crate::profile::plant(&profile);
        let slow = crate::optimize::predict_at(&plant, (1.0, 0.0), &[30, 30, 30]);
        assert!(
            (slow.temps[&TempSensor::Cpu] - limit).abs() < 0.3,
            "{slow:?}"
        );
        assert!(slow.lost_power_percent > 3.0, "{slow:?}");
    }

    #[test]
    fn every_fan_slow_at_full_load_is_always_measured_without_a_liquid_reading() {
        let mut cool = limited();
        cool.cpu_limit = None;
        let record = completed(cool.run(LIMIT));
        let last = record.points.last().unwrap();
        assert_eq!(
            (last.speeds.clone(), last.load_threads),
            (vec![30, 30, 30], None)
        );
        assert!(!last.limit_reached);
        assert_eq!(build_profile(*record).cpu_limit, None);
    }

    #[test]
    fn a_warming_room_does_not_pass_for_an_effect_of_the_fans() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        harness.room_warming = 8.0;
        let record = completed(harness.run(LIMIT));
        let repeat = record.reference_repeat.clone().expect("a second reference");
        assert_eq!(repeat.speeds, vec![100, 100, 100]);
        assert_eq!(record.points.len(), 5);
        let profile = build_profile(*record);
        let drift = profile.room_drift.expect("a drift");
        assert!((0.5..3.0).contains(&drift), "{drift}");
        let fit = profile
            .fits
            .iter()
            .find(|fit| fit.source == HeatSource::Cpu && fit.quantity == Quantity::Liquid)
            .unwrap();
        assert!((fit.sensitivity[0] - 4.0).abs() < 0.6, "{fit:?}");
        assert!(fit.sensitivity[1] < 0.6, "{fit:?}");
        assert!(fit.sensitivity[2] < 0.3, "{fit:?}");
    }

    #[test]
    fn a_steady_room_shows_no_drift() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        let profile = build_profile(*completed(harness.run(LIMIT)));
        let drift = profile.room_drift.expect("a drift");
        assert!(drift.abs() < 0.3, "{drift}");
    }

    #[test]
    fn the_cpu_is_measured_once_more_at_half_its_threads() {
        let mut harness = limited();
        harness.cpu_limit = None;
        let record = completed(harness.run(LIMIT));
        let (threads, point) = record.part_load.clone().expect("a part-load point");
        assert_eq!(threads, CORES / 2);
        assert_eq!(point.speeds, vec![100, 100, 100]);
        let watts = point.power_w.unwrap();
        assert!((watts - 95.0).abs() < 2.0, "{watts}");
        let halved = harness
            .statuses
            .iter()
            .filter(|status| status.wants_cpu_load && status.cpu_load_threads == CORES / 2)
            .count();
        assert!(halved >= 298, "{halved}");
        assert_eq!(harness.statuses.last().unwrap().cpu_load_threads, 0);
        let part = build_profile(*record).part_load.expect("part load");
        assert_eq!(part.threads, CORES / 2);
        assert!((part.heat_share - 0.5).abs() < 0.03, "{part:?}");
        assert!((part.rise_share - 0.5).abs() < 0.05, "{part:?}");
    }

    #[test]
    fn a_cpu_hotter_per_watt_at_part_load_is_predicted_so() {
        for has_liquid in [false, true] {
            let mut truth = Truth::three_groups();
            truth.part_load_extra = 4.0;
            let mut harness = Harness::with(truth, options(false, false), has_liquid, true);
            let profile = build_profile(*completed(harness.run(LIMIT)));
            let plant = crate::profile::plant(&profile);
            let half = crate::optimize::predict_at(&plant, (0.5, 0.0), &[100, 100, 100]);
            // Idle at 45, half of full load's 26 degrees, and 4 more.
            let cpu = half.temps[&TempSensor::Cpu];
            assert!((cpu - 62.0).abs() < 1.0, "liquid read: {has_liquid}, {cpu}");
            let full = crate::optimize::predict_at(&plant, (1.0, 0.0), &[100, 100, 100]);
            assert!((full.temps[&TempSensor::Cpu] - 71.0).abs() < 1.0);
        }
    }

    #[test]
    fn finished_run_keeps_releasing() {
        let mut harness = Harness::new(Truth::one_group(), options(false, false));
        completed(harness.run(LIMIT));
        for _ in 0..3 {
            assert!(harness.tick().is_none());
            assert_eq!(harness.commands.last(), Some(&FanCommand::Release));
            assert_eq!(
                harness.statuses.last().unwrap().state,
                TuningState::Finished
            );
        }
    }

    #[test]
    fn gpu_step_dropped_without_gpu_sensor() {
        let mut harness = Harness::with(Truth::one_group(), options(false, true), true, false);
        let record = completed(harness.run(LIMIT));
        assert!(!phases(&harness).contains(&TuningPhase::GpuHeat));
        assert!(!record.gpu_phase_ran);
        assert_eq!(record.points.len(), 3);
    }

    #[test]
    fn runs_on_cpu_temperature_without_liquid() {
        let mut harness = Harness::with(Truth::one_group(), options(false, false), false, false);
        let record = completed(harness.run(LIMIT));
        assert!(record
            .points
            .iter()
            .all(|point| point.values.contains_key(&Quantity::Cpu)));
        assert_eq!(build_profile(*record).cpu_side, Some(TempSensor::Cpu));
    }

    #[test]
    fn sweep_waits_for_lagging_rpm() {
        let mut harness = Harness::new(Truth::one_group(), options(false, false));
        let record = completed(harness.run(LIMIT));
        let sweep = &record.groups[0].sweep;
        assert_eq!(sweep.len(), 9);
        for step in sweep {
            assert_eq!(
                step.rpm,
                vec![u16::from(step.pwm_percent) * 20; 3],
                "{step:?}"
            );
        }
    }

    #[test]
    fn a_fan_still_spinning_up_behind_slow_telemetry_is_waited_for() {
        let mut harness = Harness::new(Truth::one_group(), options(false, false));
        harness.spin_up = Some((40.0, 3));
        let record = completed(harness.run(LIMIT));
        for step in &record.groups[0].sweep {
            let asked = u16::from(step.pwm_percent) * 20;
            assert!(
                step.rpm.iter().all(|rpm| rpm.abs_diff(asked) <= 40),
                "{step:?}"
            );
        }
    }

    #[test]
    fn a_speed_repeated_while_the_radio_is_quiet_is_not_taken_for_a_steady_one() {
        for quiet_from in 0..20 {
            let mut harness = Harness::new(Truth::one_group(), options(false, false));
            harness.spin_up = Some((40.0, 1));
            harness.radio_quiet = Some((quiet_from, 20, 13));
            let record = completed(harness.run(LIMIT));
            let sweep = &record.groups[0].sweep;
            assert_eq!(sweep.len(), 9, "quiet from {quiet_from}");
            for step in sweep {
                let asked = u16::from(step.pwm_percent) * 20;
                assert!(
                    step.rpm.iter().all(|rpm| rpm.abs_diff(asked) <= 40),
                    "quiet from {quiet_from}: {step:?}"
                );
            }
        }
    }

    #[test]
    fn microphone_levels_are_recorded_per_step() {
        let mut harness = Harness::new(Truth::one_group(), options(true, false));
        let record = completed(harness.run(LIMIT));
        assert!(record.mic_rejected.is_none());
        assert!((record.floor_db.unwrap() + 50.0).abs() < 0.2);
        let levels = &record.groups[0].levels_db;
        assert!(levels.iter().all(Option::is_some), "{levels:?}");
        assert!(levels.last().unwrap().unwrap() > levels[0].unwrap() + 6.0);
    }

    #[test]
    fn mic_rejected_when_levels_do_not_differ() {
        let mut harness = Harness::new(Truth::one_group(), options(true, false));
        harness.mic = Mic::Flat;
        let record = completed(harness.run(LIMIT));
        assert_eq!(record.mic_rejected, Some(MicRejection::NoDifference));
        assert!(record.groups[0].levels_db.iter().all(Option::is_none));
    }

    #[test]
    fn silent_microphone_is_given_up_on_once() {
        let mut harness = Harness::new(Truth::one_group(), options(true, false));
        harness.mic = Mic::Silent;
        let record = completed(harness.run(LIMIT));
        assert_eq!(record.mic_rejected, Some(MicRejection::Unavailable));
        let asked: std::collections::BTreeSet<u32> = harness
            .statuses
            .iter()
            .filter_map(|status| status.listen.as_ref().map(|listen| listen.step_id))
            .collect();
        assert_eq!(asked.len(), 1);
    }

    #[test]
    fn noisy_listen_step_retries_twice_then_moves_on() {
        let mut harness = Harness::new(Truth::one_group(), options(true, false));
        harness.mic = Mic::Noisy;
        let record = completed(harness.run(LIMIT));
        let asked: std::collections::BTreeSet<u32> = harness
            .statuses
            .iter()
            .filter_map(|status| status.listen.as_ref().map(|listen| listen.step_id))
            .collect();
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert_eq!(record.mic_rejected, Some(MicRejection::TooNoisy));
    }

    #[test]
    fn soft_limit_pauses_load_and_recovers() {
        let mut truth = Truth::three_groups();
        truth.cpu_base = 12.0;
        truth.cpu_side = vec![8.0, 0.3, 0.0];
        let mut harness = Harness::new(truth, options(false, false));
        let record = completed(harness.run(LIMIT));
        let limited: Vec<_> = record
            .points
            .iter()
            .filter(|point| point.limit_reached)
            .collect();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].speeds, vec![30, 100, 100]);
        assert_eq!(record.points.len(), 5);
        let recovery = harness
            .statuses
            .iter()
            .zip(&harness.commands)
            .filter(|(status, command)| {
                status.phase == Some(TuningPhase::CpuHeat) && **command == FanCommand::Full
            })
            .collect::<Vec<_>>();
        assert!(!recovery.is_empty());
        assert!(recovery.iter().all(|(status, _)| !status.wants_cpu_load));
        assert!(recovery
            .iter()
            .all(|(status, _)| status.readings.liquid_c.unwrap() > 42.9));
    }

    #[test]
    fn soft_limit_at_full_speed_ends_phase() {
        let mut truth = Truth::three_groups();
        truth.cpu_base = 20.0;
        let mut harness = Harness::new(truth, options(false, false));
        let record = completed(harness.run(LIMIT));
        assert!(record.phase_notes.iter().any(|note| matches!(
            note,
            PhaseNote::LimitAtFullSpeed {
                source: HeatSource::Cpu,
                sensor: TempSensor::Liquid,
                ..
            }
        )));
        assert!(record.points.is_empty());
    }

    #[test]
    fn cpu_probe_halves_the_load() {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 53.0;
        let mut harness = Harness::new(truth, options(false, false));
        let record = completed(harness.run(LIMIT));
        assert!(record
            .phase_notes
            .iter()
            .any(|note| matches!(note, PhaseNote::CpuHalved { .. })));
        assert_eq!(record.cpu_load_threads, CORES / 2);
        assert_eq!(record.points.len(), 5);
        assert!(harness
            .statuses
            .iter()
            .any(|status| status.cpu_load_threads == CORES / 2));
    }

    #[test]
    fn cpu_probe_skips_when_half_load_is_still_hot() {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 56.0;
        truth.gap_ignores_threads = true;
        let mut harness = Harness::new(truth, options(false, false));
        let record = completed(harness.run(LIMIT));
        let notes = &record.phase_notes;
        assert!(notes
            .iter()
            .any(|note| matches!(note, PhaseNote::CpuHalved { .. })));
        assert!(notes
            .iter()
            .any(|note| matches!(note, PhaseNote::CpuSkipped { .. })));
        assert!(record.points.is_empty());
    }

    #[test]
    fn hard_limit_aborts() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        harness.liquid_override = Some(53.0);
        assert_abort(&mut harness, AbortReason::HardLimit(TempSensor::Liquid));
    }

    #[test]
    fn sensor_lost_after_5s() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        let now = harness.now;
        harness.sensor_gap = Some((TempSensor::Liquid, now + 5.0, now + 8.0));
        for _ in 0..30 {
            assert!(harness.tick().is_none(), "a 3 s gap must not abort");
        }
        let now = harness.now;
        harness.sensor_gap = Some((TempSensor::Liquid, now, now + 600.0));
        assert_abort(&mut harness, AbortReason::SensorLost(TempSensor::Liquid));
    }

    /// Seconds from `from` until the run began to cool down.
    fn gave_up_after(harness: &Harness, from: f64) -> f64 {
        let cooling = harness.statuses.iter().rev();
        let cooling = cooling.take_while(|status| status.phase == Some(TuningPhase::Cooldown));
        harness.now - cooling.count() as f64 - from
    }

    #[test]
    fn a_short_gap_in_the_graphics_cards_reading_does_not_end_a_cpu_step() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        let now = harness.now;
        harness.sensor_gap = Some((TempSensor::Gpu, now + 30.0, now + 42.0));
        completed(harness.run(LIMIT));
    }

    #[test]
    fn a_long_gap_in_the_graphics_cards_reading_still_ends_a_cpu_step() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        let now = harness.now;
        harness.sensor_gap = Some((TempSensor::Gpu, now + 30.0, now + 600.0));
        assert_abort(&mut harness, AbortReason::SensorLost(TempSensor::Gpu));
        let gave_up = gave_up_after(&harness, now);
        assert!(gave_up < 30.0 + 31.0 + 2.0, "{gave_up}");
    }

    #[test]
    fn the_graphics_cards_reading_may_not_go_missing_while_it_is_the_one_under_load() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, true));
        heat_phase_start(&mut harness, TuningPhase::GpuHeat);
        while !harness.statuses.last().unwrap().prompt.is_none() {
            assert!(harness.tick().is_none());
        }
        let now = harness.now;
        harness.sensor_gap = Some((TempSensor::Gpu, now + 5.0, now + 17.0));
        assert_abort(&mut harness, AbortReason::SensorLost(TempSensor::Gpu));
    }

    #[test]
    fn sensor_loss_aborts_while_fans_are_at_minimum() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::Sweep);
        let now = harness.now;
        harness.sensor_gap = Some((TempSensor::Cpu, now, now + 600.0));
        assert_abort(&mut harness, AbortReason::SensorLost(TempSensor::Cpu));
        let gave_up = gave_up_after(&harness, now);
        assert!(gave_up < 20.0, "{gave_up}");

        let mut idle = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut idle, TuningPhase::IdleMinimum);
        let now = idle.now;
        idle.sensor_gap = Some((TempSensor::Liquid, now, now + 600.0));
        assert_abort(&mut idle, AbortReason::SensorLost(TempSensor::Liquid));
        let gave_up = gave_up_after(&idle, now);
        assert!(gave_up < 20.0, "{gave_up}");
    }

    #[test]
    fn sensor_gaps_do_not_abort_while_fans_are_at_full_speed() {
        let mut harness = Harness::new(Truth::one_group(), options(false, false));
        harness.sensor_gap = Some((TempSensor::Liquid, 10.0, 40.0));
        for _ in 0..60 {
            assert!(harness.tick().is_none());
        }
    }

    #[test]
    fn app_silent_after_10s() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        harness.app_silent_from = Some(harness.now + 3.0);
        for _ in 0..10 {
            assert!(harness.tick().is_none());
        }
        assert_abort(&mut harness, AbortReason::AppSilent);
    }

    #[test]
    fn device_lost_after_5s() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::Sweep);
        let now = harness.now;
        harness.group_gap = Some((1, now + 1.0, now + 3.0));
        for _ in 0..20 {
            assert!(harness.tick().is_none(), "a 2 s gap must not abort");
        }
        let now = harness.now;
        harness.group_gap = Some((1, now, now + 600.0));
        assert_abort(&mut harness, AbortReason::DeviceLost);
    }

    #[test]
    fn cancel_aborts() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        harness.cancel_at = Some(harness.now + 30.0);
        assert_abort(&mut harness, AbortReason::Cancelled);
    }

    #[test]
    fn a_cancelled_run_counts_down_its_cooldown_not_the_rest_of_the_run() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        harness.cancel_at = Some(6.0);
        assert!(matches!(
            harness.run(LIMIT),
            Outcome::Aborted(AbortReason::Cancelled)
        ));
        let stopping: Vec<u32> = harness
            .statuses
            .iter()
            .filter(|status| status.state == TuningState::Running && status.error.is_some())
            .map(|status| status.eta_seconds.expect("time left"))
            .collect();
        assert!(stopping.len() >= COOL_HOLD_SECONDS as usize);
        let longest = COOLDOWN_MAX_SECONDS as u32;
        assert!(stopping.iter().all(|left| *left <= longest), "{stopping:?}");
        assert!(stopping.last().is_some_and(|left| *left <= 2));
    }

    #[test]
    fn resume_from_sleep_aborts() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::Sweep);
        harness.resume_at = Some(harness.now + 2.0);
        assert_abort(&mut harness, AbortReason::Resumed);
    }

    #[test]
    fn timeout_aborts() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, true));
        harness.start_gpu_after_s = None;
        heat_phase_start(&mut harness, TuningPhase::GpuHeat);
        harness.now += crate::limits::RUN_TIMEOUT_SECONDS;
        assert_abort(&mut harness, AbortReason::Timeout);
    }

    #[test]
    fn gpu_phase_waits_for_load_and_can_be_skipped() {
        let mut harness = Harness::new(Truth::one_group(), options(false, true));
        harness.start_gpu_after_s = Some(40.0);
        heat_phase_start(&mut harness, TuningPhase::GpuHeat);
        let entered = harness.now;
        while harness.statuses.last().unwrap().prompt == Some(TuningPrompt::StartGpuLoad) {
            assert!(harness.tick().is_none());
        }
        assert!(
            harness.now - entered >= 40.0 + 30.0,
            "{}",
            harness.now - entered
        );
        let record = completed(harness.run(LIMIT));
        assert!(record.gpu_phase_ran);

        let mut skipped = Harness::new(Truth::one_group(), options(false, true));
        skipped.skip_gpu = true;
        let record = completed(skipped.run(LIMIT));
        assert!(record.phase_notes.contains(&PhaseNote::GpuSkipped));
        assert!(!record.gpu_phase_ran);
    }

    #[test]
    fn gpu_load_dropping_pauses_then_restarts_the_point() {
        let mut harness = Harness::new(Truth::one_group(), options(false, true));
        heat_phase_start(&mut harness, TuningPhase::GpuHeat);
        while harness.statuses.last().unwrap().prompt.is_some() {
            assert!(harness.tick().is_none());
        }
        let now = harness.now;
        harness.gpu_idle_window = Some((now + 20.0, now + 80.0));
        let mut prompted = false;
        while harness.now < now + 120.0 {
            assert!(harness.tick().is_none());
            let status = harness.statuses.last().unwrap();
            if status.prompt == Some(TuningPrompt::ResumeGpuLoad) {
                prompted = true;
                assert_eq!(harness.commands.last(), Some(&FanCommand::Full));
            }
        }
        assert!(prompted);
        let record = completed(harness.run(LIMIT));
        assert_eq!(
            record
                .points
                .iter()
                .filter(|point| point.source == Some(HeatSource::Gpu))
                .count(),
            3
        );
    }

    #[test]
    fn gpu_point_repeats_once_on_power_drift() {
        let mut harness = Harness::new(Truth::one_group(), options(false, true));
        heat_phase_start(&mut harness, TuningPhase::GpuHeat);
        while harness.statuses.last().unwrap().step < 2
            || harness.statuses.last().unwrap().prompt.is_some()
        {
            assert!(harness.tick().is_none());
        }
        let first_gpu_step = harness.statuses.last().unwrap().step;
        while harness.statuses.last().unwrap().step == first_gpu_step {
            assert!(harness.tick().is_none());
        }
        harness.gpu_power_dip = Some((harness.now, harness.now + 5000.0));
        let record = completed(harness.run(LIMIT));
        assert!(record.phase_notes.contains(&PhaseNote::GpuUnsteady));
        let gpu: Vec<_> = record
            .points
            .iter()
            .filter(|point| point.source == Some(HeatSource::Gpu))
            .collect();
        assert_eq!(gpu.len(), 3);
        assert!(!gpu[0].low_confidence);
        assert!(gpu[1].low_confidence);
    }

    /// A PC with no liquid reading, whose CPU never reaches a limit.
    fn unlimited() -> Harness {
        Harness::with(Truth::three_groups(), options(false, true), false, true)
    }

    fn ticks_in(harness: &Harness, phase: TuningPhase) -> Vec<usize> {
        (0..harness.statuses.len())
            .filter(|tick| harness.statuses[*tick].phase == Some(phase))
            .collect()
    }

    #[test]
    fn the_burst_step_switches_the_load_with_the_fans_held() {
        let mut harness = unlimited();
        let record = completed(harness.run(LIMIT));
        let burst = ticks_in(&harness, TuningPhase::Burst);
        assert_eq!(burst.len(), 580);
        assert!(burst
            .iter()
            .all(|tick| harness.commands[*tick] == FanCommand::Percent(vec![60, 60, 60])));

        let asked = |second: usize| {
            let status = &harness.statuses[burst[second]];
            (status.wants_cpu_load, status.cpu_load_threads)
        };
        let every_thread = harness.statuses[burst[0] - 1].cpu_load_threads;
        assert!(!asked(30).0);
        assert_eq!(asked(62), (true, every_thread));
        assert!(!asked(67).0);
        assert_eq!(asked(190), (true, every_thread));
        assert!(!asked(210).0);
        assert_eq!(asked(345), (true, CORES / 4));
        assert!(!asked(355).0);
        assert_eq!(asked(500), (true, every_thread));

        let seen = phases(&harness);
        let at = |phase| seen.iter().position(|seen| *seen == phase).unwrap();
        assert!(at(TuningPhase::CpuHeat) < at(TuningPhase::Burst));
        assert!(at(TuningPhase::Burst) < at(TuningPhase::GpuHeat));

        let trace = record.burst.as_ref().expect("a burst trace");
        assert_eq!(trace.samples.len(), 580);
        let count = |part| {
            trace
                .samples
                .iter()
                .filter(|sample| sample.part == part)
                .count()
        };
        assert_eq!(count(BurstPart::Idle), 60);
        assert_eq!(count(BurstPart::ShortBursts), 120);
        assert_eq!(count(BurstPart::LongBursts), 160);
        assert_eq!(count(BurstPart::FewCores), 120);
        assert_eq!(count(BurstPart::Sustained), 120);
        let short: Vec<f32> = trace
            .samples
            .iter()
            .filter(|sample| sample.part == BurstPart::ShortBursts)
            .map(|sample| sample.cpu_c)
            .collect();
        let swing = short.iter().copied().fold(f32::MIN, f32::max)
            - short.iter().copied().fold(f32::MAX, f32::min);
        assert!(swing > 15.0, "the reading only moved {swing} °C");
        assert_eq!(trace.samples[500].cpu_w, Some(150.0));
        assert_eq!(build_profile(*record).burst.unwrap().samples.len(), 580);
    }

    #[test]
    fn a_run_with_a_burst_trace_tunes_each_modes_response_on_it() {
        let mut harness = unlimited();
        let profile = build_profile(*completed(harness.run(LIMIT)));
        let figures = |wanted: CoolingMode| {
            let plan = profile.modes.iter().find(|plan| plan.mode == wanted);
            let plan = plan.expect("every mode is planned");
            assert_eq!(plan.response.is_some(), wanted != CoolingMode::Full);
            plan.response_figures
        };
        assert_eq!(figures(CoolingMode::Full), None);
        let quiet = figures(CoolingMode::Quiet).expect("figures for Quiet");
        let performance = figures(CoolingMode::Performance).expect("figures for Performance");
        assert!(
            quiet.tuned && performance.tuned,
            "{quiet:?} {performance:?}"
        );
        // Each against its own curve: Performance's hardly moves on this PC, so
        // the two modes cannot be set against each other.
        for figures in [quiet, performance] {
            assert!(figures.changes * 4 < figures.before_changes, "{figures:?}");
        }
    }

    fn part(part: TuningPart) -> TuningOptions {
        TuningOptions {
            part,
            ..options(false, true)
        }
    }

    fn fans_part() -> Box<crate::profile::RunRecord> {
        let mut harness = Harness::with(
            Truth::three_groups(),
            part(TuningPart::FansCpu),
            false,
            true,
        );
        let record = completed(harness.run(LIMIT));
        assert!(!phases(&harness).contains(&TuningPhase::GpuHeat));
        assert!(record.burst.is_some());
        record
    }

    #[test]
    fn a_game_part_runs_only_the_graphics_step_from_stored_minimums() {
        let seed = GameSeed {
            group_min: vec![14, 37, 11],
        };
        let mut harness = Harness::game(Truth::three_groups(), part(TuningPart::Game), seed);
        let record = completed(harness.run(LIMIT));
        assert_eq!(
            phases(&harness),
            [
                TuningPhase::Baseline,
                TuningPhase::GpuHeat,
                TuningPhase::Soak,
                TuningPhase::Settle,
                TuningPhase::Cooldown
            ]
        );
        // The first two are the ones that load the PC the hardest.
        let kinds: Vec<ExtraKind> = record.extra_points.iter().map(|extra| extra.kind).collect();
        assert_eq!(kinds, [ExtraKind::GameWithCpu, ExtraKind::Soak]);
        let with_cpu = &record.extra_points[0].point;
        assert_eq!(with_cpu.load_threads, Some(CORES / 2));
        assert_eq!(with_cpu.speeds, [60, 60, 60]);
        assert!(!with_cpu.limit_reached);
        let loaded = |phase| {
            ticks_in(&harness, phase)
                .into_iter()
                .filter(|tick| harness.statuses[*tick].wants_cpu_load)
                .count()
        };
        assert!(loaded(TuningPhase::GpuHeat) >= 90);
        assert_eq!(loaded(TuningPhase::Soak) + loaded(TuningPhase::Settle), 0);
        let soak = ticks_in(&harness, TuningPhase::Soak).len();
        assert!((895..=905).contains(&soak), "{soak}");
        let settle = ticks_in(&harness, TuningPhase::Settle).len();
        assert!((300..=310).contains(&settle), "{settle}");
        assert!(record.gpu_phase_ran);
        assert!(record
            .points
            .iter()
            .all(|point| point.source == Some(HeatSource::Gpu)));
        for command in &harness.commands {
            if let FanCommand::Percent(speeds) = command {
                assert!(speeds[1] >= 37, "{speeds:?}");
            }
        }
        let last = harness.statuses.last().unwrap();
        assert!(last.step <= last.step_count, "{last:?}");
    }

    fn extras_of(record: &crate::profile::RunRecord, kind: ExtraKind) -> Vec<&SteadyPoint> {
        record
            .extra_points
            .iter()
            .filter(|extra| extra.kind == kind)
            .map(|extra| &extra.point)
            .collect()
    }

    #[test]
    fn the_fans_part_measures_light_and_medium_load_and_ends_each_where_it_began() {
        let mut harness = Harness::fans_part(Truth::three_groups(), part(TuningPart::FansCpu), &[]);
        let record = completed(harness.run(LIMIT));
        for (kind, threads) in [
            (ExtraKind::MediumLoad, CORES / 4),
            (ExtraKind::LightLoad, CORES / 8),
        ] {
            let points = extras_of(&record, kind);
            let speeds: Vec<u8> = points.iter().map(|point| point.speeds[0]).collect();
            assert_eq!(&speeds[..3], [100, 60, 30]);
            assert_eq!(speeds.last(), Some(&100));
            let slowest = speeds.contains(&FIRMWARE_MIN);
            assert_eq!(slowest, kind == ExtraKind::LightLoad, "{speeds:?}");
            assert!(points
                .iter()
                .all(|point| point.load_threads == Some(threads) && point.power_w.is_some()));
            let cpu = |index: usize| points[index].values[&Quantity::Cpu];
            assert!(
                cpu(2) > cpu(0) + 0.5,
                "slow fans read no warmer: {} against {}",
                cpu(2),
                cpu(0)
            );
        }
        assert!(extras_of(&record, ExtraKind::IntakeFast).is_empty());

        // The recording of how heat leaves: no load, fans held.
        let settle = ticks_in(&harness, TuningPhase::Settle);
        assert_eq!(settle.len(), 300);
        assert!(settle.iter().all(|tick| {
            !harness.statuses[*tick].wants_cpu_load
                && harness.commands[*tick] == FanCommand::Percent(vec![60; 3])
        }));
        let last = harness.statuses.last().unwrap();
        assert_eq!(last.step, last.step_count);
    }

    #[test]
    fn the_airflow_pair_runs_only_where_several_groups_blow_each_way() {
        let (intake, exhaust) = (Some(FanRole::Intake), Some(FanRole::Exhaust));
        let run = |roles: &[Option<FanRole>]| {
            let options = part(TuningPart::FansCpu);
            let truth = Truth {
                cpu_side: vec![2.0; roles.len()],
                gpu_side: vec![1.0; roles.len()],
                gpu_temp: vec![1.0; roles.len()],
                gpu_fan: vec![1.0; roles.len()],
                ..Truth::three_groups()
            };
            let mut harness = Harness::fans_part(truth, options, roles);
            completed(harness.run(LIMIT))
        };
        let known = run(&[exhaust, intake, exhaust, intake]);
        let speeds = |kind| extras_of(&known, kind)[0].speeds.clone();
        assert_eq!(speeds(ExtraKind::IntakeFast), [30, 100, 30, 100]);
        assert_eq!(speeds(ExtraKind::ExhaustFast), [100, 30, 100, 30]);
        // One exhaust fast beside slow intakes is a fan point already.
        let single = run(&[intake, exhaust, intake]);
        assert!(extras_of(&single, ExtraKind::IntakeFast).is_empty());
    }

    #[test]
    fn a_room_that_warms_during_a_lighter_load_does_not_pass_for_slow_fans() {
        let loads = |warming: f32| {
            let options = part(TuningPart::FansCpu);
            let mut harness = Harness::fans_part(Truth::three_groups(), options, &[]);
            harness.room_warming = warming;
            build_profile(*completed(harness.run(LIMIT))).loads
        };
        let slowing_costs = |loads: &[lianli_shared::tuning::MeasuredLoad]| -> Vec<f32> {
            let each = loads.iter();
            each.map(|load| {
                assert!(load.steps[1..].iter().all(|step| step.speeds[0] < 100));
                load.steps[2].cpu_c - load.steps[0].cpu_c
            })
            .collect()
        };
        let (steady, warming) = (slowing_costs(&loads(0.0)), slowing_costs(&loads(5.0)));
        assert_eq!(steady.len(), 2);
        for (steady, warming) in steady.iter().zip(&warming) {
            assert!((steady - warming).abs() < 0.3, "{steady} against {warming}");
        }
    }

    #[test]
    fn a_group_that_cannot_run_fast_alone_is_measured_slow_alone() {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 46.0;
        // Only with the first group fast does this PC stay under its soft limit.
        truth.cpu_side = vec![6.0, 0.5, 0.5];
        let mut harness = Harness::with(truth, options(false, false), false, true);
        let record = completed(harness.run(LIMIT));
        let points: Vec<(&[u8], bool)> = record
            .points
            .iter()
            .map(|point| (&point.speeds[..], point.limit_reached))
            .collect();
        assert_eq!(
            points[1..],
            [
                (&[100, 30, 30][..], false),
                (&[30, 100, 30][..], true),
                (&[100, 30, 100][..], false),
                (&[30, 30, 100][..], true),
                (&[100, 100, 30][..], false),
                (&[60, 60, 60][..], false),
            ]
        );
        let last = harness.statuses.last().unwrap();
        assert!(last.step <= last.step_count, "{last:?}");
    }

    #[test]
    fn two_groups_that_both_overheat_are_each_tried_once() {
        let mut truth = Truth::three_groups();
        for list in [
            &mut truth.cpu_side,
            &mut truth.gpu_side,
            &mut truth.gpu_temp,
            &mut truth.gpu_fan,
        ] {
            list.truncate(2);
        }
        truth.cpu_gap = 46.0;
        truth.cpu_side = vec![6.0, 6.0];
        let mut harness = Harness::with(truth, options(false, false), false, true);
        let record = completed(harness.run(LIMIT));
        let speeds: Vec<&[u8]> = record
            .points
            .iter()
            .map(|point| &point.speeds[..])
            .collect();
        assert_eq!(speeds, [&[100, 100][..], &[100, 30], &[30, 100], &[60, 60]]);
        assert!(record.points[1].limit_reached && record.points[2].limit_reached);
    }

    #[test]
    fn one_group_that_overheats_at_the_middle_speed_is_not_tried_slower() {
        let mut truth = Truth::one_group();
        truth.cpu_gap = 46.0;
        truth.cpu_side = vec![20.0];
        let mut harness = Harness::with(truth, options(false, false), false, true);
        let record = completed(harness.run(LIMIT));
        let speeds: Vec<&[u8]> = record
            .points
            .iter()
            .map(|point| &point.speeds[..])
            .collect();
        assert_eq!(speeds, [[100], [60]]);
        assert!(record.points[1].limit_reached);
    }

    #[test]
    fn a_pump_part_that_is_too_hot_at_full_load_goes_on_with_half_of_it() {
        let mut truth = Truth::three_groups();
        truth.cpu_gap = 60.0;
        truth.cpu_side = vec![3.0, 0.3, 0.0];
        let options = TuningOptions {
            part: TuningPart::Pump,
            include_pump: true,
            ..options(false, false)
        };
        let seed = GameSeed {
            group_min: vec![11; 3],
        };
        let mut harness = Harness::pump_part(truth, options, seed);
        let record = completed(harness.run(LIMIT));
        assert_eq!(record.cpu_load_threads, CORES / 2);
        let slowed = record.pump_points.iter().filter(|point| !point.idle);
        assert_eq!(slowed.count(), 2);
    }

    #[test]
    fn a_ladder_point_at_a_limit_skips_slower_speeds_at_that_load() {
        let mut harness = Harness::fans_part(Truth::three_groups(), part(TuningPart::FansCpu), &[]);
        while extras_of(&harness.conductor.record, ExtraKind::MediumLoad).len() < 2 {
            assert!(harness.tick().is_none());
        }
        for _ in 0..5 {
            assert!(harness.tick().is_none());
        }
        // A quarter of the load sits 20 °C over the liquid: 91 °C, past the soft limit only.
        harness.liquid_override = Some(71.0);
        while extras_of(&harness.conductor.record, ExtraKind::MediumLoad).len() < 3 {
            assert!(harness.tick().is_none());
        }
        assert_eq!(harness.commands.last(), Some(&FanCommand::Full));
        harness.liquid_override = None;
        let record = completed(harness.run(LIMIT));
        let medium = extras_of(&record, ExtraKind::MediumLoad);
        assert_eq!(medium.len(), 3, "the minimum speed was still tried");
        assert!(medium[2].limit_reached);
        assert_eq!(extras_of(&record, ExtraKind::LightLoad).len(), 5);
    }

    #[test]
    fn extra_points_do_not_change_the_fits() {
        let record = fans_part();
        assert!(!record.extra_points.is_empty());
        let mut without = record.clone();
        without.extra_points.clear();
        assert_eq!(build_profile(*record).fits, build_profile(*without).fits);
    }

    fn listened(mic: Mic) -> Box<crate::profile::RunRecord> {
        let options = TuningOptions {
            use_microphone: true,
            ..part(TuningPart::FansCpu)
        };
        let mut harness = Harness::fans_part(Truth::three_groups(), options, &[]);
        harness.mic = mic;
        completed(harness.run(LIMIT))
    }

    #[test]
    fn the_whole_test_is_listened_to_when_the_microphone_is_on() {
        let record = listened(Mic::Good);
        let heard = |phase| {
            record
                .sounds
                .iter()
                .filter(|sound| sound.phase == phase)
                .count()
        };
        assert!(heard(TuningPhase::Sweep) >= 20);
        assert!(heard(TuningPhase::CpuHeat) >= 100);
        assert!(heard(TuningPhase::Burst) >= 40);
        assert!(heard(TuningPhase::Settle) >= 20);
        assert!(record.sounds.len() <= MAX_SOUNDS);
        let usable = record.sounds.iter().filter(|sound| sound.usable);
        assert!(usable.clone().count() * 3 > record.sounds.len() * 2);
        let slowest = usable
            .clone()
            .filter(|sound| sound.speeds == [FIRMWARE_MIN; 3])
            .map(|sound| sound.level_db)
            .fold(f32::MIN, f32::max);
        let fastest = usable
            .filter(|sound| sound.speeds == [100; 3] && sound.phase == TuningPhase::CpuHeat)
            .map(|sound| sound.level_db)
            .fold(f32::MIN, f32::max);
        assert!(fastest > slowest + 6.0, "{fastest} against {slowest}");
    }

    #[test]
    fn a_microphone_that_never_answers_changes_neither_the_length_nor_the_points() {
        let silent = listened(Mic::Silent);
        assert!(silent.sounds.is_empty());
        let without = fans_part();
        assert_eq!(silent.points.len(), without.points.len());
        assert_eq!(silent.extra_points.len(), without.extra_points.len());
        assert!(without.sounds.is_empty());
    }

    #[test]
    fn a_cancelled_soak_sends_the_fans_to_full() {
        let seed = GameSeed {
            group_min: vec![FIRMWARE_MIN; 3],
        };
        let mut harness = Harness::game(Truth::three_groups(), part(TuningPart::Game), seed);
        heat_phase_start(&mut harness, TuningPhase::Soak);
        harness.cancel_at = Some(harness.now + 60.0);
        assert_abort(&mut harness, AbortReason::Cancelled);
    }

    #[test]
    fn a_game_that_is_never_started_ends_the_part_without_a_soak() {
        let seed = GameSeed {
            group_min: vec![FIRMWARE_MIN; 3],
        };
        let mut harness = Harness::game(Truth::three_groups(), part(TuningPart::Game), seed);
        harness.skip_gpu = true;
        let record = completed(harness.run(LIMIT));
        assert!(record.extra_points.is_empty());
        assert!(!phases(&harness).contains(&TuningPhase::Soak));
    }

    #[test]
    fn a_game_part_needs_the_minimums_of_a_fans_part_and_the_cards_load() {
        let start = |sources: Vec<TempSensor>, include_gpu, seed| {
            let group = GroupInfo {
                device_id: "wireless:00".into(),
                name: "Group".into(),
                fan_count: 3,
                firmware_min_percent: 11,
                role: None,
            };
            let source = lianli_shared::sensors::SensorSource::CpuUsage;
            let available = Available {
                sources: sources
                    .into_iter()
                    .map(|sensor| (sensor, source.clone()))
                    .collect(),
                gpu_fan: true,
                aio_header_fans: false,
                pump: None,
                card: None,
                logical_cores: 16,
                heard: false,
            };
            let options = TuningOptions {
                include_gpu,
                ..part(TuningPart::Game)
            };
            Conductor::new(1, 0, vec![group], available, options, seed).err()
        };
        let both = || vec![TempSensor::Cpu, TempSensor::Gpu];
        let seed = |minimums: &[u8]| {
            Some(GameSeed {
                group_min: minimums.to_vec(),
            })
        };
        assert_eq!(start(both(), true, seed(&[11])), None);
        assert_eq!(start(both(), true, None), Some(PreflightError::NoFansPart));
        assert_eq!(
            start(both(), true, seed(&[11, 11])),
            Some(PreflightError::NoFansPart)
        );
        for (sources, include_gpu) in [(vec![TempSensor::Cpu], true), (both(), false)] {
            assert_eq!(
                start(sources, include_gpu, seed(&[11])),
                Some(PreflightError::NoGraphicsReading)
            );
        }
    }

    #[test]
    fn the_two_parts_merged_give_the_fits_one_run_gives_even_in_a_warmer_room() {
        let fans_cpu = fans_part();
        let mut truth = Truth::three_groups();
        let seed = crate::profile::game_seed(&fans_cpu);
        assert_eq!(seed.group_min, [FIRMWARE_MIN; 3]);
        let mut game = Harness::game(truth.clone(), part(TuningPart::Game), seed);
        game.room_offset = 4.0;
        let game = completed(game.run(LIMIT));
        let merged = crate::profile::merge_game(&fans_cpu, &game).expect("the same fans");

        truth.part_load_extra = 0.0;
        let mut whole = Harness::with(truth, part(TuningPart::Whole), false, true);
        let whole = build_profile(*completed(whole.run(LIMIT)));
        let merged = build_profile(merged);

        assert_eq!(merged.fits.len(), whole.fits.len());
        for (ours, theirs) in merged.fits.iter().zip(&whole.fits) {
            assert_eq!(
                (ours.source, ours.quantity),
                (theirs.source, theirs.quantity)
            );
            assert!(
                (ours.base_rise - theirs.base_rise).abs() < 0.1 * theirs.base_rise.abs() + 0.5,
                "{ours:?} against {theirs:?}"
            );
        }
        assert!(merged.burst.is_some());
        assert_eq!(merged.sources, whole.sources);
    }

    #[test]
    fn parts_run_on_different_fans_do_not_merge() {
        let fans_cpu = fans_part();
        let mut game = fans_cpu.clone();
        game.groups[1].fan_count = 2;
        assert!(crate::profile::merge_game(&fans_cpu, &game).is_none());
        let mut game = fans_cpu.clone();
        game.groups.swap(0, 1);
        assert!(crate::profile::merge_game(&fans_cpu, &game).is_none());
    }

    #[test]
    fn a_run_record_survives_saving_and_loading() {
        let record = fans_part();
        let text = serde_json::to_string(&record).unwrap();
        let back: Box<crate::profile::RunRecord> = serde_json::from_str(&text).unwrap();
        assert_eq!(build_profile(*back), build_profile(*record));
    }

    #[test]
    fn a_run_without_a_burst_trace_gives_each_mode_its_starting_response() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        let profile = build_profile(*completed(harness.run(LIMIT)));
        let normal = profile
            .modes
            .iter()
            .find(|plan| plan.mode == CoolingMode::Normal)
            .unwrap();
        assert_eq!(
            normal.response,
            Some(lianli_shared::fan_response::ResponsePreset::Balanced.response())
        );
        assert_eq!(normal.response_figures, None);
    }

    #[test]
    fn an_abort_during_the_burst_step_sends_the_fans_to_full() {
        let mut harness = unlimited();
        heat_phase_start(&mut harness, TuningPhase::Burst);
        harness.cancel_at = Some(harness.now + 90.0);
        assert_abort(&mut harness, AbortReason::Cancelled);
    }

    #[test]
    fn a_soft_limit_during_the_burst_step_ends_it_without_a_trace() {
        let mut harness = unlimited();
        heat_phase_start(&mut harness, TuningPhase::Burst);
        for _ in 0..10 {
            assert!(harness.tick().is_none());
        }
        harness.liquid_override = Some(56.0);
        let record = completed(harness.run(LIMIT));
        assert_eq!(record.burst, None);
        let spent = ticks_in(&harness, TuningPhase::Burst).len();
        assert!(spent > 60 && spent < 80, "{spent} s in the burst step");
    }

    #[test]
    fn a_pc_with_a_liquid_reading_has_no_burst_step() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        let record = completed(harness.run(LIMIT));
        assert!(!phases(&harness).contains(&TuningPhase::Burst));
        assert_eq!(record.burst, None);
    }

    #[test]
    fn busy_idle_prompts_before_baseline() {
        let mut harness = Harness::new(Truth::one_group(), options(false, false));
        harness.idle_cpu_usage = 40.0;
        harness.auto_continue = false;
        for _ in 0..30 {
            assert!(harness.tick().is_none());
            assert_eq!(
                harness.statuses.last().unwrap().prompt,
                Some(TuningPrompt::IdleBusy)
            );
        }
        harness.auto_continue = true;
        for _ in 0..3 {
            harness.tick();
        }
        assert_eq!(harness.statuses.last().unwrap().prompt, None);
        assert_eq!(
            harness.statuses.last().unwrap().phase,
            Some(TuningPhase::Baseline)
        );
    }

    #[test]
    fn status_reports_progress_and_readings() {
        let mut harness = Harness::new(Truth::three_groups(), options(false, false));
        heat_phase_start(&mut harness, TuningPhase::CpuHeat);
        let status = harness.statuses.last().unwrap();
        assert_eq!(status.state, TuningState::Running);
        assert_eq!(status.run_id, Some(7));
        assert!(status.step > 2 && status.step <= status.step_count);
        assert!(status.eta_seconds.is_some());
        assert_eq!(status.readings.rpm.len(), 3);
        assert!(status.readings.liquid_c.is_some());
    }
}
