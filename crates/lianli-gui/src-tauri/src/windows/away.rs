//! Whether someone uses the PC, how busy it is, and keeping it awake.

use std::marker::PhantomData;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

/// Seconds since the mouse or the keyboard was last used.
pub fn unused_seconds() -> Option<f64> {
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let now = unsafe {
        if !GetLastInputInfo(&mut last).as_bool() {
            return None;
        }
        GetTickCount()
    };
    // The count starts over every 49 days.
    Some(f64::from(now.wrapping_sub(last.dwTime)) / 1000.0)
}

/// Total and idle time of all processors together since the PC started.
pub fn cpu_times() -> Option<(u64, u64)> {
    let cores = lianli_shared::platform::processor_times();
    let sum = |(total, idle): (u64, u64), core: &(u64, u64)| (total + core.0, idle + core.1);
    (!cores.is_empty()).then(|| cores.iter().fold((0, 0), sum))
}

/// Keeps the PC from going to sleep by itself for as long as it lives.
/// Windows counts it for the thread that holds it, so it must not move.
pub struct Awake(PhantomData<*const ()>);

impl Awake {
    pub fn hold() -> Self {
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        Self(PhantomData)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}
