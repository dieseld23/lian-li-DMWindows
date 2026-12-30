//! Runs parts of the calibration one after another while nobody uses the PC.
//!
//! It lives here because the app has to be there anyway: it loads the CPU
//! and listens. The plan is kept in a file, so it outlives the app. Nothing starts before the PC has been left alone, since both
//! a user and other programs spoil what is measured.

use crate::away::{cpu_times, unused_seconds, Awake};
use crate::command_error::CommandError;
use crate::tuning_session;
use lianli_shared::ipc::IpcRequest;
use lianli_shared::tuning::{
    TuningAction, TuningDepth, TuningOptions, TuningPart, TuningPrompt, TuningState, TuningStatus,
};
use lianli_shared::ui_message::UiMessage;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TICK: Duration = Duration::from_secs(5);
const UNUSED_SECONDS: f64 = 300.0;
const QUIET_CPU_PERCENT: f32 = 20.0;
/// How long the PC has to stay quiet before a part starts.
const QUIET_SECONDS: f64 = 60.0;
/// Between two parts, for the heat of one to leave.
const PAUSE_SECONDS: f64 = 120.0;
const GIVE_UP_SECONDS: f64 = 12.0 * 3600.0;
/// A part that finds the PC busy as it begins waits this long at most.
const BUSY_START_SECONDS: f64 = 1200.0;
const SILENT_SECONDS: f64 = 60.0;
/// A test that was cut off is begun once more. If that is cut off as well,
/// the test may be what brings the PC down.
const MOST_TRIES: u8 = 2;
const FILE_NAME: &str = "planned-tests.json";
const CANCELLED: &str = "daemon.tuning.abort.cancelled";
/// Each builds on what those before it found. The game part needs someone
/// to start the game.
const ORDER: [TuningPart; 5] = [
    TuningPart::Sound,
    TuningPart::FansCpu,
    TuningPart::Pump,
    TuningPart::Modes,
    TuningPart::Quick,
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub parts: Vec<TuningPart>,
    /// Not before this, in seconds since 1970. Missing for as soon as the PC
    /// is left alone.
    #[serde(default)]
    pub begins_unix: Option<u64>,
    #[serde(default)]
    pub microphone: Option<String>,
    #[serde(default)]
    pub use_microphone: bool,
    #[serde(default)]
    pub include_card: bool,
    #[serde(default)]
    pub enhanced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outcome {
    Waiting,
    Running,
    Finished,
    Failed {
        error: String,
        ui: Option<UiMessage>,
    },
    /// Someone or something kept the PC busy.
    Busy,
    /// The user stopped the rest.
    Stopped,
    /// The app was not there when its time came.
    Missed,
    /// The app or the PC went down during it, more than once.
    CutOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitsFor {
    Time,
    /// Nobody may have used the PC for a while.
    User,
    /// Something keeps the CPU busy, or another calibration runs.
    Programs,
    Pause,
    /// It does not answer, or does not know these tests.
    Daemon,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub part: TuningPart,
    #[serde(flatten)]
    pub outcome: Outcome,
    /// How often it was begun.
    #[serde(default)]
    pub tries: u8,
}

/// What the file holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Saved {
    plan: Plan,
    entries: Vec<Entry>,
    made_at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    pub begins_unix: Option<u64>,
    pub entries: Vec<Entry>,
    pub waits_for: Option<WaitsFor>,
    pub over: bool,
}

/// What a tick found.
#[derive(Debug, Clone, Default)]
struct Seen {
    now: f64,
    unused_s: Option<f64>,
    cpu_percent: Option<f32>,
    /// Missing while the daemon does not answer.
    status: Option<TuningStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Nothing,
    Start(TuningPart),
    /// Go on although the PC looked busy: it no longer is.
    Continue,
    Cancel,
}

#[derive(Debug, Clone)]
struct Schedule {
    plan: Plan,
    entries: Vec<Entry>,
    made_at: f64,
    not_before: f64,
    paused: bool,
    quiet_since: Option<f64>,
    waits_for: Option<WaitsFor>,
    running: Option<Running>,
}

#[derive(Debug, Clone, Copy)]
struct Running {
    index: usize,
    run_id: u64,
    asked_since: Option<f64>,
    gave_up: bool,
    last_heard: f64,
}

impl Schedule {
    fn new(plan: Plan, now: f64) -> Self {
        let wanted = ORDER.into_iter().filter(|part| plan.parts.contains(part));
        Self {
            entries: wanted
                .map(|part| Entry {
                    part,
                    outcome: Outcome::Waiting,
                    tries: 0,
                })
                .collect(),
            made_at: now,
            not_before: plan.begins_unix.map_or(now, |at| at as f64),
            paused: false,
            quiet_since: None,
            waits_for: None,
            running: None,
            plan,
        }
    }

    /// Goes on with a plan from before the app was closed.
    fn resume(saved: Saved, now: f64) -> Self {
        let mut schedule = Self::new(saved.plan, saved.made_at);
        schedule.entries = saved.entries;
        for entry in &mut schedule.entries {
            if entry.outcome == Outcome::Running {
                entry.outcome = if entry.tries < MOST_TRIES {
                    Outcome::Waiting
                } else {
                    Outcome::CutOff
                };
            }
        }
        if now - schedule.not_before.max(schedule.made_at) > GIVE_UP_SECONDS {
            schedule.end_rest(&Outcome::Missed);
        }
        // The heat of a test that was cut off has to leave.
        schedule.not_before = schedule.not_before.max(now + PAUSE_SECONDS);
        schedule.paused = schedule.not_before <= now + PAUSE_SECONDS;
        schedule
    }

    fn saved(&self) -> Saved {
        Saved {
            plan: self.plan.clone(),
            entries: self.entries.clone(),
            made_at: self.made_at,
        }
    }

    fn next(&self) -> Option<usize> {
        let waits = |entry: &Entry| entry.outcome == Outcome::Waiting;
        self.entries.iter().position(waits)
    }

    fn over(&self) -> bool {
        self.running.is_none() && self.next().is_none()
    }

    fn end_rest(&mut self, outcome: &Outcome) {
        for entry in &mut self.entries {
            if entry.outcome == Outcome::Waiting {
                entry.outcome = outcome.clone();
            }
        }
        self.waits_for = None;
    }

    /// What keeps the next part from starting, if anything does.
    fn hindrance(seen: &Seen) -> Option<WaitsFor> {
        let Some(status) = &seen.status else {
            return Some(WaitsFor::Daemon);
        };
        let calibrating = status.state == TuningState::Running;
        // Where the app cannot tell, someone may be there.
        if seen.unused_s.is_none_or(|unused| unused < UNUSED_SECONDS) {
            return Some(WaitsFor::User);
        }
        let busy = seen.cpu_percent.is_some_and(|cpu| cpu > QUIET_CPU_PERCENT);
        (busy || calibrating).then_some(WaitsFor::Programs)
    }

    fn step(&mut self, seen: &Seen) -> Step {
        if let Some(running) = self.running.take() {
            return self.follow(running, seen);
        }
        let Some(next) = self.next() else {
            return Step::Nothing;
        };
        if seen.now < self.not_before {
            self.quiet_since = None;
            self.waits_for = Some(if self.paused {
                WaitsFor::Pause
            } else {
                WaitsFor::Time
            });
            return Step::Nothing;
        }
        if seen.now - self.not_before.max(self.made_at) > GIVE_UP_SECONDS {
            let outcome = match self.waits_for {
                Some(WaitsFor::Daemon) => daemon_lost(),
                _ => Outcome::Busy,
            };
            self.end_rest(&outcome);
            return Step::Nothing;
        }
        if let Some(waits_for) = Self::hindrance(seen) {
            self.quiet_since = None;
            self.waits_for = Some(waits_for);
            return Step::Nothing;
        }
        let since = *self.quiet_since.get_or_insert(seen.now);
        if seen.now - since < QUIET_SECONDS {
            return Step::Nothing;
        }
        self.waits_for = None;
        self.quiet_since = None;
        Step::Start(self.entries[next].part)
    }

    /// Takes what asking for the next part led to.
    fn started(&mut self, result: Result<u64, CommandError>, now: f64) {
        let Some(index) = self.next() else { return };
        self.entries[index].tries += 1;
        match result {
            Ok(run_id) => {
                self.entries[index].outcome = Outcome::Running;
                self.running = Some(Running {
                    index,
                    run_id,
                    asked_since: None,
                    gave_up: false,
                    last_heard: now,
                });
            }
            Err(error) => {
                self.entries[index].outcome = Outcome::Failed {
                    error: error.message,
                    ui: error.ui,
                };
            }
        }
    }

    fn follow(&mut self, mut running: Running, seen: &Seen) -> Step {
        let ours = |status: &&TuningStatus| status.run_id == Some(running.run_id);
        let Some(status) = seen.status.as_ref().filter(ours) else {
            if seen.now - running.last_heard > SILENT_SECONDS {
                self.finish(running, daemon_lost(), seen.now);
            } else {
                self.running = Some(running);
            }
            return Step::Nothing;
        };
        running.last_heard = seen.now;
        match status.state {
            TuningState::Finished => self.finish(running, Outcome::Finished, seen.now),
            TuningState::Aborted | TuningState::Idle => {
                let by_user = status
                    .error_ui
                    .as_ref()
                    .is_some_and(|ui| ui.key == CANCELLED);
                let outcome = match (running.gave_up, by_user) {
                    (true, _) => Outcome::Busy,
                    (false, true) => Outcome::Stopped,
                    (false, false) => Outcome::Failed {
                        error: status.error.clone().unwrap_or_default(),
                        ui: status.error_ui.clone(),
                    },
                };
                let stop = outcome == Outcome::Stopped;
                self.finish(running, outcome, seen.now);
                if stop {
                    self.end_rest(&Outcome::Stopped);
                }
            }
            TuningState::Running => {
                let step = self.answer(&mut running, status, seen);
                self.running = Some(running);
                return step;
            }
        }
        Step::Nothing
    }

    /// Nobody is there to answer what the daemon asks when the PC is busy.
    fn answer(&mut self, running: &mut Running, status: &TuningStatus, seen: &Seen) -> Step {
        if status.prompt != Some(TuningPrompt::IdleBusy) || running.gave_up {
            running.asked_since = None;
            return Step::Nothing;
        }
        let since = *running.asked_since.get_or_insert(seen.now);
        if seen.cpu_percent.is_none_or(|cpu| cpu <= QUIET_CPU_PERCENT) {
            return Step::Continue;
        }
        if seen.now - since > BUSY_START_SECONDS {
            running.gave_up = true;
            return Step::Cancel;
        }
        Step::Nothing
    }

    fn finish(&mut self, running: Running, outcome: Outcome, now: f64) {
        self.entries[running.index].outcome = outcome;
        self.not_before = now + PAUSE_SECONDS;
        self.paused = true;
    }

    fn options(&self, part: TuningPart) -> TuningOptions {
        TuningOptions {
            part,
            depth: TuningDepth::Quick,
            use_microphone: part == TuningPart::Sound
                || (matches!(part, TuningPart::Quick | TuningPart::Modes)
                    && self.plan.use_microphone),
            include_gpu: false,
            include_pump: true,
            include_card: part == TuningPart::Sound && self.plan.include_card,
            enhanced: part == TuningPart::Sound && self.plan.enhanced,
            microphone: None,
        }
    }

    fn view(&self) -> View {
        View {
            begins_unix: self.plan.begins_unix,
            entries: self.entries.clone(),
            waits_for: self.waits_for,
            over: self.over(),
        }
    }
}

fn daemon_lost() -> Outcome {
    Outcome::Failed {
        error: "The daemon stopped answering".into(),
        ui: Some(UiMessage::new("gui.tuning.daemonLost")),
    }
}

struct Shared {
    schedule: Mutex<Schedule>,
    stop: AtomicBool,
}

static CURRENT: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
static FILE: OnceLock<PathBuf> = OnceLock::new();

fn write(path: &Path, saved: &Saved) -> anyhow::Result<()> {
    let directory = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json::to_vec(saved)?)?;
    file.persist(path)?;
    Ok(())
}

fn read(path: &Path) -> Option<Saved> {
    let text = std::fs::read(path).ok()?;
    serde_json::from_slice(&text)
        .inspect_err(|error| tracing::warn!("The planned tests could not be read: {error}"))
        .ok()
}

/// A plan that cannot be saved still runs while the app does.
fn save(saved: &Saved) {
    let Some(path) = FILE.get() else { return };
    if let Err(error) = write(path, saved) {
        tracing::warn!("The planned tests could not be saved: {error:#}");
    }
}

fn current() -> Option<Arc<Shared>> {
    CURRENT.lock().ok().and_then(|current| current.clone())
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

fn read_status() -> Result<TuningStatus, String> {
    let data = crate::ipc::send(IpcRequest::GetTuningStatus).map_err(|error| error.message)?;
    serde_json::from_value(data).map_err(|error| error.to_string())
}

fn busy_percent(before: Option<(u64, u64)>, now: Option<(u64, u64)>) -> Option<f32> {
    let (before, now) = before.zip(now)?;
    let total = now.0.checked_sub(before.0).filter(|total| *total > 0)?;
    let idle = now.1.saturating_sub(before.1).min(total);
    Some(100.0 * (1.0 - idle as f32 / total as f32))
}

/// Not once the plan was dropped or another one took its place.
fn save_current(shared: &Arc<Shared>, saved: &Saved) {
    if let Ok(current) = CURRENT.lock() {
        if current.as_ref().is_some_and(|now| Arc::ptr_eq(now, shared)) {
            save(saved);
        }
    }
}

fn keep(shared: &Arc<Shared>) {
    // The PC has to be awake when the time comes.
    let _awake = Awake::hold();
    let mut times = cpu_times();
    let mut answers = true;
    while !shared.stop.load(Ordering::Acquire) {
        std::thread::sleep(TICK);
        let now_times = cpu_times();
        let status = read_status();
        if let (true, Err(error)) = (answers, &status) {
            tracing::warn!("The planned tests wait for the daemon: {error}");
        }
        answers = status.is_ok();
        let seen = Seen {
            now: unix_now(),
            unused_s: unused_seconds(),
            cpu_percent: busy_percent(times, now_times),
            status: status.ok(),
        };
        times = now_times;
        let (step, options, microphone) = {
            let Ok(mut schedule) = shared.schedule.lock() else {
                return;
            };
            let before = schedule.saved();
            let step = schedule.step(&seen);
            let after = schedule.saved();
            if after != before {
                save_current(shared, &after);
            }
            let options = match step {
                Step::Start(part) => Some(schedule.options(part)),
                _ => None,
            };
            if schedule.over() {
                return;
            }
            (step, options, schedule.plan.microphone.clone())
        };
        match step {
            Step::Nothing => {}
            Step::Continue => tuning_session::act(TuningAction::Continue),
            Step::Cancel => {
                if let Err(error) = tuning_session::cancel() {
                    tracing::warn!("A scheduled test could not be cancelled: {}", error.message);
                }
            }
            Step::Start(_) if shared.stop.load(Ordering::Acquire) => return,
            Step::Start(_) => {
                let Some(options) = options else { continue };
                let result = tuning_session::start(options, microphone);
                if let Ok(mut schedule) = shared.schedule.lock() {
                    schedule.started(result, unix_now());
                    save_current(shared, &schedule.saved());
                }
            }
        }
    }
}

/// Drops what has not begun. A part that runs goes on until it is cancelled.
fn stop() {
    if let Ok(mut current) = CURRENT.lock() {
        if let Some(shared) = current.take() {
            shared.stop.store(true, Ordering::Release);
        }
        if let Some(path) = FILE.get() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[tauri::command]
pub fn tuning_schedule_available() -> bool {
    unused_seconds().is_some()
}

#[tauri::command]
pub fn tuning_schedule_set(plan: Plan) -> Result<(), CommandError> {
    if !tuning_schedule_available() {
        return Err(CommandError::ui(
            "Calibrations can only be planned on Windows for now: elsewhere the app cannot tell whether someone is using the PC",
            UiMessage::new("gui.tuning.planNeedsIdleDetection"),
        ));
    }
    let schedule = Schedule::new(plan, unix_now());
    if schedule.over() {
        return Err(CommandError::ui(
            "No calibration was chosen",
            UiMessage::new("gui.tuning.nothingChosen"),
        ));
    }
    begin(schedule)
}

fn begin(schedule: Schedule) -> Result<(), CommandError> {
    stop();
    let over = schedule.over();
    let saved = schedule.saved();
    let shared = Arc::new(Shared {
        schedule: Mutex::new(schedule),
        stop: AtomicBool::new(false),
    });
    if let Ok(mut current) = CURRENT.lock() {
        save(&saved);
        *current = Some(Arc::clone(&shared));
    }
    if over {
        return Ok(());
    }
    std::thread::Builder::new()
        .name("tuning-schedule".into())
        .spawn(move || keep(&shared))
        .map(|_| ())
        .map_err(|error| CommandError::from(error.to_string()))
}

/// Picks up the plan from before the app was closed, with how its tests
/// went where it is over.
pub fn restore(directory: PathBuf) {
    let path = FILE.get_or_init(|| directory.join(FILE_NAME));
    let Some(saved) = read(path) else { return };
    if !tuning_schedule_available() {
        // It could only wait out its twelve hours here.
        let _ = std::fs::remove_file(path);
        return;
    }
    let schedule = Schedule::resume(saved, unix_now());
    if let Err(error) = begin(schedule) {
        tracing::warn!("The planned tests could not go on: {}", error.message);
    }
}

#[tauri::command]
pub fn tuning_schedule_clear() {
    stop();
}

#[tauri::command]
pub fn tuning_schedule_view() -> Option<View> {
    let shared = current()?;
    let schedule = shared.schedule.lock().ok()?;
    Some(schedule.view())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_000_000.0;

    fn plan(parts: &[TuningPart], begins_unix: Option<u64>) -> Plan {
        Plan {
            parts: parts.to_vec(),
            begins_unix,
            ..Plan::default()
        }
    }

    fn away(now: f64) -> Seen {
        Seen {
            now,
            unused_s: Some(900.0),
            cpu_percent: Some(3.0),
            status: Some(TuningStatus::default()),
        }
    }

    fn during(now: f64, run_id: u64, state: TuningState) -> Seen {
        Seen {
            status: Some(TuningStatus {
                state,
                run_id: Some(run_id),
                ..TuningStatus::default()
            }),
            ..away(now)
        }
    }

    /// Ticks until something is to be done, for a minute and a half.
    fn until_step(schedule: &mut Schedule, from: f64, seen: impl Fn(f64) -> Seen) -> (Step, f64) {
        for tick in 0..18 {
            let now = from + 5.0 * f64::from(tick);
            let step = schedule.step(&seen(now));
            if step != Step::Nothing {
                return (step, now);
            }
        }
        (Step::Nothing, from + 90.0)
    }

    #[test]
    fn the_parts_run_one_after_another_in_an_order_that_makes_sense() {
        let chosen = plan(&[TuningPart::Sound, TuningPart::Pump], None);
        let mut schedule = Schedule::new(chosen, NOW);
        let (step, now) = until_step(&mut schedule, NOW, away);
        assert_eq!(step, Step::Start(TuningPart::Sound));
        assert!(now - NOW >= QUIET_SECONDS);
        schedule.started(Ok(7), now);
        assert_eq!(
            schedule.step(&during(now + 5.0, 7, TuningState::Running)),
            Step::Nothing
        );
        schedule.step(&during(now + 10.0, 7, TuningState::Finished));
        assert_eq!(schedule.entries[0].outcome, Outcome::Finished);
        let (step, _) = until_step(&mut schedule, now + 15.0, away);
        assert_eq!(step, Step::Nothing, "the heat of the first has to leave");
        assert_eq!(schedule.waits_for, Some(WaitsFor::Pause));
        let (step, now) = until_step(&mut schedule, now + 140.0, away);
        assert_eq!(step, Step::Start(TuningPart::Pump));
        schedule.started(Ok(8), now);
        schedule.step(&during(now + 5.0, 8, TuningState::Finished));
        assert!(schedule.over());
    }

    #[test]
    fn nothing_starts_before_its_time_or_while_someone_or_something_uses_the_pc() {
        let begins = NOW as u64 + 3600;
        let mut schedule = Schedule::new(plan(&[TuningPart::Quick], Some(begins)), NOW);
        assert_eq!(until_step(&mut schedule, NOW, away).0, Step::Nothing);
        assert_eq!(schedule.waits_for, Some(WaitsFor::Time));
        let from = begins as f64 + 5.0;
        let user = |now| Seen {
            unused_s: Some(20.0),
            ..away(now)
        };
        assert_eq!(until_step(&mut schedule, from, user).0, Step::Nothing);
        assert_eq!(schedule.waits_for, Some(WaitsFor::User));
        let unknown = |now| Seen {
            unused_s: None,
            ..away(now)
        };
        assert_eq!(
            until_step(&mut schedule, from + 50.0, unknown).0,
            Step::Nothing
        );
        assert_eq!(schedule.waits_for, Some(WaitsFor::User));
        let busy = |now| Seen {
            cpu_percent: Some(45.0),
            ..away(now)
        };
        assert_eq!(
            until_step(&mut schedule, from + 100.0, busy).0,
            Step::Nothing
        );
        assert_eq!(schedule.waits_for, Some(WaitsFor::Programs));
        let other = |now| during(now, 3, TuningState::Running);
        assert_eq!(
            until_step(&mut schedule, from + 200.0, other).0,
            Step::Nothing
        );
        let (step, _) = until_step(&mut schedule, from + 300.0, away);
        assert_eq!(step, Step::Start(TuningPart::Quick));
    }

    #[test]
    fn a_pc_that_never_gets_quiet_ends_the_wait() {
        let mut schedule = Schedule::new(plan(&[TuningPart::Quick], None), NOW);
        let mut seen = away(NOW + GIVE_UP_SECONDS + 10.0);
        seen.unused_s = Some(5.0);
        schedule.step(&seen);
        assert_eq!(schedule.entries[0].outcome, Outcome::Busy);
        assert!(schedule.over());
    }

    #[test]
    fn cancelling_ends_the_rest_and_a_failure_does_not() {
        let both = plan(&[TuningPart::Pump, TuningPart::Sound], None);
        let ended = |key: &str| {
            let mut schedule = Schedule::new(both.clone(), NOW);
            schedule.started(Ok(1), NOW);
            let mut seen = during(NOW + 5.0, 1, TuningState::Aborted);
            let status = seen.status.as_mut().unwrap();
            status.error = Some("why".into());
            status.error_ui = Some(UiMessage::new(key));
            schedule.step(&seen);
            schedule
        };
        let cancelled = ended(CANCELLED);
        assert!(cancelled.over());
        assert_eq!(cancelled.entries[1].outcome, Outcome::Stopped);
        let failed = ended("daemon.tuning.abort.deviceLost");
        assert!(matches!(failed.entries[0].outcome, Outcome::Failed { .. }));
        assert!(!failed.over());

        let mut refused = Schedule::new(both.clone(), NOW);
        refused.started(Err(CommandError::from("no".to_string())), NOW);
        assert!(!refused.over());
        assert_eq!(refused.entries[1].outcome, Outcome::Waiting);
    }

    #[test]
    fn a_busy_pc_is_waited_for_and_then_given_up_when_the_daemon_asks() {
        let asking = |now: f64, cpu: f32| {
            let mut seen = during(now, 1, TuningState::Running);
            seen.cpu_percent = Some(cpu);
            seen.status.as_mut().unwrap().prompt = Some(TuningPrompt::IdleBusy);
            seen
        };
        let mut schedule = Schedule::new(plan(&[TuningPart::Pump], None), NOW);
        schedule.started(Ok(1), NOW);
        assert_eq!(schedule.step(&asking(NOW + 5.0, 60.0)), Step::Nothing);
        assert_eq!(schedule.step(&asking(NOW + 60.0, 4.0)), Step::Continue);
        assert_eq!(schedule.step(&asking(NOW + 65.0, 60.0)), Step::Nothing);
        let late = NOW + 70.0 + BUSY_START_SECONDS;
        assert_eq!(schedule.step(&asking(late, 60.0)), Step::Cancel);
        schedule.step(&during(late + 5.0, 1, TuningState::Aborted));
        assert_eq!(schedule.entries[0].outcome, Outcome::Busy);
    }

    #[test]
    fn a_daemon_that_does_not_answer_is_not_taken_for_a_busy_pc() {
        let mut schedule = Schedule::new(plan(&[TuningPart::Pump], None), NOW);
        let silent = |now| Seen {
            status: None,
            ..away(now)
        };
        assert_eq!(until_step(&mut schedule, NOW, silent).0, Step::Nothing);
        assert_eq!(schedule.waits_for, Some(WaitsFor::Daemon));
        let mut never = schedule.clone();
        never.step(&silent(NOW + GIVE_UP_SECONDS + 10.0));
        assert_eq!(never.entries[0].outcome, daemon_lost());
        let (step, _) = until_step(&mut schedule, NOW + 100.0, away);
        assert_eq!(step, Step::Start(TuningPart::Pump));
    }

    #[test]
    fn a_daemon_that_is_gone_ends_the_part() {
        let mut schedule = Schedule::new(plan(&[TuningPart::Pump], None), NOW);
        schedule.started(Ok(1), NOW);
        let gone = |now| Seen {
            status: None,
            ..away(now)
        };
        schedule.step(&gone(NOW + 30.0));
        assert_eq!(schedule.entries[0].outcome, Outcome::Running);
        schedule.step(&gone(NOW + SILENT_SECONDS + 5.0));
        assert!(matches!(
            schedule.entries[0].outcome,
            Outcome::Failed { .. }
        ));
    }

    /// As it is after the app was closed at `closed` and opened at `opened`.
    fn reopened(schedule: &Schedule, opened: f64) -> Schedule {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("there").join(FILE_NAME);
        write(&path, &schedule.saved()).unwrap();
        Schedule::resume(read(&path).unwrap(), opened)
    }

    #[test]
    fn a_plan_outlives_the_app() {
        let begins = NOW as u64 + 3600;
        let both = plan(&[TuningPart::Pump, TuningPart::Sound], Some(begins));
        let schedule = Schedule::new(both, NOW);
        let mut again = reopened(&schedule, NOW + 600.0);
        assert_eq!(again.entries, schedule.entries);
        assert_eq!(until_step(&mut again, NOW + 600.0, away).0, Step::Nothing);
        assert_eq!(again.waits_for, Some(WaitsFor::Time));
        let (step, _) = until_step(&mut again, begins as f64 + 5.0, away);
        assert_eq!(step, Step::Start(TuningPart::Sound));
    }

    #[test]
    fn a_time_that_passed_not_long_ago_is_caught_up_on_and_an_old_one_is_missed() {
        let begins = NOW as u64 + 3600;
        let schedule = Schedule::new(plan(&[TuningPart::Quick], Some(begins)), NOW);
        let late = begins as f64 + 7200.0;
        let mut caught_up = reopened(&schedule, late);
        let (step, _) = until_step(&mut caught_up, late + PAUSE_SECONDS, away);
        assert_eq!(step, Step::Start(TuningPart::Quick));
        let missed = reopened(&schedule, begins as f64 + GIVE_UP_SECONDS + 60.0);
        assert_eq!(missed.entries[0].outcome, Outcome::Missed);
        assert!(missed.over());
    }

    #[test]
    fn a_test_that_was_cut_off_is_begun_once_more_and_then_left() {
        let mut schedule = Schedule::new(plan(&[TuningPart::Sound], None), NOW);
        schedule.started(Ok(1), NOW);
        let mut again = reopened(&schedule, NOW + 300.0);
        assert_eq!(again.entries[0].outcome, Outcome::Waiting);
        let (step, now) = until_step(&mut again, NOW + 300.0 + PAUSE_SECONDS, away);
        assert_eq!(step, Step::Start(TuningPart::Sound));
        again.started(Ok(1), now);
        let last = reopened(&again, now + 300.0);
        assert_eq!(last.entries[0].outcome, Outcome::CutOff);
        assert!(last.over());
    }

    #[test]
    fn the_window_gets_each_test_with_its_state_beside_it() {
        let mut schedule = Schedule::new(plan(&[TuningPart::Pump, TuningPart::Modes], None), NOW);
        schedule.started(Err(CommandError::from("no".to_string())), NOW);
        let view = serde_json::to_value(schedule.view()).unwrap();
        assert_eq!(view["entries"][0]["part"], "pump");
        assert_eq!(view["entries"][0]["state"], "failed");
        assert_eq!(view["entries"][0]["error"], "no");
        assert_eq!(view["entries"][1]["state"], "waiting");
    }

    #[test]
    fn only_the_parts_that_need_no_one_are_taken() {
        let all = plan(
            &[TuningPart::Game, TuningPart::Quick, TuningPart::FansCpu],
            None,
        );
        let schedule = Schedule::new(all, NOW);
        let parts: Vec<TuningPart> = schedule.entries.iter().map(|entry| entry.part).collect();
        assert_eq!(parts, [TuningPart::FansCpu, TuningPart::Quick]);
        assert!(Schedule::new(plan(&[TuningPart::Game], None), NOW).over());
    }
}
