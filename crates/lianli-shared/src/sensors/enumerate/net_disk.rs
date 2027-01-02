//! Network and disk rate sensors sourced from `/proc/net/dev` and
//! `/sys/block`.

use crate::sensors::{DiskDirection, NetDirection, SensorInfo, SensorSource, Unit};

pub const RATE_DIVIDER: usize = 1_000_000;

#[cfg(windows)]
pub fn interface_names() -> Vec<String> {
    crate::sensors::windows::net_disk::interfaces()
        .into_iter()
        .map(|interface| interface.alias)
        .collect()
}

#[cfg(windows)]
pub fn disk_names() -> Vec<String> {
    crate::sensors::windows::net_disk::drives()
}

#[cfg(unix)]
pub fn interface_names() -> Vec<String> {
    let Ok(content) = std::fs::read_to_string("/proc/net/dev") else {
        return Vec::new();
    };
    let mut ifaces: Vec<String> = Vec::new();
    for line in content.lines() {
        let Some((name, _)) = line.split_once(':') else {
            continue;
        };
        let trimmed = name.trim();
        if trimmed == "lo" || trimmed.is_empty() {
            continue;
        }
        ifaces.push(trimmed.to_string());
    }
    ifaces.sort();
    ifaces
}

/// Emit Rx/Tx rate sensors for every non-loopback network interface.
pub fn enumerate_network(sensors: &mut Vec<SensorInfo>) {
    for iface in interface_names() {
        sensors.push(SensorInfo {
            source: SensorSource::NetworkRate {
                iface: iface.clone(),
                direction: NetDirection::Rx,
            },
            sensor_name: None,
            display_name: Some(format!("Network {iface}: Rx")),
            divider: RATE_DIVIDER,
            unit: Unit::MBps,
            current_value: Some(0.0),
        });
        sensors.push(SensorInfo {
            source: SensorSource::NetworkRate {
                iface: iface.clone(),
                direction: NetDirection::Tx,
            },
            sensor_name: None,
            display_name: Some(format!("Network {iface}: Tx")),
            divider: RATE_DIVIDER,
            unit: Unit::MBps,
            current_value: Some(0.0),
        });
    }
}

/// Skips pseudo-devices: `loop*`, `ram*`, `dm-*`, `zram*`, `sr*` (optical).
#[cfg(unix)]
pub fn disk_names() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/sys/block") else {
        return Vec::new();
    };
    let mut devices: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let skip = name.starts_with("loop")
                || name.starts_with("ram")
                || name.starts_with("dm-")
                || name.starts_with("zram")
                || name.starts_with("sr");
            if skip {
                None
            } else {
                Some(name)
            }
        })
        .collect();
    devices.sort();
    devices
}

#[cfg(unix)]
fn titled_disks() -> Vec<(String, String)> {
    disk_names()
        .into_iter()
        .map(|device| {
            let title = format!("Disk {device}");
            (device, title)
        })
        .collect()
}

#[cfg(windows)]
fn titled_disks() -> Vec<(String, String)> {
    crate::sensors::windows::drive_temp::titled_drives()
}

/// Emit read/write rate sensors for every physical block device.
pub fn enumerate_disk(sensors: &mut Vec<SensorInfo>) {
    for (device, title) in titled_disks() {
        sensors.push(SensorInfo {
            source: SensorSource::DiskRate {
                device: device.clone(),
                direction: DiskDirection::Read,
            },
            sensor_name: None,
            display_name: Some(format!("{title}: Read")),
            divider: RATE_DIVIDER,
            unit: Unit::MBps,
            current_value: Some(0.0),
        });
        sensors.push(SensorInfo {
            source: SensorSource::DiskRate {
                device: device.clone(),
                direction: DiskDirection::Write,
            },
            sensor_name: None,
            display_name: Some(format!("{title}: Write")),
            divider: RATE_DIVIDER,
            unit: Unit::MBps,
            current_value: Some(0.0),
        });
    }
}
