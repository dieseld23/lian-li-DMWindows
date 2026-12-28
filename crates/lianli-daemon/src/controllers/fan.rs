#[cfg(test)]
use super::cooling::TEMPERATURE_GRACE;
use super::cooling::{
    channel_reading, current_curve_temperatures, curve_sources, leg_response, mark_evaluated,
    ChannelId, FirstSamples, Following, ResponseChannels, SeldomReadings, TemperatureState,
    MOST_LEGS,
};
use super::fan_override::{with_override_groups, FanOverrides};
use crate::service::suspend::ResumeWatch;
use crate::service::DaemonEvent;
use crate::tuning::board_watch::BoardWatch;
use lianli_devices::traits::FanDevice;
use lianli_devices::wireless::{build_payload, SensorSnapshot, WirelessController};
use lianli_shared::fan::{interpolate_curve, FanConfig, FanCurve, FanGroup, FanSpeed};
use lianli_shared::ipc::CurveTemperature;
use lianli_shared::sensors::{self, picker, ResolvedSensor, SensorInfo, SensorSource};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

pub struct FanController {
    config: FanConfig,
    curves: HashMap<String, FanCurve>,
    wireless: Option<Arc<WirelessController>>,
    wired_devices: Arc<HashMap<String, Box<dyn FanDevice>>>,
    rgb_drift_enabled: bool,
    rgb_drift_interval: Duration,
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    daemon_tx: Option<Sender<DaemonEvent>>,
    curve_temperatures: Arc<Mutex<HashMap<String, CurveTemperature>>>,
    channel_temperatures: Arc<Mutex<HashMap<String, CurveTemperature>>>,
    overrides: Arc<FanOverrides>,
}

impl FanController {
    pub fn curve_temperatures(&self) -> HashMap<String, CurveTemperature> {
        self.curve_temperatures.lock().clone()
    }

    pub fn channel_temperatures(&self) -> HashMap<String, CurveTemperature> {
        self.channel_temperatures.lock().clone()
    }

    pub fn matches_config(&self, config: &lianli_shared::config::AppConfig) -> bool {
        self.config == config.fans.clone().unwrap_or_default()
            && self.curves
                == config
                    .fan_curves
                    .iter()
                    .cloned()
                    .map(|curve| (curve.name.clone(), curve))
                    .collect()
            && self.rgb_drift_enabled == config.rgb_drift_detection_enabled
            && self.rgb_drift_interval
                == Duration::from_millis(config.rgb_drift_detection_interval_ms.max(100))
    }

    pub fn new(
        config: FanConfig,
        curves: Vec<FanCurve>,
        wireless: Option<Arc<WirelessController>>,
        wired_devices: Arc<HashMap<String, Box<dyn FanDevice>>>,
        daemon_tx: Option<Sender<DaemonEvent>>,
        rgb_drift_enabled: bool,
        rgb_drift_interval: Duration,
    ) -> Self {
        let curves_map: HashMap<String, FanCurve> =
            curves.into_iter().map(|c| (c.name.clone(), c)).collect();

        Self {
            config,
            curves: curves_map,
            wireless,
            wired_devices,
            rgb_drift_enabled,
            rgb_drift_interval,
            stop_flag: Arc::new(AtomicBool::new(false)),
            thread: None,
            daemon_tx,
            curve_temperatures: Arc::default(),
            channel_temperatures: Arc::default(),
            overrides: Arc::default(),
        }
    }

    /// Shares the temporary speeds a calibration sets, which outlive this controller.
    pub fn with_overrides(mut self, overrides: Arc<FanOverrides>) -> Self {
        self.overrides = overrides;
        self
    }

    pub fn start(&mut self) {
        let inputs = FanControlInputs {
            config: self.config.clone(),
            curves: self.curves.clone(),
            wireless: self.wireless.clone(),
            wired: Arc::clone(&self.wired_devices),
            stop_flag: Arc::clone(&self.stop_flag),
            daemon_tx: self.daemon_tx.clone(),
            all_sensors: lianli_shared::sensors::enumerate_sensors(),
            rgb_drift_enabled: self.rgb_drift_enabled,
            rgb_drift_interval: self.rgb_drift_interval,
            curve_temperatures: Arc::clone(&self.curve_temperatures),
            channel_temperatures: Arc::clone(&self.channel_temperatures),
            overrides: Arc::clone(&self.overrides),
        };
        let thread = thread::spawn(move || fan_control_thread(inputs));

        self.thread = Some(thread);
    }

    pub fn stop(self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread {
            let _ = thread.join();
        }
    }
}

struct FanControlInputs {
    config: FanConfig,
    curves: HashMap<String, FanCurve>,
    wireless: Option<Arc<WirelessController>>,
    wired: Arc<HashMap<String, Box<dyn FanDevice>>>,
    stop_flag: Arc<AtomicBool>,
    daemon_tx: Option<Sender<DaemonEvent>>,
    all_sensors: Vec<SensorInfo>,
    rgb_drift_enabled: bool,
    rgb_drift_interval: Duration,
    curve_temperatures: Arc<Mutex<HashMap<String, CurveTemperature>>>,
    channel_temperatures: Arc<Mutex<HashMap<String, CurveTemperature>>>,
    overrides: Arc<FanOverrides>,
}

/// How long the last pass at shutdown may take over all devices.
const LAST_PASS_LIMIT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct FanSensors {
    resolved: HashMap<SensorSource, ResolvedSensor>,
    commands: sensors::CommandSampler,
    missing_curves: HashMap<String, TemperatureState>,
    evaluated_curves: HashSet<String>,
    responses: ResponseChannels,
    seldom: SeldomReadings,
}

fn fan_control_thread(inputs: FanControlInputs) {
    let FanControlInputs {
        config,
        curves,
        wireless,
        wired,
        stop_flag,
        daemon_tx,
        all_sensors,
        rgb_drift_enabled,
        rgb_drift_interval,
        curve_temperatures,
        channel_temperatures,
        overrides,
    } = inputs;
    let all_sensors = all_sensors.as_slice();
    let update_interval = Duration::from_millis(config.update_interval_ms.clamp(100, 10_000));
    let heartbeat_interval = Duration::from_secs(1);
    let mut last_update = Instant::now() - update_interval;
    let mut last_heartbeat = Instant::now() - heartbeat_interval;
    let mut last_drift_check = Instant::now() - rgb_drift_interval;

    if !wired.is_empty() {
        let wired_names: Vec<&str> = wired.keys().map(|s| s.as_str()).collect();
        info!("Wired fan devices: {}", wired_names.join(", "));
    }

    if let Some(ref tx) = daemon_tx {
        let _ = tx.send(DaemonEvent::ResyncWirelessRgb);
    }

    if wireless.is_none() && wired.is_empty() {
        if curves.is_empty() && config.speeds.is_empty() {
            debug!("No fan devices or fan settings; fan control idle");
        } else {
            warn!("No fan devices available — fan control disabled");
        }
        return;
    }

    info!(
        "Starting fan speed control loop ({} group(s))",
        config.speeds.len()
    );

    let mut temperatures: HashMap<SensorSource, TemperatureState> = HashMap::new();
    let mut sensor_cache = FanSensors::default();
    let mut fan_states: HashMap<usize, FanState> = HashMap::new();
    let mut unavailable_wireless = HashSet::new();
    let mut failures = super::failure_log::FailureLog::default();
    let sampled_sources = || {
        curve_sources(
            config.speeds.iter().flat_map(|group| {
                group
                    .speeds
                    .iter()
                    .map(|speed| (speed, group.temp_source.as_ref()))
            }),
            |name| curves.get(name),
        )
    };
    let mut first_samples = FirstSamples::new(sampled_sources(), Instant::now());
    let mut resume_watch = ResumeWatch::new();
    let mut board_watch = BoardWatch::for_groups(&config.speeds, all_sensors, Instant::now());

    // Auto-detect CPU/GPU temp sensors for the wireless LCD clock-sync payload.
    let cpu_temp_source = picker::find_default_cpu_temp(all_sensors);
    let gpu_temp_source = picker::find_default_gpu_temp(all_sensors);

    let mut mb_sync_init: HashMap<String, HashMap<u8, bool>> = HashMap::new();
    for group in config.speeds.iter() {
        let is_mb_sync = group.speeds.iter().any(|s| s.is_mb_sync());
        if let Some(ref device_id) = group.device_id {
            if let Some((base_id, port_str)) = device_id.rsplit_once(":port") {
                if let Ok(port) = port_str.parse::<u8>() {
                    mb_sync_init
                        .entry(base_id.to_string())
                        .or_default()
                        .insert(port, is_mb_sync);
                }
            } else if let Some(dev) = wired.get(device_id) {
                for (port, _) in dev.fan_port_info() {
                    mb_sync_init
                        .entry(device_id.clone())
                        .or_default()
                        .insert(port, is_mb_sync);
                }
            }
        }
    }
    for (device_id, ports) in mb_sync_init {
        if let Some((base_id, _)) = device_id.rsplit_once(":port") {
            if let Some(dev) = wired.get(base_id) {
                if dev.supports_mb_sync() {
                    for (port, sync) in ports {
                        if let Err(err) = dev.set_mb_rpm_sync(port, sync) {
                            warn!("Failed to set MB sync for {device_id} port {port}: {err}");
                        } else if sync {
                            info!("MB RPM sync enabled for {device_id} port {port}");
                        }
                    }
                }
            }
        } else if let Some(dev) = wired.get(&device_id) {
            if dev.supports_mb_sync() {
                for (port, sync) in ports {
                    if let Err(err) = dev.set_mb_rpm_sync(port, sync) {
                        warn!("Failed to set MB sync for {device_id} port {port}: {err}");
                    } else if sync {
                        info!("MB RPM sync enabled for {device_id} port {port}");
                    }
                }
            }
        }
    }

    // Enable FgSync on the wireless dongle when any wireless group uses MB sync.
    // This makes the RX GetDev poll include fan RPM so the dongle can measure
    // motherboard PWM duty from the FG signal.
    if let Some(ref wireless) = wireless {
        let any_wireless_mb_sync = config.speeds.iter().any(|g| {
            g.device_id
                .as_ref()
                .is_some_and(|id| id.starts_with("wireless:"))
                && g.speeds.iter().any(|s| s.is_mb_sync())
        });
        wireless.set_fg_sync(any_wireless_mb_sync);
    }

    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();

        // Broadcast master clock heartbeat (RF 0x14) once per second regardless
        // of the user-configured fan update interval. Without this packet the
        // fan firmware appears to enter an autonomous fallback that briefly
        // spikes RPM. This must be sent every second.
        if now.duration_since(last_heartbeat) >= heartbeat_interval {
            if let Some(ref w) = wireless {
                let cpu_temp = cpu_temp_source
                    .as_ref()
                    .and_then(|s| resolve_and_read(s, &mut sensor_cache, all_sensors))
                    .map(|v| v as u8)
                    .unwrap_or(0);
                let gpu_temp = gpu_temp_source
                    .as_ref()
                    .and_then(|s| resolve_and_read(s, &mut sensor_cache, all_sensors))
                    .map(|v| v as u8)
                    .unwrap_or(0);
                let snap = SensorSnapshot {
                    cpu_temp,
                    gpu_temp,
                    ..Default::default()
                };
                let payload = build_payload(&snap);
                if let Err(err) = w.queue_master_clock(&payload) {
                    debug!("master clock not queued: {err}");
                }
            }
            last_heartbeat = now;
        }

        // Wireless RGB drift re-sync — runs on its own cadence (configurable)
        // and can be disabled entirely. Wireless devices only.
        if rgb_drift_enabled
            && wireless.is_some()
            && now.duration_since(last_drift_check) >= rgb_drift_interval
        {
            if let Some(ref w) = wireless {
                if w.rgb_drifted() {
                    if let Some(ref tx) = daemon_tx {
                        tx.send(DaemonEvent::ResyncWirelessRgb).ok();
                    }
                }
            }
            last_drift_check = now;
        }

        if resume_watch.resumed() {
            first_samples = FirstSamples::new(sampled_sources(), now);
            temperatures.clear();
            sensor_cache.responses.clear();
            curve_temperatures.lock().clear();
            channel_temperatures.lock().clear();
        }
        let samples_arrived = first_samples.waiting()
            && first_samples.refresh(now, |source| {
                read_temperature(source, &mut sensor_cache, all_sensors, &wired)
            });
        let since_last = now.duration_since(last_update);
        // An override is renewed every second and must be honoured at that pace.
        let interval = if overrides.any_active(now) {
            update_interval.min(Duration::from_secs(1))
        } else {
            update_interval
        };
        if since_last < interval
            && !samples_arrived
            && !temperatures.values().any(|state| state.needs_poll(now))
        {
            thread::sleep(Duration::from_millis(100));
            continue;
        }

        let tick_start = Instant::now();
        last_update = tick_start;
        sensor_cache.evaluated_curves.clear();
        let mut channels = HashMap::new();

        let mut wireless_pwm_changed = false;
        if let Some(watch) = board_watch.as_mut() {
            watch.refresh(tick_start, lianli_shared::sensors::enumerate_sensors);
        }

        // RF bound wired devices are driven via the wireless path
        let bound_wireless_macs: HashSet<[u8; 6]> = wireless
            .as_ref()
            .map(|w| w.devices().iter().map(|d| d.mac).collect())
            .unwrap_or_default();

        let groups = with_override_groups(&config, &overrides.device_ids());
        for (group_idx, group) in groups.iter().enumerate() {
            let is_wireless = group
                .device_id
                .as_ref()
                .map(|id| id.starts_with("wireless:"))
                .unwrap_or(false);

            // Wireless AIOs are driven by AioController; skip them here.
            if is_wireless {
                if let (Some(device_id), Some(w)) = (&group.device_id, wireless.as_ref()) {
                    let mac_str = device_id.strip_prefix("wireless:").unwrap_or(device_id);
                    if w.devices()
                        .iter()
                        .any(|d| d.mac_str() == mac_str && d.is_aio())
                    {
                        continue;
                    }
                }
            }

            let forced = group
                .device_id
                .as_deref()
                .and_then(|id| overrides.effective_each(id, tick_start));
            let synthetic = group_idx >= config.speeds.len();
            let plan = plan_group(group, is_wireless, forced, synthetic);
            if plan == GroupPlan::Skip {
                continue;
            }

            // SLV3 hardware sync: all slots must be MB sync, send [6,6,6,6]
            if plan == GroupPlan::Configured
                && is_wireless
                && group.speeds.iter().all(|s| s.is_mb_sync())
            {
                if let Some(ref device_id) = group.device_id {
                    if let Some(ref w) = wireless {
                        let mac_str = device_id.strip_prefix("wireless:").unwrap_or(device_id);
                        let hw_sync_device = w
                            .devices()
                            .iter()
                            .find(|d| d.mac_str() == mac_str)
                            .filter(|d| d.fan_type.supports_hw_mobo_sync())
                            .map(|d| d.mac);
                        if let Some(mac) = hw_sync_device {
                            failures.record(
                                device_id,
                                "set hardware PWM sync",
                                w.set_hardware_pwm_sync(&mac),
                            );
                            continue;
                        }
                    }
                }
            }

            let own_sensor = group.temp_source.as_ref();
            let speeds = match plan {
                GroupPlan::Forced(speeds) => speeds,
                _ => {
                    if group.speeds.iter().any(|speed| match speed {
                        FanSpeed::Curve(name) => curves.get(name).is_some_and(|curve| {
                            let further = curve.also.iter().filter(|leg| leg.required);
                            first_samples.is_pending(&curve.source_for(own_sensor))
                                || further
                                    .map(|leg| &leg.source)
                                    .any(|source| first_samples.is_pending(source))
                        }),
                        _ => false,
                    }) {
                        continue;
                    }
                    let speeds = calculate_fan_speeds(
                        group,
                        &curves,
                        &mut sensor_cache,
                        &mut temperatures,
                        all_sensors,
                        FanHysteresis {
                            previous: fan_states.get(&group_idx),
                            temperature: config.hysteresis_temp,
                            pwm: config.hysteresis_pwm,
                            group_index: group_idx,
                            now: tick_start,
                        },
                        &wired,
                    );
                    match &board_watch {
                        Some(watch) => watch.raise(group, speeds),
                        None => speeds,
                    }
                }
            };
            let is_forced = matches!(plan, GroupPlan::Forced(_));

            let group_temp = if is_forced {
                None
            } else {
                group.speeds.iter().find_map(|s| match s {
                    FanSpeed::Curve(name) => curves
                        .get(name)
                        .and_then(|c| temperatures.get(&c.source_for(own_sensor)))
                        .and_then(|state| state.current),
                    _ => None,
                })
            };
            if !is_forced {
                channels.extend(group_channel(
                    group,
                    &curves,
                    &temperatures,
                    &sensor_cache.responses,
                ));
            }

            let pwm_changed = fan_states
                .get(&group_idx)
                .map(|s| s.last_pwm != speeds)
                .unwrap_or(true);

            fan_states
                .entry(group_idx)
                .and_modify(|s| s.update(speeds, group_temp))
                .or_insert_with(|| FanState::new(speeds, group_temp));

            // Try to apply to the right device
            if let Some(ref device_id) = group.device_id {
                if device_id.starts_with("wireless:") {
                    if apply_wireless_by_id(&wireless, device_id, &speeds, &mut failures) {
                        unavailable_wireless.remove(&group_idx);
                    } else if unavailable_wireless.insert(group_idx) {
                        warn!("Fan group {group_idx}: waiting for wireless device {device_id}");
                    }
                } else if let Some((base_id, port_str)) = device_id.rsplit_once(":port") {
                    if let (Some(dev), Ok(port)) = (wired.get(base_id), port_str.parse::<u8>()) {
                        if !dev.is_ready_for_control() {
                            continue;
                        }
                        if dev
                            .wireless_link_mac()
                            .is_some_and(|m| bound_wireless_macs.contains(&m))
                        {
                            debug!("Skipping RF-bound wired device {device_id}");
                            continue;
                        }
                        apply_wired(
                            dev.as_ref(),
                            device_id,
                            Some(port),
                            &speeds,
                            is_forced,
                            &mut failures,
                        );
                    } else {
                        failures.record(device_id, "set fan speed", Err("device not found"));
                    }
                } else if let Some(dev) = wired.get(device_id) {
                    if !dev.is_ready_for_control() {
                        continue;
                    }
                    if dev
                        .wireless_link_mac()
                        .is_some_and(|m| bound_wireless_macs.contains(&m))
                    {
                        debug!("Skipping RF-bound wired device {device_id}");
                        continue;
                    }
                    apply_wired(
                        dev.as_ref(),
                        device_id,
                        None,
                        &speeds,
                        is_forced,
                        &mut failures,
                    );
                } else {
                    failures.record(device_id, "set fan speeds", Err("device not found"));
                }
            } else {
                if let Some(ref w) = wireless {
                    failures.record(
                        &format!("wireless group {group_idx}"),
                        "set fan speeds",
                        w.set_fan_speeds(group_idx as u8, &speeds),
                    );
                    if pwm_changed {
                        wireless_pwm_changed = true;
                    }
                }
            }

            thread::sleep(Duration::from_millis(5));
        }

        sensor_cache.responses.end_tick(tick_start);
        let published = current_curve_temperatures(
            &sensor_cache.evaluated_curves,
            &curves,
            &temperatures,
            &sensor_cache.responses,
        );
        *curve_temperatures.lock() = published;
        *channel_temperatures.lock() = channels;

        // Re-apply RGB immediately if wireless fan PWM changed, to prevent
        // the ~1s rainbow flicker caused by RF fan packets interrupting the
        // device's RGB stream.
        if wireless_pwm_changed {
            if let Some(ref tx) = daemon_tx {
                tx.send(DaemonEvent::ResyncWirelessRgb).ok();
            }
        }

        temperatures.retain(|_, state| state.checked_at == Some(tick_start));
        sensor_cache
            .missing_curves
            .retain(|_, state| state.checked_at == Some(tick_start));
        let tick_elapsed = tick_start.elapsed();
        if tick_elapsed >= update_interval {
            debug!(
                "fan tick took {tick_elapsed:?}, exceeding {update_interval:?} — skipping cooldown"
            );
        }
    }

    if lianli_transport::usb::shutting_down() {
        lianli_transport::usb::with_teardown_io(LAST_PASS_LIMIT, || {
            send_last_overrides(&overrides, &wireless, &wired);
        });
    }
    info!("Fan control thread stopped");
}

/// Fans keep the speed they were told last once the daemon is gone. One that
/// a calibration held slow is sent what its run left behind, full speed.
fn send_last_overrides(
    overrides: &FanOverrides,
    wireless: &Option<Arc<WirelessController>>,
    wired: &HashMap<String, Box<dyn FanDevice>>,
) {
    let mut failures = super::failure_log::FailureLog::default();
    for id in overrides.device_ids() {
        let Some(speeds) = overrides.effective_each(&id, Instant::now()) else {
            continue;
        };
        if let (Some(mac), Some(w)) = (id.strip_prefix("wireless:"), wireless) {
            let found = w.devices().into_iter().find(|known| known.mac_str() == mac);
            if let Some(device) = found {
                failures.record(
                    &id,
                    "send the last fan speed",
                    w.send_last_fan_speeds(&device.mac, &speeds),
                );
            }
        } else if let Some(device) = wired.get(&id) {
            apply_wired(device.as_ref(), &id, None, &speeds, true, &mut failures);
        } else if let Some((base, port)) = id.rsplit_once(":port") {
            if let (Some(device), Ok(port)) = (wired.get(base), port.parse::<u8>()) {
                apply_wired(
                    device.as_ref(),
                    &id,
                    Some(port),
                    &speeds,
                    true,
                    &mut failures,
                );
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupPlan {
    Skip,
    /// An override replaces whatever the group is configured to do.
    Forced([u8; 4]),
    Configured,
}

/// `synthetic` marks a group that exists only to carry an override. Its
/// placeholder speeds are zero, so once the override is gone it must not be
/// driven at all: the list of overrides and each override's value are read at
/// different moments within a tick.
fn plan_group(
    group: &FanGroup,
    is_wireless: bool,
    forced: Option<[u8; 4]>,
    synthetic: bool,
) -> GroupPlan {
    if let Some(pwm) = forced {
        return GroupPlan::Forced(pwm);
    }
    if synthetic
        || group.speeds.iter().any(FanSpeed::is_off)
        || (!is_wireless && group.speeds.iter().any(|s| s.is_mb_sync()))
    {
        GroupPlan::Skip
    } else {
        GroupPlan::Configured
    }
}

/// Writes one wired device, or one of its ports. An override never reaches a
/// device with a pump: its fourth slot is the pump.
fn apply_wired(
    dev: &dyn FanDevice,
    device_id: &str,
    port: Option<u8>,
    speeds: &[u8; 4],
    forced: bool,
    failures: &mut super::failure_log::FailureLog,
) {
    if forced && dev.has_pump_control() {
        return;
    }
    let mapped = map_stop(speeds, dev.stop_pwm());
    match port {
        Some(port) => failures.record(
            device_id,
            "set fan speed",
            dev.set_fan_speed(port, mapped[0]),
        ),
        None => {
            failures.record(device_id, "set fan speeds", dev.set_fan_speeds(&mapped));
            if dev.has_pump_control() {
                failures.record(device_id, "set pump speed", dev.set_pump_speed(mapped[3]));
            }
        }
    }
}

fn map_stop(speeds: &[u8; 4], stop: u8) -> [u8; 4] {
    [
        if speeds[0] == 0 { stop } else { speeds[0] },
        if speeds[1] == 0 { stop } else { speeds[1] },
        if speeds[2] == 0 { stop } else { speeds[2] },
        if speeds[3] == 0 { stop } else { speeds[3] },
    ]
}

fn apply_wireless_by_id(
    wireless: &Option<Arc<WirelessController>>,
    device_id: &str,
    speeds: &[u8; 4],
    failures: &mut super::failure_log::FailureLog,
) -> bool {
    let Some(w) = wireless else {
        return false;
    };
    let mac_str = device_id.strip_prefix("wireless:").unwrap_or(device_id);
    let devices = w.devices();
    if let Some(dev) = devices.iter().find(|d| d.mac_str() == mac_str) {
        failures.record(
            device_id,
            "set fan speeds",
            w.set_fan_speeds(dev.list_index, speeds),
        );
        true
    } else {
        false
    }
}

/// Per-group state for PWM hysteresis. EMA smooths sensor noise; this
/// suppresses PWM chatter when temp oscillates around a curve breakpoint.
#[derive(Clone, Debug)]
struct FanState {
    last_pwm: [u8; 4],
    last_temp: Option<f32>,
}

impl FanState {
    fn new(pwm: [u8; 4], temp: Option<f32>) -> Self {
        Self {
            last_pwm: pwm,
            last_temp: temp,
        }
    }

    fn update(&mut self, pwm: [u8; 4], temp: Option<f32>) {
        let pwm_changed = pwm != self.last_pwm;
        self.last_pwm = pwm;
        if pwm_changed && temp.is_some() {
            self.last_temp = temp;
        }
    }
}

/// Suppress small PWM changes when temp is near the last applied point.
/// Keeps the last PWM if both PWM delta and temp delta are below threshold;
/// otherwise applies the target.
fn apply_hysteresis(
    target_pwm: u8,
    current_temp: f32,
    fan_idx: usize,
    state: &FanState,
    hysteresis_temp: f32,
    hysteresis_pwm: u8,
) -> u8 {
    let last_pwm = state.last_pwm[fan_idx];
    let pwm_delta = target_pwm.abs_diff(last_pwm);
    let temp_delta = state
        .last_temp
        .map(|prev| (current_temp - prev).abs())
        .unwrap_or(f32::INFINITY);

    if pwm_delta < hysteresis_pwm && temp_delta < hysteresis_temp {
        last_pwm
    } else {
        target_pwm
    }
}

struct FanHysteresis<'a> {
    previous: Option<&'a FanState>,
    temperature: f32,
    pwm: u8,
    group_index: usize,
    now: Instant,
}

/// The reading of a group whose curves read the group's own sensor, keyed by its device.
fn group_channel(
    group: &FanGroup,
    curves: &HashMap<String, FanCurve>,
    temperatures: &HashMap<SensorSource, TemperatureState>,
    responses: &ResponseChannels,
) -> Option<(String, CurveTemperature)> {
    let own_sensor = group.temp_source.clone()?;
    let follows_curve =
        |speed: &FanSpeed| matches!(speed, FanSpeed::Curve(name) if curves.contains_key(name));
    if !group.speeds.iter().any(follows_curve) {
        return None;
    }
    let device = group.device_id.clone()?;
    let followed = responses.followed_by_fans(&device, &own_sensor);
    Some((device, channel_reading(own_sensor, temperatures, followed)?))
}

/// Groups without a device share the empty name, so the slot carries the group too.
fn response_channel(group: &FanGroup, group_index: usize, slot: usize) -> ChannelId<'_> {
    ChannelId {
        device: group.device_id.as_deref().unwrap_or(""),
        slot: (group_index * 4 + slot) as u16,
    }
}

fn calculate_fan_speeds(
    group: &FanGroup,
    curves: &HashMap<String, FanCurve>,
    sensor_cache: &mut FanSensors,
    temperatures: &mut HashMap<SensorSource, TemperatureState>,
    all_sensors: &[SensorInfo],
    hysteresis: FanHysteresis<'_>,
    wired: &HashMap<String, Box<dyn FanDevice>>,
) -> [u8; 4] {
    let mut pwm_values = [0u8; 4];

    let own_sensor = group.temp_source.as_ref();
    for (i, fan_speed) in group.speeds.iter().enumerate() {
        pwm_values[i] = match fan_speed {
            FanSpeed::Constant(value) => *value,
            _ if fan_speed.is_mb_sync() => {
                software_sync_pwm(fan_speed, lianli_shared::sensors::read_pwm_header)
            }
            FanSpeed::Curve(curve_name) => {
                let Some(curve) = curves.get(curve_name) else {
                    super::cooling::missing_curve(
                        &mut sensor_cache.missing_curves,
                        curve_name,
                        hysteresis.now,
                    );
                    pwm_values[i] = 255;
                    continue;
                };

                // A reading taken from the group's own sensor is not the curve's reading.
                if own_sensor.is_none() {
                    mark_evaluated(&mut sensor_cache.evaluated_curves, curve_name);
                }
                let source = curve.source_for(own_sensor);
                let channel = response_channel(group, hysteresis.group_index, i);
                let further = further_pwm(
                    curve,
                    channel,
                    sensor_cache,
                    temperatures,
                    all_sensors,
                    wired,
                    hysteresis.now,
                );
                refresh_temperature(
                    &source,
                    sensor_cache,
                    temperatures,
                    all_sensors,
                    wired,
                    hysteresis.now,
                );
                let state = &temperatures[&source];
                let Some(temp) = state.current else {
                    sensor_cache.responses.forget(channel);
                    pwm_values[i] = 255;
                    continue;
                };
                if let Some(response) = &curve.response {
                    let following = Following {
                        curve: curve_name,
                        source: &source,
                        response,
                        points: &curve.curve,
                    };
                    let percent = sensor_cache.responses.percent(
                        channel,
                        following,
                        state.unsmoothed().unwrap_or(temp),
                        hysteresis.now,
                    );
                    pwm_values[i] = ((percent * 2.55) as u8).max(further);
                    continue;
                }
                let speed_percent = interpolate_curve(&curve.curve, temp);
                let target_pwm = (speed_percent * 2.55) as u8;

                // Hysteresis knows only the curve's own temperature, so what
                // the others ask for is not held back by it.
                let own_pwm = match hysteresis.previous {
                    Some(previous) if !state.recovered => apply_hysteresis(
                        target_pwm,
                        temp,
                        i,
                        previous,
                        hysteresis.temperature,
                        hysteresis.pwm,
                    ),
                    _ => target_pwm,
                };
                let pwm = own_pwm.max(further);

                debug!("Fan {i}: Temp {temp:.1}C, Speed {speed_percent:.0}%, PWM {pwm}");
                pwm
            }
        };
    }

    pwm_values
}

/// Reads a source a curve depends on, once a tick.
fn refresh_temperature(
    source: &SensorSource,
    sensor_cache: &mut FanSensors,
    temperatures: &mut HashMap<SensorSource, TemperatureState>,
    all_sensors: &[SensorInfo],
    wired: &HashMap<String, Box<dyn FanDevice>>,
    now: Instant,
) {
    let state = temperatures.entry(source.clone()).or_default();
    if state.checked_at == Some(now) {
        return;
    }
    let previous_fallback = state.fallback;
    let reading = read_temperature(source, sensor_cache, all_sensors, wired);
    state.update_reading(reading, now, 0.3);
    if state.fallback && !previous_fallback {
        warn!(
            ?source,
            "Temperature unavailable. Affected cooling channels use 100% speed"
        );
    } else if state.recovered {
        info!(?source, "Temperature recovered. Resuming cooling curves");
    }
}

/// The highest speed the curve's further temperatures ask for.
fn further_pwm(
    curve: &FanCurve,
    channel: ChannelId<'_>,
    sensor_cache: &mut FanSensors,
    temperatures: &mut HashMap<SensorSource, TemperatureState>,
    all_sensors: &[SensorInfo],
    wired: &HashMap<String, Box<dyn FanDevice>>,
    now: Instant,
) -> u8 {
    let response = leg_response(curve);
    let mut most = 0u8;
    for (index, leg) in curve.also.iter().take(MOST_LEGS).enumerate() {
        let channel = channel.leg(index);
        let celsius = if leg.required {
            refresh_temperature(
                &leg.source,
                sensor_cache,
                temperatures,
                all_sensors,
                wired,
                now,
            );
            let state = &temperatures[&leg.source];
            let Some(smoothed) = state.current else {
                sensor_cache.responses.forget(channel);
                return u8::MAX;
            };
            match response {
                Some(_) => state.unsmoothed().unwrap_or(smoothed),
                None => smoothed,
            }
        } else {
            let mut seldom = std::mem::take(&mut sensor_cache.seldom);
            let celsius = seldom.celsius(&leg.source, now, || {
                read_temperature(&leg.source, sensor_cache, all_sensors, wired)
            });
            sensor_cache.seldom = seldom;
            let Some(celsius) = celsius else {
                sensor_cache.responses.forget(channel);
                continue;
            };
            celsius
        };
        let percent = match &response {
            Some(response) => sensor_cache.responses.percent(
                channel,
                Following {
                    curve: &curve.name,
                    source: &leg.source,
                    response,
                    points: &leg.curve,
                },
                celsius,
                now,
            ),
            None => interpolate_curve(&leg.curve, celsius),
        };
        most = most.max((percent.clamp(0.0, 100.0) * 2.55) as u8);
    }
    most
}

fn read_temperature(
    source: &SensorSource,
    cache: &mut FanSensors,
    all_sensors: &[SensorInfo],
    wired: &HashMap<String, Box<dyn FanDevice>>,
) -> Option<lianli_shared::sensors::SensorReading> {
    if let SensorSource::WirelessCoolant { device_id } = source {
        if let Some(dev) = wired.get(device_id) {
            return dev.poll_coolant_reading();
        }
    }

    let resolved = match cache.resolved.get(source) {
        Some(r) => r.clone(),
        None => {
            let sensor_info = all_sensors.iter().find(|s| s.source == *source);
            let divider = sensor_info.map_or(1, |s| s.divider);
            let r = sensors::resolve_sensor(source, divider)?;
            cache.resolved.insert(source.clone(), r.clone());
            r
        }
    };

    let reading = match &resolved {
        ResolvedSensor::ShellCommand(command) => cache.commands.reading(command),
        _ => sensors::read_sensor_reading(&resolved),
    };
    match reading {
        Ok(temp) => Some(temp),
        Err(err) => {
            debug!("Sensor read failed: {err}");
            cache.resolved.remove(source);
            None
        }
    }
}

fn resolve_and_read(
    source: &SensorSource,
    cache: &mut FanSensors,
    all_sensors: &[SensorInfo],
) -> Option<f32> {
    let resolved = cache.resolved.get(source).cloned().or_else(|| {
        let divider = all_sensors
            .iter()
            .find(|s| s.source == *source)
            .map_or(1, |s| s.divider);
        let r = sensors::resolve_sensor(source, divider)?;
        cache.resolved.insert(source.clone(), r.clone());
        Some(r)
    })?;
    let reading = match &resolved {
        ResolvedSensor::ShellCommand(command) => {
            cache.commands.reading(command).and_then(|reading| {
                anyhow::ensure!(
                    reading.observed_at.elapsed() < super::cooling::TEMPERATURE_GRACE,
                    "Sensor command reading expired"
                );
                Ok(reading.value)
            })
        }
        _ => sensors::read_sensor_value(&resolved),
    };
    match reading {
        Ok(v) => Some(v),
        Err(_) => {
            cache.resolved.remove(source);
            None
        }
    }
}

fn software_sync_pwm(speed: &FanSpeed, read: impl FnOnce(&str) -> Option<u8>) -> u8 {
    speed.mb_sync_source().and_then(read).unwrap_or(255)
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    #[test]
    fn override_wins_over_off_sync_and_configured_speeds() {
        let group = |speed: FanSpeed| FanGroup {
            device_id: Some("fan".into()),
            temp_source: None,
            speeds: std::array::from_fn(|_| speed.clone()),
        };
        let off = group(FanSpeed::Curve("off".into()));
        let sync = group(FanSpeed::Curve(lianli_shared::fan::MB_SYNC_KEY.into()));
        let fixed = group(FanSpeed::Constant(64));
        assert_eq!(plan_group(&off, true, None, false), GroupPlan::Skip);
        assert_eq!(plan_group(&sync, false, None, false), GroupPlan::Skip);
        assert_eq!(plan_group(&fixed, true, None, false), GroupPlan::Configured);
        for group in [&off, &sync, &fixed] {
            assert_eq!(
                plan_group(group, false, Some([28, 90, 28, 28]), false),
                GroupPlan::Forced([28, 90, 28, 28])
            );
        }
    }

    #[test]
    fn a_group_that_exists_only_for_an_override_is_never_driven_without_one() {
        let config = FanConfig::default();
        let groups =
            super::super::fan_override::with_override_groups(&config, &["fan".to_string()]);
        let synthetic = &groups[0];
        assert_eq!(
            plan_group(synthetic, true, Some([128; 4]), true),
            GroupPlan::Forced([128; 4])
        );
        // The override was released between listing it and reading it.
        assert_eq!(plan_group(synthetic, true, None, true), GroupPlan::Skip);
        assert_eq!(plan_group(synthetic, false, None, true), GroupPlan::Skip);
    }

    struct Recorder {
        pump: bool,
        calls: parking_lot::Mutex<Vec<String>>,
    }

    impl FanDevice for Recorder {
        fn set_fan_speed(&self, slot: u8, duty: u8) -> anyhow::Result<()> {
            self.calls.lock().push(format!("fan {slot} {duty}"));
            Ok(())
        }
        fn set_fan_speeds(&self, duties: &[u8]) -> anyhow::Result<()> {
            self.calls.lock().push(format!("fans {duties:?}"));
            Ok(())
        }
        fn read_fan_rpm(&self) -> anyhow::Result<Vec<u16>> {
            Ok(Vec::new())
        }
        fn fan_slot_count(&self) -> u8 {
            4
        }
        fn has_pump_control(&self) -> bool {
            self.pump
        }
        fn set_pump_speed(&self, duty: u8) -> anyhow::Result<()> {
            self.calls.lock().push(format!("pump {duty}"));
            Ok(())
        }
    }

    fn recorder(pump: bool) -> Recorder {
        Recorder {
            pump,
            calls: parking_lot::Mutex::new(Vec::new()),
        }
    }

    #[test]
    fn an_override_never_writes_a_device_with_a_pump() {
        let mut failures = super::super::failure_log::FailureLog::default();
        let pump = recorder(true);
        apply_wired(&pump, "aio", None, &[200; 4], true, &mut failures);
        apply_wired(&pump, "aio:port0", Some(0), &[200; 4], true, &mut failures);
        assert!(pump.calls.lock().is_empty());

        apply_wired(
            &pump,
            "aio",
            None,
            &[200, 200, 200, 90],
            false,
            &mut failures,
        );
        assert_eq!(
            *pump.calls.lock(),
            vec!["fans [200, 200, 200, 90]", "pump 90"]
        );

        let hub = recorder(false);
        apply_wired(&hub, "hub", None, &[200; 4], true, &mut failures);
        apply_wired(&hub, "hub:port2", Some(2), &[150; 4], true, &mut failures);
        assert_eq!(
            *hub.calls.lock(),
            vec!["fans [200, 200, 200, 200]", "fan 2 150"]
        );
    }

    #[test]
    fn missing_curve_keeps_constant_slots_and_requests_full_speed_for_affected_slots() {
        let speeds = [
            FanSpeed::Constant(64),
            FanSpeed::Curve("missing".into()),
            FanSpeed::Constant(0),
            FanSpeed::Constant(128),
        ];
        let result = calculate_fan_speeds(
            &slots(&speeds),
            &HashMap::new(),
            &mut FanSensors::default(),
            &mut HashMap::new(),
            &[],
            FanHysteresis {
                previous: None,
                temperature: 100.0,
                pwm: 255,
                group_index: 0,
                now: Instant::now(),
            },
            &HashMap::new(),
        );
        assert_eq!(result, [64, 255, 0, 128]);
    }

    #[test]
    fn missing_temperatures_expire_and_recover_without_stale_smoothing() {
        let now = Instant::now();
        let mut state = TemperatureState::default();
        state.update(None, now);
        assert!(state.fallback);
        assert_eq!(state.current, None);
        state.update(Some(40.0), now);
        assert!(state.recovered);
        assert_eq!(state.current, Some(40.0));
        for reading in [
            None,
            Some(f32::NAN),
            Some(f32::INFINITY),
            Some(0.0),
            Some(101.0),
        ] {
            state.update(reading, now + Duration::from_millis(4999));
            assert_eq!(state.current, Some(40.0));
            assert!(!state.fallback);
        }
        state.update(None, now + TEMPERATURE_GRACE);
        assert!(state.fallback);
        assert_eq!(state.current, None);
        assert!(!state.needs_poll(now + Duration::from_millis(5999)));
        assert!(state.needs_poll(now + Duration::from_secs(6)));
        state.update(Some(80.0), now + Duration::from_secs(6));
        assert!(state.recovered);
        assert_eq!(state.current, Some(80.0));
        assert!(!state.needs_poll(now + Duration::from_millis(10_999)));
        assert!(state.needs_poll(now + Duration::from_secs(11)));
        state.update(Some(80.0), now + Duration::from_secs(7));
        assert!(!state.recovered);
    }

    #[test]
    fn only_assigned_curves_publish_a_lost_shared_sensor() {
        let source = SensorSource::Hwmon {
            name: "lianli-nonexistent-test-sensor".into(),
            label: "shared".into(),
            device_path: String::new(),
        };
        let curve = |name: &str| FanCurve {
            name: name.into(),
            temp_source: Some(source.clone()),
            temp_command: String::new(),
            curve: vec![(20.0, 20.0), (100.0, 100.0)],
            response: None,
            also: Vec::new(),
            from_mode: false,
        };
        let curves = HashMap::from([
            ("quiet".to_string(), curve("quiet")),
            ("silent".to_string(), curve("silent")),
            ("boost".to_string(), curve("boost")),
        ]);
        let speeds = [
            FanSpeed::Curve("quiet".into()),
            FanSpeed::Curve("silent".into()),
            FanSpeed::Curve("quiet".into()),
            FanSpeed::Constant(0),
        ];
        let mut sensor_cache = FanSensors::default();
        let mut temperatures = HashMap::new();
        calculate_fan_speeds(
            &slots(&speeds),
            &curves,
            &mut sensor_cache,
            &mut temperatures,
            &[],
            FanHysteresis {
                previous: None,
                temperature: 0.0,
                pwm: 0,
                group_index: 0,
                now: Instant::now(),
            },
            &HashMap::new(),
        );

        let published = current_curve_temperatures(
            &sensor_cache.evaluated_curves,
            &curves,
            &temperatures,
            &sensor_cache.responses,
        );

        let lost = CurveTemperature {
            celsius: None,
            full_speed_fallback: true,
            source: Some(source.clone()),
        };
        assert_eq!(
            published,
            HashMap::from([
                ("quiet".to_string(), lost.clone()),
                ("silent".to_string(), lost)
            ])
        );
    }

    #[test]
    fn unavailable_curve_only_drives_affected_slots_to_full_speed() {
        let source = SensorSource::Hwmon {
            name: "lianli-nonexistent-test-sensor".into(),
            label: "missing".into(),
            device_path: String::new(),
        };
        let curve = FanCurve {
            name: "test".into(),
            temp_source: Some(source.clone()),
            temp_command: String::new(),
            curve: vec![(20.0, 20.0), (100.0, 100.0)],
            response: None,
            also: Vec::new(),
            from_mode: false,
        };
        let curves = HashMap::from([("test".into(), curve)]);
        let mut temperatures = HashMap::new();
        let speeds = [
            FanSpeed::Constant(64),
            FanSpeed::Curve("test".into()),
            FanSpeed::Constant(0),
            FanSpeed::Curve("test".into()),
        ];
        let now = Instant::now();
        let result = calculate_fan_speeds(
            &slots(&speeds),
            &curves,
            &mut FanSensors::default(),
            &mut temperatures,
            &[],
            FanHysteresis {
                previous: None,
                temperature: 100.0,
                pwm: 255,
                group_index: 0,
                now,
            },
            &HashMap::new(),
        );
        assert_eq!(result, [64, 255, 0, 255]);
        let recovered_at = now + Duration::from_secs(6);
        temperatures
            .get_mut(&source)
            .unwrap()
            .update(Some(40.0), recovered_at);
        let previous = FanState::new(result, Some(40.0));
        let recovered = calculate_fan_speeds(
            &slots(&speeds),
            &curves,
            &mut FanSensors::default(),
            &mut temperatures,
            &[],
            FanHysteresis {
                previous: Some(&previous),
                temperature: 100.0,
                pwm: 255,
                group_index: 0,
                now: recovered_at,
            },
            &HashMap::new(),
        );
        assert_eq!(recovered, [64, 102, 0, 102]);
    }

    fn slots(speeds: &[FanSpeed; 4]) -> FanGroup {
        FanGroup {
            device_id: None,
            temp_source: None,
            speeds: speeds.clone(),
        }
    }

    fn test_sensor(label: &str) -> SensorSource {
        SensorSource::Hwmon {
            name: "lianli-test-unavailable".into(),
            label: label.into(),
            device_path: String::new(),
        }
    }

    fn group_on_quiet(own_sensor: Option<SensorSource>, first: FanSpeed) -> FanGroup {
        FanGroup {
            device_id: Some("rear".into()),
            temp_source: own_sensor,
            speeds: [
                first,
                FanSpeed::Constant(0),
                FanSpeed::Constant(0),
                FanSpeed::Constant(0),
            ],
        }
    }

    #[test]
    fn a_group_with_its_own_sensor_reads_it_and_publishes_it_under_its_device() {
        let (curve_sensor, own) = (test_sensor("curve"), test_sensor("own"));
        let curves = HashMap::from([(
            "quiet".to_string(),
            FanCurve {
                name: "quiet".into(),
                temp_source: Some(curve_sensor.clone()),
                temp_command: String::new(),
                curve: vec![(20.0, 20.0), (100.0, 100.0)],
                response: None,
                also: Vec::new(),
                from_mode: false,
            },
        )]);
        let now = Instant::now();
        let mut temperatures: HashMap<SensorSource, TemperatureState> = HashMap::new();
        for (source, celsius) in [(&curve_sensor, 40.0), (&own, 80.0)] {
            temperatures
                .entry(source.clone())
                .or_default()
                .update_smoothed(Some(celsius), now, 1.0);
        }
        let mut sensor_cache = FanSensors::default();
        let mut first_fan = |group: &FanGroup, sensor_cache: &mut FanSensors| {
            calculate_fan_speeds(
                group,
                &curves,
                sensor_cache,
                &mut temperatures,
                &[],
                FanHysteresis {
                    previous: None,
                    temperature: 0.0,
                    pwm: 0,
                    group_index: 0,
                    now,
                },
                &HashMap::new(),
            )[0]
        };
        let quiet = FanSpeed::Curve("quiet".into());
        let with_own = group_on_quiet(Some(own.clone()), quiet.clone());

        assert_eq!(first_fan(&with_own, &mut sensor_cache), 204);
        assert!(sensor_cache.evaluated_curves.is_empty());
        let on_curve_sensor = group_on_quiet(None, quiet);
        assert_eq!(first_fan(&on_curve_sensor, &mut sensor_cache), 102);

        assert_eq!(
            group_channel(&with_own, &curves, &temperatures, &sensor_cache.responses),
            Some((
                "rear".to_string(),
                CurveTemperature {
                    celsius: Some(80.0),
                    full_speed_fallback: false,
                    source: Some(own.clone()),
                }
            ))
        );
        let fixed = group_on_quiet(Some(own), FanSpeed::Constant(128));
        assert_eq!(
            group_channel(&fixed, &curves, &temperatures, &sensor_cache.responses),
            None
        );
    }

    struct Rig {
        source: SensorSource,
        curves: HashMap<String, FanCurve>,
        sensor_cache: FanSensors,
        temperatures: HashMap<SensorSource, TemperatureState>,
        start: Instant,
        second: u64,
    }

    impl Rig {
        /// Two curves on one sensor: "calm" has a response, "plain" has none.
        fn new() -> Self {
            let source = test_sensor("cpu");
            let curve = |name: &str, response| FanCurve {
                name: name.into(),
                temp_source: Some(source.clone()),
                temp_command: String::new(),
                curve: vec![(40.0, 20.0), (85.0, 100.0)],
                response,
                also: Vec::new(),
                from_mode: false,
            };
            let smooth = lianli_shared::fan_response::ResponsePreset::Smooth.response();
            Self {
                curves: HashMap::from([
                    ("calm".to_string(), curve("calm", Some(smooth))),
                    ("plain".to_string(), curve("plain", None)),
                ]),
                source,
                sensor_cache: FanSensors::default(),
                temperatures: HashMap::new(),
                start: Instant::now(),
                second: 0,
            }
        }

        /// One tick a second later with this reading. Returns the calm and the plain slot.
        fn tick(&mut self, group: &FanGroup, reading: Option<f32>) -> (u8, u8) {
            self.second += 1;
            let now = self.start + Duration::from_secs(self.second);
            self.temperatures
                .entry(self.source.clone())
                .or_default()
                .update(reading, now);
            let pwm = calculate_fan_speeds(
                group,
                &self.curves,
                &mut self.sensor_cache,
                &mut self.temperatures,
                &[],
                FanHysteresis {
                    previous: None,
                    temperature: 0.0,
                    pwm: 0,
                    group_index: 0,
                    now,
                },
                &HashMap::new(),
            );
            self.sensor_cache.responses.end_tick(now);
            (pwm[0], pwm[1])
        }
    }

    fn calm_and_plain(own_sensor: Option<SensorSource>) -> FanGroup {
        FanGroup {
            device_id: Some("rear".into()),
            temp_source: own_sensor,
            speeds: [
                FanSpeed::Curve("calm".into()),
                FanSpeed::Curve("plain".into()),
                FanSpeed::Constant(0),
                FanSpeed::Constant(0),
            ],
        }
    }

    #[test]
    fn a_curve_with_a_response_rides_out_a_spike_that_moves_a_plain_curve() {
        let mut rig = Rig::new();
        let group = calm_and_plain(None);
        let mut settled = (0, 0);
        for _ in 0..30 {
            settled = rig.tick(&group, Some(50.0));
        }
        assert_eq!(settled, (96, 96));

        rig.tick(&group, Some(70.0));
        let spiked = rig.tick(&group, Some(70.0));

        assert!(spiked.0 <= settled.0 + 5, "calm slot went to {}", spiked.0);
        assert!(
            spiked.1 >= settled.1 + 40,
            "plain slot only reached {}",
            spiked.1
        );
    }

    /// A curve that asks for little, with a further leg on another sensor.
    fn with_leg(rig: &mut Rig, required: bool, response: bool) -> (FanGroup, SensorSource) {
        let other = test_sensor("other");
        let source = rig.source.clone();
        rig.curves.insert(
            "both".into(),
            FanCurve {
                name: "both".into(),
                temp_source: Some(source),
                temp_command: String::new(),
                curve: vec![(20.0, 20.0), (90.0, 20.0), (100.0, 100.0)],
                response: response
                    .then(|| lianli_shared::fan_response::ResponsePreset::Fast.response()),
                also: vec![lianli_shared::fan::CurveLeg {
                    source: other.clone(),
                    curve: vec![(50.0, 20.0), (70.0, 80.0)],
                    required,
                }],
                from_mode: false,
            },
        );
        (group_on_quiet(None, FanSpeed::Curve("both".into())), other)
    }

    #[test]
    fn a_further_temperature_speeds_the_fans_up_and_losing_it_means_full_speed() {
        for response in [false, true] {
            let mut rig = Rig::new();
            let (group, other) = with_leg(&mut rig, true, response);
            let mut last = 0;
            for celsius in [40.0f32; 5].into_iter().chain([70.0; 90]) {
                let now = rig.start + Duration::from_secs(rig.second + 1);
                rig.temperatures
                    .entry(other.clone())
                    .or_default()
                    .update(Some(celsius), now);
                last = rig.tick(&group, Some(45.0)).0;
                if celsius < 50.0 {
                    assert_eq!(last, 51, "a cool leg asks for nothing");
                }
            }
            assert!(
                (200..=204).contains(&last),
                "{last} with response {response}"
            );
            for _ in 0..7 {
                let now = rig.start + Duration::from_secs(rig.second + 1);
                rig.temperatures.get_mut(&other).unwrap().update(None, now);
                last = rig.tick(&group, Some(45.0)).0;
            }
            assert_eq!(last, 255, "with response {response}");
        }
    }

    #[test]
    fn hysteresis_does_not_hold_back_a_lost_further_temperature() {
        let mut rig = Rig::new();
        let (group, _) = with_leg(&mut rig, true, false);
        let now = rig.start + Duration::from_secs(1);
        rig.temperatures
            .entry(rig.source.clone())
            .or_default()
            .update(Some(45.0), now);
        let previous = FanState::new([210; 4], Some(45.0));
        let pwm = calculate_fan_speeds(
            &group,
            &rig.curves,
            &mut rig.sensor_cache,
            &mut rig.temperatures,
            &[],
            FanHysteresis {
                previous: Some(&previous),
                temperature: 5.0,
                pwm: 50,
                group_index: 0,
                now,
            },
            &HashMap::new(),
        );
        assert_eq!(pwm[0], 255);
    }

    #[test]
    fn a_board_or_drive_that_says_nothing_leaves_the_fans_to_the_curve() {
        for response in [false, true] {
            let mut rig = Rig::new();
            let (group, other) = with_leg(&mut rig, false, response);
            assert_eq!(rig.tick(&group, Some(45.0)).0, 51);
            let mut last = 0;
            for _ in 0..60 {
                let now = rig.start + Duration::from_secs(rig.second + 1);
                rig.sensor_cache.seldom.put(&other, now, 70.0);
                last = rig.tick(&group, Some(45.0)).0;
            }
            assert!(
                (200..=204).contains(&last),
                "{last} with response {response}"
            );
            for _ in 0..120 {
                last = rig.tick(&group, Some(45.0)).0;
            }
            assert_eq!(last, 51, "an old reading is dropped, response {response}");
        }
    }

    #[test]
    fn a_lost_reading_overrides_a_response_that_is_holding() {
        let mut rig = Rig::new();
        let group = calm_and_plain(None);
        for _ in 0..10 {
            rig.tick(&group, Some(80.0));
        }
        let holding = rig.tick(&group, Some(45.0)).0;
        assert!(holding > 220 && holding < 255);

        for _ in 0..4 {
            assert_eq!(rig.tick(&group, None).0, holding);
        }
        assert_eq!(rig.tick(&group, None), (255, 255));

        let back = rig.tick(&group, Some(45.0));
        assert_eq!(
            back.0,
            (interpolate_curve(&[(40.0, 20.0), (85.0, 100.0)], 45.0) * 2.55) as u8
        );
    }

    #[test]
    fn a_group_on_its_own_sensor_publishes_the_temperature_its_response_follows() {
        let mut rig = Rig::new();
        let group = calm_and_plain(Some(rig.source.clone()));
        rig.tick(&group, Some(50.0));
        rig.tick(&group, Some(70.0));

        let (_, published) = group_channel(
            &group,
            &rig.curves,
            &rig.temperatures,
            &rig.sensor_cache.responses,
        )
        .unwrap();
        let shown = published.celsius.unwrap();
        assert!(shown > 50.0 && shown < 51.0, "{shown}");
    }

    #[test]
    fn missing_software_pwm_source_runs_full_speed() {
        let missing: FanSpeed = serde_json::from_str("\"__mb_sync__\"").unwrap();
        assert_eq!(
            software_sync_pwm(&missing, |_| panic!("bare sync must not read a header")),
            255
        );
        let selected: FanSpeed = serde_json::from_str("\"__mb_sync__:test-header\"").unwrap();
        assert_eq!(software_sync_pwm(&selected, |_| Some(128)), 128);
        assert_eq!(software_sync_pwm(&selected, |_| None), 255);
        assert_eq!(software_sync_pwm(&selected, |_| Some(0)), 0);
    }

    #[test]
    fn unrelated_settings_do_not_require_restarting_fan_control() {
        let mut config = lianli_shared::config::AppConfig::default();
        let controller = FanController::new(
            config.fans.clone().unwrap_or_default(),
            config.fan_curves.clone(),
            None,
            Arc::new(HashMap::new()),
            None,
            config.rgb_drift_detection_enabled,
            Duration::from_millis(config.rgb_drift_detection_interval_ms.max(100)),
        );
        config.hardware_video = !config.hardware_video;
        config.rgb = Some(lianli_shared::rgb::RgbAppConfig::default());
        assert!(controller.matches_config(&config));
        let original = config.clone();
        config
            .fans
            .get_or_insert_with(Default::default)
            .hysteresis_pwm += 1;
        assert!(!controller.matches_config(&config));
        config = original.clone();
        config.fan_curves.push(FanCurve {
            name: "new".into(),
            temp_source: None,
            temp_command: String::new(),
            curve: vec![(20.0, 30.0)],
            response: None,
            also: Vec::new(),
            from_mode: false,
        });
        assert!(!controller.matches_config(&config));
        config = original;
        config.rgb_drift_detection_enabled = !config.rgb_drift_detection_enabled;
        assert!(!controller.matches_config(&config));
    }
}
