//! The app's side of a cooling calibration.
//!
//! One backend thread lives for the run. Once a second it tells the daemon
//! the app is alive, and from the returned status starts or stops the CPU
//! load and takes loudness readings. It runs here and not in the web view
//! because a hidden web view has its timers throttled, and the daemon aborts
//! a run whose app goes quiet.

use crate::away::Awake;
use crate::command_error::CommandError;
use crate::microphone_setup::Keep;
use crate::tuning_load::CpuLoad;
use crate::{microphone, microphone_setup, recordings};
use lianli_shared::tuning::{
    ListenRequest, LoudnessReport, TuningAction, TuningClientUpdate, TuningOptions, TuningState,
    TuningStatus,
};
use lianli_shared::ui_message::UiMessage;
use lianli_tuning::spectrum::look_closer;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_secs(1);
const LISTEN_SECONDS: f32 = 4.0;
const MAX_LISTEN_SECONDS: f32 = 75.0;
const MAX_FAILED_UPDATES: u32 = 3;

struct Shared {
    run_id: u64,
    action: Mutex<Option<TuningAction>>,
    /// With the moment its recording began.
    report: Mutex<Option<(LoudnessReport, Instant)>>,
    measuring: AtomicBool,
    /// The input the user chose; the default one when none.
    microphone: Option<String>,
}

static CURRENT: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

fn current() -> Option<Arc<Shared>> {
    CURRENT.lock().ok().and_then(|current| current.clone())
}

#[derive(Debug, PartialEq)]
struct Wanted {
    /// The thread count the daemon asks for, where zero means every core.
    load_threads: Option<u32>,
    listen: Option<ListenRequest>,
    finished: bool,
}

fn decide(status: &TuningStatus) -> Wanted {
    let running = status.state == TuningState::Running;
    Wanted {
        load_threads: (running && status.wants_cpu_load).then_some(status.cpu_load_threads),
        listen: status.listen.clone().filter(|_| running),
        finished: !running,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LoadChange {
    Keep,
    Start(u32),
    Stop,
}

fn load_change(running: Option<u32>, wanted: Option<u32>) -> LoadChange {
    match (running, wanted) {
        (_, None) if running.is_some() => LoadChange::Stop,
        (current, Some(threads)) if current != Some(threads) => LoadChange::Start(threads),
        _ => LoadChange::Keep,
    }
}

fn send_update(update: &TuningClientUpdate) -> Result<TuningStatus, CommandError> {
    let data =
        crate::ipc::request_expected("TuningClientUpdate", json!({ "update": update }), None)?;
    serde_json::from_value(data).map_err(|error| CommandError::from(error.to_string()))
}

fn listen(shared: &Arc<Shared>, request: ListenRequest) {
    if shared.measuring.swap(true, Ordering::AcqRel) {
        return;
    }
    let shared = Arc::clone(shared);
    let spawned = std::thread::Builder::new()
        .name("tuning-listen".into())
        .spawn(move || {
            let seconds = request.seconds.map_or(LISTEN_SECONDS, |seconds| {
                f32::from(seconds).min(MAX_LISTEN_SECONDS)
            });
            let mut keep = |samples: &[f32], sample_rate: u32| {
                let name = request.close.as_deref().unwrap_or_default();
                if let Err(error) = recordings::save(name, samples, sample_rate) {
                    tracing::warn!("A recording could not be kept: {error}");
                }
            };
            let close = request.close.is_some();
            let keep = close.then_some(&mut keep as Keep);
            let name = shared.microphone.as_deref();
            match microphone::measure(name, seconds, request.moments, keep) {
                Ok((heard, began)) => {
                    if let Ok(mut report) = shared.report.lock() {
                        let heard = LoudnessReport {
                            step_id: request.step_id,
                            level_db: heard.level_db,
                            spread_db: heard.spread_db,
                            bands_db: heard.spectrum.bands_db,
                            tones: if close {
                                heard.close.tones
                            } else {
                                heard.spectrum.tones
                            },
                            series_db: if request.series {
                                heard.series_db
                            } else {
                                Vec::new()
                            },
                            began_ago_s: None,
                            moments: heard.moments,
                            close_db: heard.close.close_db,
                        };
                        *report = Some((heard, began));
                    }
                }
                Err(error) => tracing::warn!("Loudness measurement failed: {error:#}"),
            }
            shared.measuring.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        // `shared` moved into the closure that never ran; the flag clears with the session.
        tracing::warn!("Could not start the loudness measurement");
    }
}

fn session(shared: Arc<Shared>) {
    // The daemon ends a run that sleep interrupts.
    let _awake = Awake::hold();
    let mut load: Option<CpuLoad> = None;
    let mut failures = 0;
    let mut heard = None;
    let mut began = None;
    let mut update = TuningClientUpdate {
        run_id: shared.run_id,
        cpu_load_running: false,
        loudness: None,
        action: None,
    };
    loop {
        let tick = Instant::now();
        update.cpu_load_running = load.is_some();
        if update.loudness.is_none() {
            let report = shared
                .report
                .lock()
                .ok()
                .and_then(|mut report| report.take());
            (update.loudness, began) = report.unzip();
        }
        if let (Some(loudness), Some(began)) = (&mut update.loudness, began) {
            loudness.began_ago_s = Some(tick.duration_since(began).as_secs_f32());
        }
        if update.action.is_none() {
            update.action = shared
                .action
                .lock()
                .ok()
                .and_then(|mut action| action.take());
        }
        match send_update(&update) {
            Ok(status) => {
                failures = 0;
                update.loudness = None;
                update.action = None;
                let wanted = decide(&status);
                match load_change(load.as_ref().map(CpuLoad::requested), wanted.load_threads) {
                    LoadChange::Start(threads) => {
                        drop(load.take());
                        load = Some(CpuLoad::start(threads));
                    }
                    LoadChange::Stop => load = None,
                    LoadChange::Keep => {}
                }
                if let Some(request) = wanted.listen {
                    if heard != Some(request.step_id) {
                        heard = Some(request.step_id);
                        listen(&shared, request);
                    }
                }
                if wanted.finished {
                    break;
                }
            }
            Err(error) => {
                failures += 1;
                // Without the daemon nothing is watching temperatures, so the load stops.
                load = None;
                if failures >= MAX_FAILED_UPDATES {
                    tracing::warn!("Calibration session ended: {}", error.message);
                    break;
                }
            }
        }
        std::thread::sleep(TICK.saturating_sub(tick.elapsed()));
    }
    drop(load);
    if let Ok(mut current) = CURRENT.lock() {
        if current
            .as_ref()
            .is_some_and(|active| active.run_id == shared.run_id)
        {
            *current = None;
        }
    }
}

pub(crate) fn start(
    mut options: TuningOptions,
    mut microphone: Option<String>,
) -> Result<u64, CommandError> {
    microphone::stop_meter();
    if options.use_microphone {
        if let Some((name, setup)) = microphone_setup::setup(microphone.as_deref()) {
            options.microphone = Some(setup);
            microphone = Some(name);
        }
    }
    let failed = |error: String| {
        CommandError::ui(
            format!("Calibration could not be started: {error}"),
            UiMessage::new("gui.tuning.startFailed").param("error", error),
        )
    };
    let data = crate::ipc::request_expected("StartTuning", json!({ "options": options }), None)?;
    let run_id = data
        .get("run_id")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| failed("the daemon returned no run".into()))?;
    let shared = Arc::new(Shared {
        run_id,
        action: Mutex::new(None),
        report: Mutex::new(None),
        measuring: AtomicBool::new(false),
        microphone,
    });
    if let Ok(mut current) = CURRENT.lock() {
        *current = Some(Arc::clone(&shared));
    }
    std::thread::Builder::new()
        .name("tuning-session".into())
        .spawn(move || session(shared))
        .map_err(|error| failed(error.to_string()))?;
    Ok(run_id)
}

#[tauri::command]
pub async fn tuning_start(
    options: TuningOptions,
    microphone: Option<String>,
) -> Result<u64, CommandError> {
    tauri::async_runtime::spawn_blocking(move || start(options, microphone))
        .await
        .map_err(|error| format!("calibration start join error: {error}"))?
}

/// Shows the recordings of enhanced Sound tests in the file manager.
#[tauri::command]
pub fn tuning_recordings() -> Result<(), CommandError> {
    let missing = || {
        CommandError::ui(
            "There are no recordings on this PC",
            UiMessage::new("gui.tuning.noRecordings"),
        )
    };
    let folder = crate::recordings::folder()
        .filter(|folder| folder.is_dir())
        .ok_or_else(missing)?;
    let viewer = if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(viewer)
        .arg(folder)
        .spawn()
        .map(|_| ())
        .map_err(|error| CommandError::from(error.to_string()))
}

/// The levels between two pitches of one recording, finer than what the test
/// itself kept. Nothing where the recording is gone.
#[tauri::command]
pub async fn tuning_look_closer(
    recording: String,
    from_hz: f32,
    to_hz: f32,
    fineness: u8,
) -> Result<Option<Vec<f32>>, CommandError> {
    const POINTS: usize = 720;
    if !(1.0..=to_hz).contains(&from_hz) || to_hz > 24_000.0 {
        return Err("those pitches cannot be shown".to_string().into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let (samples, rate) = recordings::load(&recording)?;
        let levels = look_closer(&samples, rate, (from_hz, to_hz), POINTS, fineness);
        (!levels.is_empty()).then_some(levels)
    })
    .await
    .map_err(|error| CommandError::from(error.to_string()))
}

/// Deletes the recordings, along with the Sound test they came from.
#[tauri::command]
pub fn tuning_recordings_delete() -> Result<(), CommandError> {
    crate::recordings::forget_all().map_err(|error| {
        CommandError::ui(
            format!("The recordings could not be deleted: {error}"),
            UiMessage::new("gui.tuning.recordingsNotDeleted").param("error", error),
        )
    })
}

#[tauri::command]
pub fn tuning_action(action: TuningAction) {
    act(action);
}

pub(crate) fn act(action: TuningAction) {
    if let Some(shared) = current() {
        if let Ok(mut pending) = shared.action.lock() {
            *pending = Some(action);
        }
    }
}

#[tauri::command]
pub async fn tuning_cancel() -> Result<(), CommandError> {
    tauri::async_runtime::spawn_blocking(cancel)
        .await
        .map_err(|error| format!("calibration cancel join error: {error}"))?
}

pub(crate) fn cancel() -> Result<(), CommandError> {
    let Some(shared) = current() else {
        return Ok(());
    };
    crate::ipc::request_expected("CancelTuning", json!({ "run_id": shared.run_id }), None)
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lianli_shared::tuning::{ListenRequest, TuningState, TuningStatus};

    fn status(state: TuningState, wants_cpu_load: bool, cpu_load_threads: u32) -> TuningStatus {
        TuningStatus {
            state,
            wants_cpu_load,
            cpu_load_threads,
            ..TuningStatus::default()
        }
    }

    #[test]
    fn decide_requests_load_only_while_running_and_wanted() {
        let running = decide(&status(TuningState::Running, true, 0));
        assert_eq!(running.load_threads, Some(0));
        assert!(!running.finished);
        assert_eq!(
            decide(&status(TuningState::Running, false, 0)).load_threads,
            None
        );
        for state in [
            TuningState::Aborted,
            TuningState::Finished,
            TuningState::Idle,
        ] {
            let ended = decide(&status(state, true, 0));
            assert_eq!(ended.load_threads, None, "{state:?}");
            assert!(ended.finished);
        }
    }

    #[test]
    fn decide_passes_half_core_request() {
        assert_eq!(
            decide(&status(TuningState::Running, true, 8)).load_threads,
            Some(8)
        );
    }

    #[test]
    fn decide_forwards_listen_request_only_while_running() {
        let request = ListenRequest {
            step_id: 4,
            device_id: "wireless:aa".into(),
            pwm_percent: 45,
            seconds: None,
            series: false,
            moments: false,
            close: None,
        };
        let mut listening = status(TuningState::Running, false, 0);
        listening.listen = Some(request.clone());
        assert_eq!(decide(&listening).listen, Some(request));
        listening.state = TuningState::Aborted;
        assert_eq!(decide(&listening).listen, None);
    }

    #[test]
    fn load_follows_what_is_wanted() {
        assert_eq!(load_change(None, None), LoadChange::Keep);
        assert_eq!(load_change(None, Some(0)), LoadChange::Start(0));
        assert_eq!(load_change(Some(0), Some(0)), LoadChange::Keep);
        assert_eq!(load_change(Some(0), Some(8)), LoadChange::Start(8));
        assert_eq!(load_change(Some(8), None), LoadChange::Stop);
    }
}
