use super::cooling::{
    channel_reading, current_curve_temperatures, curve_sources, leg_response, mark_evaluated,
    ChannelId, FirstSamples, Following, ResponseChannels, SeldomReadings, TemperatureState,
    MOST_LEGS, PUMP_SLOT,
};
use super::fan_override::FanOverrides;
use crate::service::suspend::ResumeWatch;
use lianli_devices::traits::FanDevice;
use lianli_devices::wireless::{
    pump_rpm_to_timer, DiscoveredDevice, WirelessController, WirelessFanType, AIO_PARAM_LEN,
};
use lianli_shared::aio::{AioConfig, PumpCurve};
use lianli_shared::config::AppConfig;
use lianli_shared::fan::{interpolate_curve, FanCurve, FanSpeed, PUMP_CURVE_KEY};
use lianli_shared::fan_response::CurveResponse;
use lianli_shared::ipc::{pump_channel, CurveTemperature};
use lianli_shared::media::SensorSourceConfig;
use lianli_shared::sensors::{
    enumerate_sensors, read_sensor_reading, resolve_sensor, ResolvedSensor, SensorInfo,
    SensorReading, SensorSource,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

const TICK: Duration = Duration::from_secs(1);
const LAST_PASS_LIMIT: Duration = Duration::from_secs(1);

struct SensorCache {
    failures: super::failure_log::FailureLog,
    commands: lianli_shared::sensors::CommandSampler,
    resolved: HashMap<SensorSource, ResolvedSensor>,
    temperatures: HashMap<SensorSource, TemperatureState>,
    missing_curves: HashMap<String, TemperatureState>,
    evaluated_curves: HashSet<String>,
    responses: ResponseChannels,
    seldom: SeldomReadings,
    /// Pumps a calibration holds this tick, in percent of their range.
    held_pumps: HashMap<String, u8>,
    tick: Instant,
}

impl Default for SensorCache {
    fn default() -> Self {
        Self {
            failures: super::failure_log::FailureLog::default(),
            commands: lianli_shared::sensors::CommandSampler::default(),
            resolved: HashMap::new(),
            temperatures: HashMap::new(),
            missing_curves: HashMap::new(),
            evaluated_curves: HashSet::new(),
            responses: ResponseChannels::default(),
            seldom: SeldomReadings::default(),
            held_pumps: HashMap::new(),
            tick: Instant::now(),
        }
    }
}

pub struct AioController {
    wireless: Arc<WirelessController>,
    wired: Arc<HashMap<String, Box<dyn FanDevice>>>,
    state: Arc<Mutex<State>>,
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    curve_temperatures: Arc<Mutex<HashMap<String, CurveTemperature>>>,
    channel_temperatures: Arc<Mutex<HashMap<String, CurveTemperature>>>,
    pump_overrides: Arc<FanOverrides>,
}

struct State {
    config: AppConfig,
    needs_reinit: bool,
}

fn software_cooling_configured(config: &AppConfig, device_id: &str) -> bool {
    let software = |speed: &FanSpeed| !speed.is_off() && !speed.is_mb_sync();
    config
        .aio
        .get(device_id)
        .is_some_and(|aio| software(&aio.pump_speed) || aio.fan_speeds.iter().any(software))
        || config.fans.as_ref().is_some_and(|fans| {
            fans.speeds.iter().any(|group| {
                group.device_id.as_deref().is_some_and(|id| {
                    id == device_id
                        || id
                            .strip_prefix(device_id)
                            .is_some_and(|suffix| suffix.starts_with(':'))
                }) && group.speeds.iter().any(software)
            })
        })
}

fn update_cooling_ownership(wired: &HashMap<String, Box<dyn FanDevice>>, config: &AppConfig) {
    for (id, device) in wired {
        device.set_software_cooling_active(software_cooling_configured(config, id));
    }
}

impl AioController {
    pub fn new(
        wireless: Arc<WirelessController>,
        wired: Arc<HashMap<String, Box<dyn FanDevice>>>,
        config: AppConfig,
    ) -> Self {
        update_cooling_ownership(&wired, &config);
        Self {
            wireless,
            wired,
            state: Arc::new(Mutex::new(State {
                config,
                needs_reinit: false,
            })),
            stop_flag: Arc::new(AtomicBool::new(false)),
            thread: None,
            curve_temperatures: Arc::default(),
            channel_temperatures: Arc::default(),
            pump_overrides: Arc::new(FanOverrides::for_pumps()),
        }
    }

    pub fn with_pump_overrides(mut self, overrides: Arc<FanOverrides>) -> Self {
        self.pump_overrides = overrides;
        self
    }

    pub fn curve_temperatures(&self) -> HashMap<String, CurveTemperature> {
        self.curve_temperatures.lock().clone()
    }

    pub fn channel_temperatures(&self) -> HashMap<String, CurveTemperature> {
        self.channel_temperatures.lock().clone()
    }

    pub fn set_config(&self, config: AppConfig) {
        let mut state = self.state.lock();
        update_cooling_ownership(&self.wired, &config);
        state.config = config;
        state.needs_reinit = true;
    }

    pub fn start(&mut self) {
        if self.thread.is_some() {
            return;
        }
        let wireless = Arc::clone(&self.wireless);
        let wired = Arc::clone(&self.wired);
        let state = Arc::clone(&self.state);
        let stop = Arc::clone(&self.stop_flag);
        let published = Published {
            curves: Arc::clone(&self.curve_temperatures),
            channels: Arc::clone(&self.channel_temperatures),
        };
        let overrides = Arc::clone(&self.pump_overrides);
        self.thread = Some(thread::spawn(move || {
            run(wireless, wired, state, stop, published, &overrides)
        }));
    }

    pub fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for AioController {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Published {
    curves: Arc<Mutex<HashMap<String, CurveTemperature>>>,
    channels: Arc<Mutex<HashMap<String, CurveTemperature>>>,
}

fn run(
    wireless: Arc<WirelessController>,
    wired: Arc<HashMap<String, Box<dyn FanDevice>>>,
    state: Arc<Mutex<State>>,
    stop_flag: Arc<AtomicBool>,
    published: Published,
    pump_overrides: &FanOverrides,
) {
    let all_sensors = enumerate_sensors();
    let mut sensor_cache = SensorCache::default();
    let mut wireless_state = WirelessAioState::default();
    let present: HashSet<String> = wired
        .keys()
        .cloned()
        .chain(
            wireless
                .devices()
                .iter()
                .filter(|device| device.is_aio())
                .map(|device| format!("wireless:{}", device.mac_str())),
        )
        .collect();
    let wait_for_samples = |sensor_cache: &mut SensorCache| {
        let mut first_samples = {
            let state = state.lock();
            let cfg = &state.config;
            let attached = || {
                cfg.aio
                    .iter()
                    .filter(|(id, _)| present.contains(*id))
                    .map(|(_, aio)| aio)
            };
            let mut sources = curve_sources(
                attached().flat_map(|aio| {
                    aio.fan_speeds
                        .iter()
                        .map(|speed| (speed, aio.fan_temp_source.as_ref()))
                }),
                |name| cfg.fan_curves.iter().find(|curve| curve.name == name),
            );
            sources.extend(attached().filter_map(pump_source));
            FirstSamples::new(sources, Instant::now())
        };
        while first_samples.waiting() && !stop_flag.load(Ordering::Relaxed) {
            first_samples.refresh(Instant::now(), |source| {
                resolve_reading(source, sensor_cache, &all_sensors)
            });
            if first_samples.waiting() {
                thread::sleep(Duration::from_millis(100));
            }
        }
    };
    wait_for_samples(&mut sensor_cache);
    let mut resume_watch = ResumeWatch::new();

    loop {
        // A calibration that is shut down asks for a full pump as it ends, so
        // a held pump gets one more pass on the way out.
        let stopping = stop_flag.load(Ordering::Relaxed);
        if stopping && !pump_overrides.any_active(Instant::now()) {
            break;
        }
        if resume_watch.resumed() {
            published.curves.lock().clear();
            published.channels.lock().clear();
            sensor_cache.temperatures.clear();
            sensor_cache.responses.clear();
            wait_for_samples(&mut sensor_cache);
        }
        sensor_cache.tick = Instant::now();
        sensor_cache.held_pumps = pump_overrides.held(sensor_cache.tick);
        sensor_cache.evaluated_curves.clear();
        let cfg = {
            let mut s = state.lock();
            if s.needs_reinit {
                wireless_state.switched.clear();
                s.needs_reinit = false;
            }
            s.config.clone()
        };
        let curves: HashMap<String, FanCurve> = cfg
            .fan_curves
            .iter()
            .map(|c| (c.name.clone(), c.clone()))
            .collect();
        let devices: Vec<DiscoveredDevice> = wireless.devices();
        let aio_macs: HashSet<[u8; 6]> = devices.iter().map(|d| d.mac).collect();

        let mut control = || {
            control_wireless(
                &wireless,
                &devices,
                &cfg,
                &curves,
                &mut wireless_state,
                &mut sensor_cache,
                &all_sensors,
            );
            control_wired(
                &wired,
                &aio_macs,
                &cfg,
                &curves,
                &mut sensor_cache,
                &all_sensors,
            );
        };
        if stopping {
            // Ordinary transfers are refused by now.
            lianli_transport::usb::with_teardown_io(LAST_PASS_LIMIT, control);
        } else {
            control();
        }

        sensor_cache
            .temperatures
            .retain(|_, state| state.checked_at == Some(sensor_cache.tick));
        sensor_cache
            .missing_curves
            .retain(|_, state| state.checked_at == Some(sensor_cache.tick));
        sensor_cache.responses.end_tick(sensor_cache.tick);
        let curve_readings = current_curve_temperatures(
            &sensor_cache.evaluated_curves,
            &curves,
            &sensor_cache.temperatures,
            &sensor_cache.responses,
        );
        *published.curves.lock() = curve_readings;
        *published.channels.lock() =
            channel_temperatures(&cfg, &sensor_cache.temperatures, &sensor_cache.responses);
        let live_macs: HashSet<[u8; 6]> = devices.iter().map(|d| d.mac).collect();
        wireless_state.switched.retain(|m, _| live_macs.contains(m));
        wireless_state
            .held_speeds
            .retain(|m, _| live_macs.contains(m));

        if stopping {
            break;
        }
        thread::sleep(TICK);
    }

    debug!("AioController stopped");
}

struct ThemeSwitch {
    sequence: u8,
    sent_at: Instant,
    acknowledged: bool,
}

#[derive(Default)]
struct WirelessAioState {
    switched: HashMap<[u8; 6], ThemeSwitch>,
    // Preserve device-managed slots when other slots change.
    held_speeds: HashMap<[u8; 6], [u8; 4]>,
}

fn control_wireless(
    wireless: &WirelessController,
    devices: &[DiscoveredDevice],
    cfg: &AppConfig,
    curves: &HashMap<String, FanCurve>,
    state: &mut WirelessAioState,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) {
    let WirelessAioState {
        switched,
        held_speeds: wireless_hold,
    } = state;
    for device in devices {
        if !device.is_aio() {
            continue;
        }
        let device_id = format!("wireless:{}", device.mac_str());
        let Some(aio_cfg) = cfg.aio.get(&device_id) else {
            continue;
        };

        let needs_switch = match switched.get_mut(&device.mac) {
            Some(state) => {
                if !state.acknowledged
                    && wireless.wireless_theme_acked(&device.mac, state.sequence, state.sent_at)
                {
                    state.acknowledged = true;
                    info!(
                        "AIO {}: wireless theme command acknowledged",
                        device.mac_str()
                    );
                }
                !state.acknowledged && state.sent_at.elapsed() >= Duration::from_secs(2)
            }
            None => true,
        };
        if needs_switch {
            let sent_at = Instant::now();
            match wireless.switch_to_wireless_theme(&device.mac) {
                Ok(sequence) => {
                    sensor_cache.failures.record::<anyhow::Error>(
                        &device_id,
                        "switch wireless theme",
                        Ok(()),
                    );
                    switched.insert(
                        device.mac,
                        ThemeSwitch {
                            sequence,
                            sent_at,
                            acknowledged: false,
                        },
                    );
                }
                Err(e) => {
                    sensor_cache
                        .failures
                        .record(&device_id, "switch wireless theme", Err(e));
                }
            }
        }

        let param = build_aio_param(
            &device_id,
            aio_cfg,
            device,
            sensor_cache,
            all_sensors,
            wireless_hold,
        );
        sensor_cache.failures.record(
            &device_id,
            "set AIO parameters",
            wireless.set_aio_params(&device.mac, &param),
        );

        let hold = wireless_hold
            .entry(device.mac)
            .or_insert([128, 128, 128, 128]);
        let mut fan_pwm = *hold;
        let mut any_target = false;
        for (i, slot) in aio_cfg.fan_speeds.iter().enumerate() {
            if (i as u8) >= device.fan_count {
                continue;
            }
            // Unresolvable slots (off / missing curve / sensor failure) hold
            // their last commanded duty instead of dropping to 0.
            let own = aio_cfg.fan_temp_source.as_ref();
            let channel = ChannelId {
                device: &device_id,
                slot: i as u16,
            };
            let duty = resolve_speed(channel, slot, own, curves, sensor_cache, all_sensors);
            if let Some(duty) = duty {
                fan_pwm[i] = duty;
                any_target = true;
            }
        }
        *hold = fan_pwm;
        // All slots device-managed → withhold the RF write entirely.
        if any_target {
            sensor_cache.failures.record(
                &device_id,
                "set fan speeds",
                wireless.set_fan_speeds_by_mac(&device.mac, &fan_pwm),
            );
        }
    }
}

fn control_wired(
    wired: &HashMap<String, Box<dyn FanDevice>>,
    aio_macs: &HashSet<[u8; 6]>,
    cfg: &AppConfig,
    curves: &HashMap<String, FanCurve>,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) {
    for (base_id, dev) in wired.iter() {
        if !dev.has_pump_control() {
            continue;
        }
        // Wired hubs bridged to a wireless AIO are driven over RF instead.
        if dev
            .wireless_link_mac()
            .is_some_and(|m| aio_macs.contains(&m))
        {
            continue;
        }
        // Gate on device init (HydroShift: 10s settle + fw + handshake + 2s).
        if !dev.is_ready_for_control() {
            continue;
        }
        let Some(aio_cfg) = cfg.aio.get(base_id) else {
            // No config → device-managed, no writes.
            continue;
        };

        apply_wired_fans(
            base_id,
            dev.as_ref(),
            aio_cfg,
            curves,
            sensor_cache,
            all_sensors,
        );
        apply_wired_pump(
            base_id,
            dev.as_ref(),
            aio_cfg,
            curves,
            sensor_cache,
            all_sensors,
        );
    }
}

fn apply_wired_fans(
    base_id: &str,
    dev: &dyn FanDevice,
    aio_cfg: &AioConfig,
    curves: &HashMap<String, FanCurve>,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) {
    let mut duties = [None; 4];
    for (i, slot) in aio_cfg
        .fan_speeds
        .iter()
        .take(dev.fan_slot_count() as usize)
        .enumerate()
    {
        if slot.is_mb_sync() {
            if dev.supports_mb_sync() {
                sensor_cache.failures.record(
                    base_id,
                    "set fan motherboard sync",
                    dev.set_mb_rpm_sync(i as u8, true),
                );
            }
            continue;
        }
        let own = aio_cfg.fan_temp_source.as_ref();
        let channel = ChannelId {
            device: base_id,
            slot: i as u16,
        };
        duties[i] = resolve_speed(channel, slot, own, curves, sensor_cache, all_sensors);
    }
    if duties.iter().all(Option::is_none) {
        return;
    }
    sensor_cache.failures.record(
        base_id,
        "set fan speeds",
        dev.set_selected_fan_speeds(&duties),
    );
}

fn apply_wired_pump(
    base_id: &str,
    dev: &dyn FanDevice,
    aio_cfg: &AioConfig,
    curves: &HashMap<String, FanCurve>,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) {
    // A hold is only ever taken on a pump this controller sets, and it stands
    // until it is released, which leaves the pump at full. Letting go when the
    // setting changes mid-test would leave the pump at the test's last speed.
    if let Some(percent) = sensor_cache.held_pumps.get(base_id).copied() {
        sensor_cache.failures.record(
            base_id,
            "set pump speed",
            dev.set_pump_curve_percent(0, f32::from(percent)),
        );
        return;
    }
    let pump = &aio_cfg.pump_speed;
    if pump.is_off() {
        return;
    }
    if pump.is_mb_sync() {
        // Motherboard sync still expects the curve duty byte with source 1 every cycle.
        let percent = match pump {
            FanSpeed::Curve(name) => curves
                .get(name)
                .map(|c| read_curve_percent(c, None, None, sensor_cache, all_sensors)),
            _ => None,
        };
        // Unresolvable MB-sync source: fall back to the device floor, which
        // set_pump_speed_source clamps anyway.
        let duty = percent.map(|p| (p * 2.55) as u8).unwrap_or(0);
        sensor_cache.failures.record(
            base_id,
            "set pump motherboard sync",
            dev.set_pump_speed_source(1, duty),
        );
        return;
    }
    match pump {
        FanSpeed::Constant(b) => {
            sensor_cache
                .failures
                .record(base_id, "set pump speed", dev.set_pump_speed(*b));
        }
        FanSpeed::Curve(name) => {
            let percent = pump_curve_percent(base_id, aio_cfg, name, sensor_cache, all_sensors);
            // Vendor-faithful chain: curve % → RPM in variant envelope →
            // RPM→PWM table → write. Implemented driver-side where the
            // envelope lives.
            sensor_cache.failures.record(
                base_id,
                "set pump speed",
                dev.set_pump_curve_percent(0, percent),
            );
        }
    }
}

/// Resolve a [`FanSpeed`] to a concrete target.
///
/// Returns `None` (meaning: do not write) for the reserved "off" key,
/// and MB-sync entries (handled separately for supported channels).
fn resolve_speed(
    channel: ChannelId<'_>,
    speed: &FanSpeed,
    own_sensor: Option<&SensorSource>,
    curves: &HashMap<String, FanCurve>,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> Option<u8> {
    if speed.is_off() || speed.is_mb_sync() {
        return None;
    }
    match speed {
        FanSpeed::Constant(b) => Some(*b),
        FanSpeed::Curve(name) => {
            let percent = match curves.get(name) {
                Some(curve) => {
                    read_curve_percent(curve, own_sensor, Some(channel), sensor_cache, all_sensors)
                }
                None => super::cooling::missing_curve(
                    &mut sensor_cache.missing_curves,
                    name,
                    sensor_cache.tick,
                ),
            };
            Some((percent * 2.55) as u8)
        }
    }
}

/// `channel` is the fan slot the percent is for. Without one the curve is read as it
/// stands, with no response.
fn read_curve_percent(
    curve: &FanCurve,
    own_sensor: Option<&SensorSource>,
    channel: Option<ChannelId<'_>>,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> f32 {
    // A reading taken from a group's own sensor is not the curve's reading.
    if own_sensor.is_none() {
        mark_evaluated(&mut sensor_cache.evaluated_curves, &curve.name);
    }
    let reacting = channel
        .zip(curve.response.as_ref())
        .map(|(at, response)| Reacting {
            at,
            curve: &curve.name,
            response,
        });
    let own = percent_at(
        curve.source_for(own_sensor),
        &curve.curve,
        reacting,
        sensor_cache,
        all_sensors,
    );
    own.max(further_percent(curve, channel, sensor_cache, all_sensors))
}

/// The highest speed the curve's further temperatures ask for.
fn further_percent(
    curve: &FanCurve,
    channel: Option<ChannelId<'_>>,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> f32 {
    let response = leg_response(curve);
    let mut most = 0.0f32;
    for (index, leg) in curve.also.iter().take(MOST_LEGS).enumerate() {
        let at = channel.map(|channel| channel.leg(index));
        let percent = if leg.required {
            let reacting = at.zip(response.as_ref()).map(|(at, response)| Reacting {
                at,
                curve: &curve.name,
                response,
            });
            percent_at(
                leg.source.clone(),
                &leg.curve,
                reacting,
                sensor_cache,
                all_sensors,
            )
        } else {
            let now = sensor_cache.tick;
            let mut seldom = std::mem::take(&mut sensor_cache.seldom);
            let celsius = seldom.celsius(&leg.source, now, || {
                resolve_reading(&leg.source, sensor_cache, all_sensors)
            });
            sensor_cache.seldom = seldom;
            match (celsius, at.zip(response.as_ref())) {
                (Some(celsius), Some((at, response))) => {
                    let following = Following {
                        curve: &curve.name,
                        source: &leg.source,
                        response,
                        points: &leg.curve,
                    };
                    sensor_cache.responses.percent(at, following, celsius, now)
                }
                (Some(celsius), None) => interpolate_curve(&leg.curve, celsius).clamp(0.0, 100.0),
                (None, reacting) => {
                    if let Some((at, _)) = reacting {
                        sensor_cache.responses.forget(at);
                    }
                    0.0
                }
            }
        };
        most = most.max(percent);
    }
    most
}

/// A channel whose curve has a response.
struct Reacting<'a> {
    at: ChannelId<'a>,
    curve: &'a str,
    response: &'a CurveResponse,
}

fn pump_source(aio: &AioConfig) -> Option<SensorSource> {
    let curve = aio.pump_curve.as_ref()?;
    aio.pump_speed
        .is_pump_curve()
        .then(|| curve.effective_source())
}

/// A pump set to a curve it does not have runs at full speed.
fn pump_curve_percent(
    id: &str,
    aio: &AioConfig,
    name: &str,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> f32 {
    match (pump_source(aio), &aio.pump_curve) {
        (
            Some(source),
            Some(PumpCurve {
                curve, response, ..
            }),
        ) => {
            let reacting = response.as_ref().map(|response| Reacting {
                at: ChannelId {
                    device: id,
                    slot: PUMP_SLOT,
                },
                curve: PUMP_CURVE_KEY,
                response,
            });
            percent_at(source, curve, reacting, sensor_cache, all_sensors)
        }
        _ => {
            super::cooling::missing_curve(&mut sensor_cache.missing_curves, name, sensor_cache.tick)
        }
    }
}

/// Readings of the channels that do not read a fan curve's own sensor: each
/// pump on its own curve, and each AIO whose fans have a sensor of their own.
fn channel_temperatures(
    cfg: &AppConfig,
    temperatures: &HashMap<SensorSource, TemperatureState>,
    responses: &ResponseChannels,
) -> HashMap<String, CurveTemperature> {
    let follows_curve = |speed: &FanSpeed| {
        matches!(speed, FanSpeed::Curve(_)) && !speed.is_off() && !speed.is_mb_sync()
    };
    let mut readings = HashMap::new();
    for (id, aio) in &cfg.aio {
        let pump = pump_source(aio).and_then(|source| {
            let followed = responses.followed_at(ChannelId {
                device: id,
                slot: PUMP_SLOT,
            });
            channel_reading(source, temperatures, followed)
        });
        if let Some(reading) = pump {
            readings.insert(pump_channel(id), reading);
        }
        let fans = aio
            .fan_temp_source
            .clone()
            .filter(|_| aio.fan_speeds.iter().any(follows_curve))
            .and_then(|source| {
                let followed = responses.followed_by_fans(id, &source);
                channel_reading(source, temperatures, followed)
            });
        if let Some(reading) = fans {
            readings.insert(id.clone(), reading);
        }
    }
    readings
}

fn percent_at(
    source: SensorSource,
    points: &[(f32, f32)],
    reacting: Option<Reacting<'_>>,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> f32 {
    if sensor_cache
        .temperatures
        .get(&source)
        .and_then(|state| state.checked_at)
        != Some(sensor_cache.tick)
    {
        let reading = resolve_reading(&source, sensor_cache, all_sensors);
        let state = sensor_cache.temperatures.entry(source.clone()).or_default();
        let previous_fallback = state.fallback;
        state.update_reading(reading, sensor_cache.tick, 1.0);
        if state.fallback && !previous_fallback {
            warn!(
                ?source,
                "Temperature unavailable. Affected AIO cooling channels use 100% speed"
            );
        } else if state.recovered {
            info!(
                ?source,
                "Temperature recovered. Resuming AIO cooling curves"
            );
        }
    }
    let reading = sensor_cache.temperatures[&source].current;
    match (reading, reacting) {
        (Some(temp), None) => interpolate_curve(points, temp).clamp(0.0, 100.0),
        (Some(temp), Some(reacting)) => {
            let following = Following {
                curve: reacting.curve,
                source: &source,
                response: reacting.response,
                points,
            };
            let now = sensor_cache.tick;
            sensor_cache
                .responses
                .percent(reacting.at, following, temp, now)
        }
        (None, reacting) => {
            if let Some(reacting) = reacting {
                sensor_cache.responses.forget(reacting.at);
            }
            100.0
        }
    }
}

fn build_aio_param(
    id: &str,
    cfg: &AioConfig,
    device: &DiscoveredDevice,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
    wireless_hold: &mut HashMap<[u8; 6], [u8; 4]>,
) -> [u8; AIO_PARAM_LEN] {
    let mut p = [0u8; AIO_PARAM_LEN];

    let (cpu_temp, cpu_temp_ok) = read_optional(&cfg.cpu_temp_source, sensor_cache, all_sensors);
    let (cpu_load, cpu_load_ok) = read_optional(&cfg.cpu_load_source, sensor_cache, all_sensors);
    let (gpu_temp, gpu_temp_ok) = read_optional(&cfg.gpu_temp_source, sensor_cache, all_sensors);
    let (gpu_load, gpu_load_ok) = read_optional(&cfg.gpu_load_source, sensor_cache, all_sensors);

    p[0] = cpu_temp;
    p[1] = cpu_load;
    p[2] = gpu_temp;
    p[3] = gpu_load;
    p[6] = cfg.loop_interval;
    p[7] = 1;
    p[8] = cpu_temp_ok as u8;
    p[9] = cpu_load_ok as u8;
    p[10] = gpu_temp_ok as u8;
    p[11] = gpu_load_ok as u8;
    write_argb(&mut p[13..17], cfg.str_color);
    write_argb(&mut p[17..21], cfg.val_color);
    write_argb(&mut p[21..25], cfg.unit_color);
    p[25] = cfg.brightness.min(100);
    p[26] = 1;
    p[27] = cfg.theme_index.min(12);

    // Device-managed pump targets retain their previous timer translation.
    let hold_duty = wireless_hold.get(&device.mac).map(|h| h[3]).unwrap_or(128);
    let rpm = match resolve_pump_rpm(id, cfg, device.fan_type, sensor_cache, all_sensors) {
        Some(rpm) => rpm,
        None => {
            let pct = (hold_duty as f32 / 255.0) * 100.0;
            rpm_from_percent(pct, device.fan_type).unwrap_or(0)
        }
    };
    let timer = pump_rpm_to_timer(rpm, device.fan_type).unwrap_or(0);
    p[28] = (timer >> 8) as u8;
    p[29] = (timer & 0xFF) as u8;
    p[30] = cfg.rotation.min(3);
    p
}

fn read_optional(
    source: &Option<SensorSourceConfig>,
    cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> (u8, bool) {
    let Some(cfg) = source else {
        return (0, false);
    };
    let src = cfg.to_sensor_source();
    match resolve_and_read(&src, cache, all_sensors) {
        Some(v) => (v.clamp(0.0, 99.0) as u8, true),
        None => (0, false),
    }
}

fn resolve_and_read(
    source: &SensorSource,
    cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> Option<f32> {
    resolve_reading(source, cache, all_sensors)
        .filter(|reading| reading.observed_at.elapsed() < super::cooling::TEMPERATURE_GRACE)
        .map(|reading| reading.value)
}

fn resolve_reading(
    source: &SensorSource,
    cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> Option<SensorReading> {
    let resolved = if let Some(r) = cache.resolved.get(source) {
        r.clone()
    } else {
        let divider = all_sensors
            .iter()
            .find(|s| s.source == *source)
            .map_or(1, |s| s.divider);
        let r = resolve_sensor(source, divider)?;
        cache.resolved.insert(source.clone(), r.clone());
        r
    };
    let reading = match &resolved {
        ResolvedSensor::ShellCommand(command) => cache.commands.reading(command),
        _ => read_sensor_reading(&resolved),
    };
    match reading {
        Ok(v) => Some(v),
        Err(_) => {
            cache.resolved.remove(source);
            None
        }
    }
}

/// RPM within the variant's envelope for a 0-100% curve output.
fn rpm_from_percent(percent: f32, variant: WirelessFanType) -> Option<u32> {
    let (min_rpm, max_rpm) = variant.pump_rpm_range()?;
    let span = (max_rpm - min_rpm) as f32;
    Some((min_rpm as f32 + (percent / 100.0) * span).round() as u32)
}

fn resolve_pump_rpm(
    id: &str,
    aio: &AioConfig,
    variant: WirelessFanType,
    sensor_cache: &mut SensorCache,
    all_sensors: &[SensorInfo],
) -> Option<u32> {
    let speed = &aio.pump_speed;
    let held = sensor_cache.held_pumps.get(id).copied();
    if held.is_none() && (speed.is_off() || speed.is_mb_sync()) {
        return None;
    }
    let (min_rpm, max_rpm) = variant.pump_rpm_range()?;
    let pct = match (held, speed) {
        (Some(percent), _) => f32::from(percent.min(100)),
        (None, FanSpeed::Constant(b)) => (*b as f32 / 255.0) * 100.0,
        (None, FanSpeed::Curve(name)) => {
            pump_curve_percent(id, aio, name, sensor_cache, all_sensors)
        }
    };
    let span = (max_rpm - min_rpm) as f32;
    Some((min_rpm as f32 + (pct / 100.0) * span).round() as u32)
}

fn write_argb(dst: &mut [u8], rgba: [u8; 4]) {
    dst[0] = rgba[3];
    dst[1] = rgba[0];
    dst[2] = rgba[1];
    dst[3] = rgba[2];
}

#[cfg(test)]
mod tests {
    #[test]
    fn cooling_ownership_includes_constants_curves_and_legacy_ports() {
        let mut config = AppConfig::default();
        assert!(!super::software_cooling_configured(&config, "h2"));
        let aio = lianli_shared::aio::AioConfig {
            pump_speed: FanSpeed::Curve("__mb_sync__".into()),
            ..Default::default()
        };
        config.aio.insert("h2".into(), aio);
        assert!(!super::software_cooling_configured(&config, "h2"));
        config.aio.get_mut("h2").unwrap().fan_speeds[0] = FanSpeed::Constant(0);
        assert!(super::software_cooling_configured(&config, "h2"));
        config.aio.clear();
        config.fans = Some(
            serde_json::from_value(serde_json::json!({
                "speeds": [{"device_id": "h2:port0", "speeds": ["cpu", "off", "off", "off"]}]
            }))
            .unwrap(),
        );
        assert!(super::software_cooling_configured(&config, "h2"));
        assert!(!super::software_cooling_configured(&config, "h"));
    }
    use super::*;
    use lianli_devices::wireless::WirelessFanType;
    const SLOT: ChannelId<'static> = ChannelId {
        device: "test",
        slot: 0,
    };

    struct SelectedFan {
        count: u8,
        writes: Mutex<Vec<(u8, u8)>>,
        sync: Option<Mutex<Vec<(u8, bool)>>>,
    }

    impl FanDevice for SelectedFan {
        fn set_fan_speed(&self, slot: u8, duty: u8) -> anyhow::Result<()> {
            self.writes.lock().push((slot, duty));
            Ok(())
        }
        fn set_fan_speeds(&self, _: &[u8]) -> anyhow::Result<()> {
            panic!("Selective control must not zero-fill unmanaged slots")
        }
        fn read_fan_rpm(&self) -> anyhow::Result<Vec<u16>> {
            Ok(Vec::new())
        }
        fn fan_slot_count(&self) -> u8 {
            self.count
        }
        fn supports_mb_sync(&self) -> bool {
            self.sync.is_some()
        }
        fn set_mb_rpm_sync(&self, slot: u8, enabled: bool) -> anyhow::Result<()> {
            self.sync
                .as_ref()
                .expect("unsupported sync called")
                .lock()
                .push((slot, enabled));
            Ok(())
        }
    }

    #[test]
    fn wired_fallback_skips_off_sync_and_padding_slots() {
        let mut config = AioConfig {
            fan_speeds: [
                FanSpeed::Curve("off".into()),
                FanSpeed::Constant(0),
                FanSpeed::Constant(0),
                FanSpeed::Constant(0),
            ],
            ..Default::default()
        };
        let mut device = SelectedFan {
            count: 1,
            writes: Mutex::new(Vec::new()),
            sync: None,
        };
        let (mut cache, sensors) = fresh_cache();
        apply_wired_fans(
            "test",
            &device,
            &config,
            &HashMap::new(),
            &mut cache,
            &sensors,
        );
        assert!(device.writes.lock().is_empty());
        device.count = 3;
        config.fan_speeds[1] = FanSpeed::Curve("missing".into());
        config.fan_speeds[2] = FanSpeed::Curve("__mb_sync__".into());
        apply_wired_fans(
            "test",
            &device,
            &config,
            &HashMap::new(),
            &mut cache,
            &sensors,
        );
        assert_eq!(*device.writes.lock(), vec![(1, 255)]);
        assert_eq!(
            resolve_pump_rpm(
                "test",
                &pump(FanSpeed::Curve("missing".into())),
                WirelessFanType::WaterBlock2,
                &mut cache,
                &sensors
            ),
            Some(3200)
        );
        assert!(resolve_pump_rpm(
            "test",
            &pump(FanSpeed::Curve("__mb_sync__".into())),
            WirelessFanType::WaterBlock2,
            &mut cache,
            &sensors
        )
        .is_none());
    }

    #[test]
    fn supported_fan_sync_is_dispatched_instead_of_silently_skipped() {
        let device = SelectedFan {
            count: 1,
            writes: Mutex::new(Vec::new()),
            sync: Some(Mutex::new(Vec::new())),
        };
        let config = AioConfig {
            fan_speeds: std::array::from_fn(|_| FanSpeed::Curve("__mb_sync__".into())),
            ..Default::default()
        };
        let (mut cache, sensors) = fresh_cache();
        apply_wired_fans(
            "test",
            &device,
            &config,
            &HashMap::new(),
            &mut cache,
            &sensors,
        );
        assert!(device.writes.lock().is_empty());
        assert_eq!(*device.sync.as_ref().unwrap().lock(), vec![(0, true)]);
    }

    fn fresh_cache() -> (SensorCache, Vec<SensorInfo>) {
        (SensorCache::default(), Vec::new())
    }

    fn pump(speed: FanSpeed) -> AioConfig {
        AioConfig {
            pump_speed: speed,
            ..Default::default()
        }
    }

    fn sensor(label: &str) -> SensorSource {
        SensorSource::Hwmon {
            name: "lianli-test-unavailable".into(),
            label: label.into(),
            device_path: String::new(),
        }
    }

    fn seed(cache: &mut SensorCache, source: &SensorSource, celsius: f32) {
        let now = cache.tick;
        cache
            .temperatures
            .entry(source.clone())
            .or_default()
            .update_smoothed(Some(celsius), now, 1.0);
    }

    fn pump_on_own_curve(source: &SensorSource) -> AioConfig {
        AioConfig {
            pump_curve: Some(PumpCurve {
                temp_source: Some(source.clone()),
                curve: vec![(20.0, 20.0), (100.0, 100.0)],
                response: None,
            }),
            ..pump(FanSpeed::Curve(PUMP_CURVE_KEY.into()))
        }
    }

    fn fan_curve(source: &SensorSource) -> HashMap<String, FanCurve> {
        let curve = FanCurve {
            name: "test".into(),
            temp_source: Some(source.clone()),
            temp_command: String::new(),
            curve: vec![(20.0, 20.0), (100.0, 100.0)],
            response: None,
            also: Vec::new(),
            from_mode: false,
        };
        HashMap::from([("test".into(), curve)])
    }

    #[derive(Default)]
    struct RecordingPump {
        percents: Mutex<Vec<f32>>,
    }

    impl FanDevice for RecordingPump {
        fn set_fan_speed(&self, _: u8, _: u8) -> anyhow::Result<()> {
            Ok(())
        }
        fn set_fan_speeds(&self, _: &[u8]) -> anyhow::Result<()> {
            Ok(())
        }
        fn read_fan_rpm(&self) -> anyhow::Result<Vec<u16>> {
            Ok(Vec::new())
        }
        fn fan_slot_count(&self) -> u8 {
            0
        }
        fn has_pump_control(&self) -> bool {
            true
        }
        fn set_pump_curve_percent(&self, _: u8, percent: f32) -> anyhow::Result<()> {
            self.percents.lock().push(percent);
            Ok(())
        }
    }

    #[test]
    fn a_wireless_pump_follows_the_curve_stored_with_it() {
        let source = sensor("pump");
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 40.0);
        assert_eq!(
            resolve_pump_rpm(
                "test",
                &pump_on_own_curve(&source),
                WirelessFanType::WaterBlock,
                &mut cache,
                &[]
            ),
            Some(1960)
        );
    }

    #[test]
    fn a_wired_pump_is_sent_the_percent_from_its_own_curve() {
        let source = sensor("pump");
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 40.0);
        let device = RecordingPump::default();
        apply_wired_pump(
            "test",
            &device,
            &pump_on_own_curve(&source),
            &HashMap::new(),
            &mut cache,
            &[],
        );
        assert_eq!(*device.percents.lock(), vec![40.0]);
    }

    #[test]
    fn a_held_pump_leaves_its_own_curve_and_a_lapsed_hold_runs_it_at_full_first() {
        use super::super::fan_override::{FanOverrides, LAPSE_FULL_HOLD, OVERRIDE_DEADLINE};
        let source = sensor("pump");
        let aio = pump_on_own_curve(&source);
        let overrides = FanOverrides::for_pumps();
        let start = Instant::now();
        overrides.set("test", 0, start);
        let sent = |at: Instant, aio: &AioConfig| {
            let mut cache = SensorCache::default();
            seed(&mut cache, &source, 40.0);
            cache.held_pumps = overrides.held(at);
            let device = RecordingPump::default();
            apply_wired_pump("test", &device, aio, &HashMap::new(), &mut cache, &[]);
            let variant = WirelessFanType::WaterBlock;
            let rpm = resolve_pump_rpm("test", aio, variant, &mut cache, &[]);
            let percents = device.percents.lock().clone();
            (percents, rpm)
        };
        let lapsed = start + OVERRIDE_DEADLINE + Duration::from_secs(1);
        assert_eq!(sent(start, &aio), (vec![0.0], Some(1600)));
        assert_eq!(sent(lapsed, &aio), (vec![100.0], Some(2500)));
        let released = lapsed + LAPSE_FULL_HOLD;
        assert_eq!(sent(released, &aio), (vec![40.0], Some(1960)));

        for left_alone in ["off", "__mb_sync__"] {
            overrides.set("test", 0, start);
            // Changed mid-test: the test keeps the pump until it lets go.
            let aio = pump(FanSpeed::Curve(left_alone.into()));
            assert_eq!(sent(start, &aio), (vec![0.0], Some(1600)), "{left_alone}");
            assert_eq!(sent(released, &aio), (vec![], None), "{left_alone}");
        }
    }

    #[test]
    fn a_controller_that_is_stopped_sends_a_held_pump_its_last_speed() {
        let source = sensor("pump");
        let device: Arc<RecordingPump> = Arc::default();
        let wired: HashMap<String, Box<dyn FanDevice>> =
            HashMap::from([("test".into(), Box::new(Arc::clone(&device)) as _)]);
        let mut config = AppConfig::default();
        config.aio.insert("test".into(), pump_on_own_curve(&source));
        let overrides = Arc::new(super::FanOverrides::for_pumps());
        overrides.set("test", 100, Instant::now());
        let stopped = Arc::new(AtomicBool::new(true));
        super::run(
            Arc::new(WirelessController::new()),
            Arc::new(wired),
            Arc::new(Mutex::new(super::State {
                config,
                needs_reinit: false,
            })),
            stopped,
            super::Published {
                curves: Arc::default(),
                channels: Arc::default(),
            },
            &overrides,
        );
        assert_eq!(*device.percents.lock(), vec![100.0]);
    }

    #[test]
    fn a_pump_without_a_curve_of_its_own_runs_at_full_speed() {
        let source = sensor("fans");
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 40.0);
        let named_like_a_fan_curve = pump(FanSpeed::Curve("test".into()));
        let key_without_curve = pump(FanSpeed::Curve(PUMP_CURVE_KEY.into()));
        for aio in [named_like_a_fan_curve, key_without_curve] {
            assert_eq!(
                resolve_pump_rpm("test", &aio, WirelessFanType::WaterBlock, &mut cache, &[]),
                Some(2500)
            );
            let device = RecordingPump::default();
            apply_wired_pump("test", &device, &aio, &fan_curve(&source), &mut cache, &[]);
            assert_eq!(*device.percents.lock(), vec![100.0]);
        }
    }

    fn smooth() -> Option<CurveResponse> {
        Some(lianli_shared::fan_response::ResponsePreset::Smooth.response())
    }

    fn pump_with_a_response(source: &SensorSource) -> AioConfig {
        let mut aio = pump_on_own_curve(source);
        aio.pump_curve.as_mut().unwrap().response = smooth();
        aio
    }

    fn later(cache: &mut SensorCache, source: &SensorSource, reading: Option<f32>) {
        cache.tick += Duration::from_secs(1);
        let now = cache.tick;
        cache
            .temperatures
            .entry(source.clone())
            .or_default()
            .update_smoothed(reading, now, 1.0);
    }

    fn wired_pump_percent(aio: &AioConfig, cache: &mut SensorCache) -> f32 {
        let device = RecordingPump::default();
        apply_wired_pump("h2", &device, aio, &HashMap::new(), cache, &[]);
        let percents = device.percents.lock();
        percents[0]
    }

    #[test]
    fn a_pump_whose_curve_has_a_response_rides_out_a_spike() {
        let source = sensor("pump");
        let aio = pump_with_a_response(&source);
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 40.0);
        assert_eq!(wired_pump_percent(&aio, &mut cache), 40.0);

        later(&mut cache, &source, Some(70.0));
        let spiked = wired_pump_percent(&aio, &mut cache);
        assert!(spiked > 40.0 && spiked < 42.0, "{spiked}");
        assert_eq!(
            wired_pump_percent(&pump_on_own_curve(&source), &mut cache),
            70.0
        );

        let mut config = AppConfig::default();
        config.aio.insert("h2".into(), aio);
        let published = channel_temperatures(&config, &cache.temperatures, &cache.responses);
        let shown = published["pump:h2"].celsius.unwrap();
        assert!(shown > 40.0 && shown < 42.0, "{shown}");
    }

    #[test]
    fn a_wireless_pump_whose_curve_has_a_response_rides_out_a_spike() {
        let source = sensor("pump");
        let aio = pump_with_a_response(&source);
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 40.0);
        let rpm = |cache: &mut SensorCache| {
            resolve_pump_rpm("h2", &aio, WirelessFanType::WaterBlock, cache, &[]).unwrap()
        };
        assert_eq!(rpm(&mut cache), 1960);
        later(&mut cache, &source, Some(70.0));
        assert!((1960..1990).contains(&rpm(&mut cache)));
    }

    #[test]
    fn a_pump_curve_edited_while_its_reading_is_steady_takes_effect_at_once() {
        let source = sensor("pump");
        let mut aio = pump_with_a_response(&source);
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 40.0);
        assert_eq!(wired_pump_percent(&aio, &mut cache), 40.0);

        aio.pump_curve.as_mut().unwrap().curve = vec![(20.0, 60.0), (100.0, 100.0)];
        later(&mut cache, &source, Some(40.0));
        assert_eq!(wired_pump_percent(&aio, &mut cache), 70.0);

        aio.pump_curve.as_mut().unwrap().response =
            Some(lianli_shared::fan_response::ResponsePreset::Fast.response());
        later(&mut cache, &source, Some(60.0));
        assert_eq!(wired_pump_percent(&aio, &mut cache), 80.0);
    }

    #[test]
    fn a_pump_with_a_response_runs_at_full_the_moment_its_reading_is_lost() {
        let source = sensor("pump");
        let aio = pump_with_a_response(&source);
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 80.0);
        assert_eq!(wired_pump_percent(&aio, &mut cache), 80.0);
        later(&mut cache, &source, Some(40.0));
        assert_eq!(wired_pump_percent(&aio, &mut cache), 80.0);

        for _ in 0..4 {
            later(&mut cache, &source, None);
            assert_eq!(wired_pump_percent(&aio, &mut cache), 80.0);
        }
        later(&mut cache, &source, None);
        assert_eq!(wired_pump_percent(&aio, &mut cache), 100.0);

        later(&mut cache, &source, Some(40.0));
        assert_eq!(wired_pump_percent(&aio, &mut cache), 40.0);
    }

    #[test]
    fn an_aio_fan_whose_curve_has_a_response_rides_out_a_spike() {
        let source = sensor("fans");
        let mut curves = fan_curve(&source);
        curves.get_mut("test").unwrap().response = smooth();
        let speed = FanSpeed::Curve("test".into());
        let mut cache = SensorCache::default();
        seed(&mut cache, &source, 40.0);
        let duty = |cache: &mut SensorCache| {
            resolve_speed(SLOT, &speed, None, &curves, cache, &[]).unwrap()
        };
        assert_eq!(duty(&mut cache), 102);
        later(&mut cache, &source, Some(70.0));
        assert!((102..=106).contains(&duty(&mut cache)));
    }

    #[test]
    fn aio_fans_with_their_own_sensor_read_it_in_place_of_the_curve_sensor() {
        let (curve_sensor, own) = (sensor("curve"), sensor("own"));
        let curves = fan_curve(&curve_sensor);
        let speed = FanSpeed::Curve("test".into());
        let mut cache = SensorCache::default();
        seed(&mut cache, &curve_sensor, 40.0);
        seed(&mut cache, &own, 80.0);
        let duty = |own, cache: &mut SensorCache| {
            resolve_speed(SLOT, &speed, own, &curves, cache, &[]).unwrap()
        };
        assert_eq!(duty(None, &mut cache), 102);
        assert_eq!(duty(Some(&own), &mut cache), 204);
    }

    #[test]
    fn the_pump_and_fans_with_their_own_sensor_publish_their_readings() {
        let (pump_sensor, own) = (sensor("pump"), sensor("own"));
        let mut cache = SensorCache::default();
        seed(&mut cache, &pump_sensor, 40.0);
        seed(&mut cache, &own, 80.0);
        let mut config = AppConfig::default();
        let mut aio = pump_on_own_curve(&pump_sensor);
        aio.fan_temp_source = Some(own.clone());
        aio.fan_speeds[0] = FanSpeed::Curve("test".into());
        config.aio.insert("h2".into(), aio);
        config.aio.insert("fixed".into(), {
            let mut aio = pump(FanSpeed::Constant(128));
            aio.fan_temp_source = Some(own.clone());
            aio
        });

        let published = channel_temperatures(&config, &cache.temperatures, &cache.responses);

        let reading = |celsius, source: &SensorSource| CurveTemperature {
            celsius: Some(celsius),
            full_speed_fallback: false,
            source: Some(source.clone()),
        };
        assert_eq!(
            published,
            HashMap::from([
                ("pump:h2".to_string(), reading(40.0, &pump_sensor)),
                ("h2".to_string(), reading(80.0, &own)),
            ])
        );
    }

    #[test]
    fn resolve_speed_off_returns_none() {
        let (mut cache, sensors) = fresh_cache();
        let curves = HashMap::new();
        assert!(resolve_speed(
            SLOT,
            &FanSpeed::Curve("off".into()),
            None,
            &curves,
            &mut cache,
            &sensors
        )
        .is_none());
        assert!(resolve_speed(
            SLOT,
            &FanSpeed::Curve("__mb_sync__".into()),
            None,
            &curves,
            &mut cache,
            &sensors
        )
        .is_none());
    }

    #[test]
    fn resolve_speed_constant() {
        let (mut cache, sensors) = fresh_cache();
        let curves = HashMap::new();
        let duty = resolve_speed(
            SLOT,
            &FanSpeed::Constant(128),
            None,
            &curves,
            &mut cache,
            &sensors,
        );
        assert_eq!(duty, Some(128));
    }

    #[test]
    fn aio_sensor_loss_expires_for_fans_and_both_pump_variants_then_recovers() {
        let source = SensorSource::Hwmon {
            name: "lianli-test-unavailable".into(),
            label: "temperature".into(),
            device_path: String::new(),
        };
        let curves = fan_curve(&source);
        let pump = pump_on_own_curve(&source);
        let speed = FanSpeed::Curve("test".into());
        let mut cache = SensorCache::default();
        let now = cache.tick;
        cache
            .temperatures
            .entry(source.clone())
            .or_default()
            .update_smoothed(Some(40.0), now, 1.0);
        assert_eq!(
            resolve_speed(SLOT, &speed, None, &curves, &mut cache, &[]).unwrap(),
            102
        );
        cache.tick = now + Duration::from_millis(4999);
        assert_eq!(
            resolve_speed(SLOT, &speed, None, &curves, &mut cache, &[]).unwrap(),
            102
        );
        cache.tick = now + Duration::from_secs(5);
        assert_eq!(
            resolve_speed(SLOT, &speed, None, &curves, &mut cache, &[]).unwrap(),
            255
        );
        for (variant, maximum) in [
            (WirelessFanType::WaterBlock, 2500),
            (WirelessFanType::WaterBlock2, 3200),
        ] {
            assert_eq!(
                resolve_pump_rpm("test", &pump, variant, &mut cache, &[]),
                Some(maximum)
            );
        }
        cache.tick = now + Duration::from_secs(6);
        cache
            .temperatures
            .get_mut(&source)
            .unwrap()
            .update_smoothed(Some(80.0), cache.tick, 1.0);
        assert_eq!(
            resolve_speed(SLOT, &speed, None, &curves, &mut cache, &[]).unwrap(),
            204
        );
        assert_eq!(
            resolve_pump_rpm("test", &pump, WirelessFanType::WaterBlock, &mut cache, &[]),
            Some(2320)
        );
    }

    #[test]
    fn resolve_speed_missing_curve_runs_full_speed() {
        let (mut cache, sensors) = fresh_cache();
        let curves = HashMap::new();
        assert_eq!(
            resolve_speed(
                SLOT,
                &FanSpeed::Curve("nope".into()),
                None,
                &curves,
                &mut cache,
                &sensors
            )
            .unwrap(),
            255
        );
    }

    #[test]
    fn resolve_speed_curve_unreadable_sensor_runs_full_speed() {
        let (mut cache, sensors) = fresh_cache();
        let curves: HashMap<String, FanCurve> = [(
            "c".into(),
            FanCurve {
                name: "c".into(),
                temp_source: None,
                temp_command: "exit 1".into(),
                curve: vec![(30.0, 30.0), (60.0, 70.0)],
                response: None,
                also: Vec::new(),
                from_mode: false,
            },
        )]
        .into_iter()
        .collect();
        let speed = resolve_speed(
            SLOT,
            &FanSpeed::Curve("c".into()),
            None,
            &curves,
            &mut cache,
            &sensors,
        )
        .unwrap();
        assert_eq!(speed, 255);
    }

    #[test]
    fn resolve_pump_rpm_constant_maps_linearly() {
        let (mut cache, sensors) = fresh_cache();
        let rpm = resolve_pump_rpm(
            "test",
            &pump(FanSpeed::Constant(0)),
            WirelessFanType::WaterBlock,
            &mut cache,
            &sensors,
        )
        .unwrap();
        assert_eq!(rpm, 1600);
        let rpm = resolve_pump_rpm(
            "test",
            &pump(FanSpeed::Constant(255)),
            WirelessFanType::WaterBlock,
            &mut cache,
            &sensors,
        )
        .unwrap();
        assert_eq!(rpm, 2500);
        let rpm = resolve_pump_rpm(
            "test",
            &pump(FanSpeed::Constant(128)),
            WirelessFanType::WaterBlock,
            &mut cache,
            &sensors,
        )
        .unwrap();
        assert!((2048..=2054).contains(&rpm), "got {rpm}");
    }

    #[test]
    fn resolve_pump_rpm_square_uses_wider_range() {
        let (mut cache, sensors) = fresh_cache();
        let rpm = resolve_pump_rpm(
            "test",
            &pump(FanSpeed::Constant(255)),
            WirelessFanType::WaterBlock2,
            &mut cache,
            &sensors,
        )
        .unwrap();
        assert_eq!(rpm, 3200);
    }

    #[test]
    fn resolve_pump_rpm_non_aio_returns_none() {
        let (mut cache, sensors) = fresh_cache();
        assert!(resolve_pump_rpm(
            "test",
            &pump(FanSpeed::Constant(128)),
            WirelessFanType::Slv3Led,
            &mut cache,
            &sensors,
        )
        .is_none());
    }

    #[test]
    fn resolve_pump_rpm_off_returns_none() {
        let (mut cache, sensors) = fresh_cache();
        assert!(resolve_pump_rpm(
            "test",
            &pump(FanSpeed::Curve("off".into())),
            WirelessFanType::WaterBlock,
            &mut cache,
            &sensors,
        )
        .is_none());
    }

    #[test]
    fn read_optional_none_yields_disabled() {
        let (mut cache, sensors) = fresh_cache();
        let (val, ok) = read_optional(&None, &mut cache, &sensors);
        assert_eq!(val, 0);
        assert!(!ok);
    }
}
