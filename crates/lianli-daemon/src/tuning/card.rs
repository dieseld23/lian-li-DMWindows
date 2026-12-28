//! Holds the graphics card's fans for a Sound part, and sees to it that the
//! card gets them back however the part ends.

use parking_lot::{Condvar, Mutex};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{error, info, warn};

/// A request that is not renewed for this long came from a run that hangs.
const RENEW_WITHIN: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_millis(500);
const TRIES: u8 = 5;
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// What the owner needs of a card. The real one is the driver's.
pub trait CardFans: Send {
    fn slowest_percent(&self) -> u8;
    fn set(&mut self, percent: u8) -> anyhow::Result<()>;
    fn give_back(&mut self) -> anyhow::Result<()>;
    fn rpm(&self) -> Option<u16>;
}

#[cfg(windows)]
impl CardFans for lianli_devices::nvidia_fans::NvidiaFans {
    fn slowest_percent(&self) -> u8 {
        Self::slowest_percent(self)
    }
    fn set(&mut self, percent: u8) -> anyhow::Result<()> {
        Self::set(self, percent)
    }
    fn give_back(&mut self) -> anyhow::Result<()> {
        Self::give_back(self)
    }
    fn rpm(&self) -> Option<u16> {
        Self::rpm(self)
    }
}

/// The card's fans, where there is one card whose fans can be set.
pub fn open() -> Option<Box<dyn CardFans>> {
    #[cfg(windows)]
    match lianli_devices::nvidia_fans::NvidiaFans::open() {
        Ok(card) => return Some(Box::new(card)),
        Err(error) => info!("The graphics card's fans cannot be set: {error:#}"),
    }
    None
}

/// As [`open`], also for a card whose fans are held by hand.
pub fn open_held() -> Option<Box<dyn CardFans>> {
    #[cfg(windows)]
    match lianli_devices::nvidia_fans::NvidiaFans::open_as_it_is() {
        Ok(card) => return Some(Box::new(card)),
        Err(error) => warn!("The graphics card could not be reached: {error:#}"),
    }
    None
}

/// Lies beside the configuration while the card's fans are held.
pub fn marker(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("card_fans_held")
}

/// Gives back a card that an earlier daemon died with.
pub fn recover(profile_path: &Path, open: impl FnOnce() -> Option<Box<dyn CardFans>>) {
    let marker = marker(profile_path);
    if !marker.exists() {
        return;
    }
    warn!("The last daemon ended while it held the graphics card's fans");
    match open() {
        Some(mut card) => {
            finish(card.as_mut(), &marker);
        }
        None => error!("The graphics card's fans could not be given back. Restart the PC"),
    };
}

/// A card that keeps its fans held is sent to full speed: loud, but safe.
fn finish(card: &mut dyn CardFans, marker: &Path) -> bool {
    for attempt in 1..=TRIES {
        match card.give_back() {
            Ok(()) => {
                info!("The graphics card controls its fans again");
                if let Err(error) = std::fs::remove_file(marker) {
                    warn!("The mark of held fans could not be removed: {error}");
                }
                return true;
            }
            Err(error) => warn!("Giving the card's fans back, attempt {attempt}: {error:#}"),
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    error!("The graphics card's fans could not be given back. Restart the PC");
    if let Err(error) = card.set(100) {
        error!("Nor could they be sent to full speed: {error:#}");
    }
    false
}

#[derive(Default)]
struct Asked {
    percent: Option<(u8, Instant)>,
    rpm: Option<u16>,
    stop: bool,
    /// The card did not take its fans back.
    stuck: bool,
}

/// Sets what it is asked for, and gives the card back when nobody asks any
/// more. It runs beside the test, so that a test that hangs cannot keep it.
pub struct CardOwner {
    asked: Arc<(Mutex<Asked>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    slowest_percent: u8,
}

impl CardOwner {
    pub fn new(mut card: Box<dyn CardFans>, marker: PathBuf) -> Self {
        let slowest_percent = card.slowest_percent();
        let asked = Arc::new((Mutex::new(Asked::default()), Condvar::new()));
        let shared = Arc::clone(&asked);
        let thread = std::thread::spawn(move || own(card.as_mut(), &marker, &shared));
        Self {
            asked,
            thread: Some(thread),
            slowest_percent,
        }
    }

    pub fn slowest_percent(&self) -> u8 {
        self.slowest_percent
    }

    /// The speed wanted now, or none for the card's own control.
    pub fn ask(&self, percent: Option<u8>) {
        let (asked, wake) = &*self.asked;
        asked.lock().percent = percent.map(|percent| (percent, Instant::now()));
        wake.notify_all();
    }

    pub fn rpm(&self) -> Option<u16> {
        self.asked.0.lock().rpm
    }

    /// The card has not taken its fans back, and nothing asks for them.
    pub fn stuck(&self) -> bool {
        self.asked.0.lock().stuck
    }

    /// Waits until the card has its fans back. Returns whether it has.
    pub fn close(mut self) -> bool {
        self.end();
        !self.asked.0.lock().stuck
    }

    fn end(&mut self) {
        self.asked.0.lock().stop = true;
        self.asked.1.notify_all();
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                error!("The owner of the graphics card's fans panicked");
                self.asked.0.lock().stuck = true;
            }
        }
    }
}

impl Drop for CardOwner {
    fn drop(&mut self) {
        self.end();
    }
}

fn own(card: &mut dyn CardFans, marker: &Path, shared: &(Mutex<Asked>, Condvar)) {
    let (asked, wake) = shared;
    let mut held: Option<u8> = None;
    let mut refused = false;
    let mut tried_at: Option<Instant> = None;
    loop {
        let (wanted, stop) = {
            let mut asked = asked.lock();
            if !asked.stop {
                wake.wait_for(&mut asked, LOOK_EVERY);
            }
            let fresh = asked
                .percent
                .filter(|(_, at)| at.elapsed() < RENEW_WITHIN && !refused);
            (fresh.map(|(percent, _)| percent), asked.stop)
        };
        match wanted.filter(|_| !stop) {
            Some(percent) if held != Some(percent) => {
                // Marked before the first speed is set, so that no moment is
                // left in which a crash would go unnoticed.
                let marked = held.is_some() || std::fs::write(marker, b"").is_ok();
                let set = if marked {
                    card.set(percent)
                } else {
                    Err(anyhow::anyhow!("the mark could not be written"))
                };
                held = Some(percent);
                if let Err(error) = set {
                    warn!("The graphics card's fans could not be set: {error:#}");
                    refused = true;
                }
            }
            Some(_) => {}
            // Tried again and again until the card has its fans back.
            None if held.is_some()
                && (stop || tried_at.is_none_or(|at| at.elapsed() >= TRY_AGAIN_AFTER)) =>
            {
                let back = finish(card, marker);
                asked.lock().stuck = !back;
                refused |= !back;
                tried_at = Some(Instant::now());
                if back {
                    held = None;
                    tried_at = None;
                }
            }
            None => {}
        }
        asked.lock().rpm = card.rpm();
        if stop {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct State {
        manual: Option<u8>,
        set: Vec<u8>,
        /// Refusals still to come before it takes its fans back.
        stubborn: u8,
        /// Whether the mark was there each time a speed was set.
        marked: Vec<bool>,
    }

    struct Card {
        state: Arc<Mutex<State>>,
        marker: PathBuf,
    }

    impl CardFans for Card {
        fn slowest_percent(&self) -> u8 {
            30
        }
        fn set(&mut self, percent: u8) -> anyhow::Result<()> {
            let mut state = self.state.lock();
            state.manual = Some(percent);
            state.set.push(percent);
            let marked = self.marker.exists();
            state.marked.push(marked);
            Ok(())
        }
        fn give_back(&mut self) -> anyhow::Result<()> {
            let mut state = self.state.lock();
            if state.stubborn > 0 {
                state.stubborn -= 1;
                anyhow::bail!("not yet");
            }
            state.manual = None;
            Ok(())
        }
        fn rpm(&self) -> Option<u16> {
            self.state
                .lock()
                .manual
                .map(|percent| u16::from(percent) * 30)
        }
    }

    fn rig(
        stubborn: u8,
    ) -> (
        tempfile::TempDir,
        Arc<Mutex<State>>,
        PathBuf,
        Box<dyn CardFans>,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let marker = marker(&directory.path().join("cooling_profile.json"));
        let state = Arc::new(Mutex::new(State {
            stubborn,
            ..State::default()
        }));
        let card = Box::new(Card {
            state: Arc::clone(&state),
            marker: marker.clone(),
        });
        (directory, state, marker, card)
    }

    fn wait_for(what: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !what() {
            assert!(Instant::now() < until, "it never happened");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn the_card_gets_its_fans_back_when_the_test_ends() {
        let (_directory, state, marker, card) = rig(2);
        let owner = CardOwner::new(card, marker.clone());
        owner.ask(Some(40));
        wait_for(|| state.lock().manual == Some(40));
        assert!(state.lock().marked[0], "marked only after it was set");
        assert!(owner.close());
        assert_eq!(state.lock().manual, None);
        assert!(!marker.exists());
    }

    #[test]
    fn a_test_that_hangs_loses_the_card() {
        let (_directory, state, marker, card) = rig(0);
        let owner = CardOwner::new(card, marker.clone());
        owner.ask(Some(60));
        wait_for(|| state.lock().manual == Some(60));
        wait_for(|| state.lock().manual.is_none());
        wait_for(|| !marker.exists());
    }

    #[test]
    fn a_card_that_keeps_its_speed_is_told_and_stays_marked() {
        let (_directory, state, marker, card) = rig(u8::MAX);
        let owner = CardOwner::new(card, marker.clone());
        owner.ask(Some(40));
        wait_for(|| state.lock().manual == Some(40));
        owner.ask(None);
        wait_for(|| owner.stuck());
        assert_eq!(state.lock().manual, Some(100), "loud, but safe");
        assert!(!owner.close());
        assert!(marker.exists());
    }

    #[test]
    fn a_card_that_gives_in_later_is_no_longer_stuck() {
        let (_directory, state, marker, card) = rig(TRIES + 1);
        let owner = CardOwner::new(card, marker.clone());
        owner.ask(Some(40));
        wait_for(|| state.lock().manual == Some(40));
        owner.ask(None);
        wait_for(|| owner.stuck());
        wait_for(|| !owner.stuck());
        assert_eq!(state.lock().manual, None);
        assert!(owner.close() && !marker.exists());
    }

    #[test]
    fn a_daemon_that_starts_after_a_crash_gives_the_card_back() {
        let (directory, state, marker, card) = rig(0);
        let profile = directory.path().join("cooling_profile.json");
        recover(&profile, || panic!("nothing was held"));
        std::fs::write(&marker, b"").unwrap();
        state.lock().manual = Some(100);
        recover(&profile, || Some(card));
        assert_eq!(state.lock().manual, None);
        assert!(!marker.exists());
    }
}
