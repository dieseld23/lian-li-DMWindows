//! AMD Zen control temperature, read from the SMU thermal register through
//! PawnIO's `AMDFamily17` module (families 17h to 1Ah).

use super::pawnio::Module;
use anyhow::{bail, ensure, Context, Result};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

static AMD_FAMILY_17: &[u8] = include_bytes!("../../../vendor/pawnio/AMDFamily17.bin");

const THM_TCON_CUR_TMP: u64 = 0x0005_9800;
const RANGE_SEL: u32 = 1 << 19;
const TJ_SEL: u32 = 0b11 << 16;
const RANGE_OFFSET_C: f32 = 49.0;

const REUSE_FOR: Duration = Duration::from_millis(250);
const RETRY_AFTER: Duration = Duration::from_secs(10);
const PCI_WAIT_MS: u32 = 50;

/// Matches the Linux k10temp driver: an eighth of a degree per step, lowered
/// by 49 °C when either range flag is set.
fn decode_tctl(register: u32) -> f32 {
    let celsius = (register >> 21) as f32 * 0.125;
    if register & RANGE_SEL != 0 || register & TJ_SEL == TJ_SEL {
        celsius - RANGE_OFFSET_C
    } else {
        celsius
    }
}

fn validate(register: u32) -> Result<f32> {
    ensure!(
        register != 0 && register != u32::MAX,
        "CPU thermal register is unreadable"
    );
    let celsius = decode_tctl(register);
    ensure!(
        (-40.0..=150.0).contains(&celsius),
        "CPU temperature {celsius} °C is implausible"
    );
    Ok(celsius)
}

/// The system-wide mutex that hardware monitors hold around PCI configuration
/// access. The register read is an index write then a data read, so another
/// tool interleaving its own pair would corrupt it.
struct PciBus(HANDLE);

// The handle is only ever used under the reader's lock.
unsafe impl Send for PciBus {}

impl PciBus {
    fn open() -> Result<Self> {
        let name: Vec<u16> = "Global\\Access_PCI\0".encode_utf16().collect();
        // Opens the existing mutex when another monitor created it first.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error()).context("Opening the PCI bus mutex");
        }
        Ok(Self(handle))
    }

    fn locked<T>(&self, operation: impl FnOnce() -> T) -> Result<T> {
        // An abandoned mutex is still acquired by this thread.
        let waited = unsafe { WaitForSingleObject(self.0, PCI_WAIT_MS) };
        ensure!(
            waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED,
            "The PCI bus is busy"
        );
        let result = operation();
        unsafe { ReleaseMutex(self.0) };
        Ok(result)
    }
}

impl Drop for PciBus {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

struct Session {
    module: Module,
    bus: PciBus,
}

impl Session {
    fn open() -> Result<Self> {
        let module = Module::load(AMD_FAMILY_17).context(
            "Loading the PawnIO CPU module (PawnIO must be installed, the CPU must be AMD Zen, and the daemon needs administrator rights)",
        )?;
        Ok(Self {
            module,
            bus: PciBus::open()?,
        })
    }

    fn read(&self) -> Result<f32> {
        let [register] = self
            .bus
            .locked(|| {
                self.module
                    .execute::<1>("ioctl_read_smn", &[THM_TCON_CUR_TMP])
            })?
            .context("Reading the CPU thermal register")?;
        validate(register as u32)
    }
}

#[derive(Default)]
struct Reader {
    session: Option<Session>,
    last: Option<(Instant, f32)>,
    unavailable: Option<(Instant, String)>,
}

static READER: Mutex<Reader> = Mutex::new(Reader {
    session: None,
    last: None,
    unavailable: None,
});

/// Control temperature in °C. Readers within a quarter second share one
/// sample, and a missing driver is retried every ten seconds.
pub(crate) fn tctl() -> Result<f32> {
    let mut reader = READER.lock().unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    if let Some((at, celsius)) = reader.last {
        if now.saturating_duration_since(at) < REUSE_FOR {
            return Ok(celsius);
        }
    }
    if let Some((at, reason)) = &reader.unavailable {
        if now.saturating_duration_since(*at) < RETRY_AFTER {
            bail!("{reason}");
        }
    }
    if reader.session.is_none() {
        match Session::open() {
            Ok(session) => reader.session = Some(session),
            Err(error) => {
                let reason = format!("{error:#}");
                reader.unavailable = Some((now, reason.clone()));
                bail!("{reason}");
            }
        }
    }
    reader.unavailable = None;
    match reader.session.as_ref().unwrap().read() {
        Ok(celsius) => {
            reader.last = Some((now, celsius));
            Ok(celsius)
        }
        Err(error) => {
            reader.last = None;
            // A busy bus is transient; anything else may be a stale session.
            if error.downcast_ref::<std::io::Error>().is_some() {
                reader.session = None;
                reader.unavailable = Some((now, format!("{error:#}")));
            }
            Err(error)
        }
    }
}

/// `None` when the temperature cannot be read on this machine. `Some(None)`
/// when it can but another monitor held the bus for this attempt, so the
/// sensor stays listed through a momentary miss.
pub(crate) fn probe() -> Option<Option<f32>> {
    match tctl() {
        Ok(celsius) => Some(Some(celsius)),
        Err(_) => READER
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .session
            .is_some()
            .then_some(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register(steps: u32, flags: u32) -> u32 {
        (steps << 21) | flags
    }

    #[test]
    fn tctl_is_an_eighth_of_a_degree_per_step() {
        assert_eq!(decode_tctl(register(416, 0)), 52.0);
        assert_eq!(decode_tctl(register(417, 0)), 52.125);
        assert_eq!(
            decode_tctl(register(416, 0x1F_FFFF & !RANGE_SEL & !TJ_SEL)),
            52.0
        );
    }

    #[test]
    fn either_range_flag_lowers_the_reading_by_49_degrees() {
        assert_eq!(decode_tctl(register(800, RANGE_SEL)), 51.0);
        assert_eq!(decode_tctl(register(800, TJ_SEL)), 51.0);
        assert_eq!(decode_tctl(register(800, RANGE_SEL | TJ_SEL)), 51.0);
        assert_eq!(decode_tctl(register(800, 1 << 16)), 100.0);
        assert_eq!(decode_tctl(register(800, 1 << 17)), 100.0);
    }

    #[test]
    fn unreadable_or_implausible_registers_are_never_published() {
        assert!(validate(0).is_err());
        assert!(validate(u32::MAX).is_err());
        assert!(validate(register(2047, 0)).is_err());
        assert!(validate(register(8, RANGE_SEL)).is_err());
        assert_eq!(validate(register(416, 0)).unwrap(), 52.0);
    }
}
