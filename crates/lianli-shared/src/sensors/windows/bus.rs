//! The system-wide mutexes hardware monitors hold around shared bus access.

use anyhow::{Context, Result};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

pub(crate) const RETRY_PAUSE: Duration = Duration::from_millis(20);

const PCI: &str = "Global\\Access_PCI";
const PCI_WAIT_MS: u32 = 50;
const ISA: &str = "Global\\Access_ISABUS.HTP.Method";
const ISA_WAIT_MS: u32 = 100;
// A monitor that cannot open the mutex reads without locking, so every
// account may wait on and release it. Only SYSTEM and administrators, which
// is what monitors run as, may change it.
const OPEN_TO_ALL: &str = "D:(A;;0x100001;;;WD)(A;;GA;;;SY)(A;;GA;;;BA)";

/// Another program held the bus for the whole wait.
#[derive(Debug)]
pub(crate) struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The bus is busy")
    }
}

impl std::error::Error for Busy {}

pub(crate) trait BusLock {
    fn locked<T>(&self, operation: impl FnOnce() -> T) -> Result<T>;
}

pub(crate) struct NamedBus {
    handle: HANDLE,
    wait_ms: u32,
}

// The handle is only used by the thread that holds the owning reader's lock.
unsafe impl Send for NamedBus {}

impl NamedBus {
    pub(crate) fn pci() -> Result<Self> {
        Self::open(PCI, PCI_WAIT_MS)
    }

    pub(crate) fn isa() -> Result<Self> {
        Self::open(ISA, ISA_WAIT_MS)
    }

    /// Opens the mutex when another monitor created it first.
    fn open(name: &str, wait_ms: u32) -> Result<Self> {
        let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // Both strings are NUL-terminated and the descriptor is freed below.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(OPEN_TO_ALL).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(std::io::Error::last_os_error()).context("Describing the bus mutex access");
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = unsafe { CreateMutexW(&attributes, 0, wide(name).as_ptr()) };
        let failure = std::io::Error::last_os_error();
        unsafe { LocalFree(descriptor) };
        if handle.is_null() {
            return Err(failure).with_context(|| format!("Opening the bus mutex {name}"));
        }
        Ok(Self { handle, wait_ms })
    }
}

impl BusLock for NamedBus {
    fn locked<T>(&self, operation: impl FnOnce() -> T) -> Result<T> {
        // An abandoned mutex is still acquired by this thread.
        let waited = unsafe { WaitForSingleObject(self.handle, self.wait_ms) };
        if waited != WAIT_OBJECT_0 && waited != WAIT_ABANDONED {
            return Err(Busy.into());
        }
        let result = operation();
        unsafe { ReleaseMutex(self.handle) };
        Ok(result)
    }
}

impl Drop for NamedBus {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

/// Runs `attempt` again after one `pause` when the bus was busy. Any other
/// failure is returned at once, so a missing driver costs no pause.
pub(crate) fn with_retry<T>(
    mut attempt: impl FnMut() -> Result<T>,
    pause: impl FnOnce(),
) -> Result<T> {
    match attempt() {
        Err(error) if error.downcast_ref::<Busy>().is_some() => {
            pause();
            attempt()
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_runs_a_second_attempt_after_one_pause() {
        let mut calls = 0;
        let mut pauses = 0;
        let result = with_retry(
            || {
                calls += 1;
                if calls == 1 {
                    Err(Busy.into())
                } else {
                    Ok(7)
                }
            },
            || pauses += 1,
        );
        assert_eq!(result.unwrap(), 7);
        assert_eq!((calls, pauses), (2, 1));
    }

    #[test]
    fn retry_gives_up_after_the_second_failure() {
        let mut calls = 0;
        let result: Result<()> = with_retry(
            || {
                calls += 1;
                Err(Busy.into())
            },
            || {},
        );
        assert!(result.is_err());
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_success_does_not_pause() {
        let mut pauses = 0;
        assert_eq!(with_retry(|| Ok(1), || pauses += 1).unwrap(), 1);
        assert_eq!(pauses, 0);
    }

    #[test]
    fn a_failure_that_is_not_a_busy_bus_is_not_retried() {
        let mut calls = 0;
        let mut pauses = 0;
        let result: Result<()> = with_retry(
            || {
                calls += 1;
                anyhow::bail!("driver missing")
            },
            || pauses += 1,
        );
        assert!(result.is_err());
        assert_eq!((calls, pauses), (1, 0));
    }

    #[test]
    fn a_named_bus_can_be_taken_twice_in_a_row() {
        let bus = NamedBus::open("Local\\lianli-test-bus", 10).unwrap();
        assert_eq!(bus.locked(|| 1).unwrap(), 1);
        assert_eq!(bus.locked(|| 2).unwrap(), 2);
    }
}
