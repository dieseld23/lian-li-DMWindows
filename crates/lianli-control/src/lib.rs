#[cfg(unix)]
pub mod account;
#[cfg(unix)]
pub mod account_publication;
#[cfg(unix)]
pub mod authorized_service;
#[cfg(unix)]
pub mod automatic_recovery;
#[cfg(unix)]
pub mod command;
#[cfg(unix)]
pub mod container_bootstrap;
#[cfg(unix)]
pub mod container_change;
#[cfg(unix)]
pub mod container_channel;
#[cfg(unix)]
pub mod container_deployment;
#[cfg(unix)]
pub mod container_destination;
#[cfg(unix)]
pub mod container_setup;
#[cfg(unix)]
mod daemon_probe;
#[cfg(unix)]
pub mod destination;
#[cfg(unix)]
pub mod diagnostic_logs;
#[cfg(unix)]
pub mod distrobox_import;
#[cfg(unix)]
mod distrobox_service;
#[cfg(unix)]
pub mod distrobox_unit;
#[cfg(unix)]
pub mod host_helper;
#[cfg(unix)]
pub mod lingering;
#[cfg(unix)]
pub mod media_health;
#[cfg(unix)]
pub mod media_import;
#[cfg(unix)]
pub mod media_import_job;
#[cfg(unix)]
pub mod media_import_launch;
#[cfg(unix)]
pub mod media_import_transfer;
#[cfg(unix)]
pub mod media_import_worker;
#[cfg(unix)]
pub mod media_ownership;
#[cfg(unix)]
mod media_publication;
#[cfg(unix)]
pub mod media_removal;
#[cfg(unix)]
pub mod media_staging;
#[cfg(unix)]
pub mod media_validation;
#[cfg(unix)]
pub mod module_health;
#[cfg(unix)]
pub mod native_switch;
#[cfg(unix)]
pub mod operation_job;
#[cfg(unix)]
mod ownership;
#[cfg(unix)]
mod process_owner;
#[cfg(unix)]
mod protected_path;
#[cfg(unix)]
mod recovery_trigger;
#[cfg(unix)]
pub mod reservation;
#[cfg(unix)]
pub mod runtime_health;
#[cfg(unix)]
pub mod saved_state;
#[cfg(unix)]
pub mod service_operation;
#[cfg(unix)]
pub mod service_selection;
#[cfg(unix)]
pub mod service_startup;
#[cfg(unix)]
pub mod service_stop;
#[cfg(unix)]
pub mod services;
#[cfg(unix)]
pub mod state;
#[cfg(unix)]
mod state_rewrite;
#[cfg(unix)]
pub mod state_transaction;
#[cfg(unix)]
pub mod state_transfer;
#[cfg(unix)]
pub mod storage_health;
#[cfg(unix)]
pub mod switch_job;
#[cfg(unix)]
pub mod switch_journal;
#[cfg(unix)]
mod system_recovery;
#[cfg(unix)]
mod theme_transfer;
#[cfg(unix)]
mod transfer_channel;
#[cfg(unix)]
pub mod transfer_cleanup;
pub mod ui_text;
#[cfg(unix)]
pub mod usb_permissions;
#[cfg(unix)]
mod user_runtime;
#[cfg(unix)]
pub mod write_gate;

#[cfg(windows)]
#[path = "windows/command.rs"]
pub mod command;
#[cfg(windows)]
#[path = "windows/diagnostic_logs.rs"]
pub mod diagnostic_logs;
#[cfg(windows)]
#[path = "windows/media_ownership.rs"]
pub mod media_ownership;
#[cfg(windows)]
#[path = "windows/media_removal.rs"]
pub mod media_removal;
#[cfg(windows)]
#[path = "windows/runtime_health.rs"]
pub mod runtime_health;
#[cfg(windows)]
#[path = "windows/service_selection.rs"]
pub mod service_selection;
#[cfg(windows)]
#[path = "windows/state_transaction.rs"]
pub mod state_transaction;
#[cfg(windows)]
#[path = "windows/write_gate.rs"]
pub mod write_gate;
