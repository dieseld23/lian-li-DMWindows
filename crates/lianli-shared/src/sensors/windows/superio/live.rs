//! The one place that talks to the real chip: the driver handle, the
//! detection thread and the state readers share.
//!
//! Three locks, each for one job, so that nobody waits on the bus who does
//! not have to. `CONTROL` holds flags and is never held across I/O.
//! `HARDWARE` holds the driver handle and is taken only by a detection
//! attempt and by the sampler thread, for as long as a pass takes. `SHOWN`
//! holds what readers see and is held only to copy values in or out.

use super::super::bus::NamedBus;
use super::super::pawnio::Module;
use super::super::sampler;
use super::monitor::{held, Health, Monitor};
use super::{boards, detect, pass, Chip, Detection, Ports};
use crate::sensors::read::SensorReading;
use crate::sensors::{SensorInfo, SensorName, SensorSource, Unit};
use anyhow::{Context, Result};
use std::io;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

static LPC_IO: &[u8] = include_bytes!("../../../../vendor/pawnio/LpcIO.bin");

const BACKOFF_SECONDS: [u64; 4] = [2, 5, 15, 60];
const MAX_FAILURES: u8 = 10;
/// A chip that has given nothing for this long is looked for again.
const REDETECT_AFTER: Duration = Duration::from_secs(30);

/// How long to wait before the next attempt after `failures` failed ones in
/// a row. `None` once it is time to give up.
pub(crate) fn backoff(failures: u8) -> Option<Duration> {
    if failures == 0 || failures >= MAX_FAILURES {
        return None;
    }
    let step = usize::from(failures - 1).min(BACKOFF_SECONDS.len() - 1);
    Some(Duration::from_secs(BACKOFF_SECONDS[step]))
}

struct PawnPorts(Module);

impl PawnPorts {
    fn call(&self, name: &str, arguments: &[u64]) -> io::Result<()> {
        self.0.execute::<0>(name, arguments).map(|_| ())
    }

    fn query(&self, name: &str, arguments: &[u64]) -> io::Result<u64> {
        self.0.execute::<1>(name, arguments).map(|[value]| value)
    }
}

impl Ports for PawnPorts {
    fn select_slot(&mut self, slot: u8) -> io::Result<()> {
        self.call("ioctl_select_slot", &[u64::from(slot)])
    }

    fn find_bars(&mut self) -> io::Result<()> {
        self.call("ioctl_find_bars", &[])
    }

    fn inb(&mut self, port: u16) -> io::Result<u8> {
        self.query("ioctl_pio_inb", &[u64::from(port)])
            .map(|value| value as u8)
    }

    fn outb(&mut self, port: u16, value: u8) -> io::Result<()> {
        self.call("ioctl_pio_outb", &[u64::from(port), u64::from(value)])
    }

    fn sio_inb(&mut self, register: u8) -> io::Result<u8> {
        self.query("ioctl_superio_inb", &[u64::from(register)])
            .map(|value| value as u8)
    }

    fn sio_inw(&mut self, register: u8) -> io::Result<u16> {
        self.query("ioctl_superio_inw", &[u64::from(register)])
            .map(|value| value as u16)
    }

    fn sio_outb(&mut self, register: u8, value: u8) -> io::Result<()> {
        self.call(
            "ioctl_superio_outb",
            &[u64::from(register), u64::from(value)],
        )
    }
}

struct Hardware {
    ports: PawnPorts,
    bus: NamedBus,
}

struct Shown {
    monitor: Monitor,
    chip: Chip,
    product: String,
    confirmed: bool,
}

struct Control {
    allow_unconfirmed: bool,
    /// Bumped when the setting changes, so an attempt started before it is discarded.
    generation: u32,
    detecting: bool,
    settled: bool,
    failures: u8,
    next_attempt: Option<Instant>,
    failing_since: Option<Instant>,
}

static CONTROL: Mutex<Control> = Mutex::new(Control {
    allow_unconfirmed: false,
    generation: 0,
    detecting: false,
    settled: false,
    failures: 0,
    next_attempt: None,
    failing_since: None,
});
static HARDWARE: Mutex<Option<Hardware>> = Mutex::new(None);
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

fn locked<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// The motherboard's product name as the firmware reports it.
pub(crate) fn board_product() -> String {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
    let mut buffer = [0u16; 128];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // Both names are NUL-terminated and `bytes` holds the buffer's size.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide("HARDWARE\\DESCRIPTION\\System\\BIOS").as_ptr(),
            wide("BaseBoardProduct").as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 {
        return String::new();
    }
    let units = (bytes as usize / 2).min(buffer.len());
    let end = buffer[..units].iter().position(|unit| *unit == 0);
    String::from_utf16_lossy(&buffer[..end.unwrap_or(units)])
}

fn attempt(allow_unconfirmed: bool) -> Result<(Detection, Option<(Hardware, Shown)>)> {
    let mut ports = PawnPorts(Module::load(LPC_IO).context("Loading the PawnIO port module")?);
    let bus = NamedBus::isa()?;
    let product = board_product();
    let allowed = |chip: &Chip| allow_unconfirmed || boards::confirmed(chip, &product);
    let detection = held(&bus, || detect(&mut ports, &allowed))?;
    let Detection::Ready(found) = detection else {
        return Ok((detection, None));
    };
    let monitor = Monitor::open(&mut ports, &bus, found, Instant::now())?;
    let confirmed = boards::confirmed(&found.chip, &product);
    let shown = Shown {
        monitor,
        chip: found.chip,
        product,
        confirmed,
    };
    Ok((detection, Some((Hardware { ports, bus }, shown))))
}

fn report(detection: &Detection, shown: Option<&Shown>) {
    match detection {
        Detection::NoChip => tracing::info!("No motherboard sensor chip answered"),
        Detection::Unknown { id } => {
            tracing::info!("Motherboard sensor chip {id:#06x} has no reader")
        }
        Detection::Disabled(chip) => tracing::info!(
            "Motherboard sensor chip {} ({:#06x}) is unconfirmed and not read; the setting for unconfirmed hardware turns it on",
            chip.hwmon_name,
            chip.id
        ),
        Detection::Inactive(chip) => tracing::info!(
            "Motherboard sensor chip {} ({:#06x}) has its monitor switched off by the firmware",
            chip.hwmon_name,
            chip.id
        ),
        Detection::Ready(found) => {
            tracing::info!(
                "Motherboard sensor chip {} ({:#06x}) on port {:#04x}, base {:#06x}, confirmed: {}",
                found.chip.hwmon_name,
                found.chip.id,
                super::register_port(found.slot),
                found.base,
                shown.is_some_and(|shown| shown.confirmed)
            );
            if let Some(raw) = shown.and_then(|shown| shown.monitor.raw()) {
                tracing::info!("Motherboard sensor inputs: {raw:?}");
            }
        }
    }
}

fn finish(generation: u32, outcome: Result<(Detection, Option<(Hardware, Shown)>)>) {
    let mut control = locked(&CONTROL);
    control.detecting = false;
    if control.generation != generation {
        drop(control);
        // The setting changed while this attempt ran, so its answer is void.
        start_detection();
        return;
    }
    match outcome {
        Ok((detection, live)) => {
            report(&detection, live.as_ref().map(|(_, shown)| shown));
            control.settled = true;
            control.failures = 0;
            control.failing_since = None;
            drop(control);
            let (hardware, shown) = live.unzip();
            *locked(&HARDWARE) = hardware;
            *locked(&SHOWN) = shown;
        }
        Err(error) => {
            control.failures += 1;
            match backoff(control.failures) {
                Some(wait) => {
                    control.next_attempt = Some(Instant::now() + wait);
                    if control.failures == 1 {
                        tracing::info!("Motherboard sensors are not available yet: {error:#}");
                    }
                }
                None => tracing::warn!(
                    "Giving up on motherboard sensors after {MAX_FAILURES} attempts: {error:#}"
                ),
            }
        }
    }
}

/// Looks for the chip on a thread of its own. Does nothing while an attempt
/// runs, once one has settled, or before a failed one may be retried.
pub(crate) fn start_detection() {
    let (allow_unconfirmed, generation) = {
        let mut control = locked(&CONTROL);
        let waiting = control.next_attempt.is_some_and(|at| Instant::now() < at);
        let given_up = control.failures >= MAX_FAILURES;
        if control.detecting || control.settled || given_up || waiting {
            return;
        }
        control.detecting = true;
        (control.allow_unconfirmed, control.generation)
    };
    // Detached on purpose: the attempt ends within a second or two, and
    // `stop` waits for it at shutdown so the chip is not left mid-sequence.
    let spawned = std::thread::Builder::new()
        .name("board-sensors".into())
        .spawn(move || finish(generation, attempt(allow_unconfirmed)));
    if spawned.is_err() {
        locked(&CONTROL).detecting = false;
    }
}

/// Applies the setting for unconfirmed hardware. A change hides what was
/// detected and makes the next detection run under the new rule.
pub(crate) fn set_allow_unconfirmed(allow: bool) {
    {
        let mut control = locked(&CONTROL);
        if control.allow_unconfirmed == allow {
            return;
        }
        control.allow_unconfirmed = allow;
        control.generation = control.generation.wrapping_add(1);
        control.settled = false;
        control.failures = 0;
        control.next_attempt = None;
        control.failing_since = None;
    }
    *locked(&SHOWN) = None;
}

/// Waits, at most `wait`, for a running detection attempt to end.
pub(crate) fn stop(wait: Duration) {
    let deadline = Instant::now() + wait;
    while locked(&CONTROL).detecting && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn forget_chip() {
    {
        let mut control = locked(&CONTROL);
        control.settled = false;
        control.failing_since = None;
        control.next_attempt = None;
    }
    *locked(&SHOWN) = None;
    *locked(&HARDWARE) = None;
    tracing::info!("The motherboard sensor chip stopped answering; looking for it again");
    start_detection();
}

/// One sampling round. Only the sampler thread calls this.
pub(crate) fn sample(now: Instant) {
    let plan = locked(&SHOWN)
        .as_ref()
        .filter(|shown| shown.monitor.due(now))
        .map(|shown| shown.monitor.plan());
    let Some((found, inputs)) = plan else {
        return;
    };
    let outcome = {
        let mut hardware = locked(&HARDWARE);
        let Some(Hardware { ports, bus }) = hardware.as_mut() else {
            return;
        };
        held(bus, || pass(ports, &found, &inputs))
    };
    let Some(health) = locked(&SHOWN)
        .as_mut()
        .map(|shown| shown.monitor.record(now, outcome))
    else {
        return;
    };
    let lost = {
        let mut control = locked(&CONTROL);
        match health {
            Health::Healthy => {
                control.failing_since = None;
                false
            }
            Health::Failing => {
                let since = *control.failing_since.get_or_insert(now);
                now.saturating_duration_since(since) >= REDETECT_AFTER
            }
        }
    };
    if lost {
        forget_chip();
    }
}

pub(crate) fn read(hwmon_name: &str, number: u8) -> Result<SensorReading> {
    sampler::want_board();
    // A failed detection is retried from here once its wait is over.
    start_detection();
    let shown = locked(&SHOWN);
    let shown = shown
        .as_ref()
        .filter(|shown| shown.chip.hwmon_name == hwmon_name)
        .context("The motherboard sensor chip is not available")?;
    let (value, observed_at) = shown.monitor.served(number, Instant::now())?;
    Ok(SensorReading { value, observed_at })
}

/// The chip's listed inputs with the values of the last pass. Asking keeps
/// the sampler going, so a list requested again a moment later is current.
pub(crate) fn listed() -> Vec<SensorInfo> {
    sampler::want_board();
    start_detection();
    let shown = locked(&SHOWN);
    let Some(shown) = shown.as_ref() else {
        return Vec::new();
    };
    let device_name = if shown.confirmed {
        "Motherboard"
    } else {
        "Motherboard (unconfirmed)"
    };
    let now = Instant::now();
    shown
        .monitor
        .listed()
        .map(|input| SensorInfo {
            source: SensorSource::Hwmon {
                name: shown.chip.hwmon_name.into(),
                label: format!("temp{}", input.number),
                device_path: String::new(),
            },
            sensor_name: Some(SensorName {
                device_name: device_name.into(),
                sensor_name: boards::sensor_name(&shown.chip, &shown.product, input),
            }),
            display_name: None,
            divider: 1,
            unit: Unit::C,
            current_value: shown
                .monitor
                .served(input.number, now)
                .ok()
                .map(|(value, _)| value),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_attempts_back_off_and_then_stop() {
        let seconds = |failures| backoff(failures).map(|wait| wait.as_secs());
        assert_eq!(seconds(1), Some(2));
        assert_eq!(seconds(2), Some(5));
        assert_eq!(seconds(3), Some(15));
        assert_eq!(seconds(4), Some(60));
        assert_eq!(seconds(9), Some(60));
        assert_eq!(seconds(10), None);
        assert_eq!(seconds(0), None);
    }
}
