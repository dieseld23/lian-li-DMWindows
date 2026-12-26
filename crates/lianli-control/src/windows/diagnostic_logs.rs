//! Daemon logs for a diagnostic export. The Windows service writes its log
//! under the protected state directory; a console daemon's output is not
//! captured anywhere.

use anyhow::{bail, Context, Result};
use lianli_shared::installation::InstallationContext;
use std::io::Read;

const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024 + 1024;
const MAX_LINES: usize = 100;

#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSource {
    UserDaemon,
    SystemDaemon,
    SessionWorker,
    SavedDaemonLog,
}

pub fn read(_context: &InstallationContext, source: LogSource) -> Result<Vec<String>> {
    if !matches!(source, LogSource::SystemDaemon) {
        bail!("A daemon started from a console keeps no log. Save its output to a file and choose that file");
    }
    read_file(
        &lianli_shared::platform::state_directory()
            .join("logs")
            .join("daemon.log"),
    )
}

/// The newest lines of one service log file.
pub fn read_file(path: &std::path::Path) -> Result<Vec<String>> {
    let file = lianli_shared::platform::open_read_nofollow(path).with_context(|| {
        format!(
            "Cannot read {}. Only administrators may read the service log: run the app as administrator, or choose a saved copy",
            path.display()
        )
    })?;
    let mut text = String::new();
    file.take(MAX_LOG_BYTES)
        .read_to_string(&mut text)
        .context("Reading the service log")?;
    Ok(last_lines(&text))
}

fn last_lines(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(MAX_LINES)..]
        .iter()
        .map(|line| plain_text(line))
        .filter(|line| !line.trim().is_empty())
        .collect()
}

pub fn plain_text(value: &str) -> String {
    let mut chars = value.chars().peekable();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else if !c.is_control() || c == '\n' || c == '\t' {
            text.push(c);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_lines_are_kept_without_colour_codes() {
        let text: String = (1..=150)
            .map(|line| format!("\u{1b}[32mINFO\u{1b}[0m line {line}\n"))
            .collect();
        let lines = last_lines(&text);
        assert_eq!(lines.len(), 100);
        assert_eq!(lines[0], "INFO line 51");
        assert_eq!(lines[99], "INFO line 150");
    }
}
