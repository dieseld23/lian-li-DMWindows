const SPINNING_RPM: u16 = 200;
const SLOW_FRACTION: f32 = 0.7;
const SLOW_FROM_PERCENT: u8 = 45;

const RPM_STABLE_FRACTION: f32 = 0.03;
const RPM_STABLE_FLOOR: f32 = 30.0;
const RPM_STABLE_SAMPLES: usize = 6;
/// This many different readings are enough once they have kept together for
/// so long. A fan that turns evenly gives few of them.
const RPM_STEADY_SAMPLES: usize = 3;
const RPM_STEADY_SECONDS: f64 = 5.0;
/// Wireless fans go up to 15 seconds without a report before they count as
/// gone, and the last speed is repeated meanwhile. One that stands for
/// longer has been reported again.
const RPM_REPEAT_SECONDS: f64 = 16.0;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RawSweepStep {
    pub pwm_percent: u8,
    pub rpm: Vec<u16>,
}

/// The different speeds one group reported in turn, latest last.
#[derive(Debug, Clone, Default)]
pub(crate) struct RpmTrace {
    /// Each with the time it was first seen.
    readings: Vec<(f64, Vec<u16>)>,
}

impl RpmTrace {
    pub(crate) fn push(&mut self, rpm: Vec<u16>, now: f64) {
        if self.last() == Some(&rpm) {
            return;
        }
        self.readings.push((now, rpm));
        // Readings that keep together stay, so that how long they have done
        // so is known.
        if self.readings.len() > RPM_STABLE_SAMPLES && !keep_together(&self.readings) {
            self.readings.remove(0);
        }
    }

    pub(crate) fn last(&self) -> Option<&Vec<u16>> {
        self.readings.last().map(|(_, rpm)| rpm)
    }

    pub(crate) fn steady(&self, now: f64) -> bool {
        let together = (0..self.readings.len())
            .map(|from| &self.readings[from..])
            .find(|recent| keep_together(recent));
        let Some(((since, _), different)) = together.map(|recent| (&recent[0], recent.len()))
        else {
            return false;
        };
        let lasted = now - since;
        // Over so long a stretch at least one report was a fresh one.
        lasted >= RPM_REPEAT_SECONDS
            || different >= RPM_STABLE_SAMPLES
            || (different >= RPM_STEADY_SAMPLES && lasted >= RPM_STEADY_SECONDS)
    }
}

fn keep_together(readings: &[(f64, Vec<u16>)]) -> bool {
    let Some((_, latest)) = readings.last() else {
        return false;
    };
    let fans = latest.len();
    readings.iter().all(|(_, reading)| reading.len() == fans)
        && (0..fans).all(|fan| {
            let speeds = readings.iter().map(|(_, reading)| f32::from(reading[fan]));
            let low = speeds.clone().fold(f32::INFINITY, f32::min);
            let high = speeds.fold(0.0, f32::max);
            high - low <= (RPM_STABLE_FRACTION * high).max(RPM_STABLE_FLOOR)
        })
}

pub fn all_spin(rpm: &[u16]) -> bool {
    !rpm.is_empty() && rpm.iter().all(|rpm| *rpm >= SPINNING_RPM)
}

fn spins(step: &RawSweepStep) -> bool {
    all_spin(&step.rpm)
}

/// The lowest step from which every fan spins at that step and every faster one.
pub fn min_spin_percent(steps: &[RawSweepStep]) -> u8 {
    let mut sorted: Vec<&RawSweepStep> = steps.iter().collect();
    sorted.sort_by_key(|step| step.pwm_percent);
    let stalled = sorted.iter().rposition(|step| !spins(step));
    let first_good = stalled.map_or(0, |index| index + 1);
    sorted
        .get(first_good)
        .or(sorted.last())
        .map_or(100, |step| step.pwm_percent)
}

fn mean_rpm(step: &RawSweepStep) -> f32 {
    if step.rpm.is_empty() {
        return 0.0;
    }
    step.rpm.iter().map(|rpm| f32::from(*rpm)).sum::<f32>() / step.rpm.len() as f32
}

pub fn mean_rpm_at(steps: &[RawSweepStep], percent: f32) -> f32 {
    let mut table: Vec<(f32, f32)> = steps
        .iter()
        .map(|step| (f32::from(step.pwm_percent), mean_rpm(step)))
        .collect();
    table.sort_by(|a, b| a.0.total_cmp(&b.0));
    interpolate(&table, percent)
}

/// The steps on either side of one that are far enough away to tell a bump
/// at that speed from the usual rise. Steps closer together than that would
/// share the bump.
pub(crate) fn beside(percents: &[u8], index: usize) -> Option<(usize, usize)> {
    const FAR_PERCENT: u8 = 8;
    let last = percents.len().checked_sub(1)?;
    if index == 0 || index >= last {
        return None;
    }
    let far = |other: &usize| percents[index].abs_diff(percents[*other]) >= FAR_PERCENT;
    let below = (0..index).rev().find(far).unwrap_or(0);
    let above = (index + 1..=last).find(far).unwrap_or(last);
    Some((below, above))
}

/// Piecewise-linear lookup, clamped to the table's ends.
pub fn interpolate(table: &[(f32, f32)], x: f32) -> f32 {
    let (Some(first), Some(last)) = (table.first(), table.last()) else {
        return 0.0;
    };
    if x <= first.0 {
        return first.1;
    }
    if x >= last.0 {
        return last.1;
    }
    table
        .windows(2)
        .find(|pair| x <= pair[1].0)
        .map_or(last.1, |pair| {
            let span = pair[1].0 - pair[0].0;
            if span <= f32::EPSILON {
                pair[1].1
            } else {
                pair[0].1 + (x - pair[0].0) / span * (pair[1].1 - pair[0].1)
            }
        })
}

/// Indexes of fans running under 70% of their group's median.
pub fn slow_fans(steps: &[RawSweepStep]) -> Vec<usize> {
    let mut slow = Vec::new();
    for step in steps
        .iter()
        .filter(|step| step.pwm_percent >= SLOW_FROM_PERCENT)
    {
        if step.rpm.len() < 2 {
            continue;
        }
        let mut sorted = step.rpm.clone();
        sorted.sort_unstable();
        let median = f32::from(sorted[sorted.len() / 2]);
        for (index, rpm) in step.rpm.iter().enumerate() {
            if f32::from(*rpm) < SLOW_FRACTION * median && !slow.contains(&index) {
                slow.push(index);
            }
        }
    }
    slow.sort_unstable();
    slow
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(pwm_percent: u8, rpm: &[u16]) -> RawSweepStep {
        RawSweepStep {
            pwm_percent,
            rpm: rpm.to_vec(),
        }
    }

    #[test]
    fn min_spin_skips_stalled_low_steps() {
        let steps = [
            step(11, &[0, 650]),
            step(25, &[700, 720]),
            step(35, &[900, 910]),
            step(100, &[2000, 2010]),
        ];
        assert_eq!(min_spin_percent(&steps), 25);
    }

    #[test]
    fn min_spin_is_first_step_when_all_spin() {
        let steps = [step(11, &[600, 650]), step(25, &[700, 720])];
        assert_eq!(min_spin_percent(&steps), 11);
    }

    #[test]
    fn mean_rpm_interpolates_and_clamps() {
        let steps = [step(45, &[1000, 1000]), step(55, &[1200, 1200])];
        assert!((mean_rpm_at(&steps, 50.0) - 1100.0).abs() < 0.5);
        assert!((mean_rpm_at(&steps, 5.0) - 1000.0).abs() < 0.5);
        assert!((mean_rpm_at(&steps, 120.0) - 1200.0).abs() < 0.5);
    }

    #[test]
    fn slow_fan_is_reported_by_index() {
        let steps = [step(45, &[1000, 600, 1010]), step(100, &[2000, 1200, 2010])];
        assert_eq!(slow_fans(&steps), vec![1]);
    }

    fn steady_at(readings: &[(f64, u16)]) -> Option<f64> {
        let mut trace = RpmTrace::default();
        let mut last = 0;
        (0..60).map(f64::from).find(|now| {
            if let Some((_, rpm)) = readings.iter().rev().find(|(at, _)| at <= now) {
                last = *rpm;
            }
            trace.push(vec![last], *now);
            trace.steady(*now)
        })
    }

    #[test]
    fn a_fan_that_turns_evenly_is_steady_although_its_readings_hardly_change() {
        // As reported by a wireless group slowed to its slowest, with a
        // pause in the reports before it.
        let slowed = [
            (0.0, 672),
            (14.0, 615),
            (15.0, 397),
            (16.0, 296),
            (18.0, 262),
            (19.0, 244),
            (20.0, 235),
            (21.0, 231),
            (34.0, 226),
        ];
        let at = steady_at(&slowed[3..]).unwrap();
        assert!((20.0..=26.0).contains(&at), "{at}");
        // Two values in turn, seconds apart, are one speed.
        let even = [(0.0, 376), (4.0, 377), (9.0, 376), (15.0, 377)];
        assert!(steady_at(&even).unwrap() <= 9.0);
    }

    #[test]
    fn a_pause_in_the_reports_is_not_taken_for_a_steady_fan() {
        let paused = [
            (0.0, 2000),
            (1.0, 1500),
            (2.0, 1480),
            (14.0, 900),
            (15.0, 600),
        ];
        assert!(steady_at(&paused).unwrap() > 15.0);
    }

    #[test]
    fn single_fan_group_reports_none() {
        assert!(slow_fans(&[step(100, &[400])]).is_empty());
    }
}
