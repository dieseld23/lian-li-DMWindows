//! Cooling-mode calibration: the run host, its runner, the saved profile and
//! turning a mode into fan settings.

pub mod apply;
pub mod board_watch;
mod card;
pub mod log;
mod runner;
pub mod store;

use crate::controllers::fan_override::{overridable, FanOverrides};
use crate::ipc::SharedState;
use lianli_shared::config::AppConfig;
use lianli_shared::installation::CheckState;
use lianli_shared::ipc::DeviceInfo;
use lianli_shared::pc_description::{KnownGroup, PcDescription, PcDescriptionView};
use lianli_shared::sensors::SensorSource;
use lianli_shared::systeminfo::SysSensor;
use lianli_shared::tuning::{
    CoolingMode, CoolingProfile, ImportNote, ImportedSet, LegSource, LoudnessReport, ModePlan,
    RoomMoment, SoundPictures, TuningAction, TuningClientUpdate, TuningOptions, TuningPart,
    TuningState, TuningStatus,
};
use lianli_shared::ui_message::{UiError, UiMessage};
use lianli_tuning::conductor::{
    airflow_pair, Available, CardInfo, ClientInput, Conductor, GameSeed, GroupInfo, Outcome,
    PreflightError, PumpInfo,
};
use lianli_tuning::disturbed::{self, LoadedParts};
use lianli_tuning::export::{self, ExportFile, ExportInput};
use lianli_tuning::import::{withdrawn, Checker, ImportRefusal};
use lianli_tuning::mode_check::{self, ModesRun};
use lianli_tuning::plan::Layout;
use lianli_tuning::profile::{build_profile_with_parts, game_seed, playbacks, RunRecord};
use lianli_tuning::quick::{self, QuickRun};
use lianli_tuning::sound::{self, SoundRecord, SoundRun, WholePlan, WholeRun};
use lianli_tuning::sound_map::pictures;
use parking_lot::{Condvar, Mutex};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// The slowest speed the wireless fan firmware accepts. The driver raises
/// anything lower for fan types whose own minimum is higher.
const FIRMWARE_MIN_PERCENT: u8 = 11;
const MAX_FANS_PER_GROUP: u8 = 4;
const UNKNOWN_FOUND_PERCENT: u8 = 50;
/// A run whose status has not been refreshed for this long has stopped running.
const STALLED_AFTER: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Inbox {
    last_seen: Option<Instant>,
    cpu_load_running: bool,
    /// With when it came.
    loudness: Option<(LoudnessReport, Instant)>,
    action: Option<TuningAction>,
    cancel: bool,
    resumed: bool,
}

struct Inner {
    status: TuningStatus,
    published_at: Instant,
    run_id: Option<u64>,
    running: bool,
    /// False while a runner thread is alive, even one that has stalled.
    runner_gone: bool,
    inbox: Inbox,
    /// The part of the full test the current or last run covers.
    part: TuningPart,
    stop: bool,
    thread: Option<JoinHandle<()>>,
    /// Loaded from disk the first time it is asked for.
    profile: Option<Option<CoolingProfile>>,
    next_run_id: u64,
}

/// Owns at most one calibration run and the saved profile. IPC handlers talk
/// to it directly, so a request never waits on the service loop.
pub struct TuningHost {
    overrides: Arc<FanOverrides>,
    pump_overrides: Arc<FanOverrides>,
    profile_path: PathBuf,
    inner: Mutex<Inner>,
    wake: Condvar,
    card_testable: OnceLock<()>,
}

fn refusal(key: &str, english: &str) -> UiError {
    UiError::new(UiMessage::new(format!("daemon.tuning.{key}")), english)
}

fn not_saved(error: anyhow::Error) -> UiError {
    warn!("Cooling data could not be saved: {error:#}");
    refusal(
        "notSaved",
        "The daemon could not save this. Check its log for the reason",
    )
}

fn import_refusal(refused: ImportRefusal) -> UiError {
    match refused {
        ImportRefusal::TooLarge => refusal(
            "import.tooLarge",
            "This answer is larger than 256 KB, so it was not read",
        ),
        ImportRefusal::NotJson { detail } => UiError::new(
            UiMessage::new("daemon.tuning.import.notJson").param("detail", &detail),
            format!("No answer in the expected format was found: {detail}"),
        ),
        ImportRefusal::WrongFormat { found } => UiError::new(
            UiMessage::new("daemon.tuning.import.wrongFormat").param("found", &found),
            format!("This answer is for another version of the format: {found}"),
        ),
        ImportRefusal::NoModes => {
            refusal("import.noModes", "This answer does not contain any mode")
        }
    }
}

/// Tells the run which groups are intakes and which exhausts, where the user said.
fn with_roles(mut groups: Vec<GroupInfo>, description: &PcDescription) -> Vec<GroupInfo> {
    for group in &mut groups {
        group.role = description
            .group(&group.device_id)
            .and_then(|known| known.role);
    }
    groups
}

fn unknown_run() -> UiError {
    refusal("unknownRun", "That calibration is not running")
}

fn preflight_refusal(error: PreflightError) -> UiError {
    match error {
        PreflightError::NoGroups => refusal(
            "noGroups",
            "No fan group that can be calibrated is connected",
        ),
        PreflightError::NoTemperature => refusal(
            "noTemperature",
            "No temperature can be read. Run the daemon as the service or as administrator so it can read the CPU temperature",
        ),
        PreflightError::CpuTemperatureMissing => refusal(
            "cpuTemperatureMissing",
            "The CPU temperature cannot be read, and the calibration loads the CPU with fans slowed. Run the daemon as the service or as administrator",
        ),
        PreflightError::NoFansPart => refusal(
            "gameNeedsFansPart",
            "Run the Fans and CPU part first, with the same fans connected",
        ),
        PreflightError::NoGraphicsReading => refusal(
            "graphicsUnreadable",
            "The graphics card's temperature and load cannot be read, so the Game part cannot run",
        ),
        PreflightError::NoMicrophone => refusal(
            "noMicrophone",
            "The Sound part and its check need a microphone",
        ),
        PreflightError::ModeSensorMissing => refusal(
            "modeSensorMissing",
            "A temperature that a mode follows cannot be read now, so the modes cannot be tried",
        ),
        PreflightError::NoPump => refusal(
            "noPump",
            "The Pump part needs one pump that this app controls and that reports its speed",
        ),
    }
}

/// The boards and drives these modes want followed that have no known sensor.
fn unread_parts(modes: &[ModePlan], known: &BTreeMap<String, SensorSource>) -> BTreeSet<String> {
    modes
        .iter()
        .flat_map(|plan| plan.also.iter().flatten())
        .filter_map(|leg| match &leg.follows {
            LegSource::Part(part) if !known.contains_key(part) => Some(part.clone()),
            _ => None,
        })
        .collect()
}

/// Looks up the sensors of the parts the modes follow, where the profile does
/// not name them. Without one, fans would not answer to that part. Returns
/// whether any was found.
fn find_missing_parts(
    profile: &mut CoolingProfile,
    sensors: impl FnOnce() -> BTreeMap<String, SensorSource>,
) -> bool {
    let missing = unread_parts(profile.offered(), &profile.part_sources);
    if missing.is_empty() {
        return false;
    }
    let mut sensors = sensors();
    sensors.retain(|part, _| missing.contains(part));
    let found = !sensors.is_empty();
    profile.part_sources.extend(sensors);
    let lost = unread_parts(profile.offered(), &profile.part_sources);
    if !lost.is_empty() {
        warn!("No fans follow these parts, since they cannot be read: {lost:?}");
    }
    found
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Whether a part listens to the PC with nothing loaded.
fn listens_only(part: TuningPart) -> bool {
    matches!(part, TuningPart::Sound | TuningPart::SoundCheck)
}

/// The groups of a Game part in the order the stored Fans and CPU part used,
/// with the minimum speeds it found. `None` when the fans are not the same.
fn seeded(groups: &[GroupInfo], stored: Option<&RunRecord>) -> Option<(Vec<GroupInfo>, GameSeed)> {
    let stored = stored.filter(|record| record.groups.len() == groups.len())?;
    let ordered = stored
        .groups
        .iter()
        .map(|known| {
            groups
                .iter()
                .find(|group| {
                    group.device_id == known.device_id && group.fan_count == known.fan_count
                })
                .cloned()
        })
        .collect::<Option<Vec<_>>>()?;
    Some((ordered, game_seed(stored)))
}

/// The groups in the profile's order. `None` when the fans are not the same.
fn in_profile_order(groups: &[GroupInfo], profile: &CoolingProfile) -> Option<Vec<GroupInfo>> {
    let known = profile.groups.iter();
    let ordered: Vec<GroupInfo> = known
        .filter_map(|known| {
            let same = |group: &&GroupInfo| {
                group.device_id == known.device_id && group.fan_count == known.fan_count
            };
            groups.iter().find(same).cloned()
        })
        .collect();
    (ordered.len() == profile.groups.len() && ordered.len() == groups.len()).then_some(ordered)
}

/// Whether the fans are those of the stored test with some of them missing,
/// as when a wireless group has dropped out.
fn some_away(groups: &[GroupInfo], stored: Option<&RunRecord>) -> bool {
    let Some(stored) = stored else {
        return false;
    };
    let known = |id: &str| stored.groups.iter().any(|group| group.device_id == id);
    groups.len() < stored.groups.len() && groups.iter().all(|group| known(&group.device_id))
}

fn stalled_status(run_id: Option<u64>) -> TuningStatus {
    TuningStatus {
        state: TuningState::Aborted,
        run_id,
        error: Some("Calibration stopped: the daemon's calibration task stopped responding".into()),
        error_ui: Some(UiMessage::new("daemon.tuning.abort.stalled")),
        ..TuningStatus::default()
    }
}

fn group_of<'a>(
    config: Option<&'a AppConfig>,
    device_id: &str,
) -> Option<&'a lianli_shared::fan::FanGroup> {
    config?
        .fans
        .as_ref()?
        .speeds
        .iter()
        .find(|group| group.device_id.as_deref() == Some(device_id))
}

/// The fan groups a run may take over. A group must report rpm, or the run
/// could never tell it is there. A wired group on motherboard sync stays with
/// the motherboard: writing it a speed could switch the hardware sync off.
fn select_groups(
    devices: &[DeviceInfo],
    fan_rpms: &HashMap<String, Vec<u16>>,
    config: Option<&AppConfig>,
) -> Vec<GroupInfo> {
    devices
        .iter()
        .filter(|device| overridable(device) && fan_rpms.contains_key(&device.device_id))
        .filter(|device| {
            let wired = !device.device_id.starts_with("wireless:");
            let synced = group_of(config, &device.device_id)
                .is_some_and(|group| group.speeds.iter().any(|speed| speed.is_mb_sync()));
            !(wired && synced)
        })
        .map(|device| GroupInfo {
            device_id: device.device_id.clone(),
            name: device.name.clone(),
            fan_count: device.fan_count.unwrap_or(1).clamp(1, MAX_FANS_PER_GROUP),
            firmware_min_percent: FIRMWARE_MIN_PERCENT,
            role: None,
        })
        .collect()
}

/// The pump a run may hold: the only one there is, set by this daemon from a
/// known speed range, and reporting its speed. One set to its own or the
/// motherboard's control is left there, and one the fan controller also
/// writes would have two owners.
pub fn testable_pump(
    devices: &[DeviceInfo],
    pump_rpms: &HashMap<String, u16>,
    config: Option<&AppConfig>,
) -> Option<PumpInfo> {
    let mut pumps = devices.iter().filter(|device| device.has_pump_control);
    let pump = pumps.next()?;
    if pumps.next().is_some() || !pump_rpms.contains_key(&pump.device_id) {
        return None;
    }
    let speed = &config?.aio.get(&pump.device_id)?.pump_speed;
    let in_a_fan_group = group_of(config, &pump.device_id).is_some();
    if speed.is_off() || speed.is_mb_sync() || in_a_fan_group {
        return None;
    }
    let (min_rpm, max_rpm) = pump.pump_rpm_range?;
    Some(PumpInfo {
        device_id: pump.device_id.clone(),
        min_rpm: min_rpm.try_into().ok()?,
        max_rpm: max_rpm.try_into().ok()?,
    })
}

/// Whether the fan controller leaves this group alone. Nothing would move its
/// fans off the run's last speed, so the runner puts them back as it found them.
fn left_to_firmware(config: Option<&AppConfig>, device_id: &str) -> bool {
    group_of(config, device_id).is_none_or(|group| {
        group
            .speeds
            .iter()
            .any(lianli_shared::fan::FanSpeed::is_off)
    })
}

/// The speed that gives about the rpm a group ran at before the run.
fn found_percent(found_rpm: Option<f32>, full_rpm: Option<f32>) -> u8 {
    match (found_rpm, full_rpm) {
        (Some(found), Some(full)) if full > 0.0 => {
            ((100.0 * found / full).round() as u8).clamp(FIRMWARE_MIN_PERCENT, 100)
        }
        _ => UNKNOWN_FOUND_PERCENT,
    }
}

/// Marks the runner thread as gone however it ends, a panic included.
struct RunnerExit {
    host: Arc<TuningHost>,
}

impl RunnerExit {
    fn new(host: Arc<TuningHost>) -> Self {
        Self { host }
    }
}

impl Drop for RunnerExit {
    fn drop(&mut self) {
        let mut inner = self.host.inner.lock();
        inner.runner_gone = true;
        if inner.running {
            inner.running = false;
            inner.status = stalled_status(inner.run_id);
            inner.published_at = Instant::now();
        }
        self.host.wake.notify_all();
    }
}

impl TuningHost {
    pub fn new(overrides: Arc<FanOverrides>, profile_path: PathBuf) -> Arc<Self> {
        card::recover(&profile_path, card::open_held);
        let host = Arc::new(Self {
            overrides,
            pump_overrides: Arc::new(FanOverrides::for_pumps()),
            profile_path,
            inner: Mutex::new(Inner {
                status: TuningStatus::default(),
                published_at: Instant::now(),
                run_id: None,
                running: false,
                runner_gone: true,
                inbox: Inbox::default(),
                part: TuningPart::Whole,
                stop: false,
                thread: None,
                profile: None,
                next_run_id: 1,
            }),
            wake: Condvar::new(),
            card_testable: OnceLock::new(),
        });
        host.refresh();
        host
    }

    pub fn overrides(&self) -> Arc<FanOverrides> {
        Arc::clone(&self.overrides)
    }

    pub fn pump_overrides(&self) -> Arc<FanOverrides> {
        Arc::clone(&self.pump_overrides)
    }

    // A runner that stops refreshing its status has hung. Reporting the run as
    // aborted makes the app stop its load; the lapsed override then sends the
    // fans to full speed.
    fn current_status(inner: &Inner) -> TuningStatus {
        if inner.running && inner.published_at.elapsed() > STALLED_AFTER {
            stalled_status(inner.run_id)
        } else {
            inner.status.clone()
        }
    }

    pub fn status(&self) -> TuningStatus {
        let mut status = Self::current_status(&self.inner.lock());
        // The mark outlives the run, the daemon and a crash of either.
        if status.state != TuningState::Running {
            status.card_stuck |= card::marker(&self.profile_path).exists();
        }
        status
    }

    pub fn running(&self) -> bool {
        self.inner.lock().running
    }

    /// The time left that a run with these options would start out showing:
    /// the same plan, sized by the fan groups and readings there are now.
    pub fn estimated_seconds(&self, state: &SharedState, options: &TuningOptions) -> u32 {
        let description = store::load_description(&self.profile_path);
        let state = state.lock();
        let groups = select_groups(
            &state.devices,
            &state.telemetry.fan_rpms,
            state.config.as_ref(),
        );
        let groups = with_roles(groups, &description);
        if listens_only(options.part) {
            let pump = testable_pump(
                &state.devices,
                &state.telemetry.pump_rpms,
                state.config.as_ref(),
            );
            if options.part == TuningPart::SoundCheck {
                return sound::check_seconds(&groups);
            }
            drop(state);
            let before = self.sound_before(options.enhanced);
            let done = before.map(|record| record.done);
            return sound::whole_seconds(
                &groups,
                pump.is_some(),
                options.include_card && self.card_testable(),
                self.profile()
                    .map_or(0, |profile| playbacks(&profile).len()),
                options.enhanced,
                &done.unwrap_or_default(),
            );
        }
        if options.part == TuningPart::Quick {
            let pump = testable_pump(
                &state.devices,
                &state.telemetry.pump_rpms,
                state.config.as_ref(),
            );
            return quick::estimated_seconds(&groups, pump.is_some(), options.use_microphone);
        }
        if options.part == TuningPart::Modes {
            drop(state);
            // Before there are any: as many as the app works out itself.
            let modes = self.profile().map_or(3, |profile| {
                let offered = profile.offered().iter();
                offered
                    .filter(|plan| plan.mode != CoolingMode::Full)
                    .count()
            });
            return mode_check::estimated_seconds(modes, options.use_microphone);
        }
        let no_liquid_reading = state.telemetry.coolant_temps.is_empty();
        drop(state);
        let layout = Layout {
            groups: groups.len(),
            long_cpu_points: no_liquid_reading,
            airflow_pair: airflow_pair(&groups),
            heard: self.heard(&groups),
        };
        lianli_tuning::plan::estimated_seconds(options, layout)
    }

    /// Whether a Sound part has said how fast these fans can turn unheard.
    fn heard(&self, groups: &[GroupInfo]) -> bool {
        let run = store::load_run(&store::run_path(&self.profile_path));
        let Some(sound) = run.sound else {
            return false;
        };
        let known = |group: &GroupInfo| {
            let mut theirs = sound.groups.iter();
            theirs.any(|heard| {
                heard.device_id == group.device_id && heard.fan_count == group.fan_count
            })
        };
        sound.groups.len() == groups.len() && groups.iter().all(known)
    }

    pub fn profile(&self) -> Option<CoolingProfile> {
        let mut inner = self.inner.lock();
        inner
            .profile
            .get_or_insert_with(|| store::load(&self.profile_path))
            .clone()
    }

    /// The profile with a sensor for every part its modes follow. One worked
    /// out from the measurements alone does not know them yet.
    pub fn profile_to_apply(&self) -> Option<CoolingProfile> {
        let mut profile = self.profile()?;
        if find_missing_parts(&mut profile, runner::part_sources) {
            if let Err(error) = store::save(&self.profile_path, &profile) {
                warn!("Cooling profile could not be saved: {error:#}");
            }
            self.inner.lock().profile = Some(Some(profile.clone()));
        }
        Some(profile)
    }

    /// What the user wrote, with the groups the test can measure now. A
    /// group that is away keeps its description but is not offered.
    pub fn description(&self, state: &SharedState) -> PcDescriptionView {
        let known_groups = {
            let state = state.lock();
            select_groups(
                &state.devices,
                &state.telemetry.fan_rpms,
                state.config.as_ref(),
            )
        };
        PcDescriptionView {
            description: store::load_description(&self.profile_path),
            known_cpu: SysSensor::cpu_model(),
            known_groups: known_groups
                .into_iter()
                .map(|group| KnownGroup {
                    device_id: group.device_id,
                    device_type: group.name,
                    fan_count: group.fan_count,
                })
                .collect(),
        }
    }

    /// What the groups go by in names and in the export.
    pub fn labels(&self, profile: &CoolingProfile) -> Vec<String> {
        export::labels(profile, &store::load_description(&self.profile_path))
    }

    /// Keeps what the user wrote. A changed slowest speed changes the modes on
    /// offer, but nothing the fans follow until a mode is chosen.
    pub fn describe(&self, description: PcDescription) -> Result<(), UiError> {
        let description = description.tidied();
        let before = store::load_description(&self.profile_path);
        let same_speeds = before.slowest_percents() == description.slowest_percents();
        {
            let inner = self.inner.lock();
            if !same_speeds && (inner.running || !inner.runner_gone) {
                return Err(refusal(
                    "deleteWhileRunning",
                    "Wait for the calibration to finish before changing results",
                ));
            }
            store::save_description(&self.profile_path, description).map_err(not_saved)?;
        }
        if !same_speeds {
            self.refresh();
        }
        Ok(())
    }

    /// Everything measured and the profile built from it. A profile saved
    /// before measurements were kept has nothing to export or check against.
    fn measured(&self) -> Result<(store::StoredRun, RunRecord, CoolingProfile), UiError> {
        let run = store::load_run(&store::run_path(&self.profile_path));
        let record = run.merged();
        record
            .zip(self.profile())
            .map(|(record, profile)| (run, record, profile))
            .ok_or_else(|| {
                refusal(
                    "noMeasurements",
                    "Run the Fans and CPU part of the calibration first",
                )
            })
    }

    /// The export's files, and the parts whose logs belong with them.
    pub fn export(&self) -> Result<(Vec<ExportFile>, Vec<TuningPart>), UiError> {
        let (run, record, profile) = self.measured()?;
        let files = export::build(&ExportInput {
            record: &record,
            pump_part: run.pump_part(),
            profile: &profile,
            description: &store::load_description(&self.profile_path),
            rooms: &run.rooms,
            cpu: SysSensor::cpu_model().as_deref(),
        });
        Ok((files, run.parts()))
    }

    pub fn check_answer(&self, text: &str) -> Result<ImportedSet, UiError> {
        let (run, record, profile) = self.measured()?;
        let labels = export::labels(&profile, &store::load_description(&self.profile_path));
        let mut set = self
            .checked(&record, run.pump_part(), &profile, text, &labels)
            .map_err(import_refusal)?;
        let mut known = profile.part_sources;
        known.extend(runner::part_sources());
        let lost = unread_parts(&set.modes, &known);
        set.notes.extend(lost.into_iter().map(|part| ImportNote {
            mode: None,
            refused: false,
            message: format!("{part} cannot be read now, so no fans follow it"),
            ui: UiMessage::new("daemon.tuning.import.partNotRead").param("part", part),
        }));
        Ok(set)
    }

    fn checked(
        &self,
        record: &RunRecord,
        pump_part: Option<&RunRecord>,
        profile: &CoolingProfile,
        text: &str,
        labels: &[String],
    ) -> Result<ImportedSet, ImportRefusal> {
        let description = store::load_description(&self.profile_path);
        let now = now_unix();
        Checker {
            record,
            pump_part,
            profile,
            labels,
            on_cpu_radiator: &export::on_cpu_radiator(profile, &description),
        }
        .check(text, now)
    }

    pub fn import_answer(&self, text: &str) -> Result<(), UiError> {
        let set = self.check_answer(text)?;
        if set.modes.is_empty() {
            return Err(refusal(
                "import.nothingUsable",
                "No mode in this answer passed the check",
            ));
        }
        self.set_imported(Some(set))
    }

    pub fn drop_imported(&self) -> Result<(), UiError> {
        self.set_imported(None)
    }

    /// Deletes what one part measured, or everything, and works the modes out
    /// again from what is left. Nothing the fans follow now changes. The
    /// last results deleted of each part are kept aside.
    pub fn forget(&self, part: Option<TuningPart>) -> Result<(), UiError> {
        let run_path = store::run_path(&self.profile_path);
        let run = {
            let inner = self.inner.lock();
            if inner.running || !inner.runner_gone {
                return Err(refusal(
                    "deleteWhileRunning",
                    "Wait for the calibration to finish before changing results",
                ));
            }
            let mut run = store::load_run(&run_path);
            let mut gone: Vec<TuningPart> = part.map_or(store::KEPT.to_vec(), |part| vec![part]);
            gone.retain(|part| run.has(*part));
            let deleted_path = store::deleted_path(&self.profile_path);
            let mut deleted = store::load_run(&deleted_path);
            for part in &gone {
                deleted.copy_part(&run, *part);
                run.forget(*part);
            }
            if part.is_none() {
                run.cpu_limit = None;
            }
            if !gone.is_empty() {
                store::save_run(&deleted_path, &deleted).map_err(not_saved)?;
            }
            store::save_run(&run_path, &run).map_err(not_saved)?;
            for part in gone {
                log::set_aside(&log::path_for(&self.profile_path, part));
            }
            run
        };
        info!("Results of {part:?} were deleted on request");
        self.take_up(&run)
    }

    /// The deleted parts that can still be brought back.
    pub fn deleted(&self) -> Vec<TuningPart> {
        let deleted = store::load_run(&store::deleted_path(&self.profile_path));
        store::load_run(&store::run_path(&self.profile_path)).missing_of(&deleted)
    }

    /// Puts the parts that were deleted last back beside what is here.
    pub fn bring_back(&self) -> Result<(), UiError> {
        let run_path = store::run_path(&self.profile_path);
        let run = {
            let inner = self.inner.lock();
            if inner.running || !inner.runner_gone {
                return Err(refusal(
                    "deleteWhileRunning",
                    "Wait for the calibration to finish before changing results",
                ));
            }
            let deleted = store::load_run(&store::deleted_path(&self.profile_path));
            let mut run = store::load_run(&run_path);
            let back = run.missing_of(&deleted);
            let begun = run.sound_started.take();
            for part in &back {
                run.copy_part(&deleted, *part);
            }
            run.sound_started = begun.or(run.sound_started);
            store::save_run(&run_path, &run).map_err(not_saved)?;
            for part in &back {
                log::bring_back(&log::path_for(&self.profile_path, *part));
            }
            info!("Deleted results were brought back: {back:?}");
            run
        };
        self.take_up(&run)
    }

    /// Works the profile out again after its results were changed by hand.
    fn take_up(&self, run: &store::StoredRun) -> Result<(), UiError> {
        let profile = run.merged().map(|measured| self.rebuild(run, measured));
        match &profile {
            Some(profile) => store::save(&self.profile_path, profile).map_err(not_saved)?,
            None => match std::fs::remove_file(&self.profile_path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(not_saved(error.into()));
                }
                _ => {}
            },
        }
        self.inner.lock().profile = Some(profile);
        Ok(())
    }

    fn set_imported(&self, imported: Option<ImportedSet>) -> Result<(), UiError> {
        if self.running() {
            return Err(refusal(
                "runActive",
                "Wait for the calibration to finish before applying a mode",
            ));
        }
        let mut profile = self
            .profile()
            .ok_or_else(|| refusal("noProfile", "Run a calibration first"))?;
        profile.imported = imported;
        self.add_checks(&mut profile);
        // A profile saved before curves could follow parts knows none.
        profile.part_sources.extend(runner::part_sources());
        store::save(&self.profile_path, &profile).map_err(not_saved)?;
        self.inner.lock().profile = Some(Some(profile));
        Ok(())
    }

    /// What the modes on offer did when they were tried.
    fn add_checks(&self, profile: &mut CoolingProfile) {
        let run = store::load_run(&store::run_path(&self.profile_path));
        let tried = run.modes.as_ref();
        profile.checks = tried.map_or_else(Vec::new, |tried| mode_check::checks(tried, profile));
    }

    /// Puts an answer imported before this test through the check again: a
    /// new test can raise a minimum or find a limit it was not checked against.
    fn carry_over(
        &self,
        record: &RunRecord,
        pump_part: Option<&RunRecord>,
        profile: &mut CoolingProfile,
    ) {
        let Some(before) = self.profile().and_then(|previous| previous.imported) else {
            return;
        };
        // Its groups go by the names they had then, in the same order as long
        // as the fans are the same.
        let labels = if before.labels.len() == profile.groups.len() {
            before.labels.clone()
        } else {
            export::labels(profile, &store::load_description(&self.profile_path))
        };
        match self.checked(record, pump_part, profile, &before.answer, &labels) {
            Ok(after) => {
                let lost = withdrawn(&before, &after);
                if !lost.is_empty() {
                    info!("The new measurements withdrew imported modes: {lost:?}");
                }
                profile.imported = Some(after);
            }
            Err(error) => warn!("The imported answer no longer passes the check: {error:?}"),
        }
    }

    /// A Sound part that was stopped and may be gone on with.
    fn unfinished_sound(&self) -> Option<SoundRecord> {
        store::load_run(&store::run_path(&self.profile_path)).unfinished_sound(now_unix())
    }

    /// What a new Sound part may build on.
    fn sound_before(&self, enhanced: bool) -> Option<SoundRecord> {
        let run = store::load_run(&store::run_path(&self.profile_path));
        run.sound_before(enhanced, now_unix())
    }

    /// Of the last Sound part, or of one that was stopped.
    pub fn sound_pictures(&self) -> SoundPictures {
        let run = store::load_run(&store::run_path(&self.profile_path));
        pictures(&run.sound.or(run.sound_started).unwrap_or_default())
    }

    pub fn sound_unfinished(&self) -> bool {
        self.unfinished_sound().is_some()
    }

    /// Whether an enhanced Sound part only adds to what was heard before.
    pub fn sound_addable(&self) -> bool {
        self.sound_before(true)
            .is_some_and(|record| record.ended_unix.is_some())
    }

    /// Asked again until it can be: another program may let go of it.
    pub fn card_testable(&self) -> bool {
        if self.card_testable.get().is_none() && card::open().is_some() {
            let _ = self.card_testable.set(());
        }
        self.card_testable.get().is_some()
    }

    pub fn log_page(&self, part: TuningPart, offset: usize, limit: usize) -> (Vec<String>, usize) {
        log::page(&log::path_for(&self.profile_path, part), offset, limit)
    }

    pub fn note_room(
        &self,
        part: TuningPart,
        moment: RoomMoment,
        celsius: Option<f32>,
    ) -> Result<(), UiError> {
        if celsius.is_some_and(|value| !(-20.0..=60.0).contains(&value)) {
            return Err(refusal(
                "roomTemperature",
                "The room temperature must be between -20 and 60 °C",
            ));
        }
        let path = store::run_path(&self.profile_path);
        // Held so a finishing run cannot write the same file in between.
        let _inner = self.inner.lock();
        let mut run = store::load_run(&path);
        run.note_room(part, moment, celsius);
        store::save_run(&path, &run).map_err(not_saved)
    }

    pub fn start(
        self: &Arc<Self>,
        state: SharedState,
        mut options: TuningOptions,
    ) -> Result<u64, UiError> {
        let already = || refusal("alreadyRunning", "A cooling calibration is already running");
        if self.running() {
            return Err(already());
        }
        let listening = listens_only(options.part);
        if listening && !options.use_microphone {
            return Err(preflight_refusal(PreflightError::NoMicrophone));
        }
        if crate::controllers::cooling::finding().state == CheckState::Failed {
            return Err(refusal(
                "fallbackActive",
                "Fans are at full speed because a temperature is unavailable. Fix that before calibrating",
            ));
        }
        let (devices, coolant_ids, fan_rpms, config, pump) = {
            let state = state.lock();
            let mut coolant_ids: Vec<String> =
                state.telemetry.coolant_temps.keys().cloned().collect();
            coolant_ids.sort();
            (
                state.devices.clone(),
                coolant_ids,
                state.telemetry.fan_rpms.clone(),
                state.config.clone(),
                testable_pump(
                    &state.devices,
                    &state.telemetry.pump_rpms,
                    state.config.as_ref(),
                ),
            )
        };
        let mut groups = with_roles(
            select_groups(&devices, &fan_rpms, config.as_ref()),
            &store::load_description(&self.profile_path),
        );
        let mut seed = None;
        let mut tested = None;
        let needs_fans_part = matches!(options.part, TuningPart::Game | TuningPart::Pump);
        let quickly = options.part == TuningPart::Quick;
        if needs_fans_part || quickly || listening {
            tested = store::load_run(&store::run_path(&self.profile_path)).tested();
            if (quickly || options.part == TuningPart::Sound) && some_away(&groups, tested.as_ref())
            {
                return Err(refusal(
                    "groupAway",
                    "A fan group from your full calibration is not connected. Reconnect it, or run the Fans and CPU part for the fans you have now",
                ));
            }
            match seeded(&groups, tested.as_ref()) {
                Some((ordered, found)) => {
                    groups = ordered;
                    seed = Some(found);
                }
                None if needs_fans_part => {
                    return Err(preflight_refusal(PreflightError::NoFansPart));
                }
                None => {}
            }
        }
        let mut to_try = None;
        if options.part == TuningPart::Modes {
            let profile = self.profile();
            let ordered = profile
                .as_ref()
                .and_then(|profile| in_profile_order(&groups, profile));
            match (ordered, profile) {
                (Some(ordered), Some(profile)) => {
                    groups = ordered;
                    to_try = Some(profile);
                }
                _ => return Err(preflight_refusal(PreflightError::NoFansPart)),
            }
        }
        let aio_header_fans = devices
            .iter()
            .filter(|device| device.has_pump || device.has_pump_control)
            .filter_map(|device| fan_rpms.get(&device.device_id))
            .any(|rpms| {
                let fans = rpms.len().saturating_sub(1);
                rpms[..fans].iter().any(|rpm| *rpm > 0)
            });
        let mut sensors = runner::Sensors::detect(&coolant_ids);
        options.include_gpu &=
            sensors.can_watch_gpu_load() && !listening && !quickly && to_try.is_none();
        if !options.include_gpu {
            sensors.skip_card_readings();
        }
        let (mut card, mut played, mut unfinished) = (None, Vec::new(), None);
        if options.part == TuningPart::Sound {
            if options.include_card {
                card::recover(&self.profile_path, card::open_held);
                let Some(fans) = card::open() else {
                    return Err(refusal(
                        "cardNotFree",
                        "The graphics card's fans cannot be controlled now. Close other programs that set them, or leave that option off",
                    ));
                };
                let marker = card::marker(&self.profile_path);
                card = Some(card::CardOwner::new(fans, marker));
            }
            played = self.profile().as_ref().map(playbacks).unwrap_or_default();
            unfinished = self.sound_before(options.enhanced);
        }
        let available = Available {
            sources: sensors.sources(),
            gpu_fan: options.include_gpu,
            aio_header_fans,
            pump: pump.filter(|_| {
                options.include_pump
                    || listening
                    || quickly
                    || matches!(options.part, TuningPart::Pump | TuningPart::Modes)
            }),
            card: card.as_ref().map(|card| CardInfo {
                min_percent: card.slowest_percent(),
            }),
            logical_cores: std::thread::available_parallelism()
                .map_or(1, |cores| cores.get() as u32),
            heard: self.heard(&groups),
        };
        let created_unix = now_unix();
        let targets: Vec<runner::Target> = groups
            .iter()
            .map(|group| runner::Target {
                restore: left_to_firmware(config.as_ref(), &group.device_id),
                device_id: group.device_id.clone(),
            })
            .collect();
        let pump_id = available.pump.as_ref().map(|pump| pump.device_id.clone());

        let (run_id, finished) = {
            let mut inner = self.inner.lock();
            if inner.running || !inner.runner_gone {
                return Err(already());
            }
            let run_id = inner.next_run_id;
            let engine = if let Some(profile) = to_try {
                ModesRun::new(
                    run_id,
                    created_unix,
                    groups,
                    available,
                    profile,
                    options.use_microphone,
                )
                .map(|run| runner::Engine::Modes(Box::new(run)))
            } else if options.part == TuningPart::SoundCheck {
                SoundRun::check(
                    run_id,
                    created_unix,
                    groups,
                    available,
                    options.microphone,
                    seed.map(|seed| seed.group_min),
                )
                .map(|run| runner::Engine::Sound(Box::new(run)))
            } else if listening {
                let plan = WholePlan {
                    groups,
                    available,
                    microphone: options.microphone,
                    minimums: seed.map(|seed| seed.group_min),
                    playbacks: played,
                    before: unfinished,
                    enhanced: options.enhanced,
                };
                WholeRun::new(run_id, created_unix, plan)
                    .map(|run| runner::Engine::Whole(Box::new(run)))
            } else if quickly {
                QuickRun::new(
                    run_id,
                    created_unix,
                    groups,
                    available,
                    options.use_microphone,
                    options.microphone,
                    seed.and(tested.as_ref()),
                )
                .map(|run| runner::Engine::Quick(Box::new(run)))
            } else {
                Conductor::new(run_id, created_unix, groups, available, options, seed)
                    .map(|conductor| runner::Engine::Heat(Box::new(conductor)))
            }
            .map_err(preflight_refusal)?;
            inner.part = options.part;
            inner.next_run_id += 1;
            inner.running = true;
            inner.runner_gone = false;
            inner.run_id = Some(run_id);
            inner.stop = false;
            inner.inbox = Inbox {
                last_seen: Some(Instant::now()),
                ..Inbox::default()
            };
            inner.status = TuningStatus {
                state: TuningState::Running,
                run_id: Some(run_id),
                ..TuningStatus::default()
            };
            inner.published_at = Instant::now();
            let finished = inner.thread.take();
            let host = Arc::clone(self);
            let log_path = log::path_for(&self.profile_path, options.part);
            inner.thread = Some(std::thread::spawn(move || {
                let _exit = RunnerExit::new(Arc::clone(&host));
                let driven = runner::Driven {
                    targets,
                    pump_id,
                    card,
                };
                runner::run(host, state, engine, sensors, driven, &log_path)
            }));
            (run_id, finished)
        };
        if let Some(finished) = finished {
            let _ = finished.join();
        }
        info!("Cooling calibration {run_id} started");
        Ok(run_id)
    }

    pub fn client_update(&self, update: TuningClientUpdate) -> Result<TuningStatus, UiError> {
        let mut inner = self.inner.lock();
        if inner.run_id != Some(update.run_id) {
            return Err(unknown_run());
        }
        inner.inbox.last_seen = Some(Instant::now());
        inner.inbox.cpu_load_running = update.cpu_load_running;
        if let Some(loudness) = update.loudness {
            inner.inbox.loudness = Some((loudness, Instant::now()));
        }
        if update.action.is_some() {
            inner.inbox.action = update.action;
        }
        Ok(Self::current_status(&inner))
    }

    pub fn cancel(&self, run_id: u64) -> Result<(), UiError> {
        let mut inner = self.inner.lock();
        if inner.run_id != Some(run_id) || !inner.running {
            return Err(unknown_run());
        }
        inner.inbox.cancel = true;
        self.wake.notify_all();
        Ok(())
    }

    /// The PC slept. A run cannot trust anything measured across that.
    pub fn mark_resumed(&self) {
        self.inner.lock().inbox.resumed = true;
    }

    /// Ends a run for daemon shutdown and waits a bounded time for its thread.
    /// A runner that does not answer is left behind so shutdown can go on.
    pub fn stop_and_join(&self) {
        let thread = {
            let mut inner = self.inner.lock();
            inner.stop = true;
            self.wake.notify_all();
            let deadline = Instant::now() + STOP_WAIT;
            while !inner.runner_gone {
                if self.wake.wait_until(&mut inner, deadline).timed_out() {
                    break;
                }
            }
            if inner.runner_gone {
                inner.thread.take()
            } else {
                warn!("Cooling calibration did not stop in time; leaving its thread behind");
                None
            }
        };
        if let Some(thread) = thread {
            if thread.join().is_err() {
                warn!("Cooling calibration thread panicked");
            }
        }
    }

    fn take_input(&self, epoch: Instant) -> ClientInput {
        let mut inner = self.inner.lock();
        ClientInput {
            last_seen_s: inner
                .inbox
                .last_seen
                .map(|seen| seen.saturating_duration_since(epoch).as_secs_f64()),
            cpu_load_running: inner.inbox.cpu_load_running,
            loudness: inner.inbox.loudness.take().map(|(mut loudness, came)| {
                if let Some(ago) = &mut loudness.began_ago_s {
                    *ago += came.elapsed().as_secs_f32();
                }
                loudness
            }),
            action: inner.inbox.action.take(),
            cancel: inner.inbox.cancel,
            resumed: inner.inbox.resumed,
        }
    }

    fn publish(&self, status: TuningStatus) {
        let mut inner = self.inner.lock();
        inner.status = status;
        inner.published_at = Instant::now();
    }

    /// Shows the run is alive during work that publishes no new status.
    fn touch(&self) {
        self.inner.lock().published_at = Instant::now();
    }

    /// Sleeps until the next tick. Returns whether the daemon is shutting down.
    fn wait_for_stop(&self, tick: Duration) -> bool {
        let mut inner = self.inner.lock();
        if !inner.stop {
            self.wake.wait_for(&mut inner, tick);
        }
        inner.stop
    }

    /// Works the profile out again from everything measured, and saves it.
    fn rebuild(&self, run: &store::StoredRun, mut measured: RunRecord) -> CoolingProfile {
        let description = store::load_description(&self.profile_path);
        let chosen = description.slowest_percents();
        for group in &mut measured.groups {
            group.chosen_min = chosen.get(group.device_id.as_str()).copied();
        }
        let pump = run.pump_part();
        let mut profile = build_profile_with_parts(measured.clone(), pump, run.heard());
        let before = self.profile().map(|before| before.part_sources);
        profile.part_sources = before.unwrap_or_default();
        profile.part_dates = run.dates();
        if !profile.part_dates.contains_key(&TuningPart::Sound) {
            // The quick calibration was what listened.
            for finding in &mut profile.findings {
                finding.part = finding.part.map(|part| match part {
                    TuningPart::Sound => TuningPart::Quick,
                    part => part,
                });
            }
        }
        self.carry_over(&measured, pump, &mut profile);
        let tried = run.modes.as_ref();
        profile.checks = tried.map_or_else(Vec::new, |tried| mode_check::checks(tried, &profile));
        let loaded = LoadedParts {
            fans_cpu: run.fans_cpu.as_ref(),
            pump,
            modes: tried,
        };
        let told = disturbed::disturbed(loaded, profile.cpu_limit);
        profile.findings.extend(told);
        profile
    }

    /// Works the modes out again from what was measured, so that what a new
    /// version does better needs no new test, and a profile that cannot be
    /// read costs none. Nothing the fans follow now changes until a mode is
    /// chosen.
    fn refresh(&self) {
        let run = store::load_run(&store::run_path(&self.profile_path));
        let Some(measured) = run.merged() else {
            return;
        };
        let before = self.profile();
        let profile = self.rebuild(&run, measured);
        if before.is_some_and(|before| before == profile) {
            return;
        }
        info!("The cooling modes were worked out again from the last measurements");
        if let Err(error) = store::save(&self.profile_path, &profile) {
            warn!("Cooling profile could not be saved: {error:#}");
        }
        self.inner.lock().profile = Some(Some(profile));
    }

    /// As [`Self::rebuild`], once a run has ended.
    fn rebuild_after_run(&self, run: &store::StoredRun, measured: RunRecord) -> CoolingProfile {
        let mut profile = self.rebuild(run, measured);
        profile.part_sources.extend(runner::part_sources());
        if let Err(error) = store::save(&self.profile_path, &profile) {
            warn!("Cooling profile could not be saved: {error:#}");
        }
        info!(
            "Cooling calibration finished with {} finding(s)",
            profile.findings.len()
        );
        profile
    }

    /// Adds what a run measured to what is stored, and builds the profile
    /// again from all of it.
    fn take_in(
        &self,
        log: Option<log::LogFile>,
        keep: impl FnOnce(&mut store::StoredRun),
    ) -> Option<CoolingProfile> {
        self.touch();
        let run_path = store::run_path(&self.profile_path);
        let run = {
            let _inner = self.inner.lock();
            let mut run = store::load_run(&run_path);
            keep(&mut run);
            log.into_iter().for_each(log::LogFile::publish);
            if let Err(error) = store::save_run(&run_path, &run) {
                warn!("Cooling measurements could not be saved: {error:#}");
            }
            run
        };
        run.merged()
            .map(|measured| self.rebuild_after_run(&run, measured))
    }

    /// Ends the run. The profile is built and saved first, so a client that
    /// sees the final status finds the profile already there.
    /// The log replaces the part's last one only when its measurements do.
    fn finish(&self, outcome: Outcome, status: TuningStatus, log: Option<log::LogFile>) {
        let profile = match outcome {
            Outcome::Completed(record) => {
                self.touch();
                let run_path = store::run_path(&self.profile_path);
                let run = {
                    let inner = self.inner.lock();
                    let mut run = store::load_run(&run_path);
                    if run.keep(inner.part, (*record).clone()) {
                        log.into_iter().for_each(log::LogFile::publish);
                    } else {
                        info!("This part measured nothing, so the earlier one is kept");
                    }
                    if let Err(error) = store::save_run(&run_path, &run) {
                        warn!("Cooling measurements could not be saved: {error:#}");
                    }
                    run
                };
                let measured = run.merged().unwrap_or(*record);
                Some(self.rebuild_after_run(&run, measured))
            }
            Outcome::Sounded(record) => self.take_in(log, |run| run.keep_sound(*record)),
            Outcome::Quick(record) => self.take_in(log, |run| run.keep_quick(*record)),
            Outcome::Tried(record) if !record.says_something() => {
                info!("No mode could be tried, so an earlier trial is kept");
                None
            }
            Outcome::Tried(record) => self.take_in(log, |run| run.modes = Some(*record)),
            Outcome::Unfinished(record, reason) => {
                warn!(
                    "The Sound part was stopped with {} piece(s) done: {}",
                    record.done.len(),
                    reason.english()
                );
                let _inner = self.inner.lock();
                let run_path = store::run_path(&self.profile_path);
                let mut run = store::load_run(&run_path);
                run.sound_started = Some(*record);
                if let Err(error) = store::save_run(&run_path, &run) {
                    warn!("Cooling measurements could not be saved: {error:#}");
                }
                None
            }
            Outcome::Checked => {
                info!("Microphone check finished: {:?}", status.sound_check);
                None
            }
            Outcome::Aborted(reason) => {
                warn!("Cooling calibration aborted: {}", reason.english());
                None
            }
        };
        let mut inner = self.inner.lock();
        if let Some(profile) = profile {
            inner.profile = Some(Some(profile));
        }
        inner.status = status;
        inner.published_at = Instant::now();
        inner.running = false;
    }

    #[cfg(test)]
    pub fn set_running_for_test(&self, running: bool) {
        let mut inner = self.inner.lock();
        inner.running = running;
        inner.run_id = Some(1);
        inner.status.state = if running {
            TuningState::Running
        } else {
            TuningState::Idle
        };
        inner.published_at = Instant::now();
    }

    #[cfg(test)]
    fn age_status_for_test(&self, age: Duration) {
        self.inner.lock().published_at = Instant::now() - age;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lianli_shared::tuning::{
        HeatSource, PlanLeg, Quantity, SteadyPoint, TuningClientUpdate, TuningState, TuningStatus,
    };

    fn host() -> (tempfile::TempDir, Arc<TuningHost>) {
        let directory = tempfile::tempdir().unwrap();
        let host = TuningHost::new(
            Arc::default(),
            directory.path().join("cooling_profile.json"),
        );
        (directory, host)
    }

    #[test]
    fn status_is_idle_before_any_run() {
        let (_directory, host) = host();
        assert_eq!(host.status().state, TuningState::Idle);
        assert!(!host.running());
        assert!(host.profile().is_none());
    }

    #[test]
    fn client_update_for_unknown_run_is_an_error() {
        let (_directory, host) = host();
        let update = TuningClientUpdate {
            run_id: 9,
            cpu_load_running: false,
            loudness: None,
            action: None,
        };
        let error = host.client_update(update).unwrap_err();
        assert_eq!(error.message.key, "daemon.tuning.unknownRun");
    }

    #[test]
    fn cancel_without_run_is_an_error() {
        let (_directory, host) = host();
        assert_eq!(
            host.cancel(1).unwrap_err().message.key,
            "daemon.tuning.unknownRun"
        );
    }

    #[test]
    fn stop_and_join_without_run_returns() {
        let (_directory, host) = host();
        host.stop_and_join();
        host.mark_resumed();
    }

    fn device(extra: serde_json::Value) -> lianli_shared::ipc::DeviceInfo {
        let mut value = serde_json::json!({
            "device_id": "wireless:aa", "family": "Tlv2Led", "name": "UNI FAN TL Wireless",
            "has_lcd": false, "has_fan": true, "has_pump": false, "has_rgb": true,
            "mb_sync_support": false, "fan_count": 3
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn config_with(
        device_id: &str,
        speed: lianli_shared::fan::FanSpeed,
    ) -> lianli_shared::config::AppConfig {
        lianli_shared::config::AppConfig {
            fans: Some(lianli_shared::fan::FanConfig {
                speeds: vec![lianli_shared::fan::FanGroup {
                    device_id: Some(device_id.into()),
                    temp_source: None,
                    speeds: std::array::from_fn(|_| speed.clone()),
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn only_groups_that_report_rpm_and_are_safe_to_take_over_are_tuned() {
        use lianli_shared::fan::FanSpeed;
        use std::collections::HashMap;
        let devices = vec![
            device(serde_json::json!({})),
            device(serde_json::json!({"device_id": "lcd-screen", "family": "Tlv2Lcd"})),
            device(
                serde_json::json!({"device_id": "hydroshift:1", "family": "HydroShiftLcd", "has_pump_control": true}),
            ),
            device(
                serde_json::json!({"device_id": "hub:port0", "family": "TlFan", "fan_count": 6}),
            ),
            device(serde_json::json!({"device_id": "wireless:bb"})),
        ];
        let rpms: HashMap<String, Vec<u16>> =
            ["wireless:aa", "hydroshift:1", "hub:port0", "wireless:bb"]
                .into_iter()
                .map(|id| (id.to_string(), vec![800, 810, 790]))
                .collect();
        let ids = |config: Option<&lianli_shared::config::AppConfig>| -> Vec<String> {
            select_groups(&devices, &rpms, config)
                .into_iter()
                .map(|group| group.device_id)
                .collect()
        };
        assert_eq!(ids(None), vec!["wireless:aa", "hub:port0", "wireless:bb"]);

        let sync = FanSpeed::Curve(lianli_shared::fan::MB_SYNC_KEY.into());
        let wired_sync = config_with("hub:port0", sync.clone());
        assert_eq!(
            ids(Some(&wired_sync)),
            vec!["wireless:aa", "wireless:bb"],
            "a wired group on motherboard sync is left to the motherboard"
        );
        let wireless_sync = config_with("wireless:aa", sync);
        assert_eq!(ids(Some(&wireless_sync)).len(), 3);

        let hub = select_groups(&devices, &rpms, None)
            .into_iter()
            .find(|group| group.device_id == "hub:port0")
            .unwrap();
        assert_eq!(hub.fan_count, 4);
    }

    #[test]
    fn a_pump_is_tested_only_when_it_is_the_one_pump_this_daemon_sets_and_reads() {
        use lianli_shared::aio::AioConfig;
        use lianli_shared::fan::FanSpeed;
        let pump = |id: &str| {
            device(serde_json::json!({
                "device_id": id, "family": "HydroShiftLcd", "has_pump": true,
                "has_pump_control": true, "pump_rpm_range": [2200, 3800]
            }))
        };
        let rpms = |ids: &[&str]| -> HashMap<String, u16> {
            ids.iter().map(|id| (id.to_string(), 3000)).collect()
        };
        let set_to = |speed: FanSpeed| {
            let mut config = AppConfig::default();
            let aio = AioConfig {
                pump_speed: speed,
                ..Default::default()
            };
            config.aio.insert("h1".into(), aio);
            config
        };
        let fixed = set_to(FanSpeed::Constant(128));
        let one = [device(serde_json::json!({})), pump("h1")];
        let found = testable_pump(&one, &rpms(&["h1"]), Some(&fixed)).unwrap();
        assert_eq!((found.min_rpm, found.max_rpm), (2200, 3800));

        let none = |devices: &[DeviceInfo], read: &[&str], config: &AppConfig| {
            testable_pump(devices, &rpms(read), Some(config)).is_none()
        };
        assert!(none(&[pump("h1"), pump("h2")], &["h1", "h2"], &fixed));
        assert!(none(&one, &[], &fixed), "it reports no speed");
        assert!(none(&one, &["h1"], &AppConfig::default()));
        for left_alone in ["off", "__mb_sync__"] {
            assert!(none(
                &one,
                &["h1"],
                &set_to(FanSpeed::Curve(left_alone.into()))
            ));
        }
        let mut two_owners = config_with("h1", FanSpeed::Constant(128));
        two_owners.aio = fixed.aio.clone();
        assert!(none(&one, &["h1"], &two_owners));
    }

    #[test]
    fn groups_the_fan_controller_does_not_drive_are_put_back_as_found() {
        use lianli_shared::fan::FanSpeed;
        let off = config_with("wireless:aa", FanSpeed::Curve("off".into()));
        let fixed = config_with("wireless:aa", FanSpeed::Constant(128));
        assert!(left_to_firmware(Some(&off), "wireless:aa"));
        assert!(left_to_firmware(Some(&fixed), "wireless:bb"));
        assert!(left_to_firmware(None, "wireless:aa"));
        assert!(!left_to_firmware(Some(&fixed), "wireless:aa"));

        assert_eq!(found_percent(Some(690.0), Some(2300.0)), 30);
        assert_eq!(found_percent(Some(2300.0), Some(2300.0)), 100);
        assert_eq!(
            found_percent(Some(100.0), Some(2300.0)),
            FIRMWARE_MIN_PERCENT
        );
        assert_eq!(found_percent(None, Some(2300.0)), 50);
        assert_eq!(found_percent(Some(700.0), None), 50);
        assert_eq!(found_percent(Some(700.0), Some(0.0)), 50);
    }

    #[test]
    fn a_run_that_stops_reporting_reads_as_aborted_so_the_app_stops_its_load() {
        let (_directory, host) = host();
        host.set_running_for_test(true);
        assert_eq!(host.status().state, TuningState::Running);
        host.age_status_for_test(STALLED_AFTER + Duration::from_secs(1));
        let status = host.status();
        assert_eq!(status.state, TuningState::Aborted);
        assert!(!status.wants_cpu_load);
        assert_eq!(status.error_ui.unwrap().key, "daemon.tuning.abort.stalled");
        let update = TuningClientUpdate {
            run_id: 1,
            cpu_load_running: true,
            loudness: None,
            action: None,
        };
        assert_eq!(
            host.client_update(update).unwrap().state,
            TuningState::Aborted
        );
    }

    #[test]
    fn a_runner_that_panics_frees_the_host() {
        let (_directory, host) = host();
        host.set_running_for_test(true);
        let worker = {
            let host = Arc::clone(&host);
            std::thread::spawn(move || {
                let _exit = RunnerExit::new(host);
                panic!("simulated runner failure");
            })
        };
        assert!(worker.join().is_err());
        assert!(!host.running());
        let status = host.status();
        assert_eq!(status.state, TuningState::Aborted);
        assert_eq!(status.error_ui.unwrap().key, "daemon.tuning.abort.stalled");
        host.stop_and_join();
    }

    #[test]
    fn the_profile_is_ready_when_the_run_reads_as_finished() {
        let (_directory, host) = host();
        host.set_running_for_test(true);
        host.finish(
            Outcome::Completed(Box::new(RunRecord::empty())),
            ended(TuningState::Finished),
            None,
        );
        assert_eq!(host.status().state, TuningState::Finished);
        assert!(!host.running());
        assert!(host.profile().is_some());
        assert!(store::load(&host.profile_path).is_some());
    }

    fn ended(state: TuningState) -> TuningStatus {
        TuningStatus {
            state,
            run_id: Some(1),
            ..TuningStatus::default()
        }
    }

    fn fan_group(device_id: &str, fan_count: u8) -> GroupInfo {
        GroupInfo {
            device_id: device_id.into(),
            name: "Fans".into(),
            fan_count,
            firmware_min_percent: FIRMWARE_MIN_PERCENT,
            role: None,
        }
    }

    fn record_of(groups: &[GroupInfo]) -> RunRecord {
        RunRecord {
            groups: groups
                .iter()
                .map(|group| lianli_tuning::profile::GroupRecord {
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
            ..RunRecord::empty()
        }
    }

    #[test]
    fn an_exported_answer_comes_back_as_modes_and_is_checked_again_after_a_new_test() {
        let (_directory, host) = host();
        assert_eq!(
            host.export().unwrap_err().message.key,
            "daemon.tuning.noMeasurements"
        );
        let measured = |fans: u8| RunRecord {
            sources: std::collections::BTreeMap::from([(
                lianli_shared::tuning::TempSensor::Cpu,
                lianli_shared::sensors::SensorSource::CpuUsage,
            )]),
            ..record_of(&[fan_group("wireless:aa", fans), fan_group("wireless:bb", 3)])
        };
        let finish = |record: RunRecord| {
            host.set_running_for_test(true);
            host.inner.lock().part = TuningPart::FansCpu;
            host.finish(
                Outcome::Completed(Box::new(record)),
                ended(TuningState::Finished),
                None,
            );
        };
        finish(measured(3));
        let (files, parts) = host.export().unwrap();
        assert_eq!(parts, [TuningPart::FansCpu]);
        let answer = &files
            .iter()
            .find(|file| file.name == "answer_app.json")
            .unwrap()
            .text;

        assert!(!host.check_answer(answer).unwrap().modes.is_empty());
        assert!(
            host.profile().unwrap().imported.is_none(),
            "a check kept it"
        );
        host.import_answer(answer).unwrap();
        let offered = |host: &TuningHost| host.profile().unwrap().offered().len();
        assert_eq!(offered(&host), 4);
        assert!(store::load(&host.profile_path).unwrap().imported.is_some());

        finish(measured(3));
        let carried = host.profile().unwrap().imported.expect("carried over");
        assert_eq!(carried.modes.len(), 4);

        assert_eq!(
            host.import_answer("nothing here").unwrap_err().message.key,
            "daemon.tuning.import.notJson"
        );
        assert!(host.profile().unwrap().imported.is_some());
        host.drop_imported().unwrap();
        assert!(host.profile().unwrap().imported.is_none());
    }

    #[test]
    fn a_chosen_slowest_speed_changes_the_modes_at_once_and_after_every_test() {
        use lianli_shared::pc_description::GroupDescription;
        let (_directory, host) = host();
        let chosen = |slowest_percent| PcDescription {
            groups: vec![GroupDescription {
                device_id: "wireless:bb".into(),
                slowest_percent,
                ..GroupDescription::default()
            }],
            ..PcDescription::default()
        };
        host.describe(chosen(Some(60))).unwrap();
        assert!(host.profile().is_none());

        let finish = || {
            let mut record = record_of(&[fan_group("wireless:aa", 3), fan_group("wireless:bb", 3)]);
            record.sources.insert(
                lianli_shared::tuning::TempSensor::Cpu,
                SensorSource::CpuUsage,
            );
            for group in &mut record.groups {
                group.sweep = [20u8, 60, 100]
                    .map(|pwm_percent| lianli_tuning::sweep::RawSweepStep {
                        pwm_percent,
                        rpm: vec![u16::from(pwm_percent) * 20; 3],
                    })
                    .to_vec();
            }
            host.set_running_for_test(true);
            host.inner.lock().part = TuningPart::FansCpu;
            host.finish(
                Outcome::Completed(Box::new(record)),
                ended(TuningState::Finished),
                None,
            );
        };
        let minimums = || -> Vec<Option<u8>> {
            let profile = host.profile().unwrap();
            profile
                .groups
                .iter()
                .map(|group| group.chosen_min)
                .collect()
        };
        let slowest = || {
            let plan = &host.profile().unwrap().imported.unwrap().modes[0];
            match &plan.groups[1] {
                lianli_shared::tuning::GroupSetting::Curve { points, .. } => points[0].1,
                other => panic!("{other:?}"),
            }
        };
        finish();
        assert_eq!(minimums(), [None, Some(60)]);

        host.describe(chosen(None)).unwrap();
        assert_eq!(minimums(), [None, None]);
        let (files, _) = host.export().unwrap();
        let answer = files.iter().find(|file| file.name == "answer_app.json");
        host.import_answer(&answer.unwrap().text).unwrap();
        let asked = slowest();
        assert!(asked < 60.0);

        host.describe(chosen(Some(60))).unwrap();
        assert_eq!(slowest(), 60.0);
        finish();
        assert_eq!(slowest(), 60.0);
        host.describe(chosen(None)).unwrap();
        assert_eq!(slowest(), asked);

        host.set_running_for_test(true);
        assert_eq!(
            host.describe(chosen(Some(60))).unwrap_err().message.key,
            "daemon.tuning.deleteWhileRunning"
        );
        let mut noted = chosen(None);
        noted.comments = "Said during a calibration".into();
        host.describe(noted).unwrap();
    }

    #[test]
    fn a_run_learns_which_groups_are_intakes_from_the_description() {
        use lianli_shared::pc_description::GroupDescription;
        use lianli_shared::tuning::FanRole;
        let description = PcDescription {
            groups: vec![GroupDescription {
                device_id: "wireless:bb".into(),
                role: Some(FanRole::Exhaust),
                ..GroupDescription::default()
            }],
            ..PcDescription::default()
        };
        let groups = vec![fan_group("wireless:aa", 2), fan_group("wireless:bb", 3)];
        let roles: Vec<_> = with_roles(groups, &description)
            .into_iter()
            .map(|group| group.role)
            .collect();
        assert_eq!(roles, [None, Some(FanRole::Exhaust)]);
    }

    #[test]
    fn a_game_part_takes_the_stored_order_and_only_the_same_fans() {
        let (rear, bottom) = (fan_group("wireless:aa", 2), fan_group("wireless:bb", 3));
        let stored = record_of(&[bottom.clone(), rear.clone()]);
        let (ordered, seed) = seeded(&[rear.clone(), bottom.clone()], Some(&stored)).unwrap();
        assert_eq!(ordered, [bottom.clone(), rear.clone()]);
        assert_eq!(seed.group_min.len(), 2);

        assert!(seeded(&[rear.clone(), bottom.clone()], None).is_none());
        assert!(seeded(std::slice::from_ref(&rear), Some(&stored)).is_none());
        assert!(seeded(&[rear.clone(), fan_group("wireless:cc", 3)], Some(&stored)).is_none());
        assert!(seeded(&[rear, fan_group("wireless:bb", 2)], Some(&stored)).is_none());
    }

    #[test]
    fn modes_built_by_an_older_version_are_built_again_at_the_start() {
        let (directory, host) = host();
        host.set_running_for_test(true);
        host.inner.lock().part = TuningPart::FansCpu;
        let record = record_of(&[fan_group("wireless:aa", 3)]);
        let ended = TuningStatus {
            state: TuningState::Finished,
            ..TuningStatus::default()
        };
        host.finish(Outcome::Completed(Box::new(record)), ended, None);
        let built = host.profile().unwrap();
        let path = directory.path().join("cooling_profile.json");
        let mut old = built.clone();
        old.modes.clear();
        old.part_sources
            .insert("MOS".into(), SensorSource::CpuUsage);
        store::save(&path, &old).unwrap();

        let again = TuningHost::new(Arc::default(), path.clone());
        let fresh = again.profile().unwrap();
        assert_eq!(fresh.modes, built.modes);
        assert!(fresh.part_sources.contains_key("MOS"));
        assert_eq!(store::load(&path), Some(fresh));
    }

    #[test]
    fn modes_come_back_from_the_measurements_when_the_profile_cannot_be_read() {
        let (directory, host) = host();
        host.set_running_for_test(true);
        host.inner.lock().part = TuningPart::FansCpu;
        let record = record_of(&[fan_group("wireless:aa", 3)]);
        let outcome = Outcome::Completed(Box::new(record));
        host.finish(outcome, ended(TuningState::Finished), None);
        let built = host.profile().unwrap();
        assert!(!built.modes.is_empty());
        let path = directory.path().join("cooling_profile.json");
        std::fs::write(&path, "{\"written\": \"by a later version\"}").unwrap();

        let again = TuningHost::new(Arc::default(), path.clone());
        let back = again.profile().unwrap();
        assert_eq!(back.modes, built.modes);
        assert_eq!(back.part_dates, built.part_dates);
        assert_eq!(store::load(&path), Some(back));

        again.forget(None).unwrap();
        assert!(TuningHost::new(Arc::default(), path).profile().is_none());
    }

    #[test]
    fn sensors_are_looked_up_only_for_parts_a_mode_follows_that_are_not_known() {
        let mut profile = apply::testkit::profile();
        let found = || BTreeMap::from([("MOS".to_string(), SensorSource::CpuUsage)]);
        let unasked = || -> BTreeMap<String, SensorSource> { panic!("nothing is missing") };
        assert!(!find_missing_parts(&mut profile, unasked));

        profile.modes[0].also = vec![vec![PlanLeg {
            follows: LegSource::Part("MOS".into()),
            points: vec![(60.0, 20.0), (90.0, 100.0)],
        }]];
        assert!(find_missing_parts(&mut profile, found));
        assert_eq!(profile.part_sources, found());
        assert!(!find_missing_parts(&mut profile, unasked));

        profile.part_sources.clear();
        assert!(!find_missing_parts(&mut profile, BTreeMap::new));
    }

    #[test]
    fn a_group_that_dropped_out_is_told_from_other_fans() {
        let (rear, bottom) = (fan_group("wireless:aa", 2), fan_group("wireless:bb", 3));
        let stored = record_of(&[rear.clone(), bottom.clone()]);
        assert!(some_away(std::slice::from_ref(&rear), Some(&stored)));
        assert!(!some_away(&[rear.clone(), bottom], Some(&stored)));
        assert!(!some_away(&[fan_group("wireless:cc", 3)], Some(&stored)));
        assert!(!some_away(&[rear], None));
    }

    #[test]
    fn a_finished_part_is_stored_and_an_aborted_one_leaves_the_stored_parts_alone() {
        let (_directory, host) = host();
        let groups = [fan_group("wireless:aa", 3)];
        let finish = |part, outcome, state| {
            host.set_running_for_test(true);
            host.inner.lock().part = part;
            host.finish(outcome, ended(state), None);
        };
        let completed = |record: RunRecord| Outcome::Completed(Box::new(record));
        finish(
            TuningPart::FansCpu,
            completed(record_of(&groups)),
            TuningState::Finished,
        );
        finish(
            TuningPart::Game,
            completed(RunRecord {
                gpu_phase_ran: true,
                ..record_of(&groups)
            }),
            TuningState::Finished,
        );
        let path = store::run_path(&host.profile_path);
        let stored = store::load_run(&path);
        assert!(stored.fans_cpu.is_some() && stored.game.is_some());

        finish(
            TuningPart::FansCpu,
            Outcome::Aborted(lianli_tuning::conductor::AbortReason::Cancelled),
            TuningState::Aborted,
        );
        assert_eq!(store::load_run(&path), stored);
    }

    #[test]
    fn a_deleted_test_no_longer_counts_and_the_others_do() {
        let (_directory, host) = host();
        let groups = [fan_group("wireless:aa", 3)];
        let finish = |part, outcome| {
            host.set_running_for_test(true);
            host.inner.lock().part = part;
            host.finish(outcome, ended(TuningState::Finished), None);
        };
        let record = || Box::new(record_of(&groups));
        finish(TuningPart::FansCpu, Outcome::Completed(record()));
        let sound = SoundRecord {
            created_unix: 5,
            groups: vec![lianli_tuning::sound::SoundGroup {
                device_id: "wireless:aa".into(),
                fan_count: 3,
                min_percent: 11,
                separate: false,
                silent: Vec::new(),
            }],
            ..SoundRecord::default()
        };
        finish(TuningPart::Sound, Outcome::Sounded(Box::new(sound)));
        let log = log::path_for(&host.profile_path, TuningPart::Sound);
        std::fs::write(&log, "t_s").unwrap();
        let dates = || host.profile().map(|profile| profile.part_dates);
        assert!(dates().unwrap().contains_key(&TuningPart::Sound));

        host.set_running_for_test(true);
        assert!(host.forget(Some(TuningPart::Sound)).is_err());
        host.set_running_for_test(false);
        host.forget(Some(TuningPart::Sound)).unwrap();
        assert_eq!(
            dates().unwrap().into_keys().collect::<Vec<_>>(),
            [TuningPart::FansCpu]
        );
        assert!(!log.exists());
        assert_eq!(store::load(&host.profile_path), host.profile());

        host.forget(None).unwrap();
        assert!(host.profile().is_none() && !host.profile_path.exists());
        let left = store::load_run(&store::run_path(&host.profile_path));
        assert_eq!(left, store::StoredRun::default());
        host.forget(None).unwrap();

        // Both come back, though they were deleted one after the other, and
        // one that was begun meanwhile is not lost.
        let run_path = store::run_path(&host.profile_path);
        let begun = store::StoredRun {
            sound_started: Some(SoundRecord {
                created_unix: 77,
                ..SoundRecord::default()
            }),
            ..Default::default()
        };
        store::save_run(&run_path, &begun).unwrap();
        assert_eq!(host.deleted(), [TuningPart::FansCpu, TuningPart::Sound]);
        host.bring_back().unwrap();
        assert_eq!(
            dates().unwrap().into_keys().collect::<Vec<_>>(),
            [TuningPart::FansCpu, TuningPart::Sound]
        );
        let kept = store::load_run(&run_path).sound_started;
        assert_eq!(kept.map(|record| record.created_unix), Some(77));
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "t_s");
        assert!(host.deleted().is_empty());
    }

    #[test]
    fn a_part_that_another_program_disturbed_says_so_until_it_is_run_again() {
        let (_directory, host) = host();
        let finish = |watts: [f32; 2]| {
            host.set_running_for_test(true);
            host.inner.lock().part = TuningPart::FansCpu;
            let mut record = record_of(&[fan_group("wireless:aa", 3)]);
            record.points = [(100u8, 70.0), (60, 72.0)]
                .into_iter()
                .zip(watts)
                .map(|((percent, cpu), watts)| SteadyPoint {
                    source: Some(HeatSource::Cpu),
                    speeds: vec![percent],
                    values: BTreeMap::from([(Quantity::Cpu, cpu)]),
                    limit_reached: false,
                    low_confidence: false,
                    power_w: Some(watts),
                    blocked: false,
                    extras: BTreeMap::new(),
                    at_s: None,
                    load_threads: None,
                })
                .collect();
            let outcome = Outcome::Completed(Box::new(record));
            host.finish(outcome, ended(TuningState::Finished), None);
            let findings = host.profile().unwrap().findings.into_iter();
            findings
                .filter(|finding| finding.code == "loadUnsteady")
                .map(|finding| finding.part)
                .collect::<Vec<_>>()
        };
        assert_eq!(finish([127.0, 137.0]), [Some(TuningPart::FansCpu)]);
        assert!(finish([136.0, 137.0]).is_empty());
    }

    #[test]
    fn a_deleted_test_does_not_take_the_place_of_a_newer_one_or_of_other_fans() {
        let (_directory, host) = host();
        let finish = |group: &str, created_unix| {
            host.set_running_for_test(true);
            host.inner.lock().part = TuningPart::FansCpu;
            let mut record = record_of(&[fan_group(group, 3)]);
            record.created_unix = created_unix;
            let outcome = Outcome::Completed(Box::new(record));
            host.finish(outcome, ended(TuningState::Finished), None);
        };
        finish("wireless:aa", 1);
        host.forget(None).unwrap();
        assert_eq!(host.deleted(), [TuningPart::FansCpu]);
        finish("wireless:aa", 2);
        assert!(host.deleted().is_empty());
        host.bring_back().unwrap();
        assert_eq!(host.profile().unwrap().created_unix, 2);

        // A quick calibration from before the full test says nothing about it.
        let quick = |created_unix| store::StoredRun {
            quick: Some(lianli_tuning::quick::QuickRecord {
                heat: RunRecord {
                    created_unix,
                    ..record_of(&[fan_group("wireless:aa", 3)])
                },
                sound: None,
            }),
            ..Default::default()
        };
        let run = store::load_run(&store::run_path(&host.profile_path));
        assert!(run.missing_of(&quick(1)).is_empty());
        assert_eq!(run.missing_of(&quick(3)), [TuningPart::Quick]);

        let mut other = store::StoredRun::default();
        other.keep(
            TuningPart::FansCpu,
            record_of(&[fan_group("wireless:bb", 3)]),
        );
        let mut pump = record_of(&[fan_group("wireless:aa", 3)]);
        pump.created_unix = 9;
        let deleted = store::StoredRun {
            pump: Some(pump),
            ..Default::default()
        };
        assert!(other.missing_of(&deleted).is_empty());
    }

    #[test]
    fn saved_profile_is_loaded_once_asked_for() {
        let (directory, host) = host();
        let path = directory.path().join("cooling_profile.json");
        store::save(&path, &apply::testkit::profile()).unwrap();
        assert_eq!(host.profile(), Some(apply::testkit::profile()));
    }
}
