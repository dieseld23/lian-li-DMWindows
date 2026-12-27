//! Sensor types and read pipeline.
//!
//! `SensorSource` is a serializable identifier persisted in config files.
//! `ResolvedSensor` is the runtime form (resolved sysfs path, NVIDIA index,
//! rate-counter state, etc.) used to actually read a value. The pipeline is:
//! enumerate → pick → resolve → read.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

mod command;
pub use command::{forbid_commands, CommandSampler};
pub mod enumerate;
pub mod picker;
pub mod read;
pub mod resolve;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::cpu_temperature_source;

pub use enumerate::{
    display_name, enumerate_pwm_headers, enumerate_sensors, label_name, pci_id_from_path,
    read_pwm_header,
};
pub use picker::{
    find_default_cpu_temp, find_default_gpu_temp, infer_sensor_category, pick_source_for_category,
};
pub use read::{get_mem_usage, read_sensor_reading, read_sensor_value, SensorReading};

/// Starts the sensors that the daemon alone may read: the motherboard's
/// sensor chip and drive temperatures. `allow_unconfirmed` also reads chips
/// whose reader nobody has confirmed on real hardware. Call it again when
/// the setting changes. It does nothing off Windows, where the kernel
/// provides these sensors.
pub fn start_board_sensors(allow_unconfirmed: bool) {
    #[cfg(windows)]
    windows::start(allow_unconfirmed);
    #[cfg(not(windows))]
    let _ = allow_unconfirmed;
}

/// Average CPU package power in watts since the previous call, where the
/// processor's energy counter can be read: Windows with PawnIO, as a service
/// or administrator. `None` otherwise and on the first call. Meant for one
/// caller at a steady pace.
pub fn cpu_power_watts() -> Option<f32> {
    #[cfg(windows)]
    return windows::cpu_power_watts();
    #[cfg(not(windows))]
    None
}

/// Ends what `start_board_sensors` started. Call it at daemon shutdown,
/// after everything that reads sensors has stopped.
pub fn stop_board_sensors() {
    #[cfg(windows)]
    windows::stop();
}
pub use resolve::{
    coolant_runtime_path, pump_runtime_path, resolve_sensor, write_coolant_reading,
    write_coolant_temp, write_pump_reading,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NvidiaMetric {
    #[default]
    Temp,
    Usage,
    MemUsage,
    MemFree,
    MemTotal,
    ClockCore,
    ClockMemory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetDirection {
    Rx,
    Tx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskDirection {
    Read,
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SensorSource {
    Hwmon {
        name: String,
        label: String,
        #[serde(default)]
        device_path: String,
    },
    NvidiaGpu {
        #[serde(default)]
        gpu_index: u32,
        #[serde(default)]
        metric: NvidiaMetric,
    },
    AmdGpuUsage {
        #[serde(default)]
        card_index: u32,
    },
    Command {
        cmd: String,
    },
    WirelessCoolant {
        device_id: String,
    },
    AioPump {
        device_id: String,
    },
    CpuUsage,
    MemUsage,
    MemUsed,
    MemFree,
    NetworkRate {
        iface: String,
        direction: NetDirection,
    },
    DiskRate {
        device: String,
        direction: DiskDirection,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorName {
    device_name: String,
    sensor_name: String,
}

impl SensorName {
    pub fn new(device_name: impl Into<String>, sensor_name: impl Into<String>) -> Self {
        Self {
            device_name: device_name.into(),
            sensor_name: sensor_name.into(),
        }
    }

    pub fn get_device_name(&self) -> &str {
        &self.device_name
    }

    pub fn get_sensor_name(&self) -> &str {
        &self.sensor_name
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Unit {
    C,
    RPM,
    V,
    FREQ,
    PERCENT,
    SIZE,
    MiB,
    MBps,
    WO,
}

impl std::fmt::Display for Unit {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let symbol = match self {
            Unit::C => "°C",
            Unit::RPM => "RPM",
            Unit::V => "mV",
            Unit::FREQ => "Mhz",
            Unit::SIZE => "GB",
            Unit::MiB => "MiB",
            Unit::MBps => "MB/s",
            Unit::PERCENT => "%",
            Unit::WO => "",
        };
        write!(f, "{}", symbol)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorInfo {
    pub source: SensorSource,
    pub sensor_name: Option<SensorName>,
    pub display_name: Option<String>,
    pub divider: usize,
    pub unit: Unit,
    pub current_value: Option<f32>,
}

impl SensorInfo {
    pub fn get_display_name(&self) -> String {
        self.display_name.clone().unwrap_or_else(|| {
            self.sensor_name
                .as_ref()
                .map(|s| format!("{}: {} in {}", s.device_name, s.sensor_name, self.unit))
                .unwrap_or_else(|| "Unknown Sensor".to_string())
        })
    }
}

#[derive(Debug, Default)]
pub struct RateState {
    prev_counter: Option<u64>,
    prev_at: Option<Instant>,
}

#[derive(Debug, Clone)]
pub enum ResolvedSensor {
    #[cfg(windows)]
    CpuTemperature,
    /// A temperature input of the motherboard's sensor chip.
    #[cfg(windows)]
    BoardTemperature {
        chip: String,
        number: u8,
    },
    #[cfg(windows)]
    CpuDieTemperature {
        die: u8,
    },
    #[cfg(windows)]
    DriveTemperature {
        identity: String,
    },
    SysfsFile {
        path: PathBuf,
        divider: usize,
    },
    NvidiaGpu {
        index: u32,
        metric: NvidiaMetric,
    },
    ShellCommand(String),
    RuntimeFile(PathBuf),
    Virtual {
        source: SensorSource,
        divider: usize,
    },
    Constant(f32),
    NetworkRate {
        iface: String,
        direction: NetDirection,
        divider: usize,
        state: Arc<Mutex<RateState>>,
    },
    DiskRate {
        device: String,
        direction: DiskDirection,
        divider: usize,
        state: Arc<Mutex<RateState>>,
    },
}

/// Abstract sensor categories used by downloadable templates to bind widgets
/// to whichever concrete sensor the user's machine exposes. A widget keeps its
/// category until it is bound to a sensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorCategory {
    CpuTemp,
    GpuTemp,
    CpuUsage,
    GpuUsage,
    GpuMemUsage,
    GpuMemFree,
    GpuMemTotal,
    GpuClockCore,
    GpuClockMemory,
    MemUsage,
    MemUsed,
    MemFree,
    NetworkRx,
    NetworkTx,
    DiskRead,
    DiskWrite,
}

#[derive(Debug, Clone)]
pub struct PwmHeader {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
}
