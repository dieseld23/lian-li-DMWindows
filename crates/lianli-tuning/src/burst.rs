//! The load pattern of a calibration's burst step.

use lianli_shared::tuning::BurstPart;

struct Part {
    part: BurstPart,
    seconds: f64,
    /// Seconds loaded and seconds idle in each cycle. No cycle means the
    /// load is never on, and no idle time means it is never off.
    on_off: (f64, f64),
    few_cores: bool,
}

const PARTS: [Part; 5] = [
    Part {
        part: BurstPart::Idle,
        seconds: 60.0,
        on_off: (0.0, 0.0),
        few_cores: false,
    },
    Part {
        part: BurstPart::ShortBursts,
        seconds: 120.0,
        on_off: (5.0, 5.0),
        few_cores: false,
    },
    Part {
        part: BurstPart::LongBursts,
        seconds: 160.0,
        on_off: (20.0, 20.0),
        few_cores: false,
    },
    Part {
        part: BurstPart::FewCores,
        seconds: 120.0,
        on_off: (10.0, 10.0),
        few_cores: true,
    },
    Part {
        part: BurstPart::Sustained,
        seconds: 120.0,
        on_off: (1.0, 0.0),
        few_cores: false,
    },
];

pub const BURST_SECONDS: u32 = 580;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstAsk {
    pub part: BurstPart,
    pub loaded: bool,
    /// The load runs on a quarter of the threads, as a game would.
    pub few_cores: bool,
}

/// What the burst step asks for this long after it began. `None` once it is over.
pub fn burst_at(elapsed_s: f64) -> Option<BurstAsk> {
    let mut start = 0.0;
    for part in &PARTS {
        let into = elapsed_s - start;
        if into < part.seconds {
            let (on, off) = part.on_off;
            return Some(BurstAsk {
                part: part.part,
                loaded: on > 0.0 && into.max(0.0) % (on + off) < on,
                few_cores: part.few_cores,
            });
        }
        start += part.seconds;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(second: u32) -> (BurstPart, bool, bool) {
        let ask = burst_at(f64::from(second)).expect("inside the step");
        (ask.part, ask.loaded, ask.few_cores)
    }

    #[test]
    fn the_pattern_is_idle_then_short_long_and_few_core_bursts_then_a_sustained_load() {
        assert_eq!(asked(0), (BurstPart::Idle, false, false));
        assert_eq!(asked(59), (BurstPart::Idle, false, false));
        assert_eq!(asked(60), (BurstPart::ShortBursts, true, false));
        assert_eq!(asked(64), (BurstPart::ShortBursts, true, false));
        assert_eq!(asked(65), (BurstPart::ShortBursts, false, false));
        assert_eq!(asked(70), (BurstPart::ShortBursts, true, false));
        assert_eq!(asked(180), (BurstPart::LongBursts, true, false));
        assert_eq!(asked(199), (BurstPart::LongBursts, true, false));
        assert_eq!(asked(200), (BurstPart::LongBursts, false, false));
        assert_eq!(asked(340), (BurstPart::FewCores, true, true));
        assert_eq!(asked(350), (BurstPart::FewCores, false, true));
        assert_eq!(asked(460), (BurstPart::Sustained, true, false));
        assert_eq!(asked(579), (BurstPart::Sustained, true, false));
        assert_eq!(burst_at(580.0), None);
    }

    #[test]
    fn the_parts_add_up_to_the_length_the_estimate_counts() {
        let total: f64 = PARTS.iter().map(|part| part.seconds).sum();
        assert_eq!(total, f64::from(BURST_SECONDS));
    }
}
