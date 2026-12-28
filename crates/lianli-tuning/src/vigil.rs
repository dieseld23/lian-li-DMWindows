//! What ends any test: the user, an app that went quiet, a reading or a fan
//! group that is gone, and heat.

use crate::conductor::{reading, AbortReason, ClientInput, Observation};
use crate::cooldown::Temperatures;
use crate::limits::{
    APP_SILENCE_SECONDS, DEVICE_LOSS_SECONDS, IDLE_GPU_LOSS_SECONDS, SENSOR_LOSS_SECONDS,
};
use lianli_shared::tuning::TempSensor;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub(crate) struct Vigil {
    pub started: f64,
    last_valid: BTreeMap<TempSensor, f64>,
    last_present: Vec<f64>,
    pub temperatures: Temperatures,
}

impl Vigil {
    pub fn new(sensors: impl Iterator<Item = TempSensor>, groups: usize, now: f64) -> Self {
        let last_valid: BTreeMap<_, _> = sensors.map(|sensor| (sensor, now)).collect();
        Self {
            started: now,
            temperatures: Temperatures::new(last_valid.keys().copied()),
            last_valid,
            last_present: vec![now; groups],
        }
    }

    pub fn see(&mut self, obs: &Observation) {
        self.temperatures.see(obs);
        for (sensor, seen) in &mut self.last_valid {
            if reading(obs, *sensor).is_some() {
                *seen = obs.now_s;
            }
        }
        for (seen, rpm) in self.last_present.iter_mut().zip(&obs.rpm) {
            if rpm.is_some() {
                *seen = obs.now_s;
            }
        }
    }

    /// `limit` is how warm each sensor may get, and `lasts_s` how long the
    /// test may take.
    pub fn reason(
        &self,
        obs: &Observation,
        client: &ClientInput,
        lasts_s: f64,
        limit: fn(TempSensor) -> f32,
    ) -> Option<AbortReason> {
        let now = obs.now_s;
        if client.cancel {
            return Some(AbortReason::Cancelled);
        }
        if client.resumed {
            return Some(AbortReason::Resumed);
        }
        if now - self.started > lasts_s {
            return Some(AbortReason::Timeout);
        }
        if now - client.last_seen_s.unwrap_or(self.started) > APP_SILENCE_SECONDS {
            return Some(AbortReason::AppSilent);
        }
        if self
            .last_present
            .iter()
            .any(|seen| now - seen > DEVICE_LOSS_SECONDS)
        {
            return Some(AbortReason::DeviceLost);
        }
        let over = self
            .last_valid
            .keys()
            .find(|sensor| reading(obs, **sensor).is_some_and(|value| value >= limit(**sensor)));
        if let Some(sensor) = over {
            return Some(AbortReason::HardLimit(*sensor));
        }
        let lost = self.last_valid.iter().find(|(sensor, seen)| {
            let allowed = if **sensor == TempSensor::Gpu {
                IDLE_GPU_LOSS_SECONDS
            } else {
                SENSOR_LOSS_SECONDS
            };
            now - **seen > allowed
        });
        lost.map(|(sensor, _)| AbortReason::SensorLost(*sensor))
    }
}
