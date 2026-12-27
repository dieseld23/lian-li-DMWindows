//! The detected chip's inputs and the last pass over them.

use super::super::bus::{with_retry, BusLock, RETRY_PAUSE};
use super::{inputs, pass, Found, Input, Ports};
use anyhow::{anyhow, Context, Result};
use std::time::{Duration, Instant};

/// The least time between two passes.
pub(crate) const REUSE_FOR: Duration = Duration::from_secs(1);
/// How long the last pass stands in while the chip cannot be read.
pub(crate) const SERVE_FOR: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Health {
    Healthy,
    /// The pass failed or gave no listed input a value.
    Failing,
}

pub(crate) struct Monitor {
    found: Found,
    inputs: Vec<Input>,
    listed: Vec<bool>,
    attempted: Option<Instant>,
    last: Option<(Instant, Vec<Option<f32>>)>,
}

/// One hold of the bus, tried again once when another program has it.
pub(crate) fn held<T>(
    bus: &impl BusLock,
    mut operation: impl FnMut() -> std::io::Result<T>,
) -> Result<T> {
    with_retry(
        || Ok(bus.locked(&mut operation)??),
        || std::thread::sleep(RETRY_PAUSE),
    )
}

impl Monitor {
    /// An input is listed when it gave a value on two passes: one that is
    /// not wired reads nothing sensible. Listing decides only what is shown;
    /// any input the chip has can be read.
    pub(crate) fn open(
        ports: &mut dyn Ports,
        bus: &impl BusLock,
        found: Found,
        now: Instant,
    ) -> Result<Self> {
        let inputs = held(bus, || inputs(ports, &found))?;
        let first = held(bus, || pass(ports, &found, &inputs))?;
        let second = held(bus, || pass(ports, &found, &inputs))?;
        let listed = first
            .iter()
            .zip(&second)
            .map(|(first, second)| first.is_some() && second.is_some())
            .collect();
        Ok(Self {
            found,
            inputs,
            listed,
            attempted: Some(now),
            last: Some((now, second)),
        })
    }

    pub(crate) fn listed(&self) -> impl Iterator<Item = &Input> {
        self.inputs
            .iter()
            .zip(&self.listed)
            .filter_map(|(input, listed)| listed.then_some(input))
    }

    /// The values of the last pass, one per input the chip has.
    pub(crate) fn raw(&self) -> Option<&[Option<f32>]> {
        self.last.as_ref().map(|(_, values)| values.as_slice())
    }

    /// What a pass needs, so it can be taken without holding the monitor.
    pub(crate) fn plan(&self) -> (Found, Vec<Input>) {
        (self.found, self.inputs.clone())
    }

    /// Whether enough time has gone by since the last pass was tried.
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.attempted
            .is_none_or(|tried| now.saturating_duration_since(tried) >= REUSE_FOR)
    }

    /// Takes in the outcome of a pass tried at `now`. A failed pass keeps the
    /// earlier values, which `served` lets age out.
    pub(crate) fn record(&mut self, now: Instant, outcome: Result<Vec<Option<f32>>>) -> Health {
        self.attempted = Some(now);
        let useful = |values: &Vec<Option<f32>>| {
            values
                .iter()
                .zip(&self.listed)
                .any(|(value, listed)| *listed && value.is_some())
        };
        match outcome {
            Ok(values) if useful(&values) => {
                self.last = Some((now, values));
                Health::Healthy
            }
            _ => Health::Failing,
        }
    }

    /// The last pass's value for input `number` and when that pass was taken.
    pub(crate) fn served(&self, number: u8, now: Instant) -> Result<(f32, Instant)> {
        let index = self
            .inputs
            .iter()
            .position(|input| input.number == number)
            .with_context(|| format!("The sensor chip has no temperature input {number}"))?;
        let (taken, values) = self
            .last
            .as_ref()
            .filter(|(taken, _)| now.saturating_duration_since(*taken) < SERVE_FOR)
            .context("The sensor chip could not be read for too long")?;
        values[index]
            .map(|value| (value, *taken))
            .ok_or_else(|| anyhow!("Temperature input {number} gave no steady reading"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::FakeChip;
    use super::super::nct668x;
    use super::*;
    use crate::sensors::windows::bus::Busy as BusyError;

    struct Free;

    impl BusLock for Free {
        fn locked<T>(&self, operation: impl FnOnce() -> T) -> Result<T> {
            Ok(operation())
        }
    }

    /// One sampling round as the sampler thread runs it.
    fn round(monitor: &mut Monitor, chip: &mut FakeChip, bus_free: bool, now: Instant) -> Health {
        assert!(monitor.due(now));
        let (found, inputs) = monitor.plan();
        let outcome = if bus_free {
            held(&Free, || pass(chip, &found, &inputs))
        } else {
            Err(BusyError.into())
        };
        monitor.record(now, outcome)
    }

    fn opened() -> (FakeChip, Monitor, Instant) {
        let (mut chip, found) = nct668x::tests::msi_board();
        let start = Instant::now();
        let monitor = Monitor::open(&mut chip, &Free, found, start).unwrap();
        (chip, monitor, start)
    }

    #[test]
    fn lists_inputs_that_read_twice() {
        let (_, monitor, _) = opened();
        let numbers: Vec<u8> = monitor.listed().map(|input| input.number).collect();
        assert_eq!(numbers, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn an_input_that_is_not_wired_is_hidden_but_not_forgotten() {
        let (chip, found) = nct668x::tests::msi_board();
        let mut chip = chip.runtime(0x104, 127);
        let start = Instant::now();
        let mut monitor = Monitor::open(&mut chip, &Free, found, start).unwrap();
        let numbers: Vec<u8> = monitor.listed().map(|input| input.number).collect();
        assert_eq!(numbers, vec![1, 2, 4, 5]);
        assert!(monitor.served(3, start).is_err());

        // A saved curve on that input reads again once the input gives values.
        let mut chip = chip.runtime(0x104, 50);
        let later = start + Duration::from_secs(2);
        assert_eq!(round(&mut monitor, &mut chip, true, later), Health::Healthy);
        assert_eq!(monitor.served(3, later).unwrap(), (50.0, later));
    }

    #[test]
    fn a_pass_is_not_due_within_a_second_of_the_last_try() {
        let (_, monitor, start) = opened();
        assert!(!monitor.due(start + Duration::from_millis(400)));
        assert!(monitor.due(start + Duration::from_millis(1000)));
    }

    #[test]
    fn served_value_keeps_its_pass_time() {
        let (mut chip, mut monitor, start) = opened();
        let later = start + Duration::from_secs(2);
        assert_eq!(
            round(&mut monitor, &mut chip, false, later),
            Health::Failing
        );
        assert_eq!(monitor.served(2, later).unwrap(), (33.0, start));
        assert!(!monitor.due(later + Duration::from_millis(500)));
    }

    #[test]
    fn stale_values_fail_after_three_seconds() {
        let (mut chip, mut monitor, start) = opened();
        let late = start + Duration::from_millis(3100);
        assert_eq!(round(&mut monitor, &mut chip, false, late), Health::Failing);
        assert!(monitor.served(2, late).is_err());
    }

    #[test]
    fn a_fresh_pass_replaces_the_values_and_the_time() {
        let (chip, mut monitor, start) = opened();
        let mut chip = chip.runtime(0x102, 36);
        let later = start + Duration::from_millis(1500);
        assert_eq!(round(&mut monitor, &mut chip, true, later), Health::Healthy);
        assert_eq!(monitor.served(2, later).unwrap(), (36.0, later));
    }

    #[test]
    fn an_input_dropped_from_the_pass_fails_while_others_read() {
        let (mut chip, mut monitor, start) = opened();
        chip.change_after(0x102, 1, 90);
        let later = start + Duration::from_secs(2);
        assert_eq!(round(&mut monitor, &mut chip, true, later), Health::Healthy);
        assert!(monitor.served(2, later).is_err());
        assert_eq!(monitor.served(3, later).unwrap().0, 51.0);
    }

    #[test]
    fn a_pass_that_gives_nothing_counts_as_failing_and_keeps_the_old_values() {
        let (chip, mut monitor, start) = opened();
        let mut chip = (0u16..5).fold(chip, |chip, slot| chip.runtime(0x100 + 2 * slot, 0xFF));
        let later = start + Duration::from_secs(2);
        assert_eq!(round(&mut monitor, &mut chip, true, later), Health::Failing);
        assert_eq!(monitor.served(2, later).unwrap(), (33.0, start));
    }

    #[test]
    fn an_input_the_chip_does_not_have_cannot_be_read() {
        let (_, monitor, start) = opened();
        assert!(monitor.served(9, start).is_err());
    }
}
