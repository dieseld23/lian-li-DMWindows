//! On Linux the desktop's own autostart settings decide whether the app opens
//! at sign-in, so the app offers no settings for it.

use crate::command_error::CommandError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct LaunchOptions {
    run_at_startup: bool,
    start_minimized: bool,
}

#[tauri::command]
pub fn launch_options() -> Option<LaunchOptions> {
    None
}

#[tauri::command]
pub fn set_launch_options(options: LaunchOptions) -> Result<LaunchOptions, CommandError> {
    let _ = options;
    Err("Startup settings are managed by the desktop on this platform".into())
}
