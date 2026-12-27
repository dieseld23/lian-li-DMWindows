//! Network and disk byte counters from the Windows interface table and the
//! per-drive performance counters.

use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::System::Ioctl::{
    DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, IOCTL_STORAGE_GET_DEVICE_NUMBER,
    STORAGE_DEVICE_NUMBER,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

const HARDWARE_INTERFACE: u8 = 1;
pub(crate) const MAX_DRIVES: u32 = 32;
const FILE_SHARE_READ_WRITE: u32 = 3;

pub(crate) struct Interface {
    pub alias: String,
    pub up: bool,
    pub received: u64,
    pub sent: u64,
}

/// Physical network adapters, without loopback, filter and virtual entries.
pub(crate) fn interfaces() -> Vec<Interface> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // The call allocates the table, which is released below.
    if unsafe { GetIfTable2(&mut table) } != 0 || table.is_null() {
        return Vec::new();
    }
    // `Table` is declared with one row but holds `NumEntries` rows.
    let rows = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).Table).cast::<MIB_IF_ROW2>(),
            (*table).NumEntries as usize,
        )
    };
    let mut interfaces: Vec<Interface> = rows
        .iter()
        .filter(|row| {
            row.Type != IF_TYPE_SOFTWARE_LOOPBACK
                && row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE != 0
        })
        .map(|row| {
            let length = row.Alias.iter().position(|&unit| unit == 0);
            Interface {
                alias: String::from_utf16_lossy(&row.Alias[..length.unwrap_or(row.Alias.len())]),
                up: row.OperStatus == IfOperStatusUp,
                received: row.InOctets,
                sent: row.OutOctets,
            }
        })
        .filter(|interface| !interface.alias.is_empty())
        .collect();
    // `rows` is not used past this point.
    unsafe { FreeMibTable(table.cast()) };
    interfaces.sort_by(|a, b| a.alias.cmp(&b.alias));
    interfaces.dedup_by(|a, b| a.alias == b.alias);
    interfaces
}

/// The connected adapter that has carried the most traffic.
pub(crate) fn busiest_interface() -> Option<String> {
    interfaces()
        .into_iter()
        .filter(|interface| interface.up)
        .max_by_key(|interface| interface.received.saturating_add(interface.sent))
        .map(|interface| interface.alias)
}

pub(crate) fn open_device(name: &str) -> std::io::Result<File> {
    // No access rights are needed to query counters, properties or the device number.
    std::fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ_WRITE)
        .open(format!(r"\\.\{name}"))
}

fn query<T: Default>(device: &File, control: u32) -> std::io::Result<T> {
    let mut output = T::default();
    let mut returned = 0u32;
    // `output` is a plain C structure sized for this control code.
    let succeeded = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            control,
            std::ptr::null(),
            0,
            std::ptr::from_mut(&mut output).cast(),
            std::mem::size_of::<T>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if succeeded == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(output)
}

pub(crate) fn drive_name(number: u32) -> String {
    format!("PhysicalDrive{number}")
}

fn is_drive_name(name: &str) -> bool {
    name.strip_prefix("PhysicalDrive")
        .is_some_and(|number| number.parse::<u32>().is_ok_and(|n| n < MAX_DRIVES))
}

/// Cumulative (bytes read, bytes written) for a `PhysicalDriveN` name.
pub(crate) fn drive_counters(name: &str) -> std::io::Result<(u64, u64)> {
    if !is_drive_name(name) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let counters: DISK_PERFORMANCE = query(&open_device(name)?, IOCTL_DISK_PERFORMANCE)?;
    Ok((
        counters.BytesRead.max(0) as u64,
        counters.BytesWritten.max(0) as u64,
    ))
}

pub(crate) fn drives() -> Vec<String> {
    (0..MAX_DRIVES)
        .map(drive_name)
        .filter(|name| drive_counters(name).is_ok())
        .collect()
}

/// The physical drive that holds the Windows volume.
pub(crate) fn system_drive() -> Option<String> {
    let volume = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let valid = volume.len() == 2 && volume.ends_with(':');
    if !valid || !volume.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    let number: STORAGE_DEVICE_NUMBER =
        query(&open_device(&volume).ok()?, IOCTL_STORAGE_GET_DEVICE_NUMBER).ok()?;
    Some(drive_name(number.DeviceNumber))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_physical_drive_names_reach_the_device_namespace() {
        assert!(is_drive_name("PhysicalDrive0"));
        assert!(is_drive_name("PhysicalDrive31"));
        for name in [
            "PhysicalDrive32",
            "PhysicalDrive",
            "C:",
            r"PhysicalDrive0\x",
            "",
        ] {
            assert!(!is_drive_name(name), "{name}");
            assert!(drive_counters(name).is_err(), "{name}");
        }
    }

    #[test]
    fn the_system_drive_is_listed_and_reports_counters() {
        let system = system_drive().expect("system drive");
        assert!(drives().contains(&system));
        let (read, _written) = drive_counters(&system).unwrap();
        assert!(read > 0);
    }

    #[test]
    fn interfaces_have_unique_names() {
        let interfaces = interfaces();
        let mut names: Vec<_> = interfaces.iter().map(|i| i.alias.as_str()).collect();
        names.dedup();
        assert_eq!(names.len(), interfaces.len());
        if let Some(busiest) = busiest_interface() {
            assert!(interfaces.iter().any(|i| i.alias == busiest && i.up));
        }
    }
}
