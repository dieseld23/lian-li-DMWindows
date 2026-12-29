//! Writes the daemon's cooling export to a folder and reads an answer back.

use crate::command_error::CommandError;
use lianli_shared::cooling_answer::MAX_ANSWER_BYTES;
use lianli_shared::ipc::IpcRequest;
use lianli_shared::tuning::TuningPart;
use lianli_shared::ui_message::UiMessage;
use serde::Deserialize;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use tauri::WebviewWindow;
use tauri_plugin_dialog::DialogExt;

const PAGE_LINES: usize = 500;
/// More pages than the longest log has.
const MAX_PAGES: usize = 40;

#[derive(Deserialize)]
struct Export {
    files: Vec<ExportFile>,
    parts: Vec<TuningPart>,
}

#[derive(Deserialize)]
struct ExportFile {
    name: String,
    text: String,
}

#[derive(Deserialize)]
struct LogPage {
    lines: Vec<String>,
    total: usize,
}

fn write_failed(error: std::io::Error) -> CommandError {
    CommandError::ui(
        format!("The export could not be written: {error}"),
        UiMessage::new("gui.tuningExport.writeFailed").param("error", &error),
    )
}

fn ask<T: serde::de::DeserializeOwned>(request: IpcRequest) -> Result<T, CommandError> {
    let data = crate::ipc::send(request)?;
    serde_json::from_value(data).map_err(|error| CommandError::from(error.to_string()))
}

/// Only plain names the export is known to use, so a file can land nowhere
/// but in the folder.
fn plain(name: &str) -> bool {
    let allowed = |letter: char| letter.is_ascii_alphanumeric() || letter == '_' || letter == '.';
    !name.starts_with('.') && name.len() <= 64 && name.chars().all(allowed)
}

/// A new folder inside the chosen one, so nothing already there is touched.
fn fresh_folder(parent: &Path, stamp: &str) -> std::io::Result<PathBuf> {
    for copy in 1..100 {
        let name = match copy {
            1 => format!("cooling-export-{stamp}"),
            _ => format!("cooling-export-{stamp}-{copy}"),
        };
        let folder = parent.join(name);
        match std::fs::create_dir(&folder) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
            Ok(()) => return Ok(folder),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

fn write_log(
    path: &Path,
    mut page: impl FnMut(usize) -> Result<LogPage, CommandError>,
) -> Result<(), CommandError> {
    let mut out = None;
    let mut offset = 0;
    for _ in 0..MAX_PAGES {
        let LogPage { lines, total } = page(offset)?;
        if lines.is_empty() {
            break;
        }
        let file = match out.as_mut() {
            Some(file) => file,
            None => {
                let created = std::fs::File::create(path).map_err(write_failed)?;
                out.insert(BufWriter::new(created))
            }
        };
        offset += lines.len();
        for line in lines {
            writeln!(file, "{line}").map_err(write_failed)?;
        }
        if offset >= total {
            break;
        }
    }
    match out {
        Some(mut file) => file.flush().map_err(write_failed),
        None => Ok(()),
    }
}

fn export_to(parent: &Path, stamp: &str) -> Result<PathBuf, CommandError> {
    let export: Export = ask(IpcRequest::ExportCooling)?;
    let folder = fresh_folder(parent, stamp).map_err(write_failed)?;
    for file in export.files.iter().filter(|file| plain(&file.name)) {
        std::fs::write(folder.join(&file.name), &file.text).map_err(write_failed)?;
    }
    for part in export.parts {
        let name = match part {
            TuningPart::Game => "run_game.csv",
            TuningPart::Pump => "run_pump.csv",
            TuningPart::Sound | TuningPart::SoundCheck => "run_sound.csv",
            TuningPart::Quick => "run_quick.csv",
            TuningPart::Modes => "run_modes.csv",
            TuningPart::Whole | TuningPart::FansCpu => "run_fans_cpu.csv",
        };
        write_log(&folder.join(name), |offset| {
            ask(IpcRequest::GetTuningLog {
                part,
                offset,
                limit: PAGE_LINES,
            })
        })?;
    }
    Ok(folder)
}

fn read_answer(path: &Path) -> Result<String, CommandError> {
    let unreadable = |error: std::io::Error| {
        CommandError::ui(
            format!("The answer file could not be read: {error}"),
            UiMessage::new("gui.tuningExport.unreadable").param("error", &error),
        )
    };
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| {
            file.take(MAX_ANSWER_BYTES as u64 + 1)
                .read_to_string(&mut text)
        })
        .map_err(unreadable)?;
    Ok(text)
}

/// Asks for a folder and writes the export into a new one inside it. Returns
/// where, or nothing when the user backed out. `stamp` names the folder.
#[tauri::command]
pub async fn tuning_export(
    window: WebviewWindow,
    title: String,
    stamp: String,
) -> Result<Option<String>, CommandError> {
    if !plain(&stamp.replace('-', "_")) {
        return Err(CommandError::from("invalid folder name".to_string()));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let picked = window
            .dialog()
            .file()
            .set_parent(&window)
            .set_title(title)
            .blocking_pick_folder();
        let Some(parent) = picked.and_then(|path| path.into_path().ok()) else {
            return Ok(None);
        };
        export_to(&parent, &stamp).map(|folder| Some(folder.display().to_string()))
    })
    .await
    .map_err(|error| CommandError::from(error.to_string()))?
}

#[tauri::command]
pub async fn tuning_open_answer(
    window: WebviewWindow,
    title: String,
) -> Result<Option<String>, CommandError> {
    tauri::async_runtime::spawn_blocking(move || {
        let picked = window
            .dialog()
            .file()
            .set_parent(&window)
            .set_title(title)
            .add_filter("JSON, Markdown, text", &["json", "md", "txt"])
            .blocking_pick_file();
        match picked.and_then(|path| path.into_path().ok()) {
            Some(path) => read_answer(&path).map(Some),
            None => Ok(None),
        }
    })
    .await
    .map_err(|error| CommandError::from(error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_never_lands_in_a_folder_that_was_already_there() {
        let parent = tempfile::tempdir().unwrap();
        let first = fresh_folder(parent.path(), "2026-12-27").unwrap();
        std::fs::write(first.join("mine.txt"), "keep").unwrap();
        let second = fresh_folder(parent.path(), "2026-12-27").unwrap();
        assert_ne!(first, second);
        assert!(first.join("mine.txt").exists());
    }

    #[test]
    fn only_plain_file_names_are_written() {
        for good in ["INSTRUCTIONS.md", "answer_app.json"] {
            assert!(plain(good), "{good}");
        }
        for bad in ["../up.txt", "a/b", "C:\\x", ".hidden", "a:b"] {
            assert!(!plain(bad), "{bad}");
        }
    }

    #[test]
    fn a_log_is_put_together_from_its_pages_and_an_empty_one_leaves_no_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("run.csv");
        let all: Vec<String> = (0..1_234).map(|row| row.to_string()).collect();
        write_log(&path, |offset| {
            Ok(LogPage {
                lines: all[offset..(offset + PAGE_LINES).min(all.len())].to_vec(),
                total: all.len(),
            })
        })
        .unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written.lines().count(), 1_234);
        assert_eq!(written.lines().last(), Some("1233"));

        let empty = folder.path().join("none.csv");
        write_log(&empty, |_| {
            Ok(LogPage {
                lines: Vec::new(),
                total: 0,
            })
        })
        .unwrap();
        assert!(!empty.exists());
    }

    #[test]
    fn an_answer_file_is_read_no_further_than_the_daemon_would_take() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("answer.json");
        std::fs::write(&path, " ".repeat(MAX_ANSWER_BYTES * 2)).unwrap();
        assert_eq!(read_answer(&path).unwrap().len(), MAX_ANSWER_BYTES + 1);
        assert!(read_answer(&folder.path().join("absent.json")).is_err());
    }
}
