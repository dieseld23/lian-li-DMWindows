//! What the microphone setup screen asks for.

use crate::command_error::CommandError;
use crate::microphone;
use lianli_shared::tuning::MicrophoneSetup;
use lianli_shared::ui_message::{ui_message_of, UiMessage};
use lianli_tuning::hearing::HearingView;
use serde::Serialize;

/// Is handed the samples of a recording and how many there are in a second.
pub type Keep<'a> = &'a mut dyn FnMut(&[f32], u32);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MicrophoneSettings {
    pub name: String,
    /// Windows lets desktop apps use the microphone. Unknown where it does not say.
    pub allowed: Option<bool>,
    pub muted: bool,
    pub level_percent: u8,
    /// A program pretends to be this microphone and may filter what it hears.
    pub software_only: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MeterView {
    pub hearing: HearingView,
    pub unfiltered: bool,
}

fn failed(error: anyhow::Error) -> CommandError {
    if ui_message_of(&error).is_some() {
        return error.into();
    }
    CommandError::ui(
        format!("The microphone could not be used: {error:#}"),
        UiMessage::new("gui.tuning.microphoneFailed").param("error", format!("{error:#}")),
    )
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, CommandError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| CommandError::from(error.to_string()))?
        .map_err(failed)
}

/// A number for a name, the same each time the app runs.
fn told_apart(name: &str) -> u32 {
    name.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// How the microphone is set as a test starts, to be kept with its results,
/// and its name: the default input may be another one before the test ends.
pub fn setup(microphone: Option<&str>) -> Option<(String, MicrophoneSetup)> {
    let settings = microphone::settings(microphone).ok()?;
    let setup = MicrophoneSetup {
        level_percent: settings.level_percent,
        unfiltered: microphone::unfiltered(microphone).ok()?,
        which: Some(told_apart(&settings.name)),
    };
    Some((settings.name, setup))
}

#[tauri::command]
pub async fn tuning_microphones() -> Result<Vec<String>, CommandError> {
    off_thread(|| Ok(microphone::names())).await
}

#[tauri::command]
pub async fn tuning_microphone_available() -> Result<bool, CommandError> {
    off_thread(|| Ok(microphone::available())).await
}

#[tauri::command]
pub async fn microphone_settings(
    microphone: Option<String>,
) -> Result<MicrophoneSettings, CommandError> {
    off_thread(move || microphone::settings(microphone.as_deref())).await
}

#[tauri::command]
pub async fn microphone_unmute(microphone: Option<String>) -> Result<(), CommandError> {
    off_thread(move || microphone::unmute(microphone.as_deref())).await
}

#[tauri::command]
pub async fn microphone_set_level(
    microphone: Option<String>,
    percent: u8,
) -> Result<(), CommandError> {
    off_thread(move || microphone::set_level(microphone.as_deref(), percent)).await
}

#[tauri::command]
pub async fn microphone_meter(
    microphone: Option<String>,
) -> Result<Option<MeterView>, CommandError> {
    off_thread(move || microphone::meter(microphone.as_deref())).await
}

#[tauri::command]
pub fn microphone_meter_stop() {
    microphone::stop_meter();
}
