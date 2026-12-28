//! Protection for parts no curve follows: a CPU that holds itself at a limit
//! shows nothing of a board or drive heating up behind slow fans.

use crate::limits::board_ceiling;
use std::collections::BTreeSet;

/// How far below its first figure a part must cool before the fans are let go.
const RELEASE_BELOW: f32 = 5.0;
/// Where a part has reached its first figure the fans go at least this far
/// towards full speed, so that holding on until it has cooled does something.
const FIRST_STEP: f32 = 0.25;

/// Where a part starts raising the fans, and where it wants them at full.
/// Power stages are rated to 125 °C and boards throttle near 100. Drives are
/// commonly rated to 70. No limit is published for the chipset.
fn band(name: &str) -> Option<(f32, f32)> {
    let ceiling = board_ceiling(name);
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("chipset") || lower.starts_with("pch") {
        Some((75.0, 85.0))
    } else if lower == "system" {
        None
    } else if ceiling.is_some() {
        Some((85.0, 95.0))
    } else {
        Some((60.0, 68.0))
    }
}

/// Which parts are holding the fans up at the moment.
#[derive(Debug, Default)]
pub struct Watch {
    holding: BTreeSet<String>,
}

impl Watch {
    /// How far towards full speed the parts read so far want the fans, from 0
    /// to 1. A part missing from `readings` asks for nothing and lets go.
    pub fn demand<'a>(&mut self, readings: impl IntoIterator<Item = (&'a str, f32)>) -> f32 {
        let mut still = BTreeSet::new();
        let mut most = 0.0f32;
        for (name, celsius) in readings {
            let Some((from, full)) = band(name) else {
                continue;
            };
            let holds = self.holding.contains(name) && celsius > from - RELEASE_BELOW;
            if celsius < from && !holds {
                continue;
            }
            let along = ((celsius - from) / (full - from)).clamp(0.0, 1.0);
            most = most.max(FIRST_STEP + (1.0 - FIRST_STEP) * along);
            still.insert(name.to_owned());
        }
        self.holding = still;
        most
    }

    pub fn holding(&self) -> impl Iterator<Item = &str> {
        self.holding.iter().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hot_part_asks_for_more_the_hotter_it_is() {
        let ask = |name: &str, celsius: f32| Watch::default().demand([(name, celsius)]);
        for (name, from, full) in [
            ("MOS", 85.0, 95.0),
            ("Chipset A", 75.0, 85.0),
            ("Some drive 2TB", 60.0, 68.0),
        ] {
            assert_eq!(ask(name, from - 0.5), 0.0, "{name}");
            assert_eq!(ask(name, from), 0.25, "{name}");
            assert!(ask(name, (from + full) / 2.0) > 0.5, "{name}");
            assert_eq!(ask(name, full), 1.0, "{name}");
            assert_eq!(ask(name, full + 20.0), 1.0, "{name}");
        }
    }

    #[test]
    fn a_part_lets_go_only_five_degrees_below_where_it_began() {
        let mut watch = Watch::default();
        assert_eq!(watch.demand([("MOS", 84.0)]), 0.0);
        assert!(watch.demand([("MOS", 86.0)]) > 0.3);
        assert_eq!(watch.demand([("MOS", 81.0)]), 0.25);
        assert_eq!(watch.demand([("MOS", 80.0)]), 0.0);
        assert_eq!(watch.demand([("MOS", 84.0)]), 0.0);
    }

    #[test]
    fn the_hottest_part_decides_and_a_missing_reading_asks_for_nothing() {
        let mut watch = Watch::default();
        assert_eq!(watch.demand([("MOS", 86.0), ("Drive", 68.0)]), 1.0);
        assert_eq!(watch.holding().count(), 2);
        assert_eq!(watch.demand([]), 0.0);
        assert_eq!(watch.holding().count(), 0);
    }
}
