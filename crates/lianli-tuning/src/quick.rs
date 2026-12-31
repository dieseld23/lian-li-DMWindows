//! The quick calibration: about ten minutes for a first set of modes, or for
//! a look at whether a PC still cools as it did in the full test. The groups
//! change speed together, so it cannot tell one group's cooling from
//! another's.

use crate::conductor::{
    reading, rpm_settled, AbortReason, Available, ClientInput, Dwell, FanCommand, GroupInfo,
    Observation, Outcome, Output, PreflightError, PumpCommand, Settle,
};
use crate::cooldown::Cooldown;
use crate::limits::{
    board_ceiling, hard_limit, soft_limit, COOLDOWN_SECONDS, HEAT_LOW_PERCENT, HEAT_MID_PERCENT,
    IDLE_BUSY_CPU_PERCENT, IDLE_BUSY_GPU_PERCENT, LOAD_START_SECONDS, QUICK_POINT_SECONDS,
    QUICK_REST_SECONDS, QUICK_SPEED_SECONDS, QUICK_TIMEOUT_SECONDS, SWEEP_STEP_STALE_SECONDS,
};
use crate::profile::{
    game_seed, warmer_than, BoardLimit, GroupRecord, MicRejection, PhaseNote, RunRecord,
};
use crate::settle::estimate;
use crate::sound::{shortened_seconds, SoundRecord, SoundRun};
use crate::spectrum::TONE_DB;
use crate::sweep::{all_spin, min_spin_percent, RawSweepStep, RpmTrace};
use crate::vigil::Vigil;
use lianli_shared::tuning::{
    HeatSource, MicrophoneSetup, Quantity, SteadyPoint, TempSensor, TuningAction, TuningDepth,
    TuningPhase, TuningPrompt, TuningReadings, TuningState, TuningStatus,
};
use serde::{Deserialize, Serialize};

/// The stretch at the end of a load point that its watts are taken from.
const RECENT_SECONDS: f32 = 30.0;
const REST_WINDOW_SECONDS: f32 = 40.0;
/// Below this a fan stands still. A little more than that is a slow fan: a
/// check-up must not take one that turns for one that stopped.
const STOPPED_RPM: u16 = 100;
/// How far the watts may be heading past what was read, as a share of it.
const POWER_TRUST: f32 = 0.05;
/// The speeds under load: full, medium and slow.
const LOAD_PERCENTS: [u8; 3] = [100, HEAT_MID_PERCENT, HEAT_LOW_PERCENT];

/// Everything a quick calibration measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickRecord {
    pub heat: RunRecord,
    /// Missing without a microphone that hears the fans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<SoundRecord>,
}

/// One speed all groups are sent to at once.
#[derive(Debug, Clone)]
struct Speeds {
    index: usize,
    since: f64,
    traces: Vec<RpmTrace>,
    looked_again: bool,
}

#[derive(Debug, Clone)]
struct Load {
    index: usize,
    /// Since when the app has been asked for load it has not started yet.
    waiting_since: Option<f64>,
    dwell: Dwell,
}

#[derive(Debug, Clone)]
enum Stage {
    /// Waits for the user to agree that a busy PC may be measured.
    Asking,
    Rest(Dwell),
    Speeds(Speeds),
    Sound(Box<SoundRun>),
    Load(Load),
    /// Every fan at full until the PC has shed the heat of the test.
    Ending(Cooldown),
    Done,
}

/// The quick calibration as a state machine. Like the conductor it holds no
/// clock and touches no hardware.
#[derive(Debug, Clone)]
pub struct QuickRun {
    run_id: u64,
    groups: Vec<GroupInfo>,
    available: Available,
    microphone: Option<MicrophoneSetup>,
    use_microphone: bool,
    /// The slowest speed tried per group.
    slowest: Vec<u8>,
    /// What the app loads, zero for every thread.
    load_threads: u32,
    fastest_rpm: Vec<Vec<u16>>,
    record: RunRecord,
    sound: Option<SoundRecord>,
    stage: Option<Stage>,
    vigil: Vigil,
    /// Per group, the speed it last arrived at and what it turned at there.
    arrived: Vec<Option<(u8, f32)>>,
    latest_rpm: Vec<Vec<u16>>,
    steps_done: u32,
    aborted: Option<AbortReason>,
    final_status: Option<TuningStatus>,
}

fn mean(rpm: &[u16]) -> f32 {
    rpm.iter().map(|rpm| f32::from(*rpm)).sum::<f32>() / rpm.len().max(1) as f32
}

/// How long a quick calibration takes.
pub fn estimated_seconds(groups: &[GroupInfo], pump: bool, use_microphone: bool) -> u32 {
    let sound = if use_microphone {
        shortened_seconds(groups, pump)
    } else {
        0
    };
    let speeds = SPEED_STEPS as f64 * QUICK_SPEED_SECONDS;
    let loads = LOAD_PERCENTS.len() as f64 * QUICK_POINT_SECONDS;
    (QUICK_REST_SECONDS + speeds + loads + COOLDOWN_SECONDS) as u32 + sound
}

/// The speeds below full that every group is sent to: medium, slow and its
/// slowest.
const SPEED_STEPS: usize = 3;

impl QuickRun {
    /// `full` is an earlier Fans and CPU part on the same fans, in the same
    /// order. It gives the slowest usable speeds and the load. Without it
    /// each group is tried at the slowest its firmware takes.
    pub fn new(
        run_id: u64,
        created_unix: u64,
        groups: Vec<GroupInfo>,
        available: Available,
        use_microphone: bool,
        microphone: Option<MicrophoneSetup>,
        full: Option<&RunRecord>,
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
        let full = full.filter(|full| full.groups.len() == groups.len());
        let found = full.map(|full| game_seed(full).group_min);
        // A CPU too hot for all of its threads was tested on some of them.
        let load_threads = full
            .map(|full| full.cpu_load_threads)
            .filter(|threads| (1..available.logical_cores).contains(threads))
            .unwrap_or(0);
        let slowest = groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let least = group.firmware_min_percent.clamp(1, 100);
                found
                    .as_ref()
                    .map_or(least, |found| found[index].clamp(least, 100))
            })
            .collect();
        let record = RunRecord {
            depth: TuningDepth::Quick,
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
            cpu_load_threads: if load_threads == 0 {
                available.logical_cores
            } else {
                load_threads
            },
            aio_header_fans: available.aio_header_fans,
            fans_together: true,
            known_cpu_limit: None,
            ..RunRecord::empty()
        };
        Ok(Self {
            run_id,
            microphone,
            use_microphone,
            slowest,
            load_threads,
            fastest_rpm: vec![Vec::new(); groups.len()],
            record,
            sound: None,
            stage: None,
            vigil: Vigil::default(),
            arrived: vec![None; groups.len()],
            latest_rpm: vec![Vec::new(); groups.len()],
            steps_done: 0,
            aborted: None,
            final_status: None,
            groups,
            available,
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
        self.track(obs);
        if !self.winding_down() {
            if let Some(reason) = self
                .vigil
                .reason(obs, client, QUICK_TIMEOUT_SECONDS, hard_limit)
            {
                self.abort(reason, now);
            }
        }
        let mut listening = None;
        let mut outcome = None;
        match self.stage.take().unwrap_or(Stage::Done) {
            Stage::Asking => {
                self.stage = Some(if client.action.is_some() {
                    self.vigil.started = now;
                    self.rest(now)
                } else {
                    Stage::Asking
                });
            }
            Stage::Rest(dwell) => self.advance_rest(dwell, obs, now),
            Stage::Speeds(speeds) => self.advance_speeds(speeds, obs, now),
            Stage::Sound(mut run) => {
                // The user has already agreed to measure a busy PC.
                let agreed = ClientInput {
                    action: Some(TuningAction::Continue),
                    ..client.clone()
                };
                let mut output = run.tick(obs, &agreed);
                let ended = output.outcome.take();
                self.stage = Some(Stage::Sound(run));
                match ended {
                    Some(ended) => outcome = self.after_sound(ended, now),
                    None => listening = Some(output),
                }
            }
            Stage::Load(load) => self.advance_load(load, obs, client, now),
            Stage::Ending(mut cooldown) => {
                if cooldown.is_over(&self.vigil.temperatures, obs) {
                    outcome = Some(self.close());
                } else {
                    self.stage = Some(Stage::Ending(cooldown));
                }
            }
            Stage::Done => outcome = Some(self.close()),
        }
        let (fans, pump) = match &listening {
            Some(output) => (output.fans.clone(), output.pump),
            None => self.command(),
        };
        let listening = listening.map(|output| output.status);
        let status = self.status(obs, listening, now);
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

    fn close(&mut self) -> Outcome {
        self.stage = Some(Stage::Done);
        match self.aborted {
            Some(reason) => Outcome::Aborted(reason),
            None => self.finished(),
        }
    }

    fn begin(&mut self, obs: &Observation, now: f64) {
        let sensors = self.available.sources.keys().copied();
        self.vigil = Vigil::new(sensors, self.groups.len(), now);
        let over = |usage: Option<f32>, most: f32| usage.is_some_and(|usage| usage > most);
        let busy = over(obs.cpu_usage, IDLE_BUSY_CPU_PERCENT)
            || over(obs.gpu_usage, IDLE_BUSY_GPU_PERCENT);
        self.stage = Some(if busy { Stage::Asking } else { self.rest(now) });
    }

    /// Every fan is held at full until the PC is cool. Nothing may cut that
    /// short, not even the user.
    fn winding_down(&self) -> bool {
        match &self.stage {
            Some(Stage::Ending(_) | Stage::Done) => true,
            Some(Stage::Sound(run)) => run.winding_down(),
            _ => false,
        }
    }

    fn rest(&self, now: f64) -> Stage {
        Stage::Rest(Dwell::new(vec![100; self.groups.len()], now))
    }

    fn track(&mut self, obs: &Observation) {
        self.vigil.see(obs);
        for extra in &obs.extras {
            let drive = board_ceiling(&extra.name).is_none();
            if drive && !self.record.drives.contains(&extra.name) {
                self.record.drives.push(extra.name.clone());
            }
        }
        for (group, rpm) in obs.rpm.iter().enumerate().take(self.groups.len()) {
            if let Some(rpm) = rpm {
                self.latest_rpm[group].clone_from(rpm);
            }
        }
    }

    fn abort(&mut self, reason: AbortReason, now: f64) {
        self.aborted = Some(reason);
        // Only a PC that may be warm needs its fans held at full.
        let warm = matches!(self.stage, Some(Stage::Load(_)))
            || matches!(
                reason,
                AbortReason::HardLimit(_) | AbortReason::SensorLost(_)
            );
        self.stage = Some(if warm {
            Stage::Ending(Cooldown::new(now))
        } else {
            Stage::Done
        });
    }

    fn soft_hit(&self, obs: &Observation) -> Option<(TempSensor, f32)> {
        self.available.sources.keys().find_map(|sensor| {
            reading(obs, *sensor)
                .filter(|value| *value >= soft_limit(*sensor))
                .map(|value| (*sensor, value))
        })
    }

    fn advance_rest(&mut self, mut dwell: Dwell, obs: &Observation, now: f64) {
        dwell.sample(obs);
        // The fastest each fan was seen at: one report that missed a fan
        // must not make it a dead one.
        for (fastest, rpm) in self.fastest_rpm.iter_mut().zip(&self.latest_rpm) {
            fastest.resize(rpm.len(), 0);
            for (fastest, rpm) in fastest.iter_mut().zip(rpm) {
                *fastest = (*fastest).max(*rpm);
            }
        }
        if now - dwell.started < QUICK_REST_SECONDS {
            self.stage = Some(Stage::Rest(dwell));
            return;
        }
        // An idle CPU's temperature jumps by several degrees for a moment.
        self.record.baseline = dwell
            .series
            .iter()
            .filter_map(|(quantity, series)| Some((*quantity, middle(series)?)))
            .collect();
        self.record.idle_power = middle(&dwell.cpu_power)
            .map(|watts| (HeatSource::Cpu, watts))
            .into_iter()
            .collect();
        for (group, rpm) in self.fastest_rpm.iter().enumerate() {
            self.record.groups[group].sweep.push(RawSweepStep {
                pwm_percent: 100,
                rpm: rpm.clone(),
            });
            self.record.groups[group].levels_db.push(None);
            self.arrived[group] = Some((100, mean(rpm)));
        }
        self.steps_done += 1;
        self.stage = Some(self.speeds(0, now));
    }

    fn speeds(&self, index: usize, now: f64) -> Stage {
        Stage::Speeds(Speeds {
            index,
            since: now,
            traces: vec![RpmTrace::default(); self.groups.len()],
            looked_again: false,
        })
    }

    fn speeds_at(&self, index: usize) -> Vec<u8> {
        let least = |percent: u8| self.slowest.iter().map(move |slow| (*slow).max(percent));
        match index {
            0 => least(HEAT_MID_PERCENT).collect(),
            1 => least(HEAT_LOW_PERCENT).collect(),
            _ => self.slowest.clone(),
        }
    }

    fn advance_speeds(&mut self, mut speeds: Speeds, obs: &Observation, now: f64) {
        // Nothing of the test's own is loaded yet, so another program heats
        // the PC, and slower fans are not for it.
        if let Some((sensor, _)) = self.soft_hit(obs) {
            self.abort(AbortReason::HardLimit(sensor), now);
            return;
        }
        let asked = self.speeds_at(speeds.index);
        let mut settled = Vec::with_capacity(asked.len());
        for (group, trace) in speeds.traces.iter_mut().enumerate() {
            if let Some(rpm) = obs.rpm.get(group).cloned().flatten() {
                trace.push(rpm, now);
            }
            let before = self.arrived[group].map(|(percent, rpm)| (group, percent, rpm));
            settled.push(rpm_settled(
                speeds.since,
                trace,
                before,
                group,
                asked[group],
                now,
                SWEEP_STEP_STALE_SECONDS,
            ));
        }
        if settled.contains(&Settle::Waiting) {
            self.stage = Some(Stage::Speeds(speeds));
            return;
        }
        let stands = |trace: &RpmTrace| trace.last().is_some_and(|rpm| !all_spin(rpm));
        if !speeds.looked_again && speeds.traces.iter().any(stands) {
            // A fan is only taken as stopped once fresh reports say so again.
            for (group, trace) in speeds.traces.iter().enumerate() {
                if let Some(rpm) = trace.last().filter(|_| settled[group] == Settle::Settled) {
                    self.arrived[group] = Some((asked[group], mean(rpm)));
                }
            }
            speeds.looked_again = true;
            speeds.since = now;
            speeds.traces = vec![RpmTrace::default(); self.groups.len()];
            self.stage = Some(Stage::Speeds(speeds));
            return;
        }
        for (group, trace) in speeds.traces.iter().enumerate() {
            let percent = asked[group];
            let sweep = &mut self.record.groups[group].sweep;
            let known = sweep.iter().any(|step| step.pwm_percent == percent);
            // A speed the fans never reported says nothing about this step.
            let Some(rpm) = trace.last().filter(|_| settled[group] == Settle::Settled) else {
                continue;
            };
            self.arrived[group] = Some((percent, mean(rpm)));
            if known {
                continue;
            }
            sweep.push(RawSweepStep {
                pwm_percent: percent,
                rpm: rpm.clone(),
            });
            let spins = all_spin(rpm);
            self.record.groups[group].levels_db.push(None);
            if !spins {
                let stalled = &mut self.record.groups[group].stalled_at;
                *stalled = (*stalled).max(Some(percent));
            }
        }
        self.steps_done += 1;
        if speeds.index + 1 < SPEED_STEPS {
            self.stage = Some(self.speeds(speeds.index + 1, now));
            return;
        }
        self.stage = Some(self.listen_or_load(now));
    }

    fn minimums(&self) -> Vec<u8> {
        self.record
            .groups
            .iter()
            .map(|group| min_spin_percent(&group.sweep))
            .collect()
    }

    fn listen_or_load(&mut self, now: f64) -> Stage {
        if !self.use_microphone {
            return self.load(0, now);
        }
        let run = SoundRun::shortened(
            self.run_id,
            self.record.created_unix,
            self.groups.clone(),
            self.available.clone(),
            self.microphone,
            self.minimums(),
        );
        match run {
            Ok(run) => Stage::Sound(Box::new(run)),
            Err(_) => self.load(0, now),
        }
    }

    /// Goes on without the sound where the microphone was no use. What ended
    /// the listening for the PC's sake ends the run.
    fn after_sound(&mut self, ended: Outcome, now: f64) -> Option<Outcome> {
        match ended {
            Outcome::Sounded(record) => self.sound = Some(*record),
            Outcome::Aborted(AbortReason::NotHeard) => {
                self.record.mic_rejected = Some(MicRejection::NoDifference);
            }
            Outcome::Aborted(AbortReason::MicrophoneLost) => {
                self.record.mic_rejected = Some(MicRejection::Unavailable);
            }
            Outcome::Aborted(reason) => {
                // The fans were held at full for a while already.
                self.aborted = Some(reason);
                return Some(self.close());
            }
            _ => {}
        }
        self.steps_done = self.steps_before_load();
        self.stage = Some(self.load(0, now));
        None
    }

    fn load_speeds(&self, index: usize) -> Vec<u8> {
        self.minimums()
            .into_iter()
            .map(|least| least.max(LOAD_PERCENTS[index]))
            .collect()
    }

    fn load(&self, index: usize, now: f64) -> Stage {
        Stage::Load(Load {
            index,
            waiting_since: Some(now),
            dwell: Dwell::new(self.load_speeds(index), now),
        })
    }

    fn advance_load(&mut self, mut load: Load, obs: &Observation, client: &ClientInput, now: f64) {
        if let Some((sensor, celsius)) = self.soft_hit(obs) {
            // Slower fans can only do worse, so the load ends here.
            if load.index == 0 {
                self.record.phase_notes.push(PhaseNote::LimitAtFullSpeed {
                    source: HeatSource::Cpu,
                    sensor,
                    celsius,
                });
            } else {
                load.dwell.sample(obs);
                self.record_point(&load.dwell, true, now);
            }
            self.cool_down(now);
            return;
        }
        if !client.cpu_load_running {
            let since = *load.waiting_since.get_or_insert(now);
            if now - since > LOAD_START_SECONDS {
                self.abort(AbortReason::AppSilent, now);
                return;
            }
            self.stage = Some(Stage::Load(load));
            return;
        }
        if load.waiting_since.take().is_some() {
            load.dwell = Dwell::new(self.load_speeds(load.index), now);
        }
        load.dwell.sample(obs);
        if now - load.dwell.started < QUICK_POINT_SECONDS {
            self.stage = Some(Stage::Load(load));
            return;
        }
        let blocked = self.record_point(&load.dwell, false, now);
        self.steps_done += 1;
        let next = load.index + 1;
        let same = |index: usize| self.load_speeds(index) == load.dwell.speeds;
        if blocked || next == LOAD_PERCENTS.len() || same(next) {
            self.cool_down(now);
            return;
        }
        self.stage = Some(Stage::Load(Load {
            index: next,
            waiting_since: None,
            dwell: Dwell::new(self.load_speeds(next), now),
        }));
    }

    fn cool_down(&mut self, now: f64) {
        self.stage = Some(Stage::Ending(Cooldown::new(now)));
    }

    /// Returns whether a motherboard or drive temperature was over its
    /// ceiling with the fans slowed.
    fn record_point(&mut self, dwell: &Dwell, limit_reached: bool, now: f64) -> bool {
        let at_full = dwell.speeds.iter().all(|speed| *speed == 100);
        let mut blocked = false;
        for (name, (celsius, ceiling)) in &dwell.extras {
            let known = self
                .record
                .board_limits
                .iter()
                .any(|limit| limit.name == *name);
            if celsius <= ceiling || known {
                continue;
            }
            blocked |= !at_full;
            self.record.board_limits.push(BoardLimit {
                name: name.clone(),
                celsius: *celsius,
                speeds: dwell.speeds.clone(),
            });
        }
        self.record.points.push(SteadyPoint {
            source: Some(HeatSource::Cpu),
            speeds: dwell.speeds.clone(),
            values: if limit_reached {
                dwell.means()
            } else {
                dwell.steady_values()
            },
            limit_reached,
            low_confidence: true,
            power_w: recent_power(dwell),
            blocked,
            extras: dwell
                .extras
                .iter()
                .map(|(name, (celsius, _))| (name.clone(), *celsius))
                .collect(),
            at_s: Some((now - self.vigil.started) as f32),
            load_threads: None,
        });
        if at_full && !limit_reached {
            let means = dwell.means();
            self.record.cpu_gap = means
                .get(&Quantity::Cpu)
                .zip(means.get(&Quantity::Liquid))
                .map(|(cpu, liquid)| cpu - liquid);
        }
        blocked
    }

    fn finished(&self) -> Outcome {
        Outcome::Quick(Box::new(QuickRecord {
            heat: self.record.clone(),
            sound: self.sound.clone(),
        }))
    }

    fn command(&self) -> (FanCommand, PumpCommand) {
        // At full the pump cannot pass for an effect of the fans.
        let pump = if self.available.pump.is_some() {
            PumpCommand::Full
        } else {
            PumpCommand::Leave
        };
        match &self.stage {
            Some(Stage::Speeds(speeds)) => {
                (FanCommand::Percent(self.speeds_at(speeds.index)), pump)
            }
            Some(Stage::Load(load)) => (FanCommand::Percent(load.dwell.speeds.clone()), pump),
            Some(Stage::Done) | None => (FanCommand::Release, PumpCommand::Leave),
            Some(Stage::Asking) => (FanCommand::Full, PumpCommand::Leave),
            Some(Stage::Rest(_) | Stage::Sound(_) | Stage::Ending(_)) => (FanCommand::Full, pump),
        }
    }

    /// The steps up to the CPU load, and the listening's share of them.
    fn steps_before_load(&self) -> u32 {
        1 + SPEED_STEPS as u32 + u32::from(self.use_microphone)
    }

    fn status(&self, obs: &Observation, listening: Option<TuningStatus>, now: f64) -> TuningStatus {
        let listening = listening.unwrap_or_default();
        let step_count = self.steps_before_load() + LOAD_PERCENTS.len() as u32;
        let state = match (&self.stage, self.aborted) {
            (Some(Stage::Done), Some(_)) => TuningState::Aborted,
            (Some(Stage::Done), None) => TuningState::Finished,
            _ => TuningState::Running,
        };
        let phase = match &self.stage {
            Some(Stage::Asking | Stage::Rest(_)) => TuningPhase::Baseline,
            _ if self.winding_down() => TuningPhase::Cooldown,
            Some(Stage::Speeds(_)) => TuningPhase::Sweep,
            Some(Stage::Sound(_)) => TuningPhase::Sound,
            Some(Stage::Load(_)) => TuningPhase::CpuHeat,
            _ => TuningPhase::Cooldown,
        };
        let total = estimated_seconds(
            &self.groups,
            self.available.pump.is_some(),
            self.use_microphone,
        );
        let left = match &self.stage {
            Some(Stage::Ending(cooldown)) => cooldown.left(now),
            Some(Stage::Sound(run)) if run.winding_down() => {
                f64::from(listening.eta_seconds.unwrap_or(0))
            }
            _ => f64::from(total) - (now - self.vigil.started),
        };
        TuningStatus {
            state,
            run_id: Some(self.run_id),
            phase: Some(phase),
            step: (self.steps_done + 1).min(step_count),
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
            wants_cpu_load: matches!(self.stage, Some(Stage::Load(_))),
            cpu_load_threads: self.load_threads,
            listen: listening.listen,
            prompt: matches!(self.stage, Some(Stage::Asking)).then_some(TuningPrompt::IdleBusy),
            focus: listening.focus,
            cooling: match &self.stage {
                Some(Stage::Ending(_)) => self.vigil.temperatures.warmest(now),
                _ => listening.cooling,
            },
            error: self.aborted.map(AbortReason::english).or(listening.error),
            error_ui: self.aborted.map(AbortReason::ui).or(listening.error_ui),
            ..TuningStatus::default()
        }
    }
}

fn stopped(rpm: &[u16]) -> bool {
    rpm.is_empty() || rpm.iter().any(|rpm| *rpm < STOPPED_RPM)
}

/// Notes the speeds at which another look saw a fan of this group stand
/// still, so that nothing goes that slow again.
pub fn take_stops(group: &mut GroupRecord, seen: &GroupRecord) {
    for step in seen.sweep.iter().filter(|step| stopped(&step.rpm)) {
        group.stalled_at = group.stalled_at.max(Some(step.pwm_percent));
        let known = group
            .sweep
            .iter_mut()
            .find(|known| known.pwm_percent == step.pwm_percent);
        match known {
            Some(known) => known.rpm.clone_from(&step.rpm),
            None => {
                // Both lists run beside the speeds.
                group.levels_db.resize(group.sweep.len(), None);
                group.levels_db.push(None);
                if !group.tones_db.is_empty() {
                    group.tones_db.push(TONE_DB);
                }
                group.sweep.push(step.clone());
            }
        }
    }
}

/// Brings what a quick calibration saw into the full test it follows: a
/// speed at which a fan no longer turns, a limit the PC did not reach then,
/// and whether it still cools as it did. The rest the full test measured
/// better.
pub fn check_up(full: &mut RunRecord, quick: &RunRecord) {
    for (index, (group, seen)) in full.groups.iter_mut().zip(&quick.groups).enumerate() {
        let at_full = seen.sweep.iter().find(|step| step.pwm_percent == 100);
        let dead: Vec<usize> = at_full
            .iter()
            .flat_map(|step| step.rpm.iter().enumerate())
            .filter(|(_, rpm)| **rpm < STOPPED_RPM)
            .map(|(fan, _)| fan)
            .collect();
        // No speed helps a fan that stands still at full.
        if dead.is_empty() {
            take_stops(group, seen);
        }
        let notes = dead
            .into_iter()
            .map(|fan| PhaseNote::FanDead { group: index, fan });
        full.phase_notes.extend(notes);
    }
    if full.cpu_load_threads != quick.cpu_load_threads {
        return;
    }
    if take_limits(full, quick) {
        full.phase_notes.push(PhaseNote::LimitSinceFullTest);
    } else if let Some(warmer_percent) = warmer_than(full, quick) {
        full.phase_notes
            .push(PhaseNote::SinceFullTest { warmer_percent });
    }
}

/// Whether the quick calibration met a limit that the full test did not at
/// the same speeds. Those speeds are then barred under full load.
fn take_limits(full: &mut RunRecord, quick: &RunRecord) -> bool {
    let at_full_speed = |record: &RunRecord| {
        record.phase_notes.iter().any(|note| {
            matches!(
                note,
                PhaseNote::LimitAtFullSpeed {
                    source: HeatSource::Cpu,
                    ..
                }
            )
        })
    };
    let mut met = at_full_speed(quick) && !at_full_speed(full);
    for point in quick
        .points
        .iter()
        .filter(|point| point.limit_reached || point.blocked)
    {
        let same = full.points.iter_mut().find(|known| {
            known.source == point.source
                && known.load_threads.is_none()
                && known.speeds == point.speeds
        });
        match same {
            Some(known) if known.limit_reached || known.blocked => {}
            Some(known) if point.blocked => {
                known.blocked = true;
                met = true;
            }
            _ => {
                full.points.push(SteadyPoint {
                    limit_reached: true,
                    ..point.clone()
                });
                met = true;
            }
        }
    }
    for limit in &quick.board_limits {
        if !full
            .board_limits
            .iter()
            .any(|known| known.name == limit.name)
        {
            full.board_limits.push(limit.clone());
        }
    }
    met
}

/// The median over the end of the rest.
fn middle(series: &[(f32, f32)]) -> Option<f32> {
    let last = series.last()?.0;
    let mut recent: Vec<f32> = series
        .iter()
        .filter(|sample| sample.0 >= last - REST_WINDOW_SECONDS)
        .map(|sample| sample.1)
        .collect();
    recent.sort_by(f32::total_cmp);
    recent.get(recent.len() / 2).copied()
}

/// The CPU's watts at the end of a stretch, or where they are heading when
/// that is close by: at its limit a CPU gives up power as the cooler warms.
fn recent_power(dwell: &Dwell) -> Option<f32> {
    let recent = Dwell::mean_over(&dwell.cpu_power, RECENT_SECONDS)?;
    let heading = estimate(&dwell.cpu_power).map(|estimate| estimate.asymptote);
    Some(
        heading
            .filter(|watts| (watts - recent).abs() <= POWER_TRUST * recent)
            .unwrap_or(recent),
    )
}

#[cfg(test)]
mod tests;
