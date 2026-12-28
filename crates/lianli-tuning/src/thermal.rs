use crate::limits::EXPONENT;

const MIN_RATIO: f32 = 0.05;

#[derive(Debug, Clone, PartialEq)]
pub struct FitPoint {
    /// Each group's speed as a fraction of its full-speed rpm.
    pub rpm_ratio: Vec<f32>,
    pub rise: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    pub base: f32,
    pub sensitivity: Vec<f32>,
    pub residual: Option<f32>,
}

/// How much a slowed group counts against cooling. Zero at full speed.
pub fn feature(rpm_ratio: f32) -> f32 {
    rpm_ratio.clamp(MIN_RATIO, 1.0).powf(-EXPONENT) - 1.0
}

/// The speed-dependent part of a fitted rise.
pub fn slowdown(fit: &Fit, rpm_ratio: &[f32]) -> f32 {
    fit.sensitivity
        .iter()
        .zip(rpm_ratio)
        .map(|(sensitivity, ratio)| sensitivity * feature(*ratio))
        .sum()
}

pub fn predict(fit: &Fit, rpm_ratio: &[f32]) -> f32 {
    fit.base + slowdown(fit, rpm_ratio)
}

/// Least squares with every coefficient held at or above zero.
pub fn fit(points: &[FitPoint], check: Option<&FitPoint>) -> Option<Fit> {
    let groups = points.first()?.rpm_ratio.len();
    if points.len() < groups + 1 || points.iter().any(|point| point.rpm_ratio.len() != groups) {
        return None;
    }
    let rows: Vec<Vec<f64>> = points
        .iter()
        .map(|point| {
            std::iter::once(1.0)
                .chain(
                    point
                        .rpm_ratio
                        .iter()
                        .map(|ratio| f64::from(feature(*ratio))),
                )
                .collect()
        })
        .collect();
    let rises: Vec<f64> = points.iter().map(|point| f64::from(point.rise)).collect();
    let mut active = vec![true; groups + 1];
    let coefficients = loop {
        let solved = solve_active(&rows, &rises, &active)?;
        let worst = (0..solved.len())
            .filter(|index| active[*index] && solved[*index] < 0.0)
            .min_by(|a, b| solved[*a].total_cmp(&solved[*b]));
        match worst {
            Some(index) => active[index] = false,
            None => break solved,
        }
    };
    let mut fitted = Fit {
        base: coefficients[0] as f32,
        sensitivity: coefficients[1..]
            .iter()
            .map(|value| *value as f32)
            .collect(),
        residual: None,
    };
    fitted.residual = check.map(|point| (predict(&fitted, &point.rpm_ratio) - point.rise).abs());
    Some(fitted)
}

/// A fit from points at which every group ran at about the same speed: as if
/// they were one group, with an even share of the effect to each.
pub fn fit_together(points: &[FitPoint]) -> Option<Fit> {
    let groups = points.first()?.rpm_ratio.len();
    if groups == 0 || points.iter().any(|point| point.rpm_ratio.len() != groups) {
        return None;
    }
    let as_one: Vec<FitPoint> = points
        .iter()
        .map(|point| FitPoint {
            rpm_ratio: vec![point.rpm_ratio.iter().sum::<f32>() / groups as f32],
            rise: point.rise,
        })
        .collect();
    let one = fit(&as_one, None)?;
    Some(Fit {
        base: one.base,
        sensitivity: vec![one.sensitivity[0] / groups as f32; groups],
        residual: None,
    })
}

fn solve_active(rows: &[Vec<f64>], rises: &[f64], active: &[bool]) -> Option<Vec<f64>> {
    let columns: Vec<usize> = (0..active.len()).filter(|index| active[*index]).collect();
    let size = columns.len();
    let mut matrix = vec![vec![0.0f64; size + 1]; size];
    for (row, rise) in rows.iter().zip(rises) {
        for (i, column_i) in columns.iter().enumerate() {
            for (j, column_j) in columns.iter().enumerate() {
                matrix[i][j] += row[*column_i] * row[*column_j];
            }
            matrix[i][size] += row[*column_i] * rise;
        }
    }
    for (i, row) in matrix.iter_mut().enumerate() {
        row[i] += 1e-9;
    }
    for pivot in 0..size {
        let best = (pivot..size)
            .max_by(|a, b| matrix[*a][pivot].abs().total_cmp(&matrix[*b][pivot].abs()))?;
        matrix.swap(pivot, best);
        if matrix[pivot][pivot].abs() < 1e-12 {
            return None;
        }
        let pivot_row = matrix[pivot].clone();
        for (other, row) in matrix.iter_mut().enumerate() {
            if other == pivot {
                continue;
            }
            let factor = row[pivot] / pivot_row[pivot];
            for (value, pivot_value) in row.iter_mut().zip(&pivot_row).skip(pivot) {
                *value -= factor * pivot_value;
            }
        }
    }
    let mut solution = vec![0.0f64; active.len()];
    for (i, column) in columns.iter().enumerate() {
        solution[*column] = matrix[i][size] / matrix[i][i];
    }
    Some(solution)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUTH_BASE: f32 = 6.0;
    const TRUTH: [f32; 3] = [4.0, 0.5, 0.0];

    fn truth(ratios: &[f32]) -> f32 {
        TRUTH_BASE
            + ratios
                .iter()
                .zip(TRUTH)
                .map(|(ratio, sensitivity)| sensitivity * feature(*ratio))
                .sum::<f32>()
    }

    fn quick_ratios() -> Vec<Vec<f32>> {
        vec![
            vec![1.0, 1.0, 1.0],
            vec![0.4, 1.0, 1.0],
            vec![1.0, 0.4, 1.0],
            vec![1.0, 1.0, 0.4],
        ]
    }

    fn points(rise: impl Fn(usize, &[f32]) -> f32) -> Vec<FitPoint> {
        quick_ratios()
            .into_iter()
            .enumerate()
            .map(|(index, rpm_ratio)| FitPoint {
                rise: rise(index, &rpm_ratio),
                rpm_ratio,
            })
            .collect()
    }

    fn check(rise: f32) -> FitPoint {
        FitPoint {
            rpm_ratio: vec![0.65; 3],
            rise,
        }
    }

    #[test]
    fn recovers_known_coefficients() {
        let fitted = fit(&points(|_, r| truth(r)), Some(&check(truth(&[0.65; 3])))).unwrap();
        assert!((fitted.base - TRUTH_BASE).abs() < 0.05);
        for (got, want) in fitted.sensitivity.iter().zip(TRUTH) {
            assert!((got - want).abs() < 0.05, "{fitted:?}");
        }
        assert!(fitted.residual.unwrap() < 0.1);
    }

    #[test]
    fn tolerates_noise() {
        let noise = [0.3, -0.3, 0.3, -0.3];
        let fitted = fit(&points(|index, r| truth(r) + noise[index]), None).unwrap();
        assert!((fitted.base - TRUTH_BASE).abs() < 0.5);
        for (got, want) in fitted.sensitivity.iter().zip(TRUTH) {
            assert!((got - want).abs() < 0.6, "{fitted:?}");
        }
        assert!(fitted.residual.is_none());
    }

    #[test]
    fn never_negative() {
        let fitted = fit(
            &points(|index, r| truth(r) - if index == 3 { 0.4 } else { 0.0 }),
            None,
        )
        .unwrap();
        assert_eq!(fitted.sensitivity[2], 0.0);
        assert!(fitted.sensitivity.iter().all(|value| *value >= 0.0));
        assert!(fitted.base >= 0.0);
    }

    #[test]
    fn flags_non_additive_plant() {
        let coupled = |r: &[f32]| truth(r) + 15.0 * feature(r[0]) * feature(r[1]);
        let fitted = fit(
            &points(|_, r| coupled(r)),
            Some(&check(coupled(&[0.65; 3]))),
        )
        .unwrap();
        assert!(fitted.residual.unwrap() > 2.0, "{fitted:?}");
    }

    #[test]
    fn too_few_points_is_none() {
        let few = points(|_, r| truth(r));
        assert!(fit(&few[..3], None).is_none());
    }

    #[test]
    fn predict_matches_truth_after_fit() {
        let fitted = fit(&points(|_, r| truth(r)), None).unwrap();
        let ratios = [0.5, 0.8, 0.3];
        assert!((predict(&fitted, &ratios) - truth(&ratios)).abs() < 0.1);
    }
}
