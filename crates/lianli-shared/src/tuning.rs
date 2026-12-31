use crate::fan_response::CurveResponse;
use crate::sensors::SensorSource;
use crate::ui_message::UiMessage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROFILE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoolingMode {
    Quiet,
    Normal,
    /// For a long steady load on graphics card and CPU together. Only an
    /// imported answer supplies it.
    Gaming,
    Performance,
    Full,
}

impl CoolingMode {
    pub const ALL: [Self; 5] = [
        Self::Quiet,
        Self::Normal,
        Self::Gaming,
        Self::Performance,
        Self::Full,
    ];
    /// The modes the app can work out by itself.
    pub const BUILT: [Self; 4] = [Self::Quiet, Self::Normal, Self::Performance, Self::Full];

    /// The name used on the wire and in an answer.
    pub fn name(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Normal => "normal",
            Self::Gaming => "gaming",
            Self::Performance => "performance",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuningDepth {
    Quick,
    Thorough,
}

fn yes() -> bool {
    true
}

/// Which stretch of the full test a run covers. The two parts are run
/// separately because the second needs the user to start a game.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TuningPart {
    /// One run with the CPU step and, where asked for, the graphics step,
    /// as before the test was split.
    #[default]
    Whole,
    FansCpu,
    /// The graphics step alone, from the minimum speeds the Fans and CPU
    /// part found.
    Game,
    /// The pump slowed at several loads, from those same minimum speeds.
    Pump,
    /// Each fan, each group and the pump listened to by itself, with nothing
    /// loaded, from those same minimum speeds.
    Sound,
    /// A minute of listening that tells whether a microphone hears the fans
    /// at all. Nothing it finds is kept.
    SoundCheck,
    /// About ten minutes with the groups changing speed together: a short
    /// listen, then the CPU at full load. A stand-in for the full test, or a
    /// check-up after one.
    Quick,
    /// Each mode followed at full and at medium load, as it would be in use.
    Modes,
}

/// How the microphone was set while it listened. Loudness from two tests
/// compares only where this is the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrophoneSetup {
    pub level_percent: u8,
    /// Its sound came without noise reduction and automatic levels.
    pub unfiltered: bool,
    /// Tells one microphone from another without keeping its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub which: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuningOptions {
    #[serde(default)]
    pub part: TuningPart,
    pub depth: TuningDepth,
    #[serde(default)]
    pub use_microphone: bool,
    #[serde(default = "yes")]
    pub include_gpu: bool,
    /// Hold the pump at full while fans are measured, then measure what
    /// slowing it costs. Off unless the app asks: an app that predates the
    /// pump step leaves the pump alone.
    #[serde(default)]
    pub include_pump: bool,
    /// Also listen to the graphics card's own fans, which the Sound part
    /// then sets for about a minute.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_card: bool,
    /// The Sound part also holds steady speeds for a close look at what each
    /// part of the PC sounds like.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enhanced: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<MicrophoneSetup>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuningState {
    #[default]
    Idle,
    Running,
    Finished,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuningPhase {
    Preflight,
    Baseline,
    MinimumSpeed,
    IdleMinimum,
    Sweep,
    CpuHeat,
    /// The pump is slowed under load and at idle to see what that costs.
    Pump,
    /// The CPU load is switched on and off with the fans held, to record how
    /// its reading jumps.
    Burst,
    /// The load is off and the fans are held, to record how fast heat leaves.
    Settle,
    GpuHeat,
    /// The game runs on with the fans held, to see how far the case creeps up.
    Soak,
    /// Nothing is loaded, and one part of the PC at a time is listened to.
    Sound,
    /// A mode is followed under load.
    Modes,
    Cooldown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomMoment {
    Start,
    End,
}

/// The room's temperature as the user read it, around one part of the test.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct RoomReadings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_c: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_c: Option<f32>,
}

/// Measurements a part leaves out so that it ends in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeftOut {
    /// Intakes fast against exhausts slow, and the reverse.
    AirflowBalance,
    /// The middle fan speed at light and medium load.
    LadderMiddle,
}

/// Which way a group of fans moves air through the case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanRole {
    Intake,
    Exhaust,
}

/// What the app should ask the user while a run waits on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuningPrompt {
    IdleBusy,
    StartGpuLoad,
    ResumeGpuLoad,
    StopGpuLoad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TuningAction {
    Continue,
    SkipPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenRequest {
    pub step_id: u32,
    pub device_id: String,
    pub pwm_percent: u8,
    /// How long to listen. The app's own time when missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u8>,
    /// Also report how the level moved while it listened.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub series: bool,
    /// Also report each half second by itself, for a listen during which
    /// speeds change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moments: bool,
    /// Also report a fine spectrum, and keep the recording on this PC under
    /// this name: its test, a slash, and what it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<String>,
}

/// What a microphone heard of the fans, in decibels below the loudest it can
/// record.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SoundCheck {
    pub slowest_db: f32,
    pub low_db: f32,
    pub full_db: f32,
    /// Full speed stood out well enough for a Sound part to be worth running.
    pub hears_fans: bool,
    /// Slow fans stood out from the slowest too.
    pub hears_slow_fans: bool,
    /// The room changed while it listened.
    pub unsteady: bool,
}

/// A pitch that stands out from the sound around it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Tone {
    pub hz: f32,
    pub prominence_db: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LoudnessReport {
    pub step_id: u32,
    pub level_db: f32,
    pub spread_db: f32,
    /// Third-octave levels from 50 Hz up.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bands_db: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tones: Vec<Tone>,
    /// The level of each quarter of a second, where it was asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series_db: Vec<f32>,
    /// How long before this report the recording began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub began_ago_s: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moments: Vec<SoundMoment>,
    /// [`CLOSE_POINTS`] levels over the pitches of a picture, in tenths of a
    /// decibel, where a close look was asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub close_db: Vec<i16>,
}

/// One second of sound.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SoundMoment {
    /// Its middle, counted from where the recording began.
    pub at_s: f32,
    pub level_db: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tones: Vec<Tone>,
    /// The level at each pitch, from [`PICTURE_FROM_HZ`] to
    /// [`PICTURE_TO_HZ`] in even steps of an octave, in whole decibels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spectrum_db: Vec<i8>,
}

pub const PICTURE_FROM_HZ: f32 = 40.0;
pub const PICTURE_TO_HZ: f32 = 16_000.0;
pub const CLOSE_POINTS: usize = 480;

/// What one part of the PC sounded like on its way through its speeds, for
/// the app to draw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundPicture {
    pub of: PictureOf,
    pub rows: Vec<PictureRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PictureOf {
    Everything,
    Group { device_id: String },
    Fan { device_id: String, fan: usize },
    Pump,
    FansAndPump,
    Card,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PictureRow {
    pub percent: u8,
    pub rpm: u16,
    pub level_db: f32,
    pub spectrum_db: Vec<i8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundPictures {
    pub from_hz: f32,
    pub to_hz: f32,
    pub pictures: Vec<SoundPicture>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub close: Vec<ClosePicture>,
    /// The PC at its slowest, as closely.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub close_quiet_db: Vec<i16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_recording: Option<String>,
}

/// One part of the PC held at steady speeds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClosePicture {
    pub of: PictureOf,
    /// How often per turn its loudest pitch comes, which is the number of
    /// blades on a fan. Missing where no pitch follows its speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blades: Option<u8>,
    pub rows: Vec<CloseRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloseRow {
    pub percent: u8,
    pub rpm: u16,
    pub level_db: f32,
    /// In tenths of a decibel.
    pub close_db: Vec<i16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TuningReadings {
    #[serde(default)]
    pub cpu_c: Option<f32>,
    #[serde(default)]
    pub liquid_c: Option<f32>,
    #[serde(default)]
    pub gpu_c: Option<f32>,
    /// The liquid temperature is read from the CPU with the load paused,
    /// not from a sensor in the liquid.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub liquid_estimated: bool,
    /// How busy they are.
    #[serde(default)]
    pub cpu_percent: Option<f32>,
    #[serde(default)]
    pub gpu_percent: Option<f32>,
    #[serde(default)]
    pub rpm: BTreeMap<String, Vec<u16>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TuningStatus {
    #[serde(default)]
    pub state: TuningState,
    #[serde(default)]
    pub run_id: Option<u64>,
    #[serde(default)]
    pub phase: Option<TuningPhase>,
    #[serde(default)]
    pub step: u32,
    #[serde(default)]
    pub step_count: u32,
    #[serde(default)]
    pub eta_seconds: Option<u32>,
    #[serde(default)]
    pub readings: TuningReadings,
    #[serde(default)]
    pub wants_cpu_load: bool,
    /// Zero means every logical core.
    #[serde(default)]
    pub cpu_load_threads: u32,
    #[serde(default)]
    pub listen: Option<ListenRequest>,
    #[serde(default)]
    pub prompt: Option<TuningPrompt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftOut>,
    /// The result of a sound check, once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound_check: Option<SoundCheck>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_ui: Option<UiMessage>,
    /// The graphics card did not take control of its fans back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub card_stuck: bool,
    /// While the PC cools down after a test and is still too warm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooling: Option<CoolingGoal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<TuningFocus>,
    /// The focus is heard once more, because of a noise the last time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speeds: Option<TuningSpeeds>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuningClientUpdate {
    pub run_id: u64,
    #[serde(default)]
    pub cpu_load_running: bool,
    #[serde(default)]
    pub loudness: Option<LoudnessReport>,
    #[serde(default)]
    pub action: Option<TuningAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TempSensor {
    Cpu,
    Liquid,
    Gpu,
}

/// Which part of the PC a test is on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TuningFocus {
    /// Everything at its slowest, to compare with.
    Quiet,
    Everything,
    Group {
        device_id: String,
    },
    Fan {
        device_id: String,
        fan: u8,
    },
    Pair {
        first: String,
        second: String,
    },
    Pump,
    FansAndPump,
    Card,
    /// How a group gets from one speed to another.
    Ramp {
        device_id: String,
    },
    /// The speeds a mode uses at this CPU temperature.
    Mode {
        mode: CoolingMode,
        cpu_c: u8,
    },
    /// A mode followed under load.
    Trial {
        mode: CoolingMode,
        load: CheckedLoad,
    },
}

/// How busy the CPU is while a mode is tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckedLoad {
    Full,
    Medium,
}

/// What a mode did when it was tried, beside what was worked out for the
/// speeds it settled at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeCheck {
    pub mode: CoolingMode,
    pub load: CheckedLoad,
    /// One per group, in profile order.
    pub speeds: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_percent: Option<u8>,
    pub cpu_c: f32,
    /// Percent of its power the CPU gave up against every fan at full speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_power_percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_lost_percent: Option<f32>,
    /// Decibels above the PC at its slowest. Missing without a microphone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness_db: Option<f32>,
    /// Missing while the loudness of the fans is only estimated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_loudness_db: Option<f32>,
    /// A temperature passed its limit and the mode was stopped there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub limit_reached: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
}

/// What a test drives everything at, in percent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuningSpeeds {
    /// Per group, its fastest fan.
    #[serde(default)]
    pub fans: BTreeMap<String, u8>,
    /// Of the pump's own speed range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<u8>,
}

/// What still keeps the fans at full after a test, and what it has to come
/// down to.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CoolingGoal {
    pub sensor: TempSensor,
    pub goal_c: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quantity {
    Cpu,
    Liquid,
    Gpu,
    GpuFan,
}

impl From<TempSensor> for Quantity {
    fn from(sensor: TempSensor) -> Self {
        match sensor {
            TempSensor::Cpu => Self::Cpu,
            TempSensor::Liquid => Self::Liquid,
            TempSensor::Gpu => Self::Gpu,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeatSource {
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    Idle,
    Light,
    CpuHeavy,
    Gaming,
    GamingBusyCpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoudnessSource {
    Estimated,
    Measured,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SweepStep {
    pub pwm_percent: u8,
    pub rpm: Vec<u16>,
    /// Sound power above the floor, in the floor's own linear units.
    pub excess_power: f32,
    #[serde(default)]
    pub measured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumBand {
    pub low_percent: u8,
    pub high_percent: u8,
    pub low_rpm: u16,
    pub high_rpm: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupProfile {
    pub device_id: String,
    pub name: String,
    pub fan_count: u8,
    pub min_percent: u8,
    /// The slowest speed the owner wants of the group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_min: Option<u8>,
    /// The fastest asked speed at which a fan of the group stood still.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stalls_at: Option<u8>,
    pub steps: Vec<SweepStep>,
    #[serde(default)]
    pub hum_bands: Vec<HumBand>,
    pub loudness: LoudnessSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThermalFit {
    pub source: HeatSource,
    pub quantity: Quantity,
    pub base_rise: f32,
    /// One per group, in profile order.
    pub sensitivity: Vec<f32>,
    #[serde(default)]
    pub residual: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SteadyPoint {
    /// `None` for an idle point.
    pub source: Option<HeatSource>,
    pub speeds: Vec<u8>,
    /// Absolute readings.
    pub values: BTreeMap<Quantity, f32>,
    #[serde(default)]
    pub limit_reached: bool,
    #[serde(default)]
    pub low_confidence: bool,
    /// Mean power in watts of what heated this point: the CPU package for a
    /// CPU or idle point, the graphics card for a graphics point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_w: Option<f32>,
    /// A board or drive temperature ended this point above its ceiling, so
    /// no mode runs fans this slowly under this load.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
    /// Board and drive temperatures at the end of the point, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extras: BTreeMap<String, f32>,
    /// Seconds into the run at which the point ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_s: Option<f32>,
    /// The load threads the point ran with, when that was fewer than the
    /// run's full load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_threads: Option<u32>,
}

/// The CPU under part of its load with every fan at full speed, against the
/// same at full load.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PartLoad {
    pub threads: u32,
    /// The share of the full load's watts over idle that it drew.
    pub heat_share: f32,
    /// The share of the full load's rise that it showed: of the CPU over the
    /// liquid where that is read, and of the CPU over idle otherwise.
    pub rise_share: f32,
}

/// The power, in watts, a heat source drew during the run.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HeatWatts {
    pub idle: f32,
    /// At the load the fitted rises refer to.
    pub load: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupSetting {
    Curve {
        sensor: TempSensor,
        points: Vec<(f32, f32)>,
    },
    Constant {
        percent: u8,
    },
    Untouched,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenarioPrediction {
    pub scenario: Scenario,
    /// Decibels above the floor.
    pub loudness_db: f32,
    pub temps: BTreeMap<TempSensor, f32>,
    /// Percent of its power the CPU gives up to stay at its own limit,
    /// beyond what it gives up with every fan at full speed. Missing for a
    /// CPU with no such limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_power_percent: Option<f32>,
    /// Where the mode's pump setting puts the pump, in percent of its range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_percent: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BurstPart {
    Idle,
    ShortBursts,
    LongBursts,
    FewCores,
    Sustained,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BurstSample {
    /// Seconds since the burst step began.
    pub at_s: f32,
    pub cpu_c: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_w: Option<f32>,
    pub part: BurstPart,
    /// The load was asked for.
    pub loaded: bool,
}

/// The CPU's reading under a load switched on and off, with the fans held.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BurstTrace {
    pub samples: Vec<BurstSample>,
}

/// What a mode's response does on the burst trace, against a curve with none.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResponseFigures {
    pub minutes: f32,
    pub changes: u32,
    pub low_percent: u8,
    pub high_percent: u8,
    pub before_changes: u32,
    pub before_low_percent: u8,
    pub before_high_percent: u8,
    /// Chosen by replaying the trace. Otherwise these are the mode's starting values.
    pub tuned: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModePlan {
    pub mode: CoolingMode,
    /// One per group, in profile order.
    pub groups: Vec<GroupSetting>,
    /// The pump's setting, in percent of its own speed range. Missing when
    /// the run did not tune the pump: the mode then leaves it alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump: Option<GroupSetting>,
    #[serde(default)]
    pub predictions: Vec<ScenarioPrediction>,
    /// How this mode's curves react to their readings. Missing for a mode
    /// with constant speeds and in a profile saved before responses existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<CurveResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_figures: Option<ResponseFigures>,
    /// A response per group, where an answer gave them. It wins over the
    /// mode's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_responses: Vec<Option<CurveResponse>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_response: Option<CurveResponse>,
    /// Further temperatures each group answers to, one list per group. Empty
    /// for a mode with none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Vec<PlanLeg>>,
}

/// What a further leg of a group's curve follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegSource {
    Sensor(TempSensor),
    /// A board or drive temperature, by the name the run gave it.
    Part(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanLeg {
    pub follows: LegSource,
    pub points: Vec<(f32, f32)>,
}

/// One load the CPU was held at with the fans at several speeds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeasuredLoad {
    /// What the CPU drew, on average over the steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watts: Option<f32>,
    pub steps: Vec<LoadStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadStep {
    /// One per group, in profile order.
    pub speeds: Vec<u8>,
    pub cpu_c: f32,
}

/// A board or drive temperature that depends on one fan group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartHelp {
    pub device_id: String,
    pub part: String,
    /// How much warmer the part runs with this group at 30% instead of 100%.
    pub degrees: f32,
    /// The load that showed it.
    pub source: HeatSource,
    /// The hottest the part got in any settled point.
    pub hottest_c: f32,
    /// No other group does as much for this part.
    pub most: bool,
}

/// Something the check of an answer changed, left out or refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportNote {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<CoolingMode>,
    /// The whole mode is not offered because of this.
    #[serde(default)]
    pub refused: bool,
    pub message: String,
    pub ui: UiMessage,
}

/// Modes taken from an answer, as checked and changed by the daemon.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportedSet {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub imported_unix: u64,
    #[serde(default)]
    pub modes: Vec<ModePlan>,
    #[serde(default)]
    pub explanations: BTreeMap<CoolingMode, String>,
    #[serde(default)]
    pub advice: Vec<String>,
    #[serde(default)]
    pub measure_next: Vec<String>,
    #[serde(default)]
    pub notes: Vec<ImportNote>,
    /// The answer as given, to be checked again after a new test.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
    /// The group names the answer was written for, which the owner may have
    /// changed since.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
}

/// What running the pump at one speed costs at full CPU load, against the
/// pump at full with the same fans.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PumpCost {
    /// Percent of the pump's own speed range.
    pub percent: u8,
    #[serde(default)]
    pub rpm: Option<u16>,
    /// Degrees the liquid gains.
    pub loop_rise: f32,
    /// Degrees the CPU gains over the liquid.
    pub cpu_rise: f32,
    /// A limit ended the point, so no mode runs the pump this slowly under full load.
    #[serde(default)]
    pub limit_reached: bool,
    #[serde(default)]
    pub low_confidence: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PumpProfile {
    pub device_id: String,
    pub min_rpm: u16,
    pub max_rpm: u16,
    #[serde(default)]
    pub costs: Vec<PumpCost>,
    /// Degrees the idle CPU gains with the pump at its minimum. Missing
    /// when that was not measured.
    #[serde(default)]
    pub idle_cost: Option<f32>,
    /// Speed ranges, in percent, where the pump whines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub whine: Vec<(u8, u8)>,
    /// A microphone that hears slow fans could not hear the pump up to this
    /// percent, so running it slower than that is no quieter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unheard_up_to: Option<u8>,
}

/// A pitch that rises and falls with the speed of one part of the PC.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PartTone {
    /// At the fastest speed it was heard at.
    pub hz: f32,
    /// How many times per turn it swings.
    pub per_turn: f32,
    pub prominence_db: f32,
}

/// One part of the PC at one speed, with everything else at its slowest.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SoundStep {
    pub percent: u8,
    pub rpm: u16,
    /// How much louder it made the PC than the PC at its slowest.
    pub added_db: f32,
    /// The room changed too much around this step to be sure of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
}

/// What one part of the PC sounds like by itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PartSound {
    pub steps: Vec<SoundStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tones: Vec<PartTone>,
    /// It never told that it got to its speed, so what it sounds like is not known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unheard: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupSound {
    pub device_id: String,
    pub whole: PartSound,
    /// One per fan, in slot order. Empty where the fans of the group cannot
    /// be run one at a time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fans: Vec<PartSound>,
}

/// How a group sounds on its way from a slow speed to a fast one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RampSound {
    pub device_id: String,
    /// How fast it was told to speed up. Missing for a single jump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent_per_second: Option<f32>,
    /// How much louder it got on the way than it was once there.
    pub louder_db: f32,
    /// How far its fans went past the speed they settled at.
    pub rpm_over: u16,
}

/// Parts of the PC that are louder together than their noises add up to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundClash {
    /// The fan groups that take part, by their devices.
    pub device_ids: Vec<String>,
    /// The pump takes part.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pump: bool,
    /// Between these fan speeds.
    pub low_percent: u8,
    pub high_percent: u8,
    pub louder_db: f32,
    /// Quiet and Balanced give these groups speeds that are never alike there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub kept_apart: bool,
    /// How much louder they still are there with the quieter group a little
    /// faster. Missing where that was not listened to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apart_db: Option<f32>,
}

/// How loud the speeds of a mode were when they were played.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayedSound {
    pub mode: CoolingMode,
    /// The CPU temperature at which the mode gives those speeds.
    pub cpu_c: u8,
    /// Over the PC at its slowest.
    pub added_db: f32,
    /// What its parts add up to.
    pub expected_db: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
}

/// What the Sound part found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundProfile {
    pub created_unix: u64,
    pub groups: Vec<GroupSound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump: Option<PartSound>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ramps: Vec<RampSound>,
    /// The graphics card's fans, in percent of their own full speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<PartSound>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clashes: Vec<SoundClash>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub played: Vec<PlayedSound>,
    /// The PC at its slowest, in decibels under the loudest the microphone
    /// can record, weighted as an ear hears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slowest_dbfs: Option<f32>,
    /// The graphics card was warm or busy when its turn came.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub card_skipped: bool,
    /// How far under the PC at its slowest the room by itself is, in decibels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_below_db: Option<f32>,
    /// Pitches that were there whatever the fans and the pump did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steady_tones: Vec<Tone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<MicrophoneSetup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoolingFinding {
    pub code: String,
    pub message: String,
    pub ui: UiMessage,
    /// The fan group the finding is about, so the app can show its own name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// The part of the test it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<TuningPart>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoolingProfile {
    pub schema_version: u32,
    pub created_unix: u64,
    pub depth: TuningDepth,
    pub groups: Vec<GroupProfile>,
    /// The sensors the run read, which the generated curves follow.
    pub sources: BTreeMap<TempSensor, SensorSource>,
    #[serde(default)]
    pub cpu_side: Option<TempSensor>,
    #[serde(default)]
    pub cpu_gap: Option<f32>,
    /// The liquid readings are CPU die temperatures taken with the load
    /// paused, on a PC with no liquid sensor. No curve can follow them.
    #[serde(default)]
    pub loop_from_pauses: bool,
    /// The temperature the CPU held itself at by giving up power.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_limit: Option<f32>,
    /// CPU-to-liquid gap seen during the GPU phase.
    #[serde(default)]
    pub gaming_cpu_gap: Option<f32>,
    #[serde(default)]
    pub cpu_load_threads: u32,
    #[serde(default)]
    pub baseline: BTreeMap<Quantity, f32>,
    pub floor_power: f32,
    pub exponent: f32,
    #[serde(default)]
    pub idle_fraction: BTreeMap<HeatSource, f32>,
    /// Missing for a source whose power could not be read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub heat_watts: BTreeMap<HeatSource, HeatWatts>,
    #[serde(default)]
    pub fits: Vec<ThermalFit>,
    #[serde(default)]
    pub points: Vec<SteadyPoint>,
    #[serde(default)]
    pub modes: Vec<ModePlan>,
    #[serde(default)]
    pub findings: Vec<CoolingFinding>,
    /// Missing when the run did not tune the pump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump: Option<PumpProfile>,
    /// Degrees the first CPU point read warmer when it was measured again
    /// at the end of the CPU step: the room, or the PC as a whole, warming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_drift: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_load: Option<PartLoad>,
    /// Kept so the modes' responses can be chosen again without a new run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst: Option<BurstTrace>,
    /// Missing until a Sound part has run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<SoundProfile>,
    /// The CPU as measured under part of its load, lightest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loads: Vec<MeasuredLoad>,
    /// Board and drive temperatures that depend on a fan group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub helps: Vec<PartHelp>,
    /// The modes on offer as they were tried on this PC.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<ModeCheck>,
    /// Where those temperatures are read, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub part_sources: BTreeMap<String, SensorSource>,
    /// When each part that this is built from was run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub part_dates: BTreeMap<TuningPart, u64>,
    /// Modes from an answer. While present they stand in for the built ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported: Option<ImportedSet>,
}

impl CoolingProfile {
    /// The modes on offer.
    pub fn offered(&self) -> &[ModePlan] {
        match &self.imported {
            Some(set) if !set.modes.is_empty() => &set.modes,
            _ => &self.modes,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CoolingProfileView {
    #[serde(default)]
    pub profile: Option<CoolingProfile>,
    #[serde(default)]
    pub active_mode: Option<CoolingMode>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub run_active: bool,
    /// The PC has one pump the test can set and read back.
    #[serde(default)]
    pub pump_testable: bool,
    /// The graphics card's fans can be set for the Sound part.
    #[serde(default)]
    pub card_testable: bool,
    /// A Sound part was stopped that can be gone on with.
    #[serde(default)]
    pub sound_unfinished: bool,
    /// A finished Sound part may still be given its close look.
    #[serde(default)]
    pub sound_addable: bool,
    /// Deleted parts that can still be brought back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<TuningPart>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::{NvidiaMetric, SensorSource};
    use crate::ui_message::UiMessage;
    use std::collections::BTreeMap;

    #[test]
    fn options_default_gpu_step_on() {
        let options: TuningOptions = serde_json::from_str(r#"{"depth":"quick"}"#).unwrap();
        assert_eq!(options.depth, TuningDepth::Quick);
        assert!(!options.use_microphone);
        assert!(options.include_gpu);
    }

    #[test]
    fn options_saved_before_parts_mean_a_whole_run() {
        let options: TuningOptions = serde_json::from_str(r#"{"depth":"quick"}"#).unwrap();
        assert_eq!(options.part, TuningPart::Whole);
        let game: TuningOptions =
            serde_json::from_str(r#"{"depth":"quick","part":"game"}"#).unwrap();
        assert_eq!(game.part, TuningPart::Game);
    }

    #[test]
    fn client_update_accepts_minimal_json() {
        let update: TuningClientUpdate = serde_json::from_str(r#"{"run_id":7}"#).unwrap();
        assert_eq!(update.run_id, 7);
        assert!(!update.cpu_load_running);
        assert!(update.loudness.is_none());
        assert!(update.action.is_none());
    }

    #[test]
    fn status_default_is_idle() {
        let status = TuningStatus::default();
        assert_eq!(status.state, TuningState::Idle);
        let json = serde_json::to_string(&status).unwrap();
        let back: TuningStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back, status);
    }

    #[test]
    fn a_profile_saved_before_the_cpu_limit_was_known_still_loads() {
        let saved = r#"{"schema_version":1,"created_unix":1,"depth":"quick","groups":[],
            "sources":{},"cpu_side":"cpu","floor_power":0.1,"exponent":0.8,
            "points":[{"source":"cpu","speeds":[100],"values":{"cpu":85.5},"power_w":141.0}]}"#;
        let profile: CoolingProfile = serde_json::from_str(saved).unwrap();
        assert!(!profile.loop_from_pauses);
        assert_eq!(profile.cpu_limit, None);
        assert!(!profile.points[0].blocked);
        assert!(profile.points[0].extras.is_empty());
        assert_eq!(profile.points[0].at_s, None);
        assert_eq!(profile.points[0].load_threads, None);
        assert_eq!(profile.pump, None);
        assert_eq!(profile.room_drift, None);
        assert_eq!(profile.part_load, None);
        assert_eq!(profile.burst, None);
    }

    #[test]
    fn a_mode_saved_before_responses_existed_still_loads() {
        let saved = r#"{"mode":"quiet","groups":[{"kind":"constant","percent":40}]}"#;
        let Ok(mode) = serde_json::from_str::<ModePlan>(saved) else {
            let example = ModePlan {
                mode: CoolingMode::Quiet,
                groups: vec![GroupSetting::Constant { percent: 40 }],
                pump: None,
                predictions: Vec::new(),
                response: None,
                response_figures: None,
                group_responses: Vec::new(),
                pump_response: None,
                also: Vec::new(),
            };
            panic!(
                "a mode is saved as {}",
                serde_json::to_string(&example).unwrap()
            );
        };
        assert_eq!(mode.response, None);
        assert_eq!(mode.response_figures, None);
        assert!(!serde_json::to_string(&mode).unwrap().contains("response"));
    }

    #[test]
    fn profile_round_trips() {
        let profile = CoolingProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            created_unix: 1_798_000_000,
            depth: TuningDepth::Thorough,
            groups: vec![GroupProfile {
                device_id: "wireless:aa:bb:cc:dd:ee:01".into(),
                name: "UNI FAN TL Wireless".into(),
                fan_count: 2,
                min_percent: 11,
                chosen_min: None,
                stalls_at: None,
                steps: vec![SweepStep {
                    pwm_percent: 45,
                    rpm: vec![1000, 1010],
                    excess_power: 0.25,
                    measured: true,
                }],
                hum_bands: vec![HumBand {
                    low_percent: 45,
                    high_percent: 55,
                    low_rpm: 1000,
                    high_rpm: 1200,
                }],
                loudness: LoudnessSource::Measured,
            }],
            sources: BTreeMap::from([
                (
                    TempSensor::Gpu,
                    SensorSource::NvidiaGpu {
                        gpu_index: 0,
                        metric: NvidiaMetric::Temp,
                    },
                ),
                (
                    TempSensor::Liquid,
                    SensorSource::WirelessCoolant {
                        device_id: "hydroshift:1".into(),
                    },
                ),
            ]),
            cpu_side: Some(TempSensor::Liquid),
            cpu_gap: Some(32.5),
            loop_from_pauses: true,
            cpu_limit: Some(85.4),
            gaming_cpu_gap: None,
            cpu_load_threads: 16,
            baseline: BTreeMap::from([(Quantity::Liquid, 29.5), (Quantity::GpuFan, 30.0)]),
            floor_power: 0.08,
            exponent: 0.8,
            idle_fraction: BTreeMap::from([(HeatSource::Cpu, 0.2)]),
            heat_watts: BTreeMap::from([(
                HeatSource::Cpu,
                HeatWatts {
                    idle: 38.5,
                    load: 142.0,
                },
            )]),
            fits: vec![ThermalFit {
                source: HeatSource::Cpu,
                quantity: Quantity::Liquid,
                base_rise: 6.0,
                sensitivity: vec![4.0],
                residual: Some(0.4),
            }],
            points: vec![SteadyPoint {
                source: Some(HeatSource::Cpu),
                speeds: vec![100],
                values: BTreeMap::from([(Quantity::Liquid, 35.5)]),
                limit_reached: false,
                low_confidence: false,
                power_w: Some(142.0),
                blocked: true,
                extras: BTreeMap::from([("MOS".to_string(), 101.5)]),
                at_s: Some(1391.0),
                load_threads: Some(8),
            }],
            modes: vec![ModePlan {
                mode: CoolingMode::Quiet,
                groups: vec![GroupSetting::Curve {
                    sensor: TempSensor::Liquid,
                    points: vec![(30.0, 20.0), (45.0, 100.0)],
                }],
                pump: Some(GroupSetting::Curve {
                    sensor: TempSensor::Cpu,
                    points: vec![(45.0, 0.0), (85.0, 100.0)],
                }),
                predictions: vec![ScenarioPrediction {
                    scenario: Scenario::Idle,
                    loudness_db: 0.5,
                    temps: BTreeMap::from([(TempSensor::Liquid, 31.0)]),
                    lost_power_percent: Some(8.5),
                    pump_percent: Some(20),
                }],
                response: Some(CurveResponse {
                    guard_celsius: Some(87.5),
                    ..crate::fan_response::ResponsePreset::Smooth.response()
                }),
                response_figures: Some(ResponseFigures {
                    minutes: 9.7,
                    changes: 3,
                    low_percent: 30,
                    high_percent: 40,
                    before_changes: 190,
                    before_low_percent: 25,
                    before_high_percent: 100,
                    tuned: true,
                }),
                group_responses: vec![None],
                pump_response: None,
                also: Vec::new(),
            }],
            findings: vec![CoolingFinding {
                code: "slowFan".into(),
                message: "Fan 2 is slower than its neighbours".into(),
                ui: UiMessage::new("daemon.tuning.finding.slowFan").param("fan", 2),
                device_id: Some("wireless:aa:bb:cc:dd:ee:01".into()),
                part: Some(TuningPart::FansCpu),
            }],
            pump: Some(PumpProfile {
                device_id: "hid:0416:7398:1".into(),
                min_rpm: 2200,
                max_rpm: 3800,
                costs: vec![PumpCost {
                    percent: 0,
                    rpm: Some(2210),
                    loop_rise: 0.8,
                    cpu_rise: 3.5,
                    limit_reached: false,
                    low_confidence: false,
                }],
                idle_cost: Some(0.4),
                whine: vec![(40, 50)],
                unheard_up_to: None,
            }),
            room_drift: Some(0.6),
            part_load: Some(PartLoad {
                threads: 8,
                heat_share: 0.72,
                rise_share: 0.8,
            }),
            sound: None,
            loads: Vec::new(),
            helps: Vec::new(),
            checks: Vec::new(),
            part_sources: BTreeMap::new(),
            part_dates: BTreeMap::from([(TuningPart::FansCpu, 1_798_000_000)]),
            imported: Some(ImportedSet {
                title: "First try".into(),
                explanations: BTreeMap::from([(CoolingMode::Gaming, "Card first".into())]),
                notes: vec![ImportNote {
                    mode: Some(CoolingMode::Gaming),
                    refused: true,
                    message: "It says nothing about Rear".into(),
                    ui: UiMessage::new("daemon.tuning.import.missingGroup").param("group", "Rear"),
                }],
                ..ImportedSet::default()
            }),
            burst: Some(BurstTrace {
                samples: vec![
                    BurstSample {
                        at_s: 61.0,
                        cpu_c: 84.5,
                        cpu_w: Some(131.0),
                        part: BurstPart::ShortBursts,
                        loaded: true,
                    },
                    BurstSample {
                        at_s: 66.0,
                        cpu_c: 52.25,
                        cpu_w: None,
                        part: BurstPart::ShortBursts,
                        loaded: false,
                    },
                ],
            }),
        };
        let json = serde_json::to_string(&profile).unwrap();
        let back: CoolingProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(back, profile);
    }
}
