//! How long the fans stay at full after a test has warmed the PC: until it is
//! about as cool as it was before.

use crate::conductor::{reading, Observation};
use crate::limits::{IDLE_GPU_LOSS_SECONDS, RECOVERY_MARGIN, SENSOR_LOSS_SECONDS};
use lianli_shared::tuning::{CoolingGoal, TempSensor};
use std::collections::BTreeMap;

/// No test loads the PC this early.
const BEFORE_SECONDS: f64 = 10.0;
/// An idle CPU moves by a few degrees on its own.
const COOLED_MARGIN: f32 = 5.0;
/// Long enough to tell cool from one low reading.
pub const COOL_HOLD_SECONDS: f64 = 5.0;
/// A PC that something else keeps warm gets its own fan settings back.
pub const COOLDOWN_MAX_SECONDS: f64 = 180.0;

/// Cool enough even when the test began on a warm PC.
fn cool_enough(sensor: TempSensor) -> f32 {
    match sensor {
        TempSensor::Cpu => 60.0,
        TempSensor::Liquid => 40.0,
        TempSensor::Gpu => 55.0,
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Temperatures {
    sensors: Vec<TempSensor>,
    began: Option<f64>,
    before: BTreeMap<TempSensor, f32>,
    latest: BTreeMap<TempSensor, (f64, f32)>,
}

impl Temperatures {
    pub fn new(sensors: impl Iterator<Item = TempSensor>) -> Self {
        Self {
            sensors: sensors.collect(),
            ..Self::default()
        }
    }

    pub fn see(&mut self, obs: &Observation) {
        let began = *self.began.get_or_insert(obs.now_s);
        for sensor in &self.sensors {
            let Some(celsius) = reading(obs, *sensor) else {
                continue;
            };
            self.latest.insert(*sensor, (obs.now_s, celsius));
            if obs.now_s - began <= BEFORE_SECONDS {
                let before = self.before.entry(*sensor).or_insert(celsius);
                *before = before.max(celsius);
            }
        }
    }

    fn goal(&self, sensor: TempSensor) -> f32 {
        let enough = cool_enough(sensor);
        self.before
            .get(&sensor)
            .map_or(enough, |before| (before + COOLED_MARGIN).min(enough))
    }

    fn latest(&self, sensor: TempSensor, now: f64) -> Option<f32> {
        let allowed = if sensor == TempSensor::Gpu {
            IDLE_GPU_LOSS_SECONDS
        } else {
            SENSOR_LOSS_SECONDS
        };
        self.latest
            .get(&sensor)
            .filter(|(at, _)| now - at <= allowed)
            .map(|(_, celsius)| *celsius)
    }

    /// The sensor that has furthest to go, with what it has to come down to.
    pub fn warmest(&self, now: f64) -> Option<CoolingGoal> {
        let over = self.sensors.iter().filter_map(|sensor| {
            let goal_c = self.goal(*sensor);
            let excess = self.latest(*sensor, now)? - goal_c;
            (excess > 0.0).then_some((excess, *sensor, goal_c))
        });
        over.max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, sensor, goal_c)| CoolingGoal { sensor, goal_c })
    }

    /// A temperature that cannot be read is not a cool one.
    fn cool(&self, obs: &Observation) -> bool {
        let read = |sensor: &TempSensor| self.latest(*sensor, obs.now_s).is_some();
        self.warmest(obs.now_s).is_none()
            && self.sensors.iter().all(read)
            && obs
                .extras
                .iter()
                .all(|extra| extra.celsius <= extra.ceiling - RECOVERY_MARGIN)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Cooldown {
    since: f64,
    cool_since: Option<f64>,
}

impl Cooldown {
    pub fn new(now: f64) -> Self {
        Self {
            since: now,
            cool_since: None,
        }
    }

    pub fn is_over(&mut self, temperatures: &Temperatures, obs: &Observation) -> bool {
        let now = obs.now_s;
        self.cool_since = temperatures
            .cool(obs)
            .then(|| self.cool_since.unwrap_or(now));
        self.left(now) <= 0.0
    }

    /// The most seconds it can still take.
    pub fn left(&self, now: f64) -> f64 {
        let longest = self.since + COOLDOWN_MAX_SECONDS - now;
        let held = self.cool_since.map(|since| since + COOL_HOLD_SECONDS - now);
        held.map_or(longest, |held| held.min(longest)).max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conductor::ExtraReading;

    fn observed(now_s: f64, cpu_c: Option<f32>, gpu_c: Option<f32>) -> Observation {
        Observation {
            now_s,
            cpu_c,
            gpu_c,
            ..Observation::default()
        }
    }

    /// Seconds until the cooldown ends, for a PC that began at 45 and 35 °C.
    fn lasts(after: impl Fn(f64) -> Observation) -> f64 {
        let mut temperatures = Temperatures::new([TempSensor::Cpu, TempSensor::Gpu].into_iter());
        for second in 0..20 {
            temperatures.see(&observed(f64::from(second), Some(45.0), Some(35.0)));
        }
        let mut cooldown = Cooldown::new(100.0);
        for second in 0..1000 {
            let obs = after(f64::from(second));
            let obs = Observation {
                now_s: 100.0 + f64::from(second),
                ..obs
            };
            temperatures.see(&obs);
            if cooldown.is_over(&temperatures, &obs) {
                return f64::from(second);
            }
        }
        panic!("it never ended");
    }

    #[test]
    fn it_ends_as_soon_as_every_temperature_is_back_down() {
        let cool = lasts(|_| observed(0.0, Some(46.0), Some(35.0)));
        assert_eq!(cool, COOL_HOLD_SECONDS);
        // 85 °C, and one degree less every second: 50 °C after 35 of them.
        let cpu = lasts(|t| observed(0.0, Some((85.0 - t as f32).max(44.0)), Some(35.0)));
        assert_eq!(cpu, 35.0 + COOL_HOLD_SECONDS);
        let gpu = lasts(|t| observed(0.0, Some(45.0), Some((70.0 - t as f32).max(34.0))));
        assert_eq!(gpu, 30.0 + COOL_HOLD_SECONDS);
    }

    #[test]
    fn one_low_reading_does_not_end_it() {
        let flickers = |t: f64| if t % 4.0 == 0.0 { 48.0 } else { 70.0 };
        let lasted = lasts(|t| observed(0.0, Some(flickers(t)), Some(35.0)));
        assert_eq!(lasted, COOLDOWN_MAX_SECONDS);
    }

    #[test]
    fn a_pc_that_stays_warm_or_cannot_be_read_waits_for_the_longest_time() {
        let warm = lasts(|_| observed(0.0, Some(70.0), Some(35.0)));
        assert_eq!(warm, COOLDOWN_MAX_SECONDS);
        let blind = lasts(|_| observed(0.0, None, Some(35.0)));
        assert_eq!(blind, COOLDOWN_MAX_SECONDS);
        let board = lasts(|_| Observation {
            extras: vec![ExtraReading {
                name: "VRM".into(),
                celsius: 97.0,
                ceiling: 100.0,
            }],
            ..observed(0.0, Some(45.0), Some(35.0))
        });
        assert_eq!(board, COOLDOWN_MAX_SECONDS);
    }

    #[test]
    fn a_test_begun_on_a_warm_pc_still_cools_it() {
        let mut temperatures = Temperatures::new([TempSensor::Cpu].into_iter());
        temperatures.see(&observed(0.0, Some(75.0), None));
        assert_eq!(
            temperatures.warmest(0.0),
            Some(CoolingGoal {
                sensor: TempSensor::Cpu,
                goal_c: 60.0
            })
        );
    }
}
