//! Chooses a mode's response by running candidates against the burst trace
//! through the filter the daemon runs.

use crate::limits::protection_floor;
use lianli_shared::fan::interpolate_curve;
use lianli_shared::fan_response::{fitted, CurveResponse, ResponsePreset, ResponseState};
use lianli_shared::tuning::{BurstPart, BurstTrace, ResponseFigures, TempSensor};

const TIME_FACTORS: [f32; 5] = [0.5, 0.75, 1.0, 1.5, 2.0];
const BAND_FACTORS: [f32; 3] = [0.75, 1.0, 1.5];
const HOLD_FACTORS: [f32; 3] = [0.5, 1.0, 2.0];
/// A sustained load counts as answered once the speed is this close to
/// what the curve asks at the reading the load settles on.
const ANSWER_MARGIN_PERCENT: f32 = 5.0;
/// The sudden load a response is tried on: this far under where the
/// protection floor begins to this far over where it levels off.
const STEP_BELOW_FLOOR_DEGREES: f32 = 15.0;
const STEP_ABOVE_FLOOR_DEGREES: f32 = 5.0;
const QUICKEN_FACTOR: f32 = 0.8;
const QUICKEN_STEPS: u32 = 15;
const CLOSING_SECONDS: f32 = 10.0;
/// Over a bursty part the mean speed may sit this far below what the
/// curve asks at the part's mean reading.
const STARVE_MARGIN_PERCENT: f32 = 10.0;
const STEADY_SECONDS: f32 = 30.0;
/// Movement smaller than this in one direction is not a change of speed.
const CHANGE_PERCENT: f32 = 1.0;
const BURSTY: [BurstPart; 3] = [
    BurstPart::ShortBursts,
    BurstPart::LongBursts,
    BurstPart::FewCores,
];

// The fan controller's own smoothing and hysteresis at their default
// settings, as controllers/fan.rs in the daemon applies them to a curve with
// no response. Only the comparison shown beside a tuned response uses it.
const PLAIN_SMOOTHING: f32 = 0.3;
const PLAIN_HYSTERESIS_DEGREES: f32 = 1.0;
const PLAIN_HYSTERESIS_PWM: u8 = 5;

pub struct Tuned {
    pub response: CurveResponse,
    pub figures: ResponseFigures,
}

/// The speed a channel on this curve would have sent at each sample.
pub fn replay(
    response: Option<&CurveResponse>,
    curve: &[(f32, f32)],
    trace: &BurstTrace,
) -> Vec<f32> {
    match response {
        Some(response) => with_response(&fitted(response, curve), curve, trace),
        None => plain(curve, trace),
    }
}

fn with_response(response: &CurveResponse, curve: &[(f32, f32)], trace: &BurstTrace) -> Vec<f32> {
    let mut state = ResponseState::default();
    let mut previous_s = None;
    trace
        .samples
        .iter()
        .map(|sample| {
            let since = previous_s.map_or(0.0, |previous| sample.at_s - previous);
            previous_s = Some(sample.at_s);
            state.step(response, curve, sample.cpu_c, since).percent
        })
        .collect()
}

fn plain(curve: &[(f32, f32)], trace: &BurstTrace) -> Vec<f32> {
    let mut smoothed: Option<f32> = None;
    let mut sent: Option<(u8, f32)> = None;
    trace
        .samples
        .iter()
        .map(|sample| {
            let celsius = smoothed.map_or(sample.cpu_c, |previous| {
                PLAIN_SMOOTHING * sample.cpu_c + (1.0 - PLAIN_SMOOTHING) * previous
            });
            smoothed = Some(celsius);
            let target = (interpolate_curve(curve, celsius) * 2.55) as u8;
            let pwm = match sent {
                Some((pwm, at_celsius))
                    if target.abs_diff(pwm) < PLAIN_HYSTERESIS_PWM
                        && (celsius - at_celsius).abs() < PLAIN_HYSTERESIS_DEGREES =>
                {
                    pwm
                }
                _ => target,
            };
            if sent.is_none_or(|(previous, _)| previous != pwm) {
                sent = Some((pwm, celsius));
            }
            f32::from(pwm) / 2.55
        })
        .collect()
}

/// How often the speed set off in a new direction. A climb in steps is one
/// change, however long it pauses on the way: what is heard as cycling is
/// the turning round.
pub fn changes(speeds: &[f32]) -> u32 {
    let Some(first) = speeds.first().copied() else {
        return 0;
    };
    let mut count = 0;
    let mut direction = 0.0f32;
    let mut turned_at = first;
    for speed in speeds.iter().copied().skip(1) {
        let moved = speed - turned_at;
        if direction == 0.0 {
            if moved.abs() >= CHANGE_PERCENT {
                direction = moved.signum();
                turned_at = speed;
                count += 1;
            }
        } else if moved * direction > 0.0 {
            turned_at = speed;
        } else if -moved * direction >= CHANGE_PERCENT {
            direction = -direction;
            turned_at = speed;
            count += 1;
        }
    }
    count
}

fn travel(speeds: &[f32]) -> f32 {
    speeds
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .sum()
}

fn part(trace: &BurstTrace, part: BurstPart) -> Option<std::ops::Range<usize>> {
    let first = trace
        .samples
        .iter()
        .position(|sample| sample.part == part)?;
    let last = trace
        .samples
        .iter()
        .rposition(|sample| sample.part == part)?;
    Some(first..last + 1)
}

fn mean(values: impl Iterator<Item = f32>) -> Option<f32> {
    let (sum, count) = values.fold((0.0, 0u32), |(sum, count), value| (sum + value, count + 1));
    (count > 0).then(|| sum / count as f32)
}

/// The closing stretch of a part, where whatever it did to the reading has settled.
fn tail(
    trace: &BurstTrace,
    range: &std::ops::Range<usize>,
    seconds: f32,
) -> std::ops::Range<usize> {
    let end_s = trace.samples[range.end - 1].at_s;
    let start = range
        .clone()
        .find(|index| trace.samples[*index].at_s > end_s - seconds)
        .unwrap_or(range.start);
    start..range.end
}

fn passes(speeds: &[f32], curve: &[(f32, f32)], trace: &BurstTrace, deadline_s: f32) -> bool {
    let raw =
        |range: std::ops::Range<usize>| trace.samples[range].iter().map(|sample| sample.cpu_c);
    let (Some(idle), Some(sustained)) = (
        part(trace, BurstPart::Idle),
        part(trace, BurstPart::Sustained),
    ) else {
        return false;
    };

    let closing = tail(trace, &sustained, CLOSING_SECONDS);
    let Some(settles_at) = mean(raw(closing)) else {
        return false;
    };
    let wanted = interpolate_curve(curve, settles_at) - ANSWER_MARGIN_PERCENT;
    let answered = sustained
        .clone()
        .find(|index| speeds[*index] >= wanted)
        .is_some_and(|index| {
            trace.samples[index].at_s - trace.samples[sustained.start].at_s <= deadline_s
        });

    let fed = BURSTY.iter().all(|bursty| {
        let Some(range) = part(trace, *bursty) else {
            return false;
        };
        let asked = mean(raw(range.clone())).map(|celsius| interpolate_curve(curve, celsius));
        let sent = mean(speeds[range].iter().copied());
        matches!((asked, sent), (Some(asked), Some(sent)) if sent >= asked - STARVE_MARGIN_PERCENT)
    });

    // The loop may still be warming or cooling there, so one direction of
    // movement is allowed. Turning round is not.
    let steady = [idle, sustained]
        .iter()
        .all(|range| changes(&speeds[tail(trace, range, STEADY_SECONDS)]) <= 1);

    answered && fed && steady
}

fn figures(run: &[f32], before: &[f32], trace: &BurstTrace, tuned: bool) -> ResponseFigures {
    let bursty: Vec<usize> = (0..trace.samples.len())
        .filter(|index| BURSTY.contains(&trace.samples[*index].part))
        .collect();
    let over = |speeds: &[f32]| -> (u32, u8, u8) {
        let seen: Vec<f32> = bursty.iter().map(|index| speeds[*index]).collect();
        let low = seen.iter().copied().fold(f32::MAX, f32::min);
        let high = seen.iter().copied().fold(f32::MIN, f32::max);
        if seen.is_empty() {
            return (0, 0, 0);
        }
        (changes(&seen), low.round() as u8, high.round() as u8)
    };
    let seconds = match (bursty.first(), bursty.last()) {
        (Some(first), Some(last)) => trace.samples[*last].at_s - trace.samples[*first].at_s,
        _ => 0.0,
    };
    let (changes, low_percent, high_percent) = over(run);
    let (before_changes, before_low_percent, before_high_percent) = over(before);
    ResponseFigures {
        minutes: seconds / 60.0,
        changes,
        low_percent,
        high_percent,
        before_changes,
        before_low_percent,
        before_high_percent,
        tuned,
    }
}

/// Whether a load that suddenly makes this sensor hot has the curve near its
/// protection floor by the deadline. Replayed in one-second steps from cool.
fn protects_in_time(
    response: &CurveResponse,
    curve: &[(f32, f32)],
    sensor: TempSensor,
    deadline_s: f32,
) -> bool {
    let (from, knots) = protection_floor(sensor);
    let hot = knots[1].0 + STEP_ABOVE_FLOOR_DEGREES;
    let wanted = knots[1].1 - ANSWER_MARGIN_PERCENT;
    let mut state = ResponseState::default();
    state.step(response, curve, from - STEP_BELOW_FLOOR_DEGREES, 0.0);
    (0..deadline_s as u32).any(|_| state.step(response, curve, hot, 1.0).percent >= wanted)
}

/// The response, quickened as far as it takes to protect the hardware when
/// a load starts. A calm response is a comfort, so it gives way.
pub fn prompt_enough(
    response: &CurveResponse,
    curve: &[(f32, f32)],
    sensor: TempSensor,
    deadline_s: f32,
) -> CurveResponse {
    let slowest_ramp = ResponsePreset::Smooth.response().up_percent_per_second;
    let mut quickened = *response;
    for _ in 0..QUICKEN_STEPS {
        if protects_in_time(&fitted(&quickened, curve), curve, sensor, deadline_s) {
            return quickened;
        }
        quickened.rise_seconds *= QUICKEN_FACTOR;
        quickened.up_percent_per_second = quickened.up_percent_per_second.max(slowest_ramp);
    }
    ResponsePreset::Fast.response()
}

/// What a response somebody else chose does on the trace.
pub fn judge(
    response: &CurveResponse,
    curve: &[(f32, f32)],
    trace: &BurstTrace,
) -> ResponseFigures {
    let run = replay(Some(response), curve, trace);
    figures(&run, &replay(None, curve, trace), trace, true)
}

/// The calmest response near the mode's starting values that still answers a
/// sustained load by the mode's deadline. `guard` is the mode's own, where it has one.
pub fn tune(
    start: ResponsePreset,
    deadline_s: f32,
    guard: Option<f32>,
    curve: &[(f32, f32)],
    trace: &BurstTrace,
) -> Tuned {
    let starting = fitted(
        &CurveResponse {
            guard_celsius: guard,
            ..start.response()
        },
        curve,
    );
    let candidates = TIME_FACTORS.iter().flat_map(|time| {
        BAND_FACTORS
            .iter()
            .flat_map(move |band| HOLD_FACTORS.iter().map(move |hold| (*time, *band, *hold)))
    });
    let best = candidates
        .filter_map(|(time, band, hold)| {
            let candidate = fitted(
                &CurveResponse {
                    rise_seconds: starting.rise_seconds * time,
                    fall_seconds: starting.fall_seconds * time,
                    band_degrees: starting.band_degrees * band,
                    hold_seconds: starting.hold_seconds * hold,
                    ..starting
                },
                curve,
            );
            let run = replay(Some(&candidate), curve, trace);
            passes(&run, curve, trace, deadline_s).then(|| (changes(&run), candidate, run))
        })
        .min_by(|a, b| {
            let key = |entry: &(u32, CurveResponse, Vec<f32>)| {
                (entry.0 as f32, travel(&entry.2), entry.1.rise_seconds)
            };
            key(a)
                .partial_cmp(&key(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

    let before = replay(None, curve, trace);
    match best {
        Some((_, response, run)) => Tuned {
            response,
            figures: figures(&run, &before, trace, true),
        },
        None => {
            let run = replay(Some(&starting), curve, trace);
            Tuned {
                response: starting,
                figures: figures(&run, &before, trace, false),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::burst::{burst_at, BURST_SECONDS};
    use lianli_shared::tuning::BurstSample;

    /// Full speed lies above where the CPU below sits under load, as in a mode's
    /// curve for a CPU that holds itself at a limit, so the guard stays out of it.
    const CURVE: [(f32, f32); 2] = [(40.0, 20.0), (90.0, 100.0)];

    /// A CPU whose reading jumps to just under 85 °C with its load and wobbles while idle.
    fn trace() -> BurstTrace {
        let mut seed = 7u32;
        let mut wobble = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((seed >> 16) % 1000) as f32 / 1000.0
        };
        let samples = (0..BURST_SECONDS)
            .map(|second| {
                let ask = burst_at(f64::from(second)).unwrap();
                let cpu_c = match (ask.loaded, ask.few_cores) {
                    (true, false) => 84.0 + wobble(),
                    (true, true) => 70.0 + 2.0 * wobble(),
                    (false, _) => 48.0 + 10.0 * wobble() * wobble(),
                };
                BurstSample {
                    at_s: second as f32,
                    cpu_c,
                    cpu_w: None,
                    part: ask.part,
                    loaded: ask.loaded,
                }
            })
            .collect();
        BurstTrace { samples }
    }

    fn smooth() -> CurveResponse {
        fitted(&ResponsePreset::Smooth.response(), &CURVE)
    }

    #[test]
    fn changes_are_runs_of_movement_and_not_ticks() {
        let speeds = [30.0, 31.0, 32.0, 33.0, 33.0, 33.0, 32.0, 31.0, 31.2];
        assert_eq!(changes(&speeds), 2);
        assert_eq!(changes(&[40.0; 30]), 0);
        assert_eq!(changes(&[40.0, 60.0, 40.0, 60.0, 40.0]), 4);
        assert_eq!(changes(&[30.0, 32.0, 32.0, 34.0, 33.7, 36.0]), 1);
    }

    #[test]
    fn a_curve_with_no_response_changes_speed_far_more_often_than_a_smooth_one() {
        let trace = trace();
        let plain = replay(None, &CURVE, &trace);
        let calm = replay(Some(&smooth()), &CURVE, &trace);
        assert_eq!(plain.len(), trace.samples.len());
        let (plain, calm) = (changes(&plain), changes(&calm));
        assert!(plain > 40, "{plain} changes with no response");
        assert!(calm < 15, "{calm} changes with a smooth response");
    }

    #[test]
    fn quiet_is_tuned_calmer_than_performance_and_both_calmer_than_no_response() {
        let trace = trace();
        let quiet = tune(ResponsePreset::Smooth, 90.0, None, &CURVE, &trace).figures;
        let performance = tune(ResponsePreset::Fast, 25.0, None, &CURVE, &trace).figures;
        let normal = tune(ResponsePreset::Balanced, 60.0, None, &CURVE, &trace).figures;
        assert!(quiet.tuned && normal.tuned && performance.tuned);
        assert!(
            quiet.changes < normal.changes && normal.changes < performance.changes,
            "{quiet:?} {normal:?} {performance:?}"
        );
        assert!(
            performance.changes < performance.before_changes,
            "{performance:?}"
        );
        assert!(quiet.changes * 8 < quiet.before_changes, "{quiet:?}");
        assert!(
            quiet.high_percent - quiet.low_percent
                < quiet.before_high_percent - quiet.before_low_percent
        );
        assert!((quiet.minutes - 400.0 / 60.0).abs() < 0.05);
    }

    #[test]
    fn a_tuned_response_answers_the_sustained_load_within_its_deadline() {
        let trace = trace();
        let sustained = trace
            .samples
            .iter()
            .position(|sample| sample.part == BurstPart::Sustained)
            .unwrap();
        let wanted = interpolate_curve(&CURVE, 84.5);
        for (start, deadline) in [
            (ResponsePreset::Smooth, 90.0),
            (ResponsePreset::Balanced, 60.0),
            (ResponsePreset::Fast, 25.0),
        ] {
            let tuned = tune(start, deadline, None, &CURVE, &trace);
            let speeds = replay(Some(&tuned.response), &CURVE, &trace);
            let reached = speeds[sustained..]
                .iter()
                .position(|speed| *speed >= wanted - 5.0)
                .expect("the sustained load was never answered");
            assert!(
                reached as f32 <= deadline,
                "{reached} s against {deadline} s"
            );
        }
    }

    #[test]
    fn a_loop_still_cooling_through_the_idle_part_does_not_count_as_unsteady() {
        let mut trace = trace();
        for sample in &mut trace.samples {
            sample.cpu_c += 12.0 * (-sample.at_s / 90.0).exp();
        }
        let tuned = tune(ResponsePreset::Smooth, 90.0, Some(89.0), &CURVE, &trace);
        assert!(tuned.figures.tuned);
    }

    #[test]
    fn a_guard_given_by_the_mode_is_kept_in_the_tuned_response() {
        let tuned = tune(ResponsePreset::Smooth, 90.0, Some(87.0), &CURVE, &trace());
        assert_eq!(tuned.response.guard_celsius, Some(87.0));
    }

    #[test]
    fn a_deadline_no_candidate_can_meet_keeps_the_starting_values_untuned() {
        let tuned = tune(ResponsePreset::Smooth, 0.5, None, &CURVE, &trace());
        assert!(!tuned.figures.tuned);
        assert_eq!(tuned.response, smooth());
    }

    #[test]
    fn a_trace_too_short_to_judge_keeps_the_starting_values_untuned() {
        let mut trace = trace();
        trace.samples.truncate(200);
        let tuned = tune(ResponsePreset::Balanced, 60.0, None, &CURVE, &trace);
        assert!(!tuned.figures.tuned);
        assert_eq!(
            tuned.response,
            fitted(&ResponsePreset::Balanced.response(), &CURVE)
        );
    }
}
