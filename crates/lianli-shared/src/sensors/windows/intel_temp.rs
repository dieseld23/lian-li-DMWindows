//! Intel CPU package temperature, read from two model-specific registers
//! through PawnIO's `IntelMSR` module. Only the module's read function is
//! used.

use super::pawnio::Module;
use anyhow::{bail, Context, Result};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static INTEL_MSR: &[u8] = include_bytes!("../../../vendor/pawnio/IntelMSR.bin");

const PACKAGE_THERM_STATUS: u64 = 0x1B1;
const TEMPERATURE_TARGET: u64 = 0x1A2;
const READING_VALID: u64 = 1 << 31;
const DEFAULT_TJMAX: u64 = 100;

const REUSE_FOR: Duration = Duration::from_millis(250);
const RETRY_AFTER: Duration = Duration::from_secs(10);

pub(crate) fn is_intel() -> bool {
    let leaf = std::arch::x86_64::__cpuid(0);
    [leaf.ebx, leaf.edx, leaf.ecx] == [0x756E_6547, 0x4965_6E69, 0x6C65_746E]
}

/// Matches the Linux coretemp driver: the status register holds how far the
/// package is below its limit, and the target register holds that limit.
pub(crate) fn decode_package(status: u64, target: Option<u64>) -> Option<f32> {
    if status & READING_VALID == 0 {
        return None;
    }
    let tjmax = target
        .map(|target| (target >> 16) & 0xFF)
        .filter(|tjmax| *tjmax != 0)
        .unwrap_or(DEFAULT_TJMAX);
    let below = (status >> 16) & 0x7F;
    let celsius = tjmax as f32 - below as f32;
    (1.0..=125.0).contains(&celsius).then_some(celsius)
}

struct Session {
    module: Module,
    target: Option<u64>,
}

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

fn read_msr(module: &Module, register: u64) -> std::io::Result<u64> {
    module
        .execute::<1>("ioctl_read_msr", &[register])
        .map(|[value]| value)
}

fn open() -> Result<Session> {
    let module = Module::load(INTEL_MSR).context(
        "Loading the PawnIO Intel module (PawnIO must be installed and the daemon needs administrator rights)",
    )?;
    Ok(Session {
        module,
        target: None,
    })
}

/// Opens the driver session when there is none. A missing driver is retried
/// every ten seconds.
fn ensure_session(reader: &mut Reader, now: Instant) -> Result<()> {
    if let Some((at, reason)) = &reader.unavailable {
        if now.saturating_duration_since(*at) < RETRY_AFTER {
            bail!("{reason}");
        }
    }
    if reader.session.is_none() {
        match open() {
            Ok(session) => reader.session = Some(session),
            Err(error) => {
                let reason = format!("{error:#}");
                reader.unavailable = Some((now, reason.clone()));
                bail!("{reason}");
            }
        }
    }
    reader.unavailable = None;
    Ok(())
}

/// One of the model-specific registers the module lets through.
pub(crate) fn read_register(register: u64) -> Result<u64> {
    let mut reader = READER.lock().unwrap_or_else(|error| error.into_inner());
    ensure_session(&mut reader, Instant::now())?;
    let session = reader.session.as_ref().unwrap();
    read_msr(&session.module, register)
        .map_err(|error| anyhow::anyhow!("Reading CPU register {register:#x}: {error}"))
}

/// Package temperature in °C. Readers within a quarter second share one sample.
pub(crate) fn package() -> Result<f32> {
    let mut reader = READER.lock().unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    if let Some((at, celsius)) = reader.last {
        if now.saturating_duration_since(at) < REUSE_FOR {
            return Ok(celsius);
        }
    }
    ensure_session(&mut reader, now)?;
    let session = reader.session.as_mut().unwrap();
    // The limit never changes, so it is read until one read succeeds.
    if session.target.is_none() {
        session.target = read_msr(&session.module, TEMPERATURE_TARGET).ok();
    }
    let result = read_msr(&session.module, PACKAGE_THERM_STATUS)
        .context("Reading the CPU package thermal status")
        .and_then(|status| {
            decode_package(status, session.target)
                .context("The CPU package temperature is not valid yet")
        });
    match &result {
        Ok(celsius) => reader.last = Some((now, *celsius)),
        Err(error) => {
            reader.last = None;
            if error.downcast_ref::<std::io::Error>().is_some() {
                reader.session = None;
                reader.unavailable = Some((now, format!("{error:#}")));
            }
        }
    }
    result
}

/// Whether the package temperature can be read on this machine at all.
pub(crate) fn available() -> bool {
    package().is_ok()
        || READER
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .session
            .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_temperature_is_tjmax_minus_the_readout() {
        let status = |readout: u64| (1u64 << 31) | (readout << 16);
        assert_eq!(decode_package(status(40), Some(100 << 16)), Some(60.0));
        assert_eq!(decode_package(status(40), Some(105 << 16)), Some(65.0));
        assert_eq!(decode_package(status(40), None), Some(60.0));
        assert_eq!(decode_package(status(40), Some(0)), Some(60.0));
        assert_eq!(decode_package(40 << 16, Some(100 << 16)), None);
    }

    #[test]
    fn only_the_seven_readout_bits_count() {
        let status = (1u64 << 31) | (0xA8 << 16) | 0xFFFF;
        assert_eq!(decode_package(status, Some(100 << 16)), Some(60.0));
    }

    #[test]
    fn an_impossible_package_temperature_is_not_published() {
        let status = (1u64 << 31) | (0x7F << 16);
        assert_eq!(decode_package(status, Some(100 << 16)), None);
        assert_eq!(decode_package(1u64 << 31, Some(200 << 16)), None);
    }
}
