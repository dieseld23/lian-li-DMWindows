//! Client for the PawnIO kernel driver's device control interface.
//!
//! The driver runs signed modules that expose `ioctl_*` functions. One module
//! is loaded per open handle and is unloaded when the handle closes. Only
//! SYSTEM and administrators may open the device.

use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::System::IO::DeviceIoControl;

const DEVICE_PATH: &str = r"\\?\GLOBALROOT\Device\PawnIO";
const DEVICE_TYPE: u32 = 41394;
const LOAD_BINARY: u32 = control_code(0x821);
const EXECUTE_FUNCTION: u32 = control_code(0x841);
const NAME_BYTES: usize = 32;
const FILE_SHARE_READ_WRITE: u32 = 3;

/// A buffered control code that needs no particular access right.
const fn control_code(function: u32) -> u32 {
    (DEVICE_TYPE << 16) | (function << 2)
}

/// The request is the function name in a zero-padded 32-byte field followed
/// by the 64-bit arguments.
fn encode_request(name: &str, arguments: &[u64]) -> io::Result<Vec<u8>> {
    if name.len() >= NAME_BYTES || !name.is_ascii() || name.contains('\0') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut request = vec![0u8; NAME_BYTES + arguments.len() * 8];
    request[..name.len()].copy_from_slice(name.as_bytes());
    let (cells, _) = request[NAME_BYTES..].as_chunks_mut::<8>();
    for (cell, argument) in cells.iter_mut().zip(arguments) {
        cell.copy_from_slice(&argument.to_le_bytes());
    }
    Ok(request)
}

pub(super) struct Module(File);

impl Module {
    pub(super) fn load(blob: &[u8]) -> io::Result<Self> {
        let device = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ_WRITE)
            .open(DEVICE_PATH)?;
        control(&device, LOAD_BINARY, blob, &mut [])?;
        Ok(Self(device))
    }

    /// Modules require the exact argument and result counts of each function.
    pub(super) fn execute<const N: usize>(
        &self,
        name: &str,
        arguments: &[u64],
    ) -> io::Result<[u64; N]> {
        let request = encode_request(name, arguments)?;
        let mut results = [0u64; N];
        let returned = control(&self.0, EXECUTE_FUNCTION, &request, &mut results)?;
        if returned != std::mem::size_of_val(&results) {
            return Err(io::Error::other("PawnIO returned a short result"));
        }
        Ok(results)
    }
}

fn control(device: &File, code: u32, input: &[u8], output: &mut [u64]) -> io::Result<usize> {
    let input_bytes = u32::try_from(input.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let output_bytes =
        u32::try_from(std::mem::size_of_val(output)).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut returned = 0u32;
    // The handle is synchronous and both buffers outlive the call.
    let succeeded = unsafe {
        DeviceIoControl(
            device.as_raw_handle(),
            code,
            input.as_ptr().cast(),
            input_bytes,
            output.as_mut_ptr().cast(),
            output_bytes,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(returned as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_codes_match_the_driver_header() {
        assert_eq!(LOAD_BINARY, 0xA1B2_2084);
        assert_eq!(EXECUTE_FUNCTION, 0xA1B2_2104);
    }

    #[test]
    fn requests_carry_a_padded_name_then_little_endian_arguments() {
        let request = encode_request("ioctl_read_smn", &[0x0005_9800]).unwrap();
        assert_eq!(request.len(), 40);
        assert_eq!(&request[..14], b"ioctl_read_smn");
        assert!(request[14..32].iter().all(|&byte| byte == 0));
        assert_eq!(&request[32..], &[0x00, 0x98, 0x05, 0, 0, 0, 0, 0]);
        assert_eq!(encode_request("ioctl_x", &[]).unwrap().len(), 32);
    }

    #[test]
    fn names_that_would_lose_their_terminator_are_rejected() {
        assert!(encode_request(&"a".repeat(31), &[]).is_ok());
        assert!(encode_request(&"a".repeat(32), &[]).is_err());
        assert!(encode_request("ioctl_\0x", &[]).is_err());
        assert!(encode_request("ioctl_é", &[]).is_err());
    }
}
