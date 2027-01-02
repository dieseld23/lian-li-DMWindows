//! The thread that runs one calibration: read, tick the conductor, command.

use super::card::CardOwner;
use super::log::LogFile;
use super::TuningHost;
use crate::controllers::fan_override::FanOverrides;
use crate::ipc::SharedState;
use lianli_shared::sensors::{
    self, picker, NvidiaMetric, ResolvedSensor, SensorInfo, SensorSource, Unit,
};
use lianli_shared::systeminfo::SysSensor;
use lianli_shared::tuning::TempSensor;
use lianli_tuning::conductor::{
    ClientInput, Conductor, ExtraReading, FanCommand, Observation, Output, PumpCommand,
};
use lianli_tuning::limits::{board_ceiling, percent_to_pwm, DRIVE_CEILING};
use lianli_tuning::mode_check::ModesRun;
use lianli_tuning::quick::QuickRun;
use lianli_tuning::runlog::RunLog;
use lianli_tuning::sound::{SoundRun, WholeRun};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::debug;

const TICK: Duration = Duration::from_secs(1);
const READING_MAX_AGE: Duration = Duration::from_secs(5);
const CARD_QUERY_EVERY: u64 = 2;
const CARD_QUERY_TIMEOUT: Duration = Duration::from_secs(1);
const CARD_READING_MAX_AGE: Duration = Duration::from_secs(6);
const EXTRAS_EVERY: u64 = 5;
const EXTRAS_RETRY_TICK: u64 = 15;
/// Drives are read less often than the sensors a fan curve follows.
const EXTRA_READING_MAX_AGE: Duration = Duration::from_secs(60);
/// Long enough for the fan loop to send a speed set through an override.
const RESTORE_HOLD: Duration = Duration::from_millis(2500);

struct Probe {
    source: SensorSource,
    divider: usize,
    resolved: Option<ResolvedSensor>,
}

impl Probe {
    fn present(all: &[SensorInfo], source: SensorSource) -> Option<Self> {
        let info = all.iter().find(|info| info.source == source)?;
        info.current_value?;
        Some(Self {
            source,
            divider: info.divider,
            resolved: None,
        })
    }

    fn read(&mut self) -> Option<f32> {
        self.read_within(READING_MAX_AGE)
    }

    fn read_within(&mut self, max_age: Duration) -> Option<f32> {
        if self.resolved.is_none() {
            self.resolved = sensors::resolve_sensor(&self.source, self.divider);
        }
        match sensors::read_sensor_reading(self.resolved.as_ref()?) {
            Ok(reading) if reading.observed_at.elapsed() < max_age => Some(reading.value),
            Ok(_) => None,
            Err(_) => {
                self.resolved = None;
                None
            }
        }
    }
}

/// A board or drive temperature the run holds to a ceiling.
pub(super) struct Extra {
    pub(super) name: String,
    ceiling: f32,
    probe: Probe,
    pub(super) celsius: Option<f32>,
}

impl Extra {
    pub(super) fn read(&mut self, max_age: Duration) {
        self.celsius = self.probe.read_within(max_age);
    }
}

// Only a board the daemon knows gives its inputs names that say what they
// measure, and a ceiling needs that.
pub(super) fn watched(all: &[SensorInfo]) -> Vec<Extra> {
    let mut found: Vec<Extra> = Vec::new();
    for info in all.iter().filter(|info| info.unit == Unit::C) {
        let Some(shown) = &info.sensor_name else {
            continue;
        };
        let ceiling = match shown.get_device_name() {
            "Motherboard" => board_ceiling(shown.get_sensor_name()),
            device if device.ends_with("Storage Device") => Some(DRIVE_CEILING),
            _ => None,
        };
        let (Some(ceiling), Some(probe)) = (ceiling, Probe::present(all, info.source.clone()))
        else {
            continue;
        };
        let base = shown.get_sensor_name();
        let twins = found
            .iter()
            .filter(|extra| extra.name == base || extra.name.starts_with(&format!("{base} (")))
            .count();
        found.push(Extra {
            name: if twins == 0 {
                base.to_string()
            } else {
                format!("{base} ({})", twins + 1)
            },
            ceiling,
            probe,
            celsius: None,
        });
    }
    found
}

/// Where the board and drive temperatures are read, by the names runs use.
pub(super) fn part_sources() -> BTreeMap<String, SensorSource> {
    watched(&sensors::enumerate_sensors())
        .into_iter()
        .map(|extra| (extra.name, extra.probe.source))
        .collect()
}

/// The readings a run uses, found once when it starts.
pub(super) struct Sensors {
    cpu: Option<Probe>,
    gpu: Option<Probe>,
    gpu_usage: Option<Probe>,
    gpu_index: Option<u32>,
    liquid_id: Option<String>,
    card: Option<(Instant, Option<f32>, Option<f32>)>,
    extras: Vec<Extra>,
    ticks: u64,
}

impl Sensors {
    pub(super) fn detect(coolant_ids: &[String]) -> Self {
        let all = sensors::enumerate_sensors();
        let cpu =
            picker::find_default_cpu_temp(&all).and_then(|source| Probe::present(&all, source));
        let gpu =
            picker::find_default_gpu_temp(&all).and_then(|source| Probe::present(&all, source));
        let gpu_index = gpu.as_ref().and_then(|probe| match probe.source {
            SensorSource::NvidiaGpu { gpu_index, .. } => Some(gpu_index),
            _ => None,
        });
        let gpu_usage = gpu_index.and_then(|gpu_index| {
            Probe::present(
                &all,
                SensorSource::NvidiaGpu {
                    gpu_index,
                    metric: NvidiaMetric::Usage,
                },
            )
        });
        Self {
            cpu,
            gpu,
            gpu_usage,
            gpu_index,
            liquid_id: coolant_ids.first().cloned(),
            card: None,
            extras: watched(&all),
            ticks: 0,
        }
    }

    pub(super) fn sources(&self) -> BTreeMap<TempSensor, SensorSource> {
        let mut sources = BTreeMap::new();
        if let Some(probe) = &self.cpu {
            sources.insert(TempSensor::Cpu, probe.source.clone());
        }
        if let Some(probe) = &self.gpu {
            sources.insert(TempSensor::Gpu, probe.source.clone());
        }
        if let Some(device_id) = &self.liquid_id {
            sources.insert(
                TempSensor::Liquid,
                SensorSource::WirelessCoolant {
                    device_id: device_id.clone(),
                },
            );
        }
        sources
    }

    /// The card's own fan speed and power are only needed for the graphics step.
    pub(super) fn skip_card_readings(&mut self) {
        self.gpu_index = None;
    }

    /// The graphics step needs the card's load to know when a game is running.
    pub(super) fn can_watch_gpu_load(&self) -> bool {
        self.gpu.is_some() && self.gpu_usage.is_some()
    }

    fn observe(
        &mut self,
        state: &SharedState,
        device_ids: &[String],
        pump_id: Option<&str>,
        now_s: f64,
    ) -> Observation {
        let (liquid_c, rpm, pump_rpm) = {
            let state = state.lock();
            let liquid = self
                .liquid_id
                .as_ref()
                .and_then(|id| state.telemetry.coolant_temps.get(id).copied());
            let rpm = device_ids
                .iter()
                .map(|id| state.telemetry.fan_rpms.get(id).cloned())
                .collect();
            let pump = pump_id.and_then(|id| state.telemetry.pump_rpms.get(id).copied());
            (liquid, rpm, pump)
        };
        if let Some(index) = self.gpu_index {
            if self.ticks.is_multiple_of(CARD_QUERY_EVERY) {
                if let Some((fan, power)) = query_card(index) {
                    self.card = Some((Instant::now(), fan, power));
                }
            }
        }
        // Board sensors are still being identified when a run starts
        // straight after the daemon does.
        if self.ticks == EXTRAS_RETRY_TICK {
            let again = watched(&sensors::enumerate_sensors());
            if again.len() > self.extras.len() {
                self.extras = again;
            }
        }
        if self.ticks.is_multiple_of(EXTRAS_EVERY) {
            for extra in &mut self.extras {
                extra.read(EXTRA_READING_MAX_AGE);
            }
        }
        self.ticks += 1;
        let card = self
            .card
            .filter(|(at, _, _)| at.elapsed() < CARD_READING_MAX_AGE);
        Observation {
            now_s,
            cpu_c: self.cpu.as_mut().and_then(Probe::read),
            liquid_c,
            gpu_c: self.gpu.as_mut().and_then(Probe::read),
            gpu_fan_percent: card.and_then(|(_, fan, _)| fan),
            gpu_power_w: card.and_then(|(_, _, power)| power),
            cpu_power_w: sensors::cpu_power_watts(),
            pump_rpm,
            card_rpm: None,
            card_stuck: false,
            extras: self
                .extras
                .iter()
                .filter_map(|extra| {
                    Some(ExtraReading {
                        name: extra.name.clone(),
                        celsius: extra.celsius?,
                        ceiling: extra.ceiling,
                    })
                })
                .collect(),
            cpu_usage: Some(SysSensor::get_cpu_usage() as f32 / 100.0),
            gpu_usage: self.gpu_usage.as_mut().and_then(Probe::read),
            rpm,
        }
    }
}

fn parse_card(output: &str) -> Option<(Option<f32>, Option<f32>)> {
    let mut fields = output.lines().next()?.split(',').map(str::trim);
    let fan = fields.next()?.parse::<f32>().ok();
    let power = fields.next()?.parse::<f32>().ok();
    Some((fan, power))
}

// The card's own fan speed and power draw are not among the daemon's sensors,
// and only a calibration needs them, so they are asked for here.
fn query_card(index: u32) -> Option<(Option<f32>, Option<f32>)> {
    let mut command = Command::new("nvidia-smi");
    command
        .args([
            "--query-gpu=fan.speed,power.draw",
            "--format=csv,noheader,nounits",
            "-i",
            &index.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + CARD_QUERY_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                debug!("nvidia-smi did not answer in time");
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    parse_card(&String::from_utf8_lossy(&output.stdout))
}

/// The engine that decides what the fans and the pump do next.
pub(super) enum Engine {
    Heat(Box<Conductor>),
    Sound(Box<SoundRun>),
    Quick(Box<QuickRun>),
    Whole(Box<WholeRun>),
    Modes(Box<ModesRun>),
}

impl Engine {
    fn tick(&mut self, observation: &Observation, client: &ClientInput) -> Output {
        match self {
            Self::Heat(conductor) => conductor.tick(observation, client),
            Self::Sound(run) => run.tick(observation, client),
            Self::Quick(run) => run.tick(observation, client),
            Self::Whole(run) => run.tick(observation, client),
            Self::Modes(run) => run.tick(observation, client),
        }
    }
}

/// One fan group a run drives.
pub(super) struct Target {
    pub device_id: String,
    /// The fan controller leaves this group alone, so the run puts it back at
    /// the speed it was found at.
    pub restore: bool,
}

/// Everything a run commands.
pub(super) struct Driven {
    pub targets: Vec<Target>,
    pub pump_id: Option<String>,
    pub card: Option<CardOwner>,
}

/// Passes on what the run asks of the pump. A pump that is left alone goes
/// back to its saved setting at once.
fn command_pump(pumps: &FanOverrides, id: Option<&str>, command: PumpCommand, now: Instant) {
    let Some(id) = id else {
        return;
    };
    match command {
        PumpCommand::Leave => pumps.release(id),
        PumpCommand::Percent(percent) => pumps.set(id, percent.min(100), now),
        PumpCommand::Full => pumps.set(id, 100, now),
    }
}

fn mean(rpm: &[u16]) -> Option<f32> {
    (!rpm.is_empty())
        .then(|| rpm.iter().map(|value| f32::from(*value)).sum::<f32>() / rpm.len() as f32)
}

pub(super) fn run(
    host: Arc<TuningHost>,
    state: SharedState,
    mut engine: Engine,
    mut sensors: Sensors,
    driven: Driven,
    log_path: &Path,
) {
    let Driven {
        targets,
        pump_id,
        card,
    } = driven;
    let pump_id = pump_id.as_deref();
    let epoch = Instant::now();
    let mut rows = RunLog::new(targets.len());
    let mut log = LogFile::create(log_path, &rows.header(), epoch);
    let device_ids: Vec<String> = targets
        .iter()
        .map(|target| target.device_id.clone())
        .collect();
    let mut found: Vec<Option<f32>> = vec![None; targets.len()];
    let mut fastest: Vec<Option<f32>> = vec![None; targets.len()];
    loop {
        let client = host.take_input(epoch);
        let elapsed = epoch.elapsed().as_secs_f64();
        let mut observation = sensors.observe(&state, &device_ids, pump_id, elapsed);
        observation.card_rpm = card.as_ref().and_then(CardOwner::rpm);
        observation.card_stuck = card.as_ref().is_some_and(CardOwner::stuck);
        for (index, rpm) in observation.rpm.iter().enumerate() {
            let Some(rpm) = rpm.as_deref().and_then(mean) else {
                continue;
            };
            found[index].get_or_insert(rpm);
            fastest[index] = Some(fastest[index].map_or(rpm, |best| best.max(rpm)));
        }
        let mut output = engine.tick(&observation, &client);
        if let Some(card) = &card {
            card.ask(output.card);
        }
        let now = Instant::now();
        let row = rows.row(
            &observation,
            &client,
            &output.fans,
            output.pump,
            &output.status,
        );
        log.append(&row, output.status.step, now);
        command_pump(&host.pump_overrides, pump_id, output.pump, now);
        match &output.fans {
            FanCommand::Percent(speeds) => {
                for (id, percent) in device_ids.iter().zip(speeds) {
                    host.overrides.set(id, percent_to_pwm(*percent), now);
                }
            }
            FanCommand::Each(fans) => {
                for (id, percents) in device_ids.iter().zip(fans) {
                    host.overrides
                        .set_each(id, percents.map(percent_to_pwm), now);
                }
            }
            FanCommand::Full => {
                for id in &device_ids {
                    host.overrides.set(id, 255, now);
                }
            }
            FanCommand::Release => {}
        }
        if let Some(outcome) = output.outcome {
            log.flush();
            host.touch();
            output.status.card_stuck = card.is_some_and(|card| !card.close());
            let mut restoring = false;
            for (index, target) in targets.iter().enumerate() {
                if target.restore {
                    let percent = super::found_percent(found[index], fastest[index]);
                    host.overrides
                        .set(&target.device_id, percent_to_pwm(percent), Instant::now());
                    restoring = true;
                }
            }
            if restoring {
                host.touch();
                std::thread::sleep(RESTORE_HOLD);
            }
            for id in &device_ids {
                host.overrides.release(id);
            }
            let now = Instant::now();
            command_pump(&host.pump_overrides, pump_id, PumpCommand::Leave, now);
            host.finish(outcome, output.status, Some(log));
            return;
        }
        output.status.card_stuck = observation.card_stuck;
        output.status.speeds = output.speeds(&device_ids);
        host.publish(output.status);
        if host.wait_for_stop(TICK) {
            // Fans and pump keep whatever they are last told once the daemon is gone.
            let now = Instant::now();
            for id in &device_ids {
                host.overrides.set(id, 255, now);
            }
            command_pump(&host.pump_overrides, pump_id, PumpCommand::Full, now);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lianli_shared::sensors::SensorName;

    fn listed(device: &str, sensor: &str, path: &str) -> SensorInfo {
        SensorInfo {
            source: SensorSource::Hwmon {
                name: "test".into(),
                label: sensor.into(),
                device_path: path.into(),
            },
            sensor_name: Some(SensorName::new(device, sensor)),
            display_name: None,
            divider: 1,
            unit: Unit::C,
            current_value: Some(40.0),
        }
    }

    #[test]
    fn only_named_board_inputs_and_drives_are_held_to_a_ceiling() {
        let all = [
            listed("Motherboard", "CPU", ""),
            listed("Motherboard", "MOS", ""),
            listed("Motherboard", "System", ""),
            listed("Motherboard", "Thermistor 15", ""),
            listed("Motherboard (unconfirmed)", "Chipset A", ""),
            listed("NVMe Storage Device", "Fast 2TB", "a"),
            listed("Disk 2 (D:), NVMe Storage Device", "Fast 2TB", "b"),
            listed("CPU", "Control Temp", ""),
        ];
        let held: Vec<(String, f32)> = watched(&all)
            .into_iter()
            .map(|extra| (extra.name, extra.ceiling))
            .collect();
        assert_eq!(
            held,
            [
                ("MOS".to_string(), 100.0),
                ("System".to_string(), 55.0),
                ("Fast 2TB".to_string(), 70.0),
                ("Fast 2TB (2)".to_string(), 70.0),
            ]
        );
    }

    #[test]
    fn a_reading_that_is_missing_now_is_not_watched() {
        let mut gone = listed("Motherboard", "MOS", "");
        gone.current_value = None;
        assert!(watched(&[gone]).is_empty());
    }

    #[test]
    fn card_output_parses_fan_and_power() {
        assert_eq!(parse_card("45, 312.57\n"), Some((Some(45.0), Some(312.57))));
        assert_eq!(parse_card("[N/A], 28.10\n"), Some((None, Some(28.1))));
        assert_eq!(parse_card(""), None);
    }
}
