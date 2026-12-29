use lianli_shared::tuning::TuningPart;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tracing::warn;

/// Three hours at a row a second, which is as long as a run may last.
const MAX_ROWS: usize = 10_800;
const FLUSH_EVERY: Duration = Duration::from_secs(30);
pub const MAX_PAGE: usize = 500;

/// The log of a part lies beside the profile, one file per part.
pub fn path_for(profile_path: &Path, part: TuningPart) -> PathBuf {
    profile_path.with_file_name(match part {
        TuningPart::Game => "cooling_run_game.csv",
        TuningPart::Pump => "cooling_run_pump.csv",
        TuningPart::Sound => "cooling_run_sound.csv",
        TuningPart::SoundCheck => "cooling_run_sound_check.csv",
        TuningPart::Quick => "cooling_run_quick.csv",
        TuningPart::Modes => "cooling_run_modes.csv",
        TuningPart::Whole | TuningPart::FansCpu => "cooling_run_fans_cpu.csv",
    })
}

/// Where the log of a deleted part waits in case it is wanted back.
fn deleted(path: &Path) -> PathBuf {
    path.with_extension("csv.deleted")
}

fn moved(from: &Path, to: &Path) {
    match std::fs::rename(from, to) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            warn!("The log of a deleted test could not be moved: {error}");
        }
        _ => {}
    }
}

/// Takes the log away along with what it belongs to.
pub fn set_aside(path: &Path) {
    moved(path, &deleted(path));
}

pub fn bring_back(path: &Path) {
    moved(&deleted(path), path);
}

/// Where a run writes while it lasts, so that one which comes to nothing
/// leaves the log of the measurements still in use.
fn unfinished(path: &Path) -> PathBuf {
    path.with_extension("csv.part")
}

/// Writes rows until its limit or the first failure. A run never depends on
/// its log, so neither is an error to the caller.
pub struct LogFile {
    path: PathBuf,
    out: Option<BufWriter<File>>,
    rows: usize,
    step: u32,
    flushed: Instant,
}

impl LogFile {
    pub fn create(path: &Path, header: &str, now: Instant) -> Self {
        let mut log = Self {
            path: path.to_owned(),
            out: None,
            rows: 0,
            step: 0,
            flushed: now,
        };
        match File::create(unfinished(path)) {
            Ok(file) => {
                log.out = Some(BufWriter::new(file));
                log.write(header);
            }
            Err(error) => warn!("The calibration log could not be created: {error}"),
        }
        log
    }

    pub fn append(&mut self, row: &str, step: u32, now: Instant) {
        if self.out.is_none() || self.rows >= MAX_ROWS {
            return;
        }
        self.write(row);
        self.rows += 1;
        let due = now.saturating_duration_since(self.flushed) >= FLUSH_EVERY;
        if due || step != self.step || self.rows == MAX_ROWS {
            self.step = step;
            self.flushed = now;
            self.flush();
        }
    }

    /// Puts this log in the place of the part's last one.
    pub fn publish(mut self) {
        self.flush();
        if self.out.take().is_none() {
            return;
        }
        if let Err(error) = std::fs::rename(unfinished(&self.path), &self.path) {
            warn!("The calibration log could not be kept: {error}");
        }
    }

    pub fn flush(&mut self) {
        let failed = self.out.as_mut().and_then(|out| out.flush().err());
        self.stop_on(failed);
    }

    fn write(&mut self, line: &str) {
        let failed = self
            .out
            .as_mut()
            .and_then(|out| writeln!(out, "{line}").err());
        self.stop_on(failed);
    }

    fn stop_on(&mut self, failed: Option<std::io::Error>) {
        if let Some(error) = failed {
            warn!("The calibration log stopped: {error}");
            self.out = None;
        }
    }
}

/// Lines from `offset`, the header being line 0, and how many there are.
pub fn page(path: &Path, offset: usize, limit: usize) -> (Vec<String>, usize) {
    let Ok(file) = File::open(path) else {
        return (Vec::new(), 0);
    };
    let mut lines = Vec::new();
    let mut total = 0;
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if total >= offset && lines.len() < limit.min(MAX_PAGE) {
            lines.push(line);
        }
        total += 1;
    }
    (lines, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_stops_at_its_row_limit_and_is_read_in_capped_pages() {
        let directory = tempfile::tempdir().unwrap();
        let path = path_for(&directory.path().join("p.json"), TuningPart::FansCpu);
        let now = Instant::now();
        let mut log = LogFile::create(&path, "t_s,cpu_c", now);
        for row in 0..MAX_ROWS + 50 {
            log.append(&format!("{row},50"), 1, now);
        }
        log.publish();
        let (first, total) = page(&path, 0, 10_000);
        assert_eq!(total, MAX_ROWS + 1);
        assert_eq!(first.len(), MAX_PAGE);
        assert_eq!(first[0], "t_s,cpu_c");
        let (last, _) = page(&path, MAX_ROWS, 5);
        assert_eq!(last, [format!("{},50", MAX_ROWS - 1)]);
    }

    #[test]
    fn a_finished_step_is_on_disk_before_the_next_flush_is_due() {
        let directory = tempfile::tempdir().unwrap();
        let path = path_for(&directory.path().join("p.json"), TuningPart::Game);
        let now = Instant::now();
        let mut log = LogFile::create(&path, "t_s", now);
        log.append("1", 1, now);
        log.append("2", 1, now);
        log.append("3", 2, now);
        assert_eq!(page(&unfinished(&path), 0, 10).1, 4);
    }

    #[test]
    fn a_run_that_comes_to_nothing_leaves_the_last_log_in_place() {
        let directory = tempfile::tempdir().unwrap();
        let path = path_for(&directory.path().join("p.json"), TuningPart::Pump);
        let now = Instant::now();
        let run = |row: &str| {
            let mut log = LogFile::create(&path, "t_s", now);
            log.append(row, 1, now);
            log
        };
        run("first").publish();
        drop(run("cancelled"));
        assert_eq!(page(&path, 0, 10).0, ["t_s", "first"]);
        run("second").publish();
        assert_eq!(page(&path, 0, 10).0, ["t_s", "second"]);
    }

    #[test]
    fn a_log_that_cannot_be_written_is_not_an_error() {
        let missing = Path::new("no-such-folder-for-a-test").join("p.json");
        let path = path_for(&missing, TuningPart::Game);
        let now = Instant::now();
        let mut log = LogFile::create(&path, "t_s", now);
        log.append("1", 1, now);
        log.flush();
        assert_eq!(page(&path, 0, 10), (Vec::new(), 0));
    }
}
