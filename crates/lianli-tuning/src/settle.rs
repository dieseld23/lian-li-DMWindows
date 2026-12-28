use crate::limits::{SETTLE_TOLERANCE, SETTLE_WINDOW_SECONDS};

const MIN_SPAN_SECONDS: f32 = 30.0;
const PREFIX_MIN_SPAN_SECONDS: f32 = 25.0;
const TREND_WINDOW_SECONDS: f32 = 30.0;
const LATEST_WINDOW_SECONDS: f32 = 10.0;
const TREND_DEGREES: f32 = 0.2;
const COARSE_STEP_DEGREES: f32 = 0.5;
const COARSE_HOLD_SECONDS: f32 = 120.0;
const TAU_MIN: f32 = 20.0;
const TAU_MAX: f32 = 600.0;
const TAU_STEPS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettleEstimate {
    pub asymptote: f32,
    pub tau_s: f32,
    pub converged: bool,
}

/// Estimates where a reading is heading from its samples since a step change,
/// as `(seconds since the step, reading)`.
pub fn estimate(samples: &[(f32, f32)]) -> Option<SettleEstimate> {
    let (first, last) = (samples.first()?.0, samples.last()?.0);
    if last - first < MIN_SPAN_SECONDS {
        return None;
    }
    let (asymptote, tau_s) = fit(samples)?;
    let earlier = [SETTLE_WINDOW_SECONDS, SETTLE_WINDOW_SECONDS / 2.0].map(|back| {
        let end = samples.partition_point(|sample| sample.0 <= last - back);
        let prefix = &samples[..end];
        let spans = prefix
            .last()
            .is_some_and(|sample| sample.0 - first >= PREFIX_MIN_SPAN_SECONDS);
        spans.then(|| fit(prefix)).flatten().map(|fit| fit.0)
    });
    let converged = earlier
        .iter()
        .all(|value| value.is_some_and(|value| (value - asymptote).abs() < SETTLE_TOLERANCE))
        && earlier[0]
            .zip(earlier[1])
            .is_some_and(|(a, b)| (a - b).abs() < SETTLE_TOLERANCE)
        && heads_onward(samples, asymptote);
    Some(SettleEstimate {
        asymptote,
        tau_s,
        converged,
    })
}

// Coarse readings sit on plateaus that fit a curve already finished. A reading
// that is still climbing cannot be heading below where it is now, nor a falling
// one above.
fn heads_onward(samples: &[(f32, f32)], asymptote: f32) -> bool {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return false;
    };
    let mean = |from: f32, to: f32| {
        let window: Vec<f32> = samples
            .iter()
            .filter(|sample| sample.0 >= from && sample.0 <= to)
            .map(|sample| sample.1)
            .collect();
        window.iter().sum::<f32>() / window.len().max(1) as f32
    };
    let recent = |seconds: f32| {
        samples
            .iter()
            .filter(move |sample| sample.0 >= last.0 - seconds)
    };
    let highest = recent(LATEST_WINDOW_SECONDS)
        .map(|sample| sample.1)
        .fold(f32::MIN, f32::max);
    let lowest = recent(LATEST_WINDOW_SECONDS)
        .map(|sample| sample.1)
        .fold(f32::MAX, f32::min);
    let early = mean(first.0, first.0 + TREND_WINDOW_SECONDS);
    let latest = mean(last.0 - LATEST_WINDOW_SECONDS, last.0);
    let onward = if latest - early > TREND_DEGREES {
        asymptote >= highest - SETTLE_TOLERANCE
    } else if early - latest > TREND_DEGREES {
        asymptote <= lowest + SETTLE_TOLERANCE
    } else {
        true
    };
    // In whole degrees a slow creep cannot be told from a standstill, so such a
    // reading counts as settled only after holding one value for a long while.
    let held = recent(COARSE_HOLD_SECONDS).all(|sample| sample.1 == last.1)
        && last.0 - first.0 >= COARSE_HOLD_SECONDS;
    onward && (!coarse(samples) || held)
}

fn coarse(samples: &[(f32, f32)]) -> bool {
    let mut values: Vec<f32> = samples.iter().map(|sample| sample.1).collect();
    values.sort_by(f32::total_cmp);
    values.dedup();
    values
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .fold(None, |least: Option<f32>, gap| {
            Some(least.map_or(gap, |least| least.min(gap)))
        })
        .is_some_and(|step| step >= COARSE_STEP_DEGREES)
}

fn fit(samples: &[(f32, f32)]) -> Option<(f32, f32)> {
    let start = samples.first()?.0;
    let n = samples.len() as f64;
    let mean_y = samples
        .iter()
        .map(|sample| f64::from(sample.1))
        .sum::<f64>()
        / n;
    let mut best: Option<(f64, f32, f32)> = None;
    for step in 0..TAU_STEPS {
        let tau = TAU_MIN * (TAU_MAX / TAU_MIN).powf(step as f32 / (TAU_STEPS - 1) as f32);
        let decay = |t: f32| f64::from((-(t - start) / tau).exp());
        let mean_x = samples.iter().map(|sample| decay(sample.0)).sum::<f64>() / n;
        let (mut sxx, mut sxy) = (0.0f64, 0.0f64);
        for sample in samples {
            let dx = decay(sample.0) - mean_x;
            sxx += dx * dx;
            sxy += dx * (f64::from(sample.1) - mean_y);
        }
        if sxx < 1e-9 {
            continue;
        }
        let amplitude = sxy / sxx;
        let asymptote = mean_y - amplitude * mean_x;
        let error: f64 = samples
            .iter()
            .map(|sample| {
                let residual = f64::from(sample.1) - asymptote - amplitude * decay(sample.0);
                residual * residual
            })
            .sum();
        if best.is_none_or(|(least, _, _)| error < least) {
            best = Some((error, asymptote as f32, tau));
        }
    }
    best.map(|(_, asymptote, tau)| (asymptote, tau))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dither(i: usize) -> f32 {
        ((i * 7919) % 11) as f32 / 11.0 * 0.3 - 0.15
    }

    fn exponential(seconds: usize, step: f32) -> Vec<(f32, f32)> {
        (0..seconds)
            .map(|i| {
                let t = i as f32;
                let value = 40.0 + (30.0 - 40.0) * (-t / 90.0).exp() + dither(i);
                (t, (value / step).round() * step)
            })
            .collect()
    }

    #[test]
    fn recovers_asymptote_of_quantized_noisy_exponential() {
        let estimate = estimate(&exponential(240, 0.1)).unwrap();
        assert!((estimate.asymptote - 40.0).abs() < 0.3, "{estimate:?}");
        assert!(estimate.converged);
    }

    #[test]
    fn integer_quantization_still_estimates() {
        let estimate = estimate(&exponential(180, 1.0)).unwrap();
        assert!((estimate.asymptote - 40.0).abs() < 1.0, "{estimate:?}");
    }

    #[test]
    fn steady_ramp_never_converges() {
        let ramp: Vec<_> = (0..300)
            .map(|i| (i as f32, 30.0 + 0.02 * i as f32))
            .collect();
        assert!(!estimate(&ramp).unwrap().converged);
    }

    #[test]
    fn flat_series_converges_to_itself() {
        let flat: Vec<_> = (0..90).map(|i| (i as f32, 35.0)).collect();
        let estimate = estimate(&flat).unwrap();
        assert!((estimate.asymptote - 35.0).abs() < 0.05);
        assert!(estimate.converged);
    }

    #[test]
    fn coarse_readings_do_not_converge_below_where_they_already_are() {
        // A slow 3 °C rise read in whole degrees sits on plateaus that look settled.
        let series: Vec<(f32, f32)> = (0..=240)
            .map(|i| {
                let t = i as f32;
                (t, (30.0 + 3.0 * (1.0 - (-t / 300.0).exp())).round())
            })
            .collect();
        for end in [150, 180, 208, 240] {
            let estimate = estimate(&series[..=end]).unwrap();
            let latest = series[end].1;
            assert!(
                !estimate.converged || estimate.asymptote >= latest - 0.3,
                "at {end} s: {estimate:?} with the reading already at {latest}"
            );
        }
    }

    #[test]
    fn too_short_is_none() {
        let short: Vec<_> = (0..20).map(|i| (i as f32, 35.0)).collect();
        assert!(estimate(&short).is_none());
    }
}
