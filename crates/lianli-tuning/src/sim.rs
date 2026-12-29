//! A simulated PC and app for driving the conductor in tests.

use crate::conductor::{
    Available, ClientInput, Conductor, ExtraReading, FanCommand, GameSeed, GroupInfo, Observation,
    Outcome, PumpCommand, PumpInfo,
};
use crate::loudness::{db_to_power, estimated_power, power_to_db};
use crate::mode_check::ModesRun;
use crate::quick::QuickRun;
use crate::thermal::feature;
use lianli_shared::sensors::{NvidiaMetric, SensorSource};
use lianli_shared::tuning::{
    CoolingProfile, FanRole, LoudnessReport, TempSensor, Tone, TuningAction, TuningDepth,
    TuningOptions, TuningPart, TuningPrompt, TuningStatus,
};
use std::collections::{BTreeMap, VecDeque};

pub const CORES: u32 = 16;
pub const FIRMWARE_MIN: u8 = 11;
const LIQUID_TAU: f32 = 90.0;
const GPU_TAU: f32 = 40.0;
const IDLE_SHARE: f32 = 0.2;
const FLOOR_DB: f32 = -50.0;
const MIC_GAIN: f32 = 1e-6;

#[derive(Clone, Copy, PartialEq)]
pub enum Mic {
    Good,
    Flat,
    Noisy,
    Silent,
}

#[derive(Clone)]
pub struct Truth {
    pub cpu_base: f32,
    pub cpu_side: Vec<f32>,
    pub gpu_side_base: f32,
    pub gpu_side: Vec<f32>,
    pub gpu_base: f32,
    pub gpu_temp: Vec<f32>,
    pub gpu_fan_base: f32,
    pub gpu_fan: Vec<f32>,
    pub cpu_gap: f32,
    pub gap_ignores_threads: bool,
    /// Degrees the CPU runs hotter at half load than its full-load rise
    /// would give in proportion.
    pub part_load_extra: f32,
}

impl Truth {
    pub fn three_groups() -> Self {
        Self {
            cpu_base: 6.0,
            cpu_side: vec![4.0, 0.3, 0.0],
            gpu_side_base: 3.0,
            gpu_side: vec![2.0, 0.2, 0.0],
            gpu_base: 25.0,
            gpu_temp: vec![0.5, 5.0, 0.0],
            gpu_fan_base: 40.0,
            gpu_fan: vec![0.0, 20.0, 0.0],
            cpu_gap: 35.0,
            gap_ignores_threads: false,
            part_load_extra: 0.0,
        }
    }

    pub fn one_group() -> Self {
        Self {
            cpu_side: vec![4.0],
            gpu_side: vec![2.0],
            gpu_temp: vec![3.0],
            gpu_fan: vec![10.0],
            ..Self::three_groups()
        }
    }
}

pub const PUMP_MIN_RPM: u16 = 2200;
pub const PUMP_MAX_RPM: u16 = 3800;

/// The user's own pump setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PumpLeft {
    Flat(u8),
    /// Minimum at 40 °C, full at 90 °C.
    Steep,
}

pub struct Harness {
    pub conductor: Conductor,
    /// Runs in the conductor's place.
    pub quick: Option<QuickRun>,
    pub modes: Option<ModesRun>,
    pub truth: Truth,
    pub now: f64,
    pub mic: Mic,
    pub has_gpu: bool,
    pub has_liquid: bool,
    pub rpm_lag_s: f64,
    pub start_gpu_after_s: Option<f64>,
    pub skip_gpu: bool,
    pub auto_continue: bool,
    pub idle_cpu_usage: f32,
    pub sensor_gap: Option<(TempSensor, f64, f64)>,
    pub group_gap: Option<(usize, f64, f64)>,
    pub app_silent_from: Option<f64>,
    pub cancel_at: Option<f64>,
    pub resume_at: Option<f64>,
    pub gpu_idle_window: Option<(f64, f64)>,
    pub gpu_power_dip: Option<(f64, f64)>,
    pub liquid_override: Option<f32>,
    /// Per group: the speed below which its fans stop, and the speed they need to start again.
    pub stall: Vec<(u8, u8)>,
    /// A group whose first fan never turns.
    pub dead_fan: Option<usize>,
    /// A group whose fans read zero from one second to another.
    pub blink: Option<(usize, f64, f64)>,
    /// The temperature the CPU holds itself at by giving up power.
    pub cpu_limit: Option<f32>,
    /// Degrees the room warms each hour.
    pub room_warming: f32,
    /// Degrees the room is warmer than the simulator's usual one.
    pub room_offset: f32,
    has_pump: bool,
    /// What the pump does while the run leaves it alone.
    pub pump_left: PumpLeft,
    /// The pump ignores what the run asks of it.
    pub pump_stuck: bool,
    /// The pump percent this pump whines near.
    pub pump_whines_at: Option<f32>,
    /// Degrees the CPU gains over the loop at full load with the pump at
    /// its minimum. The loop itself gains a quarter of that.
    pub pump_cost: f32,
    pump_percent: f32,
    pub pump_commands: Vec<PumpCommand>,
    last_cpu: f32,
    /// A group whose speed reading, while asked for the first speed, shows
    /// what it turned at when asked for the second.
    pub stale_rpm: Option<(usize, u8, u8)>,
    /// Fans change speed by at most this many rpm a second, and their
    /// speed reading is refreshed only every so many seconds.
    pub spin_up: Option<(f32, u64)>,
    /// From this second on, the first so many seconds of each stretch pass
    /// without a fresh speed reading: (from, stretch, quiet).
    pub radio_quiet: Option<(u64, u64, u64)>,
    turning: Vec<f32>,
    reported: Vec<f32>,
    /// A board sensor that overheats under CPU load while this group runs
    /// at or below this speed.
    pub hot_board: Option<(usize, u8)>,
    /// That board sensor only overheats while every load thread is busy.
    pub hot_board_needs_full_load: bool,
    pub statuses: Vec<TuningStatus>,
    pub commands: Vec<FanCommand>,
    liquid: f32,
    gpu: f32,
    applied: VecDeque<(f64, Vec<u8>)>,
    commanded: Vec<u8>,
    stopped: Vec<bool>,
    cpu_load: f32,
    gpu_load_on: bool,
    gpu_prompt_since: Option<f64>,
    pending_listen: Option<(u32, f64)>,
    answered: Option<u32>,
    last_status: TuningStatus,
}

impl Harness {
    pub fn new(truth: Truth, options: TuningOptions) -> Self {
        Self::with(truth, options, true, true)
    }

    pub fn with(truth: Truth, options: TuningOptions, has_liquid: bool, has_gpu: bool) -> Self {
        Self::build(truth, options, has_liquid, has_gpu, false, None, &[])
    }

    /// A PC with no liquid reading running the Fans and CPU part.
    pub fn fans_part(truth: Truth, options: TuningOptions, roles: &[Option<FanRole>]) -> Self {
        Self::build(truth, options, false, true, false, None, roles)
    }

    /// A PC with no liquid reading running the Game part.
    pub fn game(truth: Truth, options: TuningOptions, seed: GameSeed) -> Self {
        Self::build(truth, options, false, true, false, Some(seed), &[])
    }

    /// As [`Harness::with`], on a PC whose pump the run may set.
    pub fn with_pump(
        truth: Truth,
        options: TuningOptions,
        has_liquid: bool,
        has_gpu: bool,
    ) -> Self {
        Self::build(truth, options, has_liquid, has_gpu, true, None, &[])
    }

    /// A PC with no liquid reading, and a pump the run may set, running a
    /// part that starts from known minimum speeds.
    pub fn pump_part(truth: Truth, options: TuningOptions, seed: GameSeed) -> Self {
        Self::build(truth, options, false, true, true, Some(seed), &[])
    }

    /// The quick calibration on a PC with a pump it may set.
    pub fn quick(truth: Truth, has_liquid: bool, use_microphone: bool) -> Self {
        let options = TuningOptions {
            part: TuningPart::Quick,
            depth: TuningDepth::Quick,
            use_microphone,
            include_gpu: false,
            include_pump: true,
            include_card: false,
            enhanced: false,
            microphone: None,
        };
        let (infos, available) = Self::hardware(&truth, has_liquid, true, true, &[]);
        let run = QuickRun::new(
            7,
            1_798_100_000,
            infos,
            available,
            use_microphone,
            None,
            None,
        );
        let mut harness = Self::with_pump(truth, options, has_liquid, true);
        harness.quick = Some(run.unwrap());
        harness
    }

    /// A check of this profile's modes, on a PC like the one it was built from.
    pub fn modes(truth: Truth, profile: &CoolingProfile, use_microphone: bool) -> Self {
        let options = TuningOptions {
            part: TuningPart::Modes,
            depth: TuningDepth::Quick,
            use_microphone,
            include_gpu: false,
            include_pump: true,
            include_card: false,
            enhanced: false,
            microphone: None,
        };
        let (infos, available) = Self::hardware(&truth, false, true, true, &[]);
        let profile = profile.clone();
        let run = ModesRun::new(7, 1_798_200_000, infos, available, profile, use_microphone);
        let mut harness = Self::with_pump(truth, options, false, true);
        harness.modes = Some(run.unwrap());
        harness
    }

    fn build(
        truth: Truth,
        options: TuningOptions,
        has_liquid: bool,
        has_gpu: bool,
        has_pump: bool,
        seed: Option<GameSeed>,
        roles: &[Option<FanRole>],
    ) -> Self {
        let groups = truth.cpu_side.len();
        let (infos, available) = Self::hardware(&truth, has_liquid, has_gpu, has_pump, roles);
        let conductor = Conductor::new(7, 1_798_000_000, infos, available, options, seed).unwrap();
        Self::driving(conductor, truth, groups, has_liquid, has_gpu, has_pump)
    }

    fn hardware(
        truth: &Truth,
        has_liquid: bool,
        has_gpu: bool,
        has_pump: bool,
        roles: &[Option<FanRole>],
    ) -> (Vec<GroupInfo>, Available) {
        let groups = truth.cpu_side.len();
        let infos = (0..groups)
            .map(|index| GroupInfo {
                device_id: format!("wireless:0{index}"),
                name: format!("Group {index}"),
                fan_count: 3,
                firmware_min_percent: FIRMWARE_MIN,
                role: roles.get(index).copied().flatten(),
            })
            .collect();
        let mut sources = BTreeMap::from([(
            TempSensor::Cpu,
            SensorSource::Hwmon {
                name: "k10temp".into(),
                label: "temp1".into(),
                device_path: String::new(),
            },
        )]);
        if has_liquid {
            sources.insert(
                TempSensor::Liquid,
                SensorSource::WirelessCoolant {
                    device_id: "hydroshift:1".into(),
                },
            );
        }
        if has_gpu {
            sources.insert(
                TempSensor::Gpu,
                SensorSource::NvidiaGpu {
                    gpu_index: 0,
                    metric: NvidiaMetric::Temp,
                },
            );
        }
        let available = Available {
            sources,
            gpu_fan: has_gpu,
            aio_header_fans: false,
            pump: has_pump.then(|| PumpInfo {
                device_id: "hydroshift:1".into(),
                min_rpm: PUMP_MIN_RPM,
                max_rpm: PUMP_MAX_RPM,
            }),
            card: None,
            logical_cores: CORES,
            heard: false,
        };
        (infos, available)
    }

    fn driving(
        conductor: Conductor,
        truth: Truth,
        groups: usize,
        has_liquid: bool,
        has_gpu: bool,
        has_pump: bool,
    ) -> Self {
        Self {
            conductor,
            quick: None,
            modes: None,
            truth,
            now: 0.0,
            mic: Mic::Good,
            has_gpu,
            has_liquid,
            rpm_lag_s: 2.0,
            start_gpu_after_s: Some(5.0),
            skip_gpu: false,
            auto_continue: true,
            idle_cpu_usage: 3.0,
            sensor_gap: None,
            group_gap: None,
            app_silent_from: None,
            cancel_at: None,
            resume_at: None,
            gpu_idle_window: None,
            gpu_power_dip: None,
            liquid_override: None,
            stall: vec![(0, 0); groups],
            dead_fan: None,
            blink: None,
            cpu_limit: None,
            room_warming: 0.0,
            room_offset: 0.0,
            hot_board: None,
            hot_board_needs_full_load: false,
            stale_rpm: None,
            spin_up: None,
            radio_quiet: None,
            turning: vec![2000.0; groups],
            reported: vec![2000.0; groups],
            has_pump,
            pump_left: PumpLeft::Flat(100),
            pump_stuck: false,
            pump_whines_at: None,
            pump_cost: 4.0,
            pump_percent: 100.0,
            pump_commands: Vec::new(),
            last_cpu: 45.0,
            statuses: Vec::new(),
            commands: Vec::new(),
            liquid: 30.0,
            gpu: 40.0,
            applied: VecDeque::new(),
            commanded: vec![100; groups],
            stopped: vec![false; groups],
            cpu_load: 0.0,
            gpu_load_on: false,
            gpu_prompt_since: None,
            pending_listen: None,
            answered: None,
            last_status: TuningStatus::default(),
        }
    }

    fn spinning(&self) -> Vec<u8> {
        self.applied
            .iter()
            .rev()
            .find(|(at, _)| *at <= self.now - self.rpm_lag_s)
            .map_or_else(
                || vec![100; self.commanded.len()],
                |(_, speeds)| speeds.clone(),
            )
    }

    fn slow(&self, sensitivity: &[f32], speeds: &[u8]) -> f32 {
        sensitivity
            .iter()
            .zip(speeds)
            .map(|(s, percent)| s * feature(f32::from(*percent) / 100.0))
            .sum()
    }

    fn rise(&self, load: f32, base: f32, sensitivity: &[f32], speeds: &[u8], idle: bool) -> f32 {
        let slow = self.slow(sensitivity, speeds);
        let idle_part = if idle {
            IDLE_SHARE * (1.0 - load) * slow
        } else {
            0.0
        };
        load * (base + slow) + idle_part
    }

    /// How far below full the pump runs, from 0 to 1.
    fn pump_slow(&self) -> f32 {
        if self.has_pump {
            1.0 - self.pump_percent / 100.0
        } else {
            0.0
        }
    }

    /// The share of its load the CPU keeps: all of it, or what fits under
    /// its limit at the loop's present temperature.
    fn kept_cpu_load(&self) -> f32 {
        let per_load = self.truth.cpu_gap - 15.0 + self.pump_cost * self.pump_slow();
        match self.cpu_limit {
            Some(limit) if per_load > 0.0 => {
                let room = (limit - self.liquid - 15.0) / per_load;
                self.cpu_load.min(room.max(0.0))
            }
            _ => self.cpu_load,
        }
    }

    fn gpu_loaded(&self) -> bool {
        self.gpu_load_on
            && !self
                .gpu_idle_window
                .is_some_and(|(from, to)| self.now >= from && self.now < to)
    }

    fn advance(&mut self, dt: f32) {
        let speeds = self.spinning();
        for (group, percent) in speeds.iter().enumerate() {
            let (stall_below, start_at) = self.stall[group];
            self.stopped[group] = if self.stopped[group] {
                *percent < start_at
            } else {
                *percent < stall_below
            };
            if let Some((per_second, _)) = self.spin_up {
                let step = per_second * dt;
                let wanted = f32::from(*percent) * 20.0;
                self.turning[group] += (wanted - self.turning[group]).clamp(-step, step);
            }
        }
        if let Some((_, every)) = self.spin_up {
            let now = self.now as u64;
            let quiet = self.radio_quiet.is_some_and(|(from, stretch, quiet)| {
                now >= from && (now - from) % stretch < quiet
            });
            if !quiet && now.is_multiple_of(every) {
                self.reported = self.turning.clone();
            }
        }
        let gpu_load = if self.gpu_loaded() { 1.0 } else { 0.0 };
        let truth = self.truth.clone();
        let liquid_target =
            30.0 + self.rise(
                self.kept_cpu_load(),
                truth.cpu_base,
                &truth.cpu_side,
                &speeds,
                true,
            ) + self.rise(
                gpu_load,
                truth.gpu_side_base,
                &truth.gpu_side,
                &speeds,
                false,
            );
        let room = self.room_offset + self.room_warming * self.now as f32 / 3600.0;
        let liquid_target =
            room + liquid_target + self.kept_cpu_load() * 0.25 * self.pump_cost * self.pump_slow();
        let gpu_target =
            room + 40.0 + self.rise(gpu_load, truth.gpu_base, &truth.gpu_temp, &speeds, true);
        self.liquid += (liquid_target - self.liquid) * dt / LIQUID_TAU;
        self.gpu += (gpu_target - self.gpu) * dt / GPU_TAU;
    }

    fn observe(&self) -> Observation {
        let speeds = self.spinning();
        let gpu_load = if self.gpu_loaded() { 1.0 } else { 0.0 };
        let kept = self.kept_cpu_load();
        let gap_load = if self.truth.gap_ignores_threads && self.cpu_load > 0.0 {
            1.0
        } else {
            kept
        };
        let liquid = self.liquid_override.unwrap_or(self.liquid);
        let cpu = liquid
            + 15.0
            + gap_load * (self.truth.cpu_gap - 15.0)
            + self.truth.part_load_extra * 4.0 * self.cpu_load * (1.0 - self.cpu_load)
            + kept * self.pump_cost * self.pump_slow()
            + gpu_load * 5.0;
        let hidden = |sensor: TempSensor| {
            self.sensor_gap
                .is_some_and(|(gone, from, to)| gone == sensor && self.now >= from && self.now < to)
        };
        let dip = self
            .gpu_power_dip
            .is_some_and(|(from, to)| self.now >= from && self.now < to);
        Observation {
            card_rpm: None,
            card_stuck: false,
            now_s: self.now,
            cpu_c: (!hidden(TempSensor::Cpu)).then_some((cpu * 8.0).round() / 8.0),
            liquid_c: (self.has_liquid && !hidden(TempSensor::Liquid))
                .then_some((liquid * 10.0).round() / 10.0),
            gpu_c: (self.has_gpu && !hidden(TempSensor::Gpu)).then_some(self.gpu.round()),
            gpu_fan_percent: self.has_gpu.then(|| {
                30.0 + self.rise(
                    gpu_load,
                    self.truth.gpu_fan_base,
                    &self.truth.gpu_fan,
                    &speeds,
                    false,
                )
            }),
            gpu_power_w: self.has_gpu.then_some(if gpu_load == 0.0 {
                30.0
            } else if dip {
                250.0
            } else {
                300.0
            }),
            cpu_power_w: Some(40.0 + 110.0 * kept),
            pump_rpm: self.has_pump.then(|| {
                let span = f32::from(PUMP_MAX_RPM - PUMP_MIN_RPM);
                PUMP_MIN_RPM + (span * self.pump_percent / 100.0) as u16
            }),
            extras: self
                .hot_board
                .map(|(group, at_or_below)| ExtraReading {
                    name: "MOS".into(),
                    celsius: if kept > 0.0
                        && speeds[group] <= at_or_below
                        && (self.cpu_load >= 1.0 || !self.hot_board_needs_full_load)
                    {
                        104.0
                    } else {
                        61.0
                    },
                    ceiling: 100.0,
                })
                .into_iter()
                .collect(),
            cpu_usage: Some(if self.cpu_load > 0.0 {
                100.0 * self.cpu_load
            } else {
                self.idle_cpu_usage
            }),
            gpu_usage: self
                .has_gpu
                .then_some(if gpu_load > 0.0 { 95.0 } else { 3.0 }),
            rpm: speeds
                .iter()
                .enumerate()
                .map(|(group, percent)| {
                    let gone = self.group_gap.is_some_and(|(lost, from, to)| {
                        lost == group && self.now >= from && self.now < to
                    });
                    (!gone).then(|| {
                        let blinks = self.blink.is_some_and(|(blinking, from, to)| {
                            blinking == group && self.now >= from && self.now < to
                        });
                        let turning = if self.stopped[group] || blinks {
                            0
                        } else if self.spin_up.is_some() {
                            self.reported[group] as u16
                        } else {
                            let shown = match self.stale_rpm {
                                Some((stale, at, shows)) if stale == group && at == *percent => {
                                    shows
                                }
                                _ => *percent,
                            };
                            u16::from(shown) * 20
                        };
                        let mut rpm = vec![turning; 3];
                        if self.dead_fan == Some(group) {
                            rpm[0] = 0;
                        }
                        rpm
                    })
                })
                .collect(),
        }
    }

    fn mic_level(&self) -> (f32, f32) {
        let speeds = self.spinning();
        let quiet = estimated_power(f32::from(FIRMWARE_MIN) * 20.0, 3);
        let excess: f32 = speeds
            .iter()
            .map(|percent| (estimated_power(f32::from(*percent) * 20.0, 3) - quiet).max(0.0))
            .sum();
        let level = power_to_db(db_to_power(FLOOR_DB) + MIC_GAIN * excess);
        match self.mic {
            Mic::Good | Mic::Silent => (level, 0.5),
            Mic::Flat => (FLOOR_DB, 0.5),
            Mic::Noisy => (level, 5.0),
        }
    }

    fn client(&mut self) -> ClientInput {
        let silent = self.app_silent_from.is_some_and(|from| self.now >= from);
        let status = self.last_status.clone();
        if silent {
            self.cpu_load = 0.0;
            return ClientInput {
                last_seen_s: self.app_silent_from.map(|from| from - 1.0),
                ..ClientInput::default()
            };
        }
        self.cpu_load = if status.wants_cpu_load {
            if status.cpu_load_threads == 0 {
                1.0
            } else {
                status.cpu_load_threads as f32 / CORES as f32
            }
        } else {
            0.0
        };

        let mut action = None;
        match status.prompt {
            Some(TuningPrompt::IdleBusy) if self.auto_continue => {
                action = Some(TuningAction::Continue);
            }
            Some(TuningPrompt::StartGpuLoad | TuningPrompt::ResumeGpuLoad) => {
                if self.skip_gpu {
                    action = Some(TuningAction::SkipPhase);
                } else {
                    let since = *self.gpu_prompt_since.get_or_insert(self.now);
                    if self
                        .start_gpu_after_s
                        .is_some_and(|after| self.now - since >= after)
                    {
                        self.gpu_load_on = true;
                    }
                }
            }
            Some(TuningPrompt::StopGpuLoad) => self.gpu_load_on = false,
            _ => self.gpu_prompt_since = None,
        }

        let mut loudness = None;
        if let Some(request) = &status.listen {
            if self.answered != Some(request.step_id)
                && self
                    .pending_listen
                    .is_none_or(|(id, _)| id != request.step_id)
            {
                self.pending_listen = Some((request.step_id, self.now + 4.0));
            }
        }
        if let Some((step_id, due)) = self.pending_listen {
            if self.now >= due && self.mic != Mic::Silent {
                let (level_db, spread_db) = self.mic_level();
                loudness = Some(LoudnessReport {
                    step_id,
                    level_db,
                    spread_db,
                    bands_db: vec![level_db; 24],
                    tones: self
                        .pump_whines_at
                        .filter(|at| (self.pump_percent - at).abs() < 5.0)
                        .map(|_| Tone {
                            hz: 3100.0,
                            prominence_db: 14.0,
                        })
                        .into_iter()
                        .collect(),
                    ..LoudnessReport::default()
                });
                self.answered = Some(step_id);
                self.pending_listen = None;
            }
        }

        ClientInput {
            last_seen_s: Some(self.now),
            cpu_load_running: self.cpu_load > 0.0,
            loudness,
            action,
            cancel: self.cancel_at.is_some_and(|at| self.now >= at),
            resumed: self.resume_at.is_some_and(|at| self.now >= at),
        }
    }

    pub fn tick(&mut self) -> Option<Outcome> {
        let observation = self.observe();
        let client = self.client();
        let output = match (&mut self.quick, &mut self.modes) {
            (Some(quick), _) => quick.tick(&observation, &client),
            (_, Some(modes)) => modes.tick(&observation, &client),
            _ => self.conductor.tick(&observation, &client),
        };
        let speeds = match &output.fans {
            FanCommand::Percent(speeds) => speeds.clone(),
            FanCommand::Each(fans) => fans.iter().map(|fans| fans[0]).collect(),
            FanCommand::Full => vec![100; self.commanded.len()],
            FanCommand::Release => vec![50; self.commanded.len()],
        };
        if speeds != self.commanded {
            self.applied.push_back((self.now, speeds.clone()));
            self.commanded = speeds;
        }
        self.last_cpu = observation.cpu_c.unwrap_or(self.last_cpu);
        let own = match self.pump_left {
            PumpLeft::Flat(percent) => f32::from(percent),
            PumpLeft::Steep => ((self.last_cpu - 40.0) * 2.0).clamp(0.0, 100.0),
        };
        self.pump_percent = match output.pump {
            PumpCommand::Percent(percent) if !self.pump_stuck => f32::from(percent),
            PumpCommand::Full if !self.pump_stuck => 100.0,
            _ => own,
        };
        self.pump_commands.push(output.pump);
        self.commands.push(output.fans.clone());
        self.statuses.push(output.status.clone());
        self.last_status = output.status;
        self.advance(1.0);
        self.now += 1.0;
        output.outcome
    }

    pub fn run(&mut self, limit_s: f64) -> Outcome {
        while self.now < limit_s {
            if let Some(outcome) = self.tick() {
                return outcome;
            }
        }
        panic!(
            "no outcome after {limit_s} s; last status {:?}",
            self.last_status
        );
    }
}
