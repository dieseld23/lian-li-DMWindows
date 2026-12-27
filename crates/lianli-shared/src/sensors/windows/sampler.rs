//! Samples the motherboard's sensor chip and the drives on a thread of its
//! own, so a slow answer from either never holds up whoever reads a sensor.
//! The thread exists only while something keeps asking.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(250);
/// A sensor nobody has read for this long is no longer sampled.
pub(crate) const IDLE_AFTER: Duration = Duration::from_secs(20);

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Work {
    pub board: bool,
    pub all_drives: bool,
    pub drives: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Demand {
    board: Option<Instant>,
    all_drives: Option<Instant>,
    drives: HashMap<String, Instant>,
}

impl Demand {
    /// Forgets what nobody asked for lately. `None` when nothing is left.
    pub(crate) fn current(&mut self, now: Instant) -> Option<Work> {
        let wanted = |asked: &Instant| now.saturating_duration_since(*asked) < IDLE_AFTER;
        self.board = self.board.filter(wanted);
        self.all_drives = self.all_drives.filter(wanted);
        self.drives.retain(|_, asked| wanted(asked));
        let mut drives: Vec<String> = self.drives.keys().cloned().collect();
        drives.sort();
        let work = Work {
            board: self.board.is_some(),
            all_drives: self.all_drives.is_some(),
            drives,
        };
        (work != Work::default()).then_some(work)
    }
}

struct Sampler {
    demand: Option<Demand>,
    running: bool,
    stopping: bool,
}

static SAMPLER: Mutex<Sampler> = Mutex::new(Sampler {
    demand: None,
    running: false,
    stopping: false,
});

fn sampler() -> MutexGuard<'static, Sampler> {
    SAMPLER.lock().unwrap_or_else(|error| error.into_inner())
}

fn run() {
    loop {
        let now = Instant::now();
        let work = {
            let mut sampler = sampler();
            let work = sampler
                .demand
                .as_mut()
                .and_then(|demand| demand.current(now));
            match work {
                Some(work) if !sampler.stopping => work,
                _ => {
                    sampler.running = false;
                    return;
                }
            }
        };
        if work.board {
            super::superio::live::sample(now);
        }
        super::drive_temp::sample(work.all_drives, &work.drives, now);
        std::thread::sleep(TICK);
    }
}

fn ask(mark: impl FnOnce(&mut Demand, Instant)) {
    let mut sampler = sampler();
    if sampler.stopping {
        return;
    }
    mark(
        sampler.demand.get_or_insert_with(Demand::default),
        Instant::now(),
    );
    if sampler.running {
        return;
    }
    // Detached on purpose: the thread ends by itself once nothing has been
    // asked for within `IDLE_AFTER`, and `stop` waits for it at shutdown.
    let spawned = std::thread::Builder::new()
        .name("hardware-sensors".into())
        .spawn(run);
    sampler.running = spawned.is_ok();
}

pub(crate) fn want_board() {
    ask(|demand, now| demand.board = Some(now));
}

pub(crate) fn want_drive(identity: &str) {
    ask(|demand, now| {
        demand.drives.insert(identity.to_owned(), now);
    });
}

pub(crate) fn want_all_drives() {
    ask(|demand, now| demand.all_drives = Some(now));
}

/// Lets sampling start again after `stop`, for a daemon that restarts in place.
pub(crate) fn resume() {
    sampler().stopping = false;
}

/// Ends sampling and waits, at most `wait`, for the thread to finish its round.
pub(crate) fn stop(wait: Duration) {
    sampler().stopping = true;
    let deadline = Instant::now() + wait;
    while sampler().running && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demand_lapses_when_nobody_asks_any_more() {
        let start = Instant::now();
        let mut demand = Demand {
            board: Some(start),
            all_drives: None,
            drives: HashMap::from([
                ("B#1".to_string(), start),
                ("A#1".to_string(), start + Duration::from_secs(15)),
            ]),
        };
        assert_eq!(
            demand.current(start + Duration::from_secs(10)),
            Some(Work {
                board: true,
                all_drives: false,
                drives: vec!["A#1".into(), "B#1".into()],
            })
        );
        assert_eq!(
            demand.current(start + Duration::from_secs(25)),
            Some(Work {
                board: false,
                all_drives: false,
                drives: vec!["A#1".into()],
            })
        );
        assert_eq!(demand.current(start + Duration::from_secs(40)), None);
        assert!(demand.drives.is_empty());
    }
}
