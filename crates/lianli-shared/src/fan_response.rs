use crate::fan::interpolate_curve;
use serde::{Deserialize, Serialize};

/// How a channel on a curve reacts to its temperature reading. A curve without one
/// follows the reading as the controllers always have.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct CurveResponse {
    pub rise_seconds: f32,
    pub fall_seconds: f32,
    pub band_degrees: f32,
    pub up_percent_per_second: f32,
    pub down_percent_per_second: f32,
    pub hold_seconds: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_celsius: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsePreset {
    Fast,
    Balanced,
    Smooth,
}

impl ResponsePreset {
    pub fn response(self) -> CurveResponse {
        let (rise, fall, band, up, down, hold) = match self {
            Self::Fast => (8.0, 20.0, 1.5, 25.0, 5.0, 5.0),
            Self::Balanced => (25.0, 50.0, 2.5, 10.0, 2.0, 15.0),
            Self::Smooth => (45.0, 90.0, 4.0, 5.0, 1.0, 30.0),
        };
        CurveResponse {
            rise_seconds: rise,
            fall_seconds: fall,
            band_degrees: band,
            up_percent_per_second: up,
            down_percent_per_second: down,
            hold_seconds: hold,
            guard_celsius: None,
        }
    }
}

pub const MAX_TIME_CONSTANT_SECONDS: f32 = 120.0;
pub const MAX_HOLD_SECONDS: f32 = 120.0;
pub const MIN_RAMP_PERCENT_PER_SECOND: f32 = 0.5;
/// A CPU holding itself at a limit wobbles around it every second, so one sample over
/// the guard must not count as hot.
pub const GUARD_SECONDS: f32 = 3.0;
/// A guard may sit this far past where the curve tops out. A cooling mode puts
/// it just above the temperature a CPU holds itself at, and its curve can reach
/// full speed below that.
pub const GUARD_ABOVE_TOP_MAX: f32 = 10.0;

/// The response as a channel runs it: within safe limits and with a guard that fits
/// the curve, whatever the curve follows.
pub fn fitted(response: &CurveResponse, curve: &[(f32, f32)]) -> CurveResponse {
    let (bottom, top) = rising_span(curve);
    let span = top - bottom;
    let default_guard = top - (span / 5.0).min(5.0);
    let guard = response
        .guard_celsius
        .filter(|guard| (bottom..=top + GUARD_ABOVE_TOP_MAX).contains(guard))
        .unwrap_or(default_guard);
    let rise_seconds = bounded(response.rise_seconds, 0.0, MAX_TIME_CONSTANT_SECONDS);
    CurveResponse {
        rise_seconds,
        // Falling faster than it rises, the followed temperature would sit at the
        // dips of a reading that is hot most of the time.
        fall_seconds: bounded(
            response.fall_seconds,
            rise_seconds,
            MAX_TIME_CONSTANT_SECONDS,
        ),
        band_degrees: bounded(response.band_degrees, 0.0, span / 10.0),
        up_percent_per_second: bounded(
            response.up_percent_per_second,
            MIN_RAMP_PERCENT_PER_SECOND,
            f32::MAX,
        ),
        down_percent_per_second: bounded(
            response.down_percent_per_second,
            MIN_RAMP_PERCENT_PER_SECOND,
            f32::MAX,
        ),
        hold_seconds: bounded(response.hold_seconds, 0.0, MAX_HOLD_SECONDS),
        guard_celsius: Some(guard),
    }
}

/// From the curve's coolest point to where it first asks for its highest speed.
fn rising_span(curve: &[(f32, f32)]) -> (f32, f32) {
    let highest = curve.iter().map(|point| point.1).fold(f32::MIN, f32::max);
    let coolest = |points: &mut dyn Iterator<Item = f32>| points.fold(f32::MAX, f32::min);
    let bottom = coolest(&mut curve.iter().map(|point| point.0));
    let top = coolest(
        &mut curve
            .iter()
            .filter(|point| point.1 >= highest)
            .map(|point| point.0),
    );
    if curve.is_empty() || !(bottom.is_finite() && top.is_finite()) {
        return (100.0, 100.0);
    }
    (bottom, top.max(bottom))
}

fn bounded(value: f32, low: f32, high: f32) -> f32 {
    if value.is_nan() {
        low
    } else {
        value.clamp(low, high.max(low))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reaction {
    pub percent: f32,
    pub followed_celsius: f32,
}

#[derive(Debug, Clone, Default)]
pub struct ResponseState {
    running: Option<Running>,
}

#[derive(Debug, Clone)]
struct Running {
    slow_celsius: f32,
    aimed_at_celsius: f32,
    aim_percent: f32,
    sent_percent: f32,
    seconds_since_rise: f32,
    over_guard: bool,
    seconds_on_this_side: f32,
    guarding: bool,
}

impl ResponseState {
    /// `response` must come from `fitted`.
    pub fn step(
        &mut self,
        response: &CurveResponse,
        curve: &[(f32, f32)],
        raw_celsius: f32,
        dt_seconds: f32,
    ) -> Reaction {
        let guard = response.guard_celsius.unwrap_or(f32::MAX);
        let Some(state) = self.running.as_mut() else {
            let percent = interpolate_curve(curve, raw_celsius);
            self.running = Some(Running {
                slow_celsius: raw_celsius,
                aimed_at_celsius: raw_celsius,
                aim_percent: percent,
                sent_percent: percent,
                seconds_since_rise: 0.0,
                over_guard: raw_celsius >= guard,
                seconds_on_this_side: 0.0,
                guarding: false,
            });
            return Reaction {
                percent,
                followed_celsius: raw_celsius,
            };
        };
        let dt = bounded(dt_seconds, 0.0, f32::MAX);

        let time_constant = if raw_celsius > state.slow_celsius {
            response.rise_seconds
        } else {
            response.fall_seconds
        };
        let weight = if time_constant > 0.0 {
            1.0 - (-dt / time_constant).exp()
        } else {
            1.0
        };
        state.slow_celsius += (raw_celsius - state.slow_celsius) * weight;

        let over_guard = raw_celsius >= guard;
        if over_guard == state.over_guard {
            state.seconds_on_this_side += dt;
        } else {
            state.over_guard = over_guard;
            state.seconds_on_this_side = 0.0;
        }
        if state.seconds_on_this_side >= GUARD_SECONDS {
            state.guarding = state.over_guard;
        }

        let followed = if state.guarding {
            raw_celsius.max(state.slow_celsius)
        } else {
            state.slow_celsius
        };
        // The band holds back falls only. Held back both ways, a temperature that
        // settles just short of the band would leave the fans below the curve.
        let risen = followed > state.aimed_at_celsius;
        if risen || state.aimed_at_celsius - followed >= response.band_degrees {
            state.aim_percent = interpolate_curve(curve, followed);
            state.aimed_at_celsius = followed;
        }

        if state.aim_percent > state.sent_percent {
            let step = if state.guarding {
                f32::MAX
            } else {
                response.up_percent_per_second * dt
            };
            state.sent_percent = state.aim_percent.min(state.sent_percent + step);
            state.seconds_since_rise = 0.0;
        } else {
            state.seconds_since_rise += dt;
            if state.seconds_since_rise >= response.hold_seconds {
                let step = response.down_percent_per_second * dt;
                state.sent_percent = state.aim_percent.max(state.sent_percent - step);
            }
        }

        Reaction {
            percent: state.sent_percent,
            followed_celsius: followed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aio::PumpCurve;
    use crate::fan::FanCurve;

    const CPU_CURVE: [(f32, f32); 2] = [(40.0, 20.0), (85.0, 100.0)];
    const LIQUID_CURVE: [(f32, f32); 2] = [(30.0, 20.0), (45.0, 100.0)];

    fn run(
        state: &mut ResponseState,
        response: &CurveResponse,
        readings: impl IntoIterator<Item = f32>,
    ) -> Vec<f32> {
        readings
            .into_iter()
            .map(|raw| state.step(response, &CPU_CURVE, raw, 1.0).percent)
            .collect()
    }

    fn spiky(second: usize) -> f32 {
        if second % 10 < 2 {
            65.0
        } else {
            50.0
        }
    }

    #[test]
    fn spikes_barely_move_a_smooth_channel() {
        let response = fitted(&ResponsePreset::Smooth.response(), &CPU_CURVE);
        let mut state = ResponseState::default();
        let speeds = run(&mut state, &response, (0..600).map(spiky));
        let settled = &speeds[300..];

        let low = settled.iter().copied().fold(f32::MAX, f32::min);
        let high = settled.iter().copied().fold(f32::MIN, f32::max);
        assert!(high - low < 3.0, "speed moved between {low} and {high}");
        let changes = settled
            .windows(2)
            .filter(|pair| pair[0].round() != pair[1].round())
            .count();
        assert!(changes <= 5, "{changes} speed changes in five minutes");
    }

    #[test]
    fn a_sustained_step_is_followed_in_time() {
        let response = fitted(&ResponsePreset::Balanced.response(), &CPU_CURVE);
        let mut state = ResponseState::default();
        run(&mut state, &response, [45.0; 30]);
        let speeds = run(&mut state, &response, [70.0; 60]);

        let wanted = interpolate_curve(&CPU_CURVE, 70.0);
        let reached = speeds[59];
        assert!(
            (wanted - reached).abs() <= 5.0,
            "{reached}% a minute after a step that wants {wanted}%"
        );
        assert!(speeds[5] < wanted - 15.0, "the step was followed at once");
    }

    #[test]
    fn a_rise_smaller_than_the_band_is_still_followed() {
        let response = fitted(&ResponsePreset::Balanced.response(), &CPU_CURVE);
        let mut state = ResponseState::default();
        run(&mut state, &response, [60.0; 30]);
        let speeds = run(&mut state, &response, [61.5; 240]);
        let wanted = interpolate_curve(&CPU_CURVE, 61.5);
        assert!(
            (speeds[239] - wanted).abs() < 0.2,
            "{} of {wanted}",
            speeds[239]
        );
    }

    #[test]
    fn a_dip_smaller_than_the_band_does_not_lower_the_speed() {
        let response = fitted(&ResponsePreset::Balanced.response(), &CPU_CURVE);
        let mut state = ResponseState::default();
        let before = *run(&mut state, &response, [60.0; 30]).last().unwrap();
        let speeds = run(&mut state, &response, [58.0; 600]);
        assert!(speeds.iter().all(|speed| *speed == before));

        let lower = run(&mut state, &response, [56.0; 600]);
        assert!(lower[599] < before - 3.0);
        assert!(lower[599] >= interpolate_curve(&CPU_CURVE, 56.0));
    }

    #[test]
    fn the_guard_acts_after_three_seconds_and_not_on_one_sample() {
        let response = fitted(&ResponsePreset::Smooth.response(), &CPU_CURVE);
        assert_eq!(response.guard_celsius, Some(80.0));
        let mut state = ResponseState::default();
        let calm = *run(&mut state, &response, [60.0; 30]).last().unwrap();

        let after_one = run(&mut state, &response, [82.0, 60.0, 60.0, 60.0, 60.0]);
        assert!(after_one.iter().all(|speed| (speed - calm).abs() < 1.5));

        let hot = run(&mut state, &response, [82.0; 4]);
        assert!(hot[2] < calm + 6.0, "the guard acted early");
        assert!(hot[3] >= interpolate_curve(&CPU_CURVE, 82.0) - 0.5);
    }

    #[test]
    fn the_guard_lets_go_after_three_seconds_below_it() {
        let response = fitted(&ResponsePreset::Smooth.response(), &CPU_CURVE);
        let mut state = ResponseState::default();
        run(&mut state, &response, [60.0; 30]);
        run(&mut state, &response, [82.0; 10]);

        let followed = |state: &mut ResponseState, raw: f32| {
            state.step(&response, &CPU_CURVE, raw, 1.0).followed_celsius
        };
        assert_eq!(followed(&mut state, 82.0), 82.0);
        for _ in 0..4 {
            followed(&mut state, 60.0);
        }
        assert!(followed(&mut state, 84.0) < 80.0);
    }

    #[test]
    fn speed_falls_no_sooner_than_the_hold_and_no_faster_than_the_ramp() {
        let response = fitted(
            &CurveResponse {
                hold_seconds: 30.0,
                ..ResponsePreset::Balanced.response()
            },
            &CPU_CURVE,
        );
        let mut state = ResponseState::default();
        run(&mut state, &response, [50.0; 100]);
        let readings = [70.0; 40].into_iter().chain([45.0; 200]);
        let speeds = run(&mut state, &response, readings);

        let mut last_rise = 0;
        let mut falls = 0;
        for (second, pair) in speeds.windows(2).enumerate() {
            let change = pair[1] - pair[0];
            if change > 0.0 {
                last_rise = second + 1;
            } else if change < 0.0 {
                falls += 1;
                assert!(
                    second + 1 - last_rise >= 30,
                    "fell {} s after rising",
                    second + 1 - last_rise
                );
                assert!(change >= -response.down_percent_per_second - 0.001);
            }
        }
        assert!(falls > 0, "the speed never came back down");
        assert!(speeds[239] < speeds[39] - 20.0);
    }

    #[test]
    fn the_first_reading_sets_the_speed_directly() {
        let response = fitted(&ResponsePreset::Smooth.response(), &CPU_CURVE);
        let mut state = ResponseState::default();
        let first = state.step(&response, &CPU_CURVE, 70.0, 1.0);
        assert_eq!(first.percent, interpolate_curve(&CPU_CURVE, 70.0));
        assert_eq!(first.followed_celsius, 70.0);
    }

    #[test]
    fn values_out_of_range_are_clamped() {
        let wild = CurveResponse {
            rise_seconds: -4.0,
            fall_seconds: 900.0,
            band_degrees: 9.0,
            up_percent_per_second: 0.0,
            down_percent_per_second: f32::NAN,
            hold_seconds: 900.0,
            guard_celsius: Some(20.0),
        };
        let fit = fitted(&wild, &LIQUID_CURVE);
        assert_eq!(fit.rise_seconds, 0.0);
        assert_eq!(fit.fall_seconds, 120.0);
        assert_eq!(fit.band_degrees, 1.5);
        assert_eq!(fit.up_percent_per_second, 0.5);
        assert_eq!(fit.down_percent_per_second, 0.5);
        assert_eq!(fit.hold_seconds, 120.0);
        assert_eq!(fit.guard_celsius, Some(42.0));
    }

    #[test]
    fn the_default_guard_sits_below_the_top_of_the_curve() {
        let smooth = ResponsePreset::Smooth.response();
        assert_eq!(fitted(&smooth, &CPU_CURVE).guard_celsius, Some(80.0));
        assert_eq!(fitted(&smooth, &LIQUID_CURVE).guard_celsius, Some(42.0));
        let plateau = [(40.0, 20.0), (70.0, 100.0), (90.0, 100.0)];
        assert_eq!(fitted(&smooth, &plateau).guard_celsius, Some(65.0));
    }

    #[test]
    fn a_guard_a_little_above_where_the_curve_tops_out_is_kept() {
        // A mode's curve for a CPU that holds itself at 85.25 °C, in a mode
        // that already runs these fans at full speed under full load.
        let limited = [(45.0, 30.0), (82.2, 100.0), (86.25, 100.0), (90.25, 100.0)];
        let from_the_mode = CurveResponse {
            guard_celsius: Some(87.25),
            ..ResponsePreset::Fast.response()
        };
        assert_eq!(fitted(&from_the_mode, &limited).guard_celsius, Some(87.25));

        let far_above = CurveResponse {
            guard_celsius: Some(99.0),
            ..from_the_mode
        };
        assert_eq!(fitted(&far_above, &limited).guard_celsius, Some(77.2));
    }

    #[test]
    fn the_followed_temperature_never_falls_faster_than_it_rises() {
        let lopsided = CurveResponse {
            rise_seconds: 60.0,
            fall_seconds: 0.0,
            ..ResponsePreset::Smooth.response()
        };
        let fit = fitted(&lopsided, &CPU_CURVE);
        assert_eq!((fit.rise_seconds, fit.fall_seconds), (60.0, 60.0));

        // Hot two seconds in three: the guard never sees three in a row, so
        // only the followed temperature can bring the fans up.
        let mut state = ResponseState::default();
        let readings = (0..600).map(|second| if second % 3 == 2 { 50.0 } else { 84.0 });
        let speeds = run(&mut state, &fit, readings);
        assert!(
            speeds[599] > interpolate_curve(&CPU_CURVE, 70.0),
            "{}",
            speeds[599]
        );
    }

    #[test]
    fn the_speed_does_not_depend_on_how_often_the_channel_is_stepped() {
        let response = fitted(&ResponsePreset::Balanced.response(), &CPU_CURVE);
        let after = |dt: f32| {
            let mut state = ResponseState::default();
            state.step(&response, &CPU_CURVE, 50.0, dt);
            let steps = (40.0 / dt) as usize;
            (0..steps)
                .map(|_| state.step(&response, &CPU_CURVE, 70.0, dt).percent)
                .last()
                .unwrap()
        };
        let every_second = after(1.0);
        assert!((after(0.1) - every_second).abs() < 0.5);
        assert!((after(10.0) - every_second).abs() < 0.5);
    }

    #[test]
    fn a_guard_inside_the_curve_is_kept() {
        let chosen = CurveResponse {
            guard_celsius: Some(76.5),
            ..ResponsePreset::Fast.response()
        };
        assert_eq!(fitted(&chosen, &CPU_CURVE).guard_celsius, Some(76.5));
    }

    #[test]
    fn a_curve_saved_without_a_response_loads_without_one() {
        let fan: FanCurve =
            serde_json::from_str(r#"{"name":"a","curve":[[40.0,20.0],[85.0,100.0]]}"#).unwrap();
        assert_eq!(fan.response, None);
        assert!(!serde_json::to_string(&fan).unwrap().contains("response"));

        let pump: PumpCurve = serde_json::from_str(r#"{"curve":[[30.0,40.0]]}"#).unwrap();
        assert_eq!(pump.response, None);
        assert!(!serde_json::to_string(&pump).unwrap().contains("response"));
    }

    #[test]
    fn a_response_survives_saving_and_loading() {
        let response = CurveResponse {
            guard_celsius: Some(81.0),
            ..ResponsePreset::Balanced.response()
        };
        let fan = FanCurve {
            name: "a".into(),
            temp_source: None,
            temp_command: String::new(),
            curve: CPU_CURVE.to_vec(),
            response: Some(response),
            also: Vec::new(),
            from_mode: false,
        };
        let loaded: FanCurve = serde_json::from_str(&serde_json::to_string(&fan).unwrap()).unwrap();
        assert_eq!(loaded, fan);

        let preset_only = serde_json::to_string(&ResponsePreset::Fast.response()).unwrap();
        assert!(!preset_only.contains("guard_celsius"));
    }
}
