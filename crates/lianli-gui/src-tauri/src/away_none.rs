//! Stands in where the app cannot tell whether someone uses the PC.

pub fn unused_seconds() -> Option<f64> {
    None
}

pub fn cpu_times() -> Option<(u64, u64)> {
    None
}

/// Keeps the PC from going to sleep by itself for as long as it lives.
pub struct Awake;

impl Awake {
    pub fn hold() -> Self {
        Self
    }
}
