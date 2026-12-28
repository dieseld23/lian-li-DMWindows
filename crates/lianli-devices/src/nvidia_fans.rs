//! The fans of an NVIDIA graphics card, through the library its driver
//! brings. Setting a speed takes the card's own control away until it is
//! given back, so whoever sets one must give it back.

use anyhow::{bail, Context, Result};
use libloading::os::windows::{Library, Symbol, LOAD_LIBRARY_SEARCH_SYSTEM32};
use std::ffi::c_void;

type Device = *mut c_void;
type Code = i32;

/// The card follows its own temperature.
const POLICY_AUTOMATIC: u32 = 0;

#[repr(C)]
struct FanSpeedInfo {
    version: u32,
    fan: u32,
    speed: u32,
}

const FAN_SPEED_INFO_V1: u32 = std::mem::size_of::<FanSpeedInfo>() as u32 | (1 << 24);

pub struct NvidiaFans {
    library: Library,
    device: Device,
    fans: u32,
    slowest_percent: u8,
}

// SAFETY: NVML may be called from any thread, and a device handle belongs to
// the process, not to the thread that asked for it.
unsafe impl Send for NvidiaFans {}

fn checked(code: Code, what: &str) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        bail!("{what} failed with NVML code {code}")
    }
}

impl NvidiaFans {
    /// The fans of the only card there is. More than one card is refused,
    /// since it would not be known which of them is meant, and so is one that
    /// something else controls.
    pub fn open() -> Result<Self> {
        let card = Self::open_as_it_is()?;
        if !card.automatic()? {
            bail!("another program controls the card's fans");
        }
        Ok(card)
    }

    /// As [`Self::open`], also where its fans are set by hand.
    pub fn open_as_it_is() -> Result<Self> {
        // SAFETY: loads the driver's own library from the system folder only.
        let library = unsafe {
            Library::load_with_flags("nvml.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)
                .context("the NVIDIA driver's library could not be loaded")?
        };
        let mut card = Self {
            library,
            device: std::ptr::null_mut(),
            fans: 0,
            slowest_percent: 100,
        };
        // SAFETY: each signature is the one nvml.h gives for that name, and
        // every pointer is to a live variable of the right type.
        unsafe {
            let init: Symbol<unsafe extern "C" fn() -> Code> = card.call(b"nvmlInit_v2")?;
            checked(init(), "starting NVML")?;
            let mut cards = 0;
            let count: Symbol<unsafe extern "C" fn(*mut u32) -> Code> =
                card.call(b"nvmlDeviceGetCount_v2")?;
            checked(count(&mut cards), "counting the cards")?;
            if cards != 1 {
                bail!("{cards} NVIDIA cards found; only one is supported");
            }
            let handle: Symbol<unsafe extern "C" fn(u32, *mut Device) -> Code> =
                card.call(b"nvmlDeviceGetHandleByIndex_v2")?;
            checked(handle(0, &mut card.device), "opening the card")?;
            let fans: Symbol<unsafe extern "C" fn(Device, *mut u32) -> Code> =
                card.call(b"nvmlDeviceGetNumFans")?;
            checked(fans(card.device, &mut card.fans), "counting its fans")?;
            let (mut least, mut most) = (0, 0);
            let range: Symbol<unsafe extern "C" fn(Device, *mut u32, *mut u32) -> Code> =
                card.call(b"nvmlDeviceGetMinMaxFanSpeed")?;
            checked(
                range(card.device, &mut least, &mut most),
                "reading its range",
            )?;
            if card.fans == 0 || least == 0 || least >= 100 || most != 100 {
                bail!(
                    "fans {}, range {least} to {most}: not a card to set",
                    card.fans
                );
            }
            card.slowest_percent = least as u8;
            // A card that could not be given back must never be taken.
            for name in [
                &b"nvmlDeviceSetFanControlPolicy"[..],
                b"nvmlDeviceSetDefaultFanSpeed_v2",
                b"nvmlDeviceGetFanControlPolicy_v2",
                b"nvmlDeviceSetFanSpeed_v2",
            ] {
                card.call::<unsafe extern "C" fn() -> Code>(name)?;
            }
        }
        Ok(card)
    }

    unsafe fn call<T>(&self, name: &[u8]) -> Result<Symbol<T>> {
        self.library
            .get(name)
            .with_context(|| format!("no {}", String::from_utf8_lossy(name)))
    }

    /// The slowest speed the driver lets anyone set.
    pub fn slowest_percent(&self) -> u8 {
        self.slowest_percent
    }

    pub fn set(&mut self, percent: u8) -> Result<()> {
        let percent = u32::from(percent.clamp(self.slowest_percent, 100));
        // SAFETY: as in `open`.
        unsafe {
            let set: Symbol<unsafe extern "C" fn(Device, u32, u32) -> Code> =
                self.call(b"nvmlDeviceSetFanSpeed_v2")?;
            for fan in 0..self.fans {
                checked(set(self.device, fan, percent), "setting a fan")?;
            }
        }
        Ok(())
    }

    /// Lets the card control its fans again. Tries every way for every fan
    /// before it reports what failed, and believes only what it reads back.
    pub fn give_back(&mut self) -> Result<()> {
        // SAFETY: as in `open`.
        unsafe {
            let policy: Symbol<unsafe extern "C" fn(Device, u32, u32) -> Code> =
                self.call(b"nvmlDeviceSetFanControlPolicy")?;
            let default: Symbol<unsafe extern "C" fn(Device, u32) -> Code> =
                self.call(b"nvmlDeviceSetDefaultFanSpeed_v2")?;
            for fan in 0..self.fans {
                let reset = default(self.device, fan);
                let automatic = policy(self.device, fan, POLICY_AUTOMATIC);
                tracing::debug!("Graphics card fan {fan} given back: {reset}, {automatic}");
            }
        }
        if self.automatic()? {
            Ok(())
        } else {
            bail!("the card's fans are still set by hand")
        }
    }

    pub fn automatic(&self) -> Result<bool> {
        // SAFETY: as in `open`.
        unsafe {
            let read: Symbol<unsafe extern "C" fn(Device, u32, *mut u32) -> Code> =
                self.call(b"nvmlDeviceGetFanControlPolicy_v2")?;
            for fan in 0..self.fans {
                let mut policy = u32::MAX;
                checked(read(self.device, fan, &mut policy), "reading the control")?;
                if policy != POLICY_AUTOMATIC {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// The mean speed of its fans.
    pub fn rpm(&self) -> Option<u16> {
        let mut sum = 0;
        // SAFETY: as in `open`; the struct says its own version.
        unsafe {
            let read: Symbol<unsafe extern "C" fn(Device, *mut FanSpeedInfo) -> Code> =
                self.call(b"nvmlDeviceGetFanSpeedRPM").ok()?;
            for fan in 0..self.fans {
                let mut info = FanSpeedInfo {
                    version: FAN_SPEED_INFO_V1,
                    fan,
                    speed: 0,
                };
                checked(read(self.device, &mut info), "reading a speed").ok()?;
                sum += info.speed;
            }
        }
        u16::try_from(sum / self.fans.max(1)).ok()
    }
}

impl Drop for NvidiaFans {
    fn drop(&mut self) {
        // SAFETY: as in `open_as_it_is`. The library counts its users, so
        // this ends only the use begun there.
        unsafe {
            if let Ok(shutdown) = self.call::<unsafe extern "C" fn() -> Code>(b"nvmlShutdown") {
                shutdown();
            }
        }
    }
}
