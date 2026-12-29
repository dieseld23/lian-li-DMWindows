//! Keeps what an enhanced Sound test recorded, so that it can be looked at
//! again without running it again. The recordings stay on this PC.

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const PARENT: &str = "sound-recordings";
const PREFIX: &str = "test-";
/// About 130 MB each.
const TESTS_KEPT: usize = 3;

static HOME: OnceLock<PathBuf> = OnceLock::new();

pub fn keep_in(directory: &Path) {
    let _ = HOME.set(directory.join(PARENT));
}

pub fn folder() -> Option<&'static Path> {
    HOME.get().map(PathBuf::as_path)
}

pub fn forget_all() -> std::io::Result<()> {
    match folder().filter(|folder| folder.is_dir()) {
        Some(folder) => forget_all_but(0, folder),
        None => Ok(()),
    }
}

/// Keeps a recording under its name: the test it is of, a slash, and what
/// it holds.
pub fn save(name: &str, samples: &[f32], sample_rate: u32) -> std::io::Result<()> {
    let home = folder().ok_or(std::io::ErrorKind::NotFound)?;
    save_in(home, name, samples, sample_rate)
}

/// The samples of a recording and how many there are in a second. `None`
/// where it is gone.
pub fn load(name: &str) -> Option<(Vec<f32>, u32)> {
    read_wav(&std::fs::read(path_of(folder()?, name)?).ok()?)
}

fn save_in(home: &Path, name: &str, samples: &[f32], sample_rate: u32) -> std::io::Result<()> {
    let path = path_of(home, name).ok_or(std::io::ErrorKind::InvalidInput)?;
    let test = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    if !test.is_dir() {
        if home.is_dir() {
            forget_all_but(TESTS_KEPT - 1, home)?;
        }
        std::fs::create_dir_all(test)?;
    }
    write_wav(&path, samples, sample_rate)
}

/// Only plain names, so that none leads out of the folder.
fn path_of(home: &Path, name: &str) -> Option<PathBuf> {
    let (test, what) = name.split_once('/')?;
    let test: u64 = test.parse().ok()?;
    let plain = |letter: char| letter.is_ascii_alphanumeric() || letter == '-';
    let fine = (1..=64).contains(&what.len()) && what.chars().all(plain);
    fine.then(|| {
        home.join(format!("{PREFIX}{test}"))
            .join(format!("{what}.wav"))
    })
}

/// Takes away recordings only, so a folder with anything else in it stays.
fn forget_all_but(kept: usize, parent: &Path) -> std::io::Result<()> {
    let mut tests: Vec<(u64, PathBuf)> = std::fs::read_dir(parent)?
        .flatten()
        .filter_map(|entry| {
            let begun = entry.file_name().to_str()?.strip_prefix(PREFIX)?.parse();
            Some((begun.ok()?, entry.path()))
        })
        .collect();
    tests.sort_unstable();
    for (_, folder) in tests.iter().rev().skip(kept) {
        for file in std::fs::read_dir(folder)?.flatten() {
            if file.path().extension().is_some_and(|kind| kind == "wav") {
                std::fs::remove_file(file.path())?;
            }
        }
        let _ = std::fs::remove_dir(folder);
    }
    Ok(())
}

/// One channel of 16-bit samples, which is finer than a microphone's noise.
fn write_wav(path: &Path, samples: &[f32], sample_rate: u32) -> std::io::Result<()> {
    let length = u32::try_from(samples.len() * 2).map_err(std::io::Error::other)?;
    let mut out = BufWriter::new(std::fs::File::create(path)?);
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + length).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16u32.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&1u16.to_le_bytes())?;
    out.write_all(&sample_rate.to_le_bytes())?;
    out.write_all(&(sample_rate * 2).to_le_bytes())?;
    out.write_all(&2u16.to_le_bytes())?;
    out.write_all(&16u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&length.to_le_bytes())?;
    for sample in samples {
        let whole = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        out.write_all(&whole.to_le_bytes())?;
    }
    out.flush()
}

/// Reads what [`write_wav`] wrote.
fn read_wav(bytes: &[u8]) -> Option<(Vec<f32>, u32)> {
    let (head, body) = bytes.split_at_checked(44)?;
    let ours = head.starts_with(b"RIFF") && head[36..40] == *b"data" && head[34] == 16;
    let rate = u32::from_le_bytes(head[24..28].try_into().ok()?);
    let samples = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / f32::from(i16::MAX))
        .collect();
    ours.then_some((samples, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_a_wav_file_named_after_what_it_holds() {
        let home = tempfile::tempdir().unwrap();
        let name = "7/04-group-2-60";
        save_in(home.path(), name, &[0.0, 0.5, -1.0, 2.0], 48_000).unwrap();
        let bytes = std::fs::read(home.path().join("test-7/04-group-2-60.wav")).unwrap();
        assert_eq!(bytes.len(), 44 + 8);
        assert_eq!(
            (&bytes[..4], &bytes[8..16]),
            (&b"RIFF"[..], &b"WAVEfmt "[..])
        );
        assert_eq!(bytes[4..8], (bytes.len() as u32 - 8).to_le_bytes());
        assert_eq!(bytes[24..28], 48_000u32.to_le_bytes());
        let samples: Vec<i16> = bytes[44..]
            .chunks(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(samples, [0, 16_384, -32_767, 32_767]);
        let (heard, rate) = read_wav(&bytes).unwrap();
        assert_eq!(rate, 48_000);
        assert!((heard[1] - 0.5).abs() < 1e-4 && heard[2] == -1.0);
        assert!(read_wav(&bytes[..30]).is_none());
    }

    #[test]
    fn no_name_leads_out_of_the_folder() {
        let home = Path::new("home");
        assert!(path_of(home, "7/04-quiet-0").is_some());
        for bad in [
            "7",
            "x/quiet",
            "7/../up",
            "7/a.b",
            "7/",
            "../7/quiet",
            "7/a/b",
            "7/C:x",
        ] {
            assert!(path_of(home, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn only_old_recordings_are_taken_away() {
        let home = tempfile::tempdir().unwrap();
        let notes = home.path().join("notes.txt");
        std::fs::write(&notes, "mine").unwrap();
        for begun in [100, 90, 1_000, 200, 95] {
            save_in(home.path(), &format!("{begun}/quiet-0"), &[0.0], 48_000).unwrap();
            if begun == 90 {
                std::fs::write(home.path().join("test-90/mine.txt"), "mine").unwrap();
            }
        }
        let there = |begun: u32| home.path().join(format!("test-{begun}/quiet-0.wav"));
        // The last one is there even when the clock was set back before it.
        assert!(there(1_000).exists() && there(200).exists() && there(95).exists());
        assert!(!there(90).exists() && !there(100).exists());
        assert!(home.path().join("test-90/mine.txt").exists());
        assert!(notes.exists());
        forget_all_but(0, home.path()).unwrap();
        assert!(!there(1_000).exists() && notes.exists());
    }
}
