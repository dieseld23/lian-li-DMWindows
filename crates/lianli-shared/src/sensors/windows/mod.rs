//! Windows sources for the sensors that Linux reads from `/proc` and `/sys`.

mod bus;
mod cpu_power;
mod cpu_temp;
pub(crate) mod drive_temp;
mod intel_temp;
pub(crate) mod net_disk;
mod pawnio;
mod sampler;
mod superio;

use super::{ResolvedSensor, SensorInfo, SensorName, SensorSource, Unit};
use std::sync::atomic::{AtomicBool, Ordering};

static STARTED: AtomicBool = AtomicBool::new(false);

/// Turns on the sensors that reach into hardware beyond the CPU: the
/// motherboard's sensor chip and the drives. Only the daemon calls this, so
/// nothing else that links this crate, tests included, touches either.
pub(crate) fn start(allow_unconfirmed: bool) {
    STARTED.store(true, Ordering::Relaxed);
    sampler::resume();
    superio::live::set_allow_unconfirmed(allow_unconfirmed);
    superio::live::start_detection();
    // Sampled once now, so the first sensor list already has the drives.
    sampler::want_all_drives();
}

/// Ends sampling and waits briefly for hardware access in flight, so the
/// daemon does not exit in the middle of a sequence on the sensor chip.
pub(crate) fn stop() {
    sampler::stop(std::time::Duration::from_secs(1));
    superio::live::stop(std::time::Duration::from_secs(2));
}

fn started() -> bool {
    STARTED.load(Ordering::Relaxed)
}

/// The CPU temperature keeps the identity Linux gives it (`k10temp`, `temp1`)
/// so a configuration and the default-sensor picker work on both systems.
const CPU_DRIVER: &str = "k10temp";
const CPU_SENSOR: &str = "temp1";
const CPU_LABEL: &str = "Tctl";
const INTEL_DRIVER: &str = "coretemp";
const INTEL_LABEL: &str = "Package id 0";

/// The identity a curve without a sensor follows. It is the same on every
/// CPU, because the app mirrors it: on Intel it still resolves to the CPU
/// temperature, which is read from whichever vendor's registers apply.
pub fn cpu_temperature_source() -> SensorSource {
    SensorSource::Hwmon {
        name: CPU_DRIVER.into(),
        label: CPU_SENSOR.into(),
        device_path: String::new(),
    }
}

pub(crate) fn enumerate_cpu() -> Vec<SensorInfo> {
    let intel = intel_temp::is_intel();
    let driver = if intel { INTEL_DRIVER } else { CPU_DRIVER };
    let cpu_sensor = |sensor: String, label: &str, celsius: Option<f32>| SensorInfo {
        source: SensorSource::Hwmon {
            name: driver.into(),
            label: sensor.clone(),
            device_path: String::new(),
        },
        sensor_name: Some(SensorName {
            device_name: "CPU".into(),
            sensor_name: super::label_name(&sensor, label),
        }),
        display_name: None,
        divider: 1,
        unit: Unit::C,
        current_value: celsius,
    };
    if intel {
        if !intel_temp::available() {
            return Vec::new();
        }
        let celsius = intel_temp::package().ok();
        return vec![cpu_sensor(CPU_SENSOR.into(), INTEL_LABEL, celsius)];
    }
    let Some(celsius) = cpu_temp::probe() else {
        return Vec::new();
    };
    let mut sensors = vec![cpu_sensor(CPU_SENSOR.into(), CPU_LABEL, celsius)];
    for (die, celsius) in cpu_temp::die_temperatures().unwrap_or_default() {
        sensors.push(cpu_sensor(
            format!("temp{}", die + FIRST_DIE_SENSOR - 1),
            &format!("Tccd{die}"),
            Some(celsius),
        ));
    }
    sensors
}

/// Linux's k10temp numbers the control temperature 1, the die temperature 2
/// and the per-die sensors from 3.
const FIRST_DIE_SENSOR: u8 = 3;

fn die_number(label: &str) -> Option<u8> {
    if let Some(die) = label.strip_prefix("Tccd") {
        return die.parse().ok().filter(|die| *die >= 1);
    }
    input_number(label)?
        .checked_sub(FIRST_DIE_SENSOR - 1)
        .filter(|die| *die >= 1)
}

pub(crate) fn enumerate_board() -> Vec<SensorInfo> {
    if started() {
        superio::live::listed()
    } else {
        Vec::new()
    }
}

pub(crate) fn enumerate_drives() -> Vec<SensorInfo> {
    if started() {
        drive_temp::listed()
    } else {
        Vec::new()
    }
}

fn input_number(label: &str) -> Option<u8> {
    label.strip_prefix("temp")?.parse().ok()
}

/// Resolves even while the hardware is unavailable, so the sensor recovers
/// without a new configuration once readings return.
pub(crate) fn resolve_hwmon(name: &str, label: &str, device_path: &str) -> Option<ResolvedSensor> {
    if name == CPU_DRIVER && (label == CPU_SENSOR || label.eq_ignore_ascii_case(CPU_LABEL)) {
        return Some(ResolvedSensor::CpuTemperature);
    }
    if name == INTEL_DRIVER {
        let package = label == CPU_SENSOR || label.eq_ignore_ascii_case(INTEL_LABEL);
        return package.then_some(ResolvedSensor::CpuTemperature);
    }
    if name == CPU_DRIVER {
        return die_number(label).map(|die| ResolvedSensor::CpuDieTemperature { die });
    }
    if matches!(name, "nvme" | "drivetemp") {
        let drive = label == "temp1" && !device_path.is_empty();
        return drive.then(|| ResolvedSensor::DriveTemperature {
            identity: device_path.into(),
        });
    }
    if superio::known_name(name) {
        return input_number(label).map(|number| ResolvedSensor::BoardTemperature {
            chip: name.into(),
            number,
        });
    }
    None
}

/// Readings that are cached carry the time they were taken, not the time
/// they were asked for. `None` for sensors read on demand.
pub(crate) fn timed_reading(
    resolved: &ResolvedSensor,
) -> Option<anyhow::Result<crate::sensors::read::SensorReading>> {
    let cached = matches!(
        resolved,
        ResolvedSensor::BoardTemperature { .. } | ResolvedSensor::DriveTemperature { .. }
    );
    if cached && !started() {
        return Some(Err(anyhow::anyhow!(
            "Hardware sensors have not been started"
        )));
    }
    match resolved {
        ResolvedSensor::BoardTemperature { chip, number } => {
            Some(superio::live::read(chip, *number))
        }
        ResolvedSensor::DriveTemperature { identity } => Some(drive_temp::read(identity)),
        // When another monitor holds the bus these are the last sample, so
        // they too carry the time it was taken.
        ResolvedSensor::CpuTemperature if !intel_temp::is_intel() => {
            Some(cpu_temp::tctl_sample().map(sampled))
        }
        ResolvedSensor::CpuDieTemperature { die } => Some(cpu_temp::die_sample(*die).map(sampled)),
        _ => None,
    }
}

fn sampled((observed_at, value): (std::time::Instant, f32)) -> crate::sensors::read::SensorReading {
    crate::sensors::read::SensorReading { value, observed_at }
}

pub(crate) fn cpu_temperature() -> anyhow::Result<f32> {
    if intel_temp::is_intel() {
        intel_temp::package()
    } else {
        cpu_temp::tctl()
    }
}

pub(crate) fn cpu_power_watts() -> Option<f32> {
    cpu_power::sample()
}

pub(crate) fn cpu_die_temperature(die: u8) -> anyhow::Result<f32> {
    cpu_temp::die_temperature(die)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_cpu_control_temperature_resolves() {
        for label in ["temp1", "Tctl", "tctl"] {
            assert!(matches!(
                resolve_hwmon("k10temp", label, ""),
                Some(ResolvedSensor::CpuTemperature)
            ));
        }
        assert!(resolve_hwmon("k10temp", "temp2", "").is_none());
    }

    #[test]
    fn the_intel_package_temperature_resolves_like_linux() {
        for label in ["temp1", "Package id 0"] {
            assert!(matches!(
                resolve_hwmon("coretemp", label, ""),
                Some(ResolvedSensor::CpuTemperature)
            ));
        }
        assert!(resolve_hwmon("coretemp", "temp2", "").is_none());
    }

    #[test]
    fn cpu_dies_resolve_by_linux_number_or_label() {
        for label in ["temp3", "Tccd1"] {
            assert!(matches!(
                resolve_hwmon("k10temp", label, ""),
                Some(ResolvedSensor::CpuDieTemperature { die: 1 })
            ));
        }
        assert!(matches!(
            resolve_hwmon("k10temp", "temp10", ""),
            Some(ResolvedSensor::CpuDieTemperature { die: 8 })
        ));
        assert!(resolve_hwmon("k10temp", "Tccd0", "").is_none());
        assert!(resolve_hwmon("k10temp", "Tdie", "").is_none());
    }

    #[test]
    fn board_identities_resolve_without_hardware() {
        assert!(matches!(
            resolve_hwmon("nct6687", "temp3", ""),
            Some(ResolvedSensor::BoardTemperature { number: 3, .. })
        ));
        assert!(matches!(
            resolve_hwmon("it8689", "temp1", ""),
            Some(ResolvedSensor::BoardTemperature { .. })
        ));
        assert!(resolve_hwmon("nct6687", "fan1", "").is_none());
        assert!(resolve_hwmon("nct6687", "temp", "").is_none());
        assert!(resolve_hwmon("nct6775", "temp1", "").is_none());
    }

    #[test]
    fn a_drive_resolves_by_its_identity() {
        assert!(matches!(
            resolve_hwmon("nvme", "temp1", "Samsung SSD 990 EVO Plus 2TB#1"),
            Some(ResolvedSensor::DriveTemperature { identity }) if identity == "Samsung SSD 990 EVO Plus 2TB#1"
        ));
        assert!(matches!(
            resolve_hwmon("drivetemp", "temp1", "CT1000MX500SSD1#1"),
            Some(ResolvedSensor::DriveTemperature { .. })
        ));
        assert!(resolve_hwmon("nvme", "temp1", "").is_none());
        assert!(resolve_hwmon("nvme", "temp2", "Samsung SSD 990 EVO Plus 2TB#1").is_none());
    }

    #[test]
    fn nothing_reaches_drives_or_the_chip_before_the_daemon_starts_them() {
        assert!(enumerate_drives().is_empty());
        assert!(enumerate_board().is_empty());
        for resolved in [
            ResolvedSensor::DriveTemperature {
                identity: "Samsung SSD 990 EVO Plus 2TB#1".into(),
            },
            ResolvedSensor::BoardTemperature {
                chip: "nct6687".into(),
                number: 1,
            },
        ] {
            assert!(timed_reading(&resolved).unwrap().is_err());
        }
    }
}
