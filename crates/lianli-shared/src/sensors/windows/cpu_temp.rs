//! AMD Zen control temperature, read from the SMU thermal register through
//! PawnIO's `AMDFamily17` module (families 17h to 1Ah).

use super::bus::{with_retry, BusLock, Busy, NamedBus, RETRY_PAUSE};
use super::pawnio::Module;
use anyhow::{bail, ensure, Context, Result};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static AMD_FAMILY_17: &[u8] = include_bytes!("../../../vendor/pawnio/AMDFamily17.bin");

const THM_TCON_CUR_TMP: u64 = 0x0005_9800;
const RANGE_SEL: u32 = 1 << 19;
const TJ_SEL: u32 = 0b11 << 16;
const RANGE_OFFSET_C: f32 = 49.0;

const REUSE_FOR: Duration = Duration::from_millis(250);
/// The daemon stops trusting a temperature after five seconds.
const STAND_IN_FOR: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(10);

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

/// The register read is an index write then a data read, so it is made
/// under the PCI mutex: another tool interleaving its own pair would corrupt it.
struct Session {
    module: Module,
    bus: NamedBus,
}

impl Session {
    fn open() -> Result<Self> {
        let module = Module::load(AMD_FAMILY_17).context(
            "Loading the PawnIO CPU module (PawnIO must be installed, the CPU must be AMD Zen, and the daemon needs administrator rights)",
        )?;
        Ok(Self {
            module,
            bus: NamedBus::pci()?,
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

    /// Every die that reports a valid reading, numbered from 1.
    fn dies(&self, offset: u64, limit: u8) -> Result<Vec<(u8, f32)>> {
        let registers = self
            .bus
            .locked(|| {
                (0..u64::from(limit))
                    .map(|die| {
                        self.module
                            .execute::<1>("ioctl_read_smn", &[THM_TCON_CUR_TMP + offset + die * 4])
                            .map(|[register]| register as u32)
                    })
                    .collect::<std::io::Result<Vec<u32>>>()
            })?
            .context("Reading the CPU die thermal registers")?;
        Ok((1u8..)
            .zip(registers)
            .filter_map(|(die, register)| Some((die, decode_ccd(register)?)))
            .collect())
    }
}

const CCD_VALID: u32 = 1 << 11;
const CCD_MASK: u32 = 0x7FF;

/// Matches the Linux k10temp driver: an eighth of a degree per step below
/// 49 °C, reported only while the valid bit is set.
fn decode_ccd(register: u32) -> Option<f32> {
    let valid = register != u32::MAX && register & CCD_VALID != 0;
    valid.then_some((register & CCD_MASK) as f32 * 0.125 - RANGE_OFFSET_C)
}

/// Where the per-die registers sit after the control register, and how many
/// dies the generation can have, by CPU family and model.
fn ccd_layout(family: u32, model: u32) -> Option<(u64, u8)> {
    match (family, model) {
        (0x17, 0x01 | 0x08 | 0x11 | 0x18) => Some((0x154, 4)),
        (0x17, 0x31 | 0x47 | 0x60 | 0x68 | 0x71) => Some((0x154, 8)),
        (0x17, 0xA0..=0xAF) => Some((0x300, 8)),
        (0x19, 0x00..=0x01 | 0x08 | 0x21 | 0x50..=0x5F) => Some((0x154, 8)),
        (0x19, 0x40..=0x4F) => Some((0x300, 8)),
        (0x19, 0x10..=0x1F | 0xA0..=0xAF) => Some((0x300, 12)),
        (0x19, 0x60..=0x7F) => Some((0x308, 8)),
        (0x1A, 0x00..=0x1F) => Some((0x1F0, 16)),
        (0x1A, 0x40..=0x4F) => Some((0x308, 8)),
        _ => None,
    }
}

fn family_and_model() -> (u32, u32) {
    // CPUID leaf 1 exists on every x86-64 processor.
    let signature = std::arch::x86_64::__cpuid(1).eax;
    let base_family = (signature >> 8) & 0xF;
    let family = if base_family == 0xF {
        base_family + ((signature >> 20) & 0xFF)
    } else {
        base_family
    };
    let model = ((signature >> 12) & 0xF0) | ((signature >> 4) & 0xF);
    (family, model)
}

#[derive(Default)]
struct Reader {
    session: Option<Session>,
    last: Option<(Instant, f32)>,
    dies: Option<(Instant, Vec<(u8, f32)>)>,
    die_count: Option<u8>,
    unavailable: Option<(Instant, String)>,
}

static READER: Mutex<Reader> = Mutex::new(Reader {
    session: None,
    last: None,
    dies: None,
    die_count: None,
    unavailable: None,
});

/// Runs one read on the driver session, opening it first when needed. A
/// missing driver is retried every ten seconds.
fn on_session<T>(
    reader: &mut Reader,
    now: Instant,
    read: impl FnOnce(&Session) -> Result<T>,
) -> Result<T> {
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
    let result = read(reader.session.as_ref().unwrap());
    if let Err(error) = &result {
        // A busy bus is transient; anything else may be a stale session.
        if error.downcast_ref::<std::io::Error>().is_some() {
            reader.session = None;
            reader.unavailable = Some((now, format!("{error:#}")));
        }
    }
    result
}

fn bus_was_busy(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Busy>().is_some()
}

/// The sample to keep after one attempt. A busy bus says nothing about the
/// sensor, so the earlier sample stays; any other failure may mean the
/// driver is gone, and nothing old is kept.
fn remembered<T: Clone>(
    last: Option<(Instant, T)>,
    now: Instant,
    attempt: &Result<T>,
) -> Option<(Instant, T)> {
    match attempt {
        Ok(value) => Some((now, value.clone())),
        Err(error) if bus_was_busy(error) => last,
        Err(_) => None,
    }
}

/// Another monitor can hold the bus for longer than a read waits, mostly
/// when the CPU is fully loaded. The last sample then stands in, with the
/// time it was taken, for as long as a temperature is trusted at all.
fn stand_in<T>(
    attempt: Result<(Instant, T)>,
    last: Option<(Instant, T)>,
    now: Instant,
) -> Result<(Instant, T)> {
    match attempt {
        Err(error) if bus_was_busy(&error) => last
            .filter(|(taken, _)| now.saturating_duration_since(*taken) <= STAND_IN_FOR)
            .ok_or(error),
        other => other,
    }
}

/// Control temperature in °C. Readers within a quarter second share one
/// sample, and a missing driver is retried every ten seconds.
pub(crate) fn tctl() -> Result<f32> {
    tctl_sample().map(|(_, celsius)| celsius)
}

/// As [`tctl`], with the time the sample was taken.
pub(crate) fn tctl_sample() -> Result<(Instant, f32)> {
    let attempt = with_retry(tctl_once, || std::thread::sleep(RETRY_PAUSE));
    let last = READER
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .last;
    stand_in(attempt, last, Instant::now())
}

fn tctl_once() -> Result<(Instant, f32)> {
    let mut reader = READER.lock().unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    if let Some((at, celsius)) = reader.last {
        if now.saturating_duration_since(at) < REUSE_FOR {
            return Ok((at, celsius));
        }
    }
    let result = on_session(&mut reader, now, Session::read);
    reader.last = remembered(reader.last, now, &result);
    result.map(|celsius| (now, celsius))
}

fn dies_once() -> Result<(Instant, Vec<(u8, f32)>)> {
    let (family, model) = family_and_model();
    let (offset, limit) =
        ccd_layout(family, model).context("This CPU generation has no known die sensors")?;
    let mut reader = READER.lock().unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    if let Some((at, dies)) = &reader.dies {
        if now.saturating_duration_since(*at) < REUSE_FOR {
            return Ok((*at, dies.clone()));
        }
    }
    // Only as many registers as have ever held a die are read again.
    let limit = reader.die_count.unwrap_or(limit);
    if limit == 0 {
        return Ok((now, Vec::new()));
    }
    // A failed die read is reported as text, so it does not cost the session
    // that the control temperature, which fan curves follow, also uses. A
    // busy bus stays what it is, so the last sample can stand in.
    let result = on_session(&mut reader, now, |session| {
        session.dies(offset, limit).map_err(|error| {
            if bus_was_busy(&error) {
                error
            } else {
                anyhow::anyhow!("{error:#}")
            }
        })
    });
    if let Ok(dies) = &result {
        reader.die_count = Some(dies.iter().map(|(die, _)| *die).max().unwrap_or(0));
    }
    reader.dies = remembered(reader.dies.take(), now, &result);
    result.map(|dies| (now, dies))
}

/// One of the model-specific registers the module lets through. A failure
/// is reported as text, so it does not cost the session the temperatures use.
pub(crate) fn read_msr(register: u64) -> Result<u64> {
    let mut reader = READER.lock().unwrap_or_else(|error| error.into_inner());
    on_session(&mut reader, Instant::now(), |session| {
        session
            .module
            .execute::<1>("ioctl_read_msr", &[register])
            .map(|[value]| value)
            .map_err(|error| anyhow::anyhow!("Reading CPU register {register:#x}: {error}"))
    })
}

/// Per-die temperatures in °C, sharing the control temperature's reuse window.
pub(crate) fn die_temperatures() -> Result<Vec<(u8, f32)>> {
    dies_sample().map(|(_, dies)| dies)
}

fn dies_sample() -> Result<(Instant, Vec<(u8, f32)>)> {
    let attempt = with_retry(dies_once, || std::thread::sleep(RETRY_PAUSE));
    let last = READER
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .dies
        .clone();
    stand_in(attempt, last, Instant::now())
}

pub(crate) fn die_temperature(die: u8) -> Result<f32> {
    die_sample(die).map(|(_, celsius)| celsius)
}

/// As [`die_temperature`], with the time the sample was taken.
pub(crate) fn die_sample(die: u8) -> Result<(Instant, f32)> {
    let (taken, dies) = dies_sample()?;
    dies.into_iter()
        .find(|(number, _)| *number == die)
        .map(|(_, celsius)| (taken, celsius))
        .with_context(|| format!("CPU die {die} reports no temperature"))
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
    fn ccd_registers_decode_with_the_valid_bit() {
        assert_eq!(decode_ccd(0x800 | 800), Some(51.0));
        assert_eq!(decode_ccd(0x800 | 801), Some(51.125));
        assert_eq!(decode_ccd(800), None);
        assert_eq!(decode_ccd(u32::MAX), None);
    }

    #[test]
    fn ccd_layout_follows_the_generation() {
        assert_eq!(ccd_layout(0x1A, 0x44), Some((0x308, 8)));
        assert_eq!(ccd_layout(0x19, 0x61), Some((0x308, 8)));
        assert_eq!(ccd_layout(0x19, 0x21), Some((0x154, 8)));
        assert_eq!(ccd_layout(0x17, 0x71), Some((0x154, 8)));
        assert_eq!(ccd_layout(0x1A, 0x10), Some((0x1F0, 16)));
        assert_eq!(ccd_layout(0x1A, 0x30), None);
        assert_eq!(ccd_layout(0x15, 0x01), None);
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

    fn busy() -> anyhow::Error {
        super::super::bus::Busy.into()
    }

    #[test]
    fn a_busy_bus_gives_the_last_sample_with_the_time_it_was_taken() {
        let now = Instant::now();
        let taken = now - Duration::from_secs(2);
        let stood_in = stand_in(Err(busy()), Some((taken, 61.5)), now).unwrap();
        assert_eq!(stood_in, (taken, 61.5));
    }

    #[test]
    fn a_sample_too_old_to_trust_does_not_stand_in() {
        let now = Instant::now();
        let old = now - Duration::from_secs(6);
        let failed = stand_in(Err(busy()), Some((old, 61.5)), now).unwrap_err();
        assert!(failed.downcast_ref::<super::super::bus::Busy>().is_some());
        assert!(stand_in::<f32>(Err(busy()), None, now).is_err());
    }

    #[test]
    fn only_a_busy_bus_is_stood_in_for() {
        let now = Instant::now();
        let recent = Some((now - Duration::from_secs(1), 61.5));
        let broken = stand_in(Err(anyhow::anyhow!("driver gone")), recent, now).unwrap_err();
        assert_eq!(broken.to_string(), "driver gone");
        assert_eq!(stand_in(Ok((now, 70.0)), recent, now).unwrap(), (now, 70.0));
    }

    #[test]
    fn the_last_sample_survives_a_busy_bus_but_not_a_failed_read() {
        let now = Instant::now();
        let earlier = Some((now - Duration::from_secs(1), 61.5));
        assert_eq!(remembered(earlier, now, &Ok(70.0)), Some((now, 70.0)));
        assert_eq!(remembered(earlier, now, &Err(busy())), earlier);
        assert_eq!(
            remembered(earlier, now, &Err(anyhow::anyhow!("driver gone"))),
            None
        );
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
