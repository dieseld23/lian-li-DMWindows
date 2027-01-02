//! Drive temperatures from the Windows storage interface.

use super::net_disk::{
    disk_title, drive_letters, drive_name, drive_numbers, open_device, MAX_DRIVES,
};
use super::sampler;
use super::superio::monitor::SERVE_FOR;
use crate::sensors::read::SensorReading;
use crate::sensors::{SensorInfo, SensorName, SensorSource, Unit};
use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Ioctl::{
    PropertyStandardQuery, StorageDeviceProperty, StorageDeviceSeekPenaltyProperty,
    StorageDeviceTemperatureProperty, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_PROPERTY_QUERY,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

/// The least time between two questions to the same drive.
pub(crate) const CACHE_FOR: Duration = Duration::from_secs(2);
/// How long the list of drives is kept before it is taken again.
const LIST_FOR: Duration = Duration::from_secs(60);

const BUS_ATA: i32 = 3;
const BUS_SATA: i32 = 11;
const BUS_NVME: i32 = 17;
const DESCRIPTOR_HEADER: usize = 24;
const DESCRIPTOR_ENTRY: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bus {
    Nvme,
    Sata,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Drive {
    pub number: u32,
    pub model: String,
    pub bus: Bus,
    pub seek_penalty: bool,
}

/// The name the Linux driver for this kind of drive gives its hwmon device.
pub(crate) fn hwmon_name(bus: Bus) -> Option<&'static str> {
    match bus {
        Bus::Nvme => Some("nvme"),
        Bus::Sata => Some("drivetemp"),
        Bus::Other => None,
    }
}

/// A stable name per drive that carries no serial number: the model and its
/// place among drives of that model. Hard disks get none, because asking
/// one for its temperature can spin it up.
pub(crate) fn identities(drives: &[Drive]) -> Vec<Option<String>> {
    let mut seen: HashMap<&str, u32> = HashMap::new();
    drives
        .iter()
        .map(|drive| {
            let ordinal = seen.entry(drive.model.as_str()).or_insert(0);
            *ordinal += 1;
            let readable = !drive.seek_penalty && hwmon_name(drive.bus).is_some();
            readable.then(|| format!("{}#{ordinal}", drive.model))
        })
        .collect()
}

fn field<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u8; N]> {
    bytes.get(offset..offset + N)?.try_into().ok()
}

fn plausible(celsius: f32) -> bool {
    (1.0..=125.0).contains(&celsius)
}

/// The first temperature of a `STORAGE_TEMPERATURE_DATA_DESCRIPTOR`.
pub(crate) fn parse_temperature(descriptor: &[u8]) -> Option<f32> {
    let count = u16::from_le_bytes(field(descriptor, 12)?);
    if count == 0 || descriptor.len() < DESCRIPTOR_HEADER + DESCRIPTOR_ENTRY {
        return None;
    }
    let celsius = f32::from(i16::from_le_bytes(field(
        descriptor,
        DESCRIPTOR_HEADER + 2,
    )?));
    plausible(celsius).then_some(celsius)
}

fn text_at(descriptor: &[u8], offset: u32) -> String {
    let tail = descriptor.get(offset as usize..).unwrap_or_default();
    let end = tail
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(tail.len());
    String::from_utf8_lossy(&tail[..end]).trim().to_string()
}

/// Model text and bus of a `STORAGE_DEVICE_DESCRIPTOR`.
pub(crate) fn parse_device(descriptor: &[u8]) -> Option<(String, Bus)> {
    let offset = |at: usize| field(descriptor, at).map(u32::from_le_bytes);
    let vendor = offset(12)
        .filter(|at| *at != 0)
        .map(|at| text_at(descriptor, at));
    let product = offset(16)
        .filter(|at| *at != 0)
        .map(|at| text_at(descriptor, at));
    let bus = match i32::from_le_bytes(field(descriptor, 28)?) {
        BUS_NVME => Bus::Nvme,
        BUS_SATA | BUS_ATA => Bus::Sata,
        _ => Bus::Other,
    };
    let model = [vendor, product]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!model.is_empty()).then_some((model, bus))
}

fn property(device: &File, id: i32, output: &mut [u8]) -> std::io::Result<usize> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: id,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut returned = 0u32;
    // The query and the output buffer outlive this synchronous call.
    let succeeded = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            IOCTL_STORAGE_QUERY_PROPERTY,
            std::ptr::from_ref(&query).cast(),
            std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            output.as_mut_ptr().cast(),
            output.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if succeeded == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((returned as usize).min(output.len()))
}

/// Whether asking the drive could spin up a sleeping disk. A SATA drive
/// that does not say is treated as one that could.
pub(crate) fn may_spin_up(bus: Bus, seek_penalty: Option<bool>) -> bool {
    seek_penalty.unwrap_or(bus == Bus::Sata)
}

fn describe(number: u32) -> Option<Drive> {
    let device = open_device(&drive_name(number)).ok()?;
    let mut buffer = [0u8; 1024];
    let length = property(&device, StorageDeviceProperty, &mut buffer).ok()?;
    let (model, bus) = parse_device(&buffer[..length])?;
    let mut penalty = [0u8; 12];
    let reported = property(&device, StorageDeviceSeekPenaltyProperty, &mut penalty)
        .ok()
        .filter(|length| *length > 8)
        .map(|_| penalty[8] != 0);
    Some(Drive {
        number,
        model,
        bus,
        seek_penalty: may_spin_up(bus, reported),
    })
}

fn query_temperature(number: u32) -> Result<f32> {
    let device = open_device(&drive_name(number))?;
    let mut buffer = [0u8; 512];
    let length = property(&device, StorageDeviceTemperatureProperty, &mut buffer)?;
    parse_temperature(&buffer[..length]).context("The drive reported no temperature")
}

fn enumerate() -> Vec<(Drive, String)> {
    let drives: Vec<Drive> = (0..MAX_DRIVES).filter_map(describe).collect();
    let names = identities(&drives);
    drives
        .into_iter()
        .zip(names)
        .filter_map(|(drive, identity)| Some((drive, identity?)))
        .collect()
}

/// A cached reading with the time it was taken, while it is recent enough
/// to stand in for a new one.
pub(crate) fn serve(reading: Option<(Instant, f32)>, now: Instant) -> Result<(f32, Instant)> {
    let (taken, celsius) = reading.context("The drive has not reported a temperature")?;
    if now.saturating_duration_since(taken) >= SERVE_FOR {
        return Err(anyhow!(
            "The drive's temperature could not be read for too long"
        ));
    }
    Ok((celsius, taken))
}

#[derive(Default)]
struct Cache {
    drives: Vec<(Drive, String)>,
    listed_at: Option<Instant>,
    attempts: HashMap<String, Instant>,
    readings: HashMap<String, (Instant, f32)>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn with_cache<T>(use_cache: impl FnOnce(&mut Cache) -> T) -> T {
    let mut guard = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    use_cache(guard.get_or_insert_with(Cache::default))
}

/// One sampling round. Only the sampler thread calls this, and no lock is
/// held while a drive is asked, so a drive that answers slowly delays only
/// the next sample.
pub(crate) fn sample(all: bool, wanted: &[String], now: Instant) {
    let list_stale = with_cache(|cache| {
        cache
            .listed_at
            .is_none_or(|at| now.saturating_duration_since(at) >= LIST_FOR)
    });
    if list_stale {
        let drives = enumerate();
        with_cache(|cache| {
            let known = |identity: &String| drives.iter().any(|(_, name)| name == identity);
            cache.readings.retain(|identity, _| known(identity));
            cache.attempts.retain(|identity, _| known(identity));
            cache.drives = drives;
            cache.listed_at = Some(now);
        });
    }
    let due: Vec<(String, u32)> = with_cache(|cache| {
        cache
            .drives
            .iter()
            .filter(|(_, identity)| all || wanted.contains(identity))
            .filter(|(_, identity)| {
                cache
                    .attempts
                    .get(identity)
                    .is_none_or(|tried| now.saturating_duration_since(*tried) >= CACHE_FOR)
            })
            .map(|(drive, identity)| (identity.clone(), drive.number))
            .collect()
    });
    for (identity, number) in due {
        let result = query_temperature(number);
        with_cache(|cache| {
            cache.attempts.insert(identity.clone(), now);
            if let Ok(celsius) = result {
                cache.readings.insert(identity, (now, celsius));
            }
        });
    }
}

pub(crate) fn read(identity: &str) -> Result<SensorReading> {
    sampler::want_drive(identity);
    let cached = with_cache(|cache| cache.readings.get(identity).copied());
    let (value, observed_at) = serve(cached, Instant::now())?;
    Ok(SensorReading { value, observed_at })
}

/// Saved calibrations know a drive by its model alone, so what tells equal
/// models apart goes into the device name.
fn shown_name(drive: &Drive, letters: &[(char, u32)]) -> SensorName {
    let kind = if drive.bus == Bus::Nvme {
        "NVMe Storage Device"
    } else {
        "SATA Storage Device"
    };
    SensorName {
        device_name: format!("{}, {kind}", disk_title(drive.number, letters)),
        sensor_name: drive.model.clone(),
    }
}

/// Every physical drive's device name and the title shown for it.
pub(crate) fn titled_drives() -> Vec<(String, String)> {
    let letters = drive_letters();
    drive_numbers()
        .into_iter()
        .map(|number| {
            let title = disk_title(number, &letters);
            let title = match describe(number) {
                Some(drive) => format!("{title}, {}", drive.model),
                None => title,
            };
            (drive_name(number), title)
        })
        .collect()
}

/// Lists the drives that have reported a temperature. Asking keeps the
/// sampler going, so a list requested again a moment later is current.
pub(crate) fn listed() -> Vec<SensorInfo> {
    sampler::want_all_drives();
    let now = Instant::now();
    let letters = drive_letters();
    with_cache(|cache| {
        cache
            .drives
            .iter()
            .filter_map(|(drive, identity)| {
                let reading = cache.readings.get(identity).copied()?;
                let name = hwmon_name(drive.bus)?;
                Some(SensorInfo {
                    source: SensorSource::Hwmon {
                        name: name.into(),
                        label: "temp1".into(),
                        device_path: identity.clone(),
                    },
                    sensor_name: Some(shown_name(drive, &letters)),
                    display_name: None,
                    divider: 1,
                    unit: Unit::C,
                    current_value: serve(Some(reading), now).ok().map(|(celsius, _)| celsius),
                })
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(number: u32, model: &str, bus: Bus, seek_penalty: bool) -> Drive {
        Drive {
            number,
            model: model.into(),
            bus,
            seek_penalty,
        }
    }

    #[test]
    fn equal_models_are_told_apart_without_changing_the_sensor_name() {
        let letters = [('C', 0), ('D', 2), ('E', 2)];
        let model = "Samsung SSD 990 EVO Plus 2TB";
        let first = shown_name(&drive(0, model, Bus::Nvme, false), &letters);
        let second = shown_name(&drive(2, model, Bus::Nvme, false), &letters);
        let third = shown_name(&drive(5, model, Bus::Sata, false), &letters);
        assert_eq!(first.device_name, "Disk 0 (C:), NVMe Storage Device");
        assert_eq!(second.device_name, "Disk 2 (D:, E:), NVMe Storage Device");
        assert_eq!(third.device_name, "Disk 5, SATA Storage Device");
        for name in [first, second, third] {
            assert_eq!(name.sensor_name, model);
        }
    }

    #[test]
    fn every_listed_drive_gets_a_title_with_its_number() {
        let titled = titled_drives();
        assert!(!titled.is_empty());
        for (device, title) in titled {
            let number = device.strip_prefix("PhysicalDrive").unwrap();
            assert!(title.starts_with(&format!("Disk {number}")), "{title}");
        }
    }

    #[test]
    fn identities_number_same_models_and_skip_hard_disks() {
        let drives = [
            drive(0, "Samsung SSD 990 EVO Plus 2TB", Bus::Nvme, false),
            drive(1, "WDC WD40EZRZ", Bus::Sata, true),
            drive(2, "Samsung SSD 990 EVO Plus 2TB", Bus::Nvme, false),
            drive(3, "Generic USB", Bus::Other, false),
        ];
        assert_eq!(
            identities(&drives),
            vec![
                Some("Samsung SSD 990 EVO Plus 2TB#1".to_string()),
                None,
                Some("Samsung SSD 990 EVO Plus 2TB#2".to_string()),
                None,
            ]
        );
    }

    fn descriptor(entries: &[i16]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(1u32.to_le_bytes());
        bytes.extend((24 + 16 * entries.len() as u32).to_le_bytes());
        bytes.extend(85i16.to_le_bytes());
        bytes.extend(80i16.to_le_bytes());
        bytes.extend((entries.len() as u16).to_le_bytes());
        bytes.extend([0u8; 10]);
        for (index, celsius) in entries.iter().enumerate() {
            bytes.extend((index as u16).to_le_bytes());
            bytes.extend(celsius.to_le_bytes());
            bytes.extend([0u8; 12]);
        }
        bytes
    }

    #[test]
    fn takes_the_first_reported_temperature() {
        assert_eq!(parse_temperature(&descriptor(&[41, 55])), Some(41.0));
    }

    #[test]
    fn rejects_empty_short_and_implausible_descriptors() {
        assert_eq!(parse_temperature(&descriptor(&[])), None);
        assert_eq!(parse_temperature(&descriptor(&[41])[..30]), None);
        assert_eq!(parse_temperature(&descriptor(&[0])), None);
        assert_eq!(parse_temperature(&descriptor(&[-5])), None);
    }

    #[test]
    fn a_cached_reading_keeps_its_time_and_ages_out() {
        let taken = Instant::now();
        let reading = Some((taken, 41.0));
        assert_eq!(
            serve(reading, taken + Duration::from_millis(2900)).unwrap(),
            (41.0, taken)
        );
        assert!(serve(reading, taken + Duration::from_secs(3)).is_err());
        assert!(serve(None, taken).is_err());
    }

    #[test]
    fn a_sata_drive_that_does_not_say_is_treated_as_a_hard_disk() {
        assert!(may_spin_up(Bus::Sata, None));
        assert!(may_spin_up(Bus::Sata, Some(true)));
        assert!(!may_spin_up(Bus::Sata, Some(false)));
        assert!(!may_spin_up(Bus::Nvme, None));
        assert!(may_spin_up(Bus::Nvme, Some(true)));
    }

    #[test]
    fn bus_names_match_linux() {
        assert_eq!(hwmon_name(Bus::Nvme), Some("nvme"));
        assert_eq!(hwmon_name(Bus::Sata), Some("drivetemp"));
        assert_eq!(hwmon_name(Bus::Other), None);
    }

    fn device(vendor: &str, product: &str, bus: i32) -> Vec<u8> {
        let mut bytes = vec![0u8; 40];
        let place = |at: usize, text: &str, bytes: &mut Vec<u8>| {
            if text.is_empty() {
                return;
            }
            let offset = bytes.len() as u32;
            bytes[at..at + 4].copy_from_slice(&offset.to_le_bytes());
            bytes.extend(text.as_bytes());
            bytes.push(0);
        };
        place(12, vendor, &mut bytes);
        place(16, product, &mut bytes);
        bytes[28..32].copy_from_slice(&bus.to_le_bytes());
        bytes
    }

    #[test]
    fn the_model_joins_vendor_and_product_and_the_bus_is_classed() {
        assert_eq!(
            parse_device(&device("", "Samsung SSD 990 EVO Plus 2TB  ", 17)),
            Some(("Samsung SSD 990 EVO Plus 2TB".into(), Bus::Nvme))
        );
        assert_eq!(
            parse_device(&device("ATA     ", "CT1000MX500SSD1", 11)),
            Some(("ATA CT1000MX500SSD1".into(), Bus::Sata))
        );
        assert_eq!(
            parse_device(&device("Generic", "Flash Disk", 7)).unwrap().1,
            Bus::Other
        );
        assert_eq!(parse_device(&device("", "", 17)), None);
        assert_eq!(parse_device(&[0u8; 10]), None);
    }
}
