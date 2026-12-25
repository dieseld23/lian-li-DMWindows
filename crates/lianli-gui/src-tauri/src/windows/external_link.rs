use crate::command_error::CommandError;
use lianli_shared::ui_message::UiMessage;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const MAX_URL_BYTES: usize = 2048;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Only https links are opened, as on Linux, and only plain ones, so a
/// crafted address cannot start a program.
fn validate(url: &str) -> Result<(), CommandError> {
    let web = url.starts_with("https://");
    let plain = url
        .chars()
        .all(|c| c.is_ascii_graphic() && !matches!(c, '"' | '<' | '>' | '^' | '|' | '`'));
    if web && plain && url.len() <= MAX_URL_BYTES {
        return Ok(());
    }
    Err(CommandError::ui(
        "Only https links can be opened",
        UiMessage::new("gui.externalLink.httpsOnly"),
    ))
}

/// Hands the address to the default browser through the shell's URL handler.
pub fn open(url: &str) -> Result<(), CommandError> {
    validate(url)?;
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let launcher = PathBuf::from(system).join("System32").join("rundll32.exe");
    Command::new(launcher)
        .args(["url.dll,FileProtocolHandler", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(drop)
        .map_err(|error| {
            CommandError::ui(
                format!("Cannot open the link: {error}"),
                UiMessage::new("gui.externalLink.startFailed").param("error", error),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[test]
    fn only_plain_https_addresses_are_accepted() {
        assert!(validate("https://github.com/sgtaziz/lian-li-linux/releases").is_ok());
        assert!(validate("https://example.com/#/fans?x=1&y=2").is_ok());
        for url in [
            "http://example.com/",
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "ms-settings:display",
            "https://example.com/\" & calc",
            "https://example.com/a b",
            "https://example.com/\u{202e}evil",
            "",
        ] {
            assert!(validate(url).is_err(), "{url}");
        }
        assert!(validate(&format!("https://example.com/{}", "a".repeat(2048))).is_err());
    }
}
