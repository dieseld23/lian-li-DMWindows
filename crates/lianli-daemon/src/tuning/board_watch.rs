use super::runner::{watched, Extra};
use lianli_shared::fan::{FanGroup, FanSpeed};
use lianli_shared::sensors::SensorInfo;
use lianli_tuning::watch::Watch;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use tracing::info;

const READ_EVERY: Duration = Duration::from_secs(5);
const READING_MAX_AGE: Duration = Duration::from_secs(60);
/// Board sensors are still being identified when the daemon has only just
/// started, so the list is taken once more after this long.
const LIST_AGAIN_AFTER: Duration = Duration::from_secs(20);

/// Raises the fans of an applied cooling mode while a board or drive
/// temperature is too high for them.
pub struct BoardWatch {
    extras: Vec<Extra>,
    watch: Watch,
    demand: f32,
    read_at: Option<Instant>,
    list_again_at: Option<Instant>,
    listing: Option<Receiver<Vec<SensorInfo>>>,
}

impl BoardWatch {
    /// `None` when no group follows a cooling mode, so nothing is read then.
    pub fn for_groups(groups: &[FanGroup], sensors: &[SensorInfo], now: Instant) -> Option<Self> {
        let any = groups
            .iter()
            .flat_map(|group| &group.speeds)
            .any(follows_a_mode);
        any.then(|| Self {
            extras: watched(sensors),
            watch: Watch::default(),
            demand: 0.0,
            read_at: None,
            list_again_at: Some(now + LIST_AGAIN_AFTER),
            listing: None,
        })
    }

    /// Reads the parts when it is time to. `list` is asked at most once, on a
    /// thread of its own that ends with it: it can take longer than the fan
    /// loop may pause.
    pub fn refresh(&mut self, now: Instant, list: fn() -> Vec<SensorInfo>) {
        if self.list_again_at.is_some_and(|at| now >= at) {
            self.list_again_at = None;
            let (listed, listing) = mpsc::channel();
            std::thread::spawn(move || listed.send(list()));
            self.listing = Some(listing);
        }
        if let Some(sensors) = self.listing.as_ref().and_then(|list| list.try_recv().ok()) {
            self.listing = None;
            let again = watched(&sensors);
            if again.len() > self.extras.len() {
                self.extras = again;
            }
        }
        let due = self
            .read_at
            .is_none_or(|at| now.saturating_duration_since(at) >= READ_EVERY);
        if !due {
            return;
        }
        self.read_at = Some(now);
        for extra in &mut self.extras {
            extra.read(READING_MAX_AGE);
        }
        let readings = self
            .extras
            .iter()
            .filter_map(|extra| Some((extra.name.as_str(), extra.celsius?)));
        let before = self.demand > 0.0;
        self.demand = self.watch.demand(readings);
        let holding = self.demand > 0.0;
        if holding && !before {
            let parts: Vec<&str> = self.watch.holding().collect();
            info!(
                "Raising the cooling mode's fans to cool: {}",
                parts.join(", ")
            );
        } else if before && !holding {
            info!(
                "Board and drive temperatures are fine again; the cooling mode has the fans back"
            );
        }
    }

    /// The group's speeds with the slots a cooling mode drives moved towards
    /// full speed.
    pub fn raise(&self, group: &FanGroup, speeds: [u8; 4]) -> [u8; 4] {
        raised(self.demand, group, speeds)
    }
}

fn follows_a_mode(speed: &FanSpeed) -> bool {
    matches!(speed, FanSpeed::Curve(name) if super::apply::is_mode_curve(name))
}

fn raised(demand: f32, group: &FanGroup, mut speeds: [u8; 4]) -> [u8; 4] {
    if demand <= 0.0 {
        return speeds;
    }
    for (speed, slot) in speeds.iter_mut().zip(&group.speeds) {
        if follows_a_mode(slot) {
            let left = f32::from(255 - *speed);
            *speed = speed.saturating_add((left * demand.min(1.0)).ceil() as u8);
        }
    }
    speeds
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(names: [&str; 4]) -> FanGroup {
        FanGroup {
            device_id: Some("wireless:aa".into()),
            temp_source: None,
            speeds: names.map(|name| FanSpeed::Curve(name.into())),
        }
    }

    #[test]
    fn only_slots_a_mode_drives_are_raised_and_full_demand_means_full_speed() {
        let group = group(["Tuned 1", "Tuned 2", "My curve", "Tuned up"]);
        let speeds = [28, 100, 28, 28];
        assert_eq!(raised(0.0, &group, speeds), speeds);
        assert_eq!(raised(1.0, &group, speeds), [255, 255, 28, 28]);
        let half = raised(0.5, &group, speeds);
        assert!(half[0] > 140 && half[0] < 144, "{half:?}");
        assert_eq!(&half[2..], &[28, 28]);
    }

    #[test]
    fn without_a_cooling_mode_nothing_is_watched() {
        let now = Instant::now();
        let own = group(["My curve"; 4]);
        assert!(BoardWatch::for_groups(&[own], &[], now).is_none());
        let tuned = group(["Tuned 3", "off", "off", "off"]);
        assert!(BoardWatch::for_groups(&[tuned], &[], now).is_some());
    }

    #[test]
    fn a_board_identified_late_is_picked_up_from_one_later_listing() {
        use lianli_shared::sensors::{SensorName, SensorSource, Unit};
        use std::sync::atomic::{AtomicUsize, Ordering};
        static LISTS: AtomicUsize = AtomicUsize::new(0);
        fn list() -> Vec<SensorInfo> {
            LISTS.fetch_add(1, Ordering::SeqCst);
            vec![SensorInfo {
                source: SensorSource::Hwmon {
                    name: "lianli-test-unavailable".into(),
                    label: "MOS".into(),
                    device_path: String::new(),
                },
                sensor_name: Some(SensorName::new("Motherboard", "MOS")),
                display_name: None,
                divider: 1,
                unit: Unit::C,
                current_value: Some(40.0),
            }]
        }
        let start = Instant::now();
        let tuned = group(["Tuned 1"; 4]);
        let mut watch = BoardWatch::for_groups(&[tuned], &[], start).unwrap();
        for second in 0..19 {
            watch.refresh(start + Duration::from_secs(second), list);
        }
        assert_eq!(LISTS.load(Ordering::SeqCst), 0);
        for tick in 0..500 {
            watch.refresh(start + Duration::from_secs(20 + tick), list);
            if !watch.extras.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(watch.extras.len(), 1);
        assert_eq!(LISTS.load(Ordering::SeqCst), 1);
        // The part cannot be read here, and that asks for nothing.
        assert_eq!(watch.demand, 0.0);
    }
}
