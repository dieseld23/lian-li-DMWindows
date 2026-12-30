//! Cooling-mode handlers: calibration runs, the saved profile and applying a mode.

use super::{EventSender, SharedState};
use crate::tuning::{apply, TuningHost};
use lianli_shared::ipc::IpcResponse;
use lianli_shared::pc_description::PcDescription;
use lianli_shared::tuning::{
    CoolingMode, CoolingProfileView, RoomMoment, TuningClientUpdate, TuningOptions, TuningPart,
};
use lianli_shared::ui_message::{UiError, UiMessage};
use std::sync::Arc;

fn host(state: &SharedState) -> Arc<TuningHost> {
    Arc::clone(&state.lock().tuning)
}

fn refused(error: UiError) -> IpcResponse {
    IpcResponse::error_ui(error.to_string(), error.message)
}

pub fn get_status(state: &SharedState) -> IpcResponse {
    IpcResponse::ok(host(state).status())
}

pub fn get_profile(state: &SharedState) -> IpcResponse {
    let host = host(state);
    let mut profile = host.profile();
    let run_active = host.running();
    let card_testable = host.card_testable();
    let sound_unfinished = host.sound_unfinished();
    let sound_addable = host.sound_addable();
    let deleted = host.deleted();
    let state = state.lock();
    let active_mode = profile
        .as_ref()
        .zip(state.config.as_ref())
        .and_then(|(profile, config)| apply::active_mode(config, profile));
    let stale = profile
        .as_ref()
        .is_some_and(|profile| apply::is_stale(profile, &state.devices));
    // The app shows what the trace gave each mode, never the trace itself.
    if let Some(profile) = profile.as_mut() {
        profile.burst = None;
        if let Some(imported) = profile.imported.as_mut() {
            imported.answer.clear();
        }
    }
    let view = CoolingProfileView {
        active_mode,
        stale,
        run_active,
        profile,
        pump_testable: crate::tuning::testable_pump(
            &state.devices,
            &state.telemetry.pump_rpms,
            state.config.as_ref(),
        )
        .is_some(),
        card_testable,
        sound_unfinished,
        sound_addable,
        deleted,
    };
    IpcResponse::ok(view)
}

pub fn estimate(state: &SharedState, options: TuningOptions) -> IpcResponse {
    let seconds = host(state).estimated_seconds(state, &options);
    IpcResponse::ok(serde_json::json!({ "seconds": seconds }))
}

pub fn log_page(state: &SharedState, part: TuningPart, offset: usize, limit: usize) -> IpcResponse {
    let (lines, total) = host(state).log_page(part, offset, limit);
    IpcResponse::ok(serde_json::json!({ "lines": lines, "total": total }))
}

pub fn sound_pictures(state: &SharedState) -> IpcResponse {
    IpcResponse::ok(host(state).sound_pictures())
}

pub fn export(state: &SharedState) -> IpcResponse {
    match host(state).export() {
        Ok((files, parts)) => {
            IpcResponse::ok(serde_json::json!({ "files": files, "parts": parts }))
        }
        Err(error) => refused(error),
    }
}

pub fn check_answer(state: &SharedState, text: &str) -> IpcResponse {
    match host(state).check_answer(text) {
        Ok(set) => IpcResponse::ok(set),
        Err(error) => refused(error),
    }
}

pub fn import_answer(state: &SharedState, text: &str) -> IpcResponse {
    match host(state).import_answer(text) {
        Ok(()) => IpcResponse::ok(serde_json::json!({})),
        Err(error) => refused(error),
    }
}

pub fn drop_imported(state: &SharedState) -> IpcResponse {
    match host(state).drop_imported() {
        Ok(()) => IpcResponse::ok(serde_json::json!({})),
        Err(error) => refused(error),
    }
}

pub fn forget(state: &SharedState, part: Option<TuningPart>) -> IpcResponse {
    match host(state).forget(part) {
        Ok(()) => IpcResponse::ok(serde_json::json!({})),
        Err(error) => refused(error),
    }
}

pub fn bring_back(state: &SharedState) -> IpcResponse {
    match host(state).bring_back() {
        Ok(()) => IpcResponse::ok(serde_json::json!({})),
        Err(error) => refused(error),
    }
}

pub fn get_description(state: &SharedState) -> IpcResponse {
    IpcResponse::ok(host(state).description(state))
}

pub fn set_description(state: &SharedState, description: PcDescription) -> IpcResponse {
    match host(state).describe(description) {
        Ok(()) => IpcResponse::ok(serde_json::json!({})),
        Err(error) => refused(error),
    }
}

pub fn note_room(
    state: &SharedState,
    part: TuningPart,
    moment: RoomMoment,
    celsius: Option<f32>,
) -> IpcResponse {
    match host(state).note_room(part, moment, celsius) {
        Ok(()) => IpcResponse::ok(serde_json::json!({})),
        Err(error) => refused(error),
    }
}

pub fn start(state: &SharedState, options: TuningOptions) -> IpcResponse {
    match host(state).start(Arc::clone(state), options) {
        Ok(run_id) => IpcResponse::ok(serde_json::json!({ "run_id": run_id })),
        Err(error) => refused(error),
    }
}

pub fn client_update(state: &SharedState, update: TuningClientUpdate) -> IpcResponse {
    match host(state).client_update(update) {
        Ok(status) => IpcResponse::ok(status),
        Err(error) => refused(error),
    }
}

pub fn cancel(state: &SharedState, run_id: u64) -> IpcResponse {
    match host(state).cancel(run_id) {
        Ok(()) => IpcResponse::ok(serde_json::json!(null)),
        Err(error) => refused(error),
    }
}

pub fn apply_mode(state: &SharedState, tx: EventSender, mode: CoolingMode) -> IpcResponse {
    let host = host(state);
    if host.running() {
        return IpcResponse::error_ui(
            "Wait for the calibration to finish before applying a mode",
            UiMessage::new("daemon.tuning.runActive"),
        );
    }
    let Some(profile) = host.profile_to_apply() else {
        return IpcResponse::error_ui(
            "Run a calibration first",
            UiMessage::new("daemon.tuning.noProfile"),
        );
    };
    let mut state = state.lock();
    let Some(config) = state.config.clone() else {
        return super::no_config_loaded();
    };
    let labels = host.labels(&profile);
    let applied = apply::apply_mode(&config, &profile, mode, &labels);
    super::persist_and_notify(&mut state, &tx, "ApplyCoolingMode", applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::DaemonState;
    use crate::tuning::{apply::testkit::profile, store};
    use lianli_shared::ipc::IpcResponse;
    use lianli_shared::tuning::{CoolingMode, CoolingProfileView, TuningState, TuningStatus};
    use parking_lot::Mutex;
    use std::sync::{mpsc, Arc};

    fn state() -> (tempfile::TempDir, SharedState) {
        let directory = tempfile::tempdir().unwrap();
        let mut state = DaemonState::new(directory.path().join("config.json"));
        state.config = Some(Default::default());
        (directory, Arc::new(Mutex::new(state)))
    }

    fn error_key(response: IpcResponse) -> String {
        match response {
            IpcResponse::Error { ui, .. } => ui.unwrap().key,
            IpcResponse::Ok { data } => panic!("expected an error, got {data}"),
        }
    }

    fn data<T: serde::de::DeserializeOwned>(response: IpcResponse) -> T {
        match response {
            IpcResponse::Ok { data } => serde_json::from_value(data).unwrap(),
            IpcResponse::Error { message, .. } => panic!("{message}"),
        }
    }

    #[test]
    fn status_and_empty_profile_before_any_run() {
        let (_directory, state) = state();
        let status: TuningStatus = data(get_status(&state));
        assert_eq!(status.state, TuningState::Idle);
        let view: CoolingProfileView = data(get_profile(&state));
        assert!(view.profile.is_none() && view.active_mode.is_none() && !view.run_active);
    }

    #[test]
    fn the_estimate_is_the_one_a_run_would_start_with() {
        use lianli_shared::tuning::{TuningDepth, TuningOptions};
        let (_directory, state) = state();
        let seconds = |depth, include_gpu| {
            let options = TuningOptions {
                part: Default::default(),
                depth,
                use_microphone: false,
                include_gpu,
                include_pump: false,
                include_card: false,
                enhanced: false,
                microphone: None,
            };
            let layout = lianli_tuning::plan::Layout {
                groups: 0,
                long_cpu_points: true,
                airflow_pair: false,
                heard: false,
            };
            let expected = lianli_tuning::plan::estimated_seconds(&options, layout);
            let reply: serde_json::Value = data(estimate(&state, options));
            assert_eq!(reply["seconds"], expected);
            expected
        };
        assert!(seconds(TuningDepth::Quick, false) < seconds(TuningDepth::Thorough, true));
    }

    #[test]
    fn apply_without_profile_is_refused() {
        let (_directory, state) = state();
        let (tx, _rx) = mpsc::channel();
        assert_eq!(
            error_key(apply_mode(&state, tx.into(), CoolingMode::Quiet)),
            "daemon.tuning.noProfile"
        );
    }

    #[test]
    fn apply_is_refused_while_running() {
        let (directory, state) = state();
        store::save(
            &store::profile_path(&directory.path().join("config.json")),
            &profile(),
        )
        .unwrap();
        state.lock().tuning.set_running_for_test(true);
        let (tx, _rx) = mpsc::channel();
        assert_eq!(
            error_key(apply_mode(&state, tx.into(), CoolingMode::Quiet)),
            "daemon.tuning.runActive"
        );
    }

    #[test]
    fn apply_persists_the_mode_and_reports_it_active() {
        let (directory, state) = state();
        store::save(
            &store::profile_path(&directory.path().join("config.json")),
            &profile(),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        let response = apply_mode(&state, tx.into(), CoolingMode::Normal);
        assert!(matches!(response, IpcResponse::Ok { .. }));
        assert!(rx.try_recv().is_ok(), "the service must be told to reload");
        let saved = std::fs::read_to_string(directory.path().join("config.json")).unwrap();
        assert!(saved.contains("Balanced: Group A"));
        let view: CoolingProfileView = data(get_profile(&state));
        assert_eq!(view.active_mode, Some(CoolingMode::Normal));
        assert!(!view.stale);
    }

    #[test]
    fn a_room_temperature_goes_with_the_run_it_was_read_for() {
        let (directory, state) = state();
        let note = |moment, celsius| note_room(&state, TuningPart::FansCpu, moment, celsius);
        let path = store::run_path(&store::profile_path(&directory.path().join("config.json")));
        let finish = || {
            let mut run = store::load_run(&path);
            run.keep(
                TuningPart::FansCpu,
                lianli_tuning::profile::RunRecord::empty(),
            );
            store::save_run(&path, &run).unwrap();
        };
        let room = || {
            let room = store::load_run(&path).rooms[&TuningPart::FansCpu];
            (room.start_c, room.end_c)
        };
        assert!(matches!(
            note(RoomMoment::Start, Some(21.0)),
            IpcResponse::Ok { .. }
        ));
        finish();
        note(RoomMoment::End, Some(23.5));
        assert_eq!(room(), (Some(21.0), Some(23.5)));
        // The next run is only started, and may yet be cancelled.
        note(RoomMoment::Start, Some(20.0));
        assert_eq!(room(), (Some(21.0), Some(23.5)));
        finish();
        assert_eq!(room(), (Some(20.0), None));
        assert_eq!(
            error_key(note(RoomMoment::End, Some(230.0))),
            "daemon.tuning.roomTemperature"
        );
    }

    #[test]
    fn a_description_is_saved_and_a_group_that_is_away_is_kept_but_not_offered() {
        use lianli_shared::pc_description::{GroupDescription, PcDescriptionView};
        let (_directory, state) = state();
        let description = PcDescription {
            comments: "  Video card above the bottom fans ".into(),
            groups: vec![GroupDescription {
                device_id: "wireless:gone".into(),
                label: "Top".into(),
                ..GroupDescription::default()
            }],
            ..PcDescription::default()
        };
        assert!(matches!(
            set_description(&state, description),
            IpcResponse::Ok { .. }
        ));
        let view: PcDescriptionView = data(get_description(&state));
        assert_eq!(
            view.description.comments,
            "Video card above the bottom fans"
        );
        assert_eq!(view.description.groups[0].label, "Top");
        assert!(view.known_groups.is_empty());
    }

    #[test]
    fn a_log_that_was_never_written_is_an_empty_page() {
        let (_directory, state) = state();
        let reply: serde_json::Value = data(log_page(&state, TuningPart::Game, 0, 100));
        assert_eq!(reply, serde_json::json!({ "lines": [], "total": 0 }));
    }

    #[test]
    fn the_profile_sent_to_the_app_leaves_out_the_burst_trace() {
        use lianli_shared::tuning::{BurstPart, BurstSample, BurstTrace};
        let (directory, state) = state();
        let mut saved = profile();
        saved.burst = Some(BurstTrace {
            samples: vec![BurstSample {
                at_s: 0.0,
                cpu_c: 50.0,
                cpu_w: None,
                part: BurstPart::Idle,
                loaded: false,
            }],
        });
        let path = store::profile_path(&directory.path().join("config.json"));
        store::save(&path, &saved).unwrap();

        let view: CoolingProfileView = data(get_profile(&state));

        let sent = view.profile.expect("the saved profile");
        assert_eq!(sent.burst, None);
        assert_eq!(sent.modes, saved.modes);
        assert!(store::load(&path).unwrap().burst.is_some());
    }

    #[test]
    fn build_info_advertises_cooling_tuning() {
        assert!(crate::ipc::build_info()
            .capabilities
            .iter()
            .any(|capability| capability == lianli_shared::daemon::COOLING_TUNING));
    }

    #[test]
    fn build_info_advertises_curve_responses() {
        assert!(crate::ipc::build_info()
            .capabilities
            .iter()
            .any(|capability| capability == lianli_shared::daemon::CURVE_RESPONSE));
    }
}
