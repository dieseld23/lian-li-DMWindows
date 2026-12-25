//! Linux lets the app switch the daemon between a user and a system service.
//! Windows has one service, managed by the service control manager, and
//! changing it needs administrator rights this app does not hold.

use crate::command_error::CommandError;
use lianli_shared::services::{ServiceActionRequest, ServiceChangeRequest, ServiceOperationStatus};

const MANAGED_BY_WINDOWS: &str =
    "Start, stop and configure the LianLIDMDaemon service from the Windows Services console";

pub fn status() -> ServiceOperationStatus {
    ServiceOperationStatus {
        active: false,
        message: String::new(),
        message_ui: None,
        success: None,
    }
}

pub fn active() -> bool {
    false
}

pub struct Operation;

impl Operation {
    pub fn begin(_app: tauri::AppHandle) -> Result<Self, CommandError> {
        Err(CommandError::from(MANAGED_BY_WINDOWS))
    }

    pub fn run(self, _request: ServiceActionRequest) -> Result<(), CommandError> {
        Err(CommandError::from(MANAGED_BY_WINDOWS))
    }

    pub fn run_change(self, _request: ServiceChangeRequest) -> Result<(), CommandError> {
        Err(CommandError::from(MANAGED_BY_WINDOWS))
    }

    pub fn run_setup(self, _deployment: serde_json::Value) -> Result<(), CommandError> {
        Err(CommandError::from(MANAGED_BY_WINDOWS))
    }
}
