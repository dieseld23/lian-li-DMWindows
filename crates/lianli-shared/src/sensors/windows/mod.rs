//! Windows sources for the sensors that Linux reads from `/proc` and `/sys`.

mod cpu_temp;
pub(crate) mod net_disk;
mod pawnio;

use super::{ResolvedSensor, SensorInfo, SensorName, SensorSource, Unit};

/// The CPU temperature keeps the identity Linux gives it (`k10temp`, `temp1`)
/// so a configuration and the default-sensor picker work on both systems.
const CPU_DRIVER: &str = "k10temp";
const CPU_SENSOR: &str = "temp1";
const CPU_LABEL: &str = "Tctl";

pub fn cpu_temperature_source() -> SensorSource {
    SensorSource::Hwmon {
        name: CPU_DRIVER.into(),
        label: CPU_SENSOR.into(),
        device_path: String::new(),
    }
}

pub(crate) fn enumerate_cpu() -> Vec<SensorInfo> {
    let Some(celsius) = cpu_temp::probe() else {
        return Vec::new();
    };
    vec![SensorInfo {
        source: cpu_temperature_source(),
        sensor_name: Some(SensorName {
            device_name: "CPU".into(),
            sensor_name: super::label_name(CPU_SENSOR, CPU_LABEL),
        }),
        display_name: None,
        divider: 1,
        unit: Unit::C,
        current_value: celsius,
    }]
}

/// Resolves even while the driver is unavailable, so the sensor recovers
/// without a new configuration once readings return.
pub(crate) fn resolve_hwmon(name: &str, label: &str) -> Option<ResolvedSensor> {
    let is_cpu =
        name == CPU_DRIVER && (label == CPU_SENSOR || label.eq_ignore_ascii_case(CPU_LABEL));
    is_cpu.then_some(ResolvedSensor::CpuTemperature)
}

pub(crate) fn cpu_temperature() -> anyhow::Result<f32> {
    cpu_temp::tctl()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_cpu_control_temperature_resolves() {
        for label in ["temp1", "Tctl", "tctl"] {
            assert!(matches!(
                resolve_hwmon("k10temp", label),
                Some(ResolvedSensor::CpuTemperature)
            ));
        }
        assert!(resolve_hwmon("k10temp", "temp3").is_none());
        assert!(resolve_hwmon("nct6799", "temp1").is_none());
    }
}
