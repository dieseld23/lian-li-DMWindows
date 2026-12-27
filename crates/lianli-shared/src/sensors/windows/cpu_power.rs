//! CPU package power, from the processor's running energy counter.

use super::{cpu_temp, intel_temp};
use std::sync::Mutex;
use std::time::Instant;

const AMD_UNIT: u64 = 0xC001_0299;
const AMD_PACKAGE_ENERGY: u64 = 0xC001_029B;
const INTEL_UNIT: u64 = 0x606;
const INTEL_PACKAGE_ENERGY: u64 = 0x611;

const MIN_SECONDS: f64 = 0.2;
const PLAUSIBLE_WATTS: std::ops::RangeInclusive<f64> = 0.5..=1000.0;

/// Bits 12:8 of the unit register hold n, and one count is 1/2^n joule.
fn joules_per_count(unit_register: u64) -> f64 {
    1.0 / f64::from(1u32 << ((unit_register >> 8) & 0x1F))
}

/// The counter is 32 bits wide and wraps, at 100 W about every ten minutes.
fn watts(earlier: u64, later: u64, seconds: f64, joules_per_count: f64) -> Option<f32> {
    if seconds < MIN_SECONDS {
        return None;
    }
    let counts = later.wrapping_sub(earlier) & 0xFFFF_FFFF;
    let watts = counts as f64 * joules_per_count / seconds;
    PLAUSIBLE_WATTS.contains(&watts).then_some(watts as f32)
}

struct Meter {
    joules_per_count: Option<f64>,
    last: Option<(u64, Instant)>,
}

static METER: Mutex<Meter> = Mutex::new(Meter {
    joules_per_count: None,
    last: None,
});

/// Average package power in watts since the previous call. `None` on the
/// first call, when called again within a fifth of a second, and when the
/// counter cannot be read. It is meant for one caller at a steady pace.
pub(crate) fn sample() -> Option<f32> {
    let intel = intel_temp::is_intel();
    let read = |amd: u64, intel_register: u64| {
        if intel {
            intel_temp::read_register(intel_register).ok()
        } else {
            cpu_temp::read_msr(amd).ok()
        }
    };
    let mut meter = METER.lock().unwrap_or_else(|error| error.into_inner());
    if meter.joules_per_count.is_none() {
        meter.joules_per_count = read(AMD_UNIT, INTEL_UNIT).map(joules_per_count);
    }
    let unit = meter.joules_per_count?;
    let now = Instant::now();
    if let Some((_, at)) = meter.last {
        if now.saturating_duration_since(at).as_secs_f64() < MIN_SECONDS {
            return None;
        }
    }
    let counter = read(AMD_PACKAGE_ENERGY, INTEL_PACKAGE_ENERGY)? & 0xFFFF_FFFF;
    let (earlier, at) = meter.last.replace((counter, now))?;
    watts(
        earlier,
        counter,
        now.saturating_duration_since(at).as_secs_f64(),
        unit,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_register_gives_joules_per_count() {
        // AMD Zen reports 16 in bits 12:8: 1/65536 J per count.
        assert_eq!(joules_per_count(0x000A_1003), 1.0 / 65536.0);
        // Intel commonly reports 14: 1/16384 J.
        assert_eq!(joules_per_count(0x000A_0E03), 1.0 / 16384.0);
    }

    #[test]
    fn power_is_the_energy_used_over_the_time_between_samples() {
        let unit = 1.0 / 65536.0;
        let one_second_at_100_watts = 100 * 65536;
        assert_eq!(
            watts(5_000, 5_000 + one_second_at_100_watts, 1.0, unit),
            Some(100.0)
        );
        assert_eq!(
            watts(5_000, 5_000 + one_second_at_100_watts, 2.0, unit),
            Some(50.0)
        );
    }

    #[test]
    fn the_32_bit_counter_may_wrap_between_samples() {
        let unit = 1.0 / 65536.0;
        let before = 0xFFFF_FFFF - 65536 * 30;
        let after = 65536 * 70 - 1;
        assert_eq!(watts(before, after, 1.0, unit), Some(100.0));
    }

    #[test]
    fn samples_too_close_together_or_absurd_give_no_reading() {
        let unit = 1.0 / 65536.0;
        assert_eq!(watts(0, 65536 * 10, 0.1, unit), None);
        assert_eq!(watts(0, 0, 1.0, unit), None);
        assert_eq!(watts(0, 0xFFFF_FFFF, 1.0, unit), None);
    }
}
