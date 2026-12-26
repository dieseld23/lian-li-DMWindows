//! Runs the system daemon under the Windows service control manager, or in
//! the console when it was started by hand.

use crate::Launch;
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
use windows_service::{define_windows_service, service_dispatcher};

pub(crate) const SERVICE_NAME: &str = "LianLIDMDaemon";

const NOT_STARTED_BY_SERVICE_MANAGER: i32 = 1063;
const STOP_WAIT_HINT: Duration = Duration::from_secs(30);
const LOG_LIMIT_BYTES: u64 = 8 * 1024 * 1024;

static LAUNCH: Mutex<Option<(Launch, String)>> = Mutex::new(None);
static STATUS: OnceLock<ServiceStatusHandle> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

pub(crate) fn run(launch: Launch, log_level: &str) -> Result<()> {
    *LAUNCH.lock().unwrap_or_else(|error| error.into_inner()) =
        Some((launch, log_level.to_owned()));
    match service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
        Ok(()) => Ok(()),
        Err(windows_service::Error::Winapi(error))
            if error.raw_os_error() == Some(NOT_STARTED_BY_SERVICE_MANAGER) =>
        {
            let (launch, log_level) =
                take_launch().context("Daemon launch settings are missing")?;
            crate::init_console_logging(&log_level);
            crate::run_daemon(launch)
        }
        Err(error) => Err(error).context("Connecting to the service control manager"),
    }
}

fn take_launch() -> Option<(Launch, String)> {
    LAUNCH
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
}

fn report(state: ServiceState, exit_code: u32, wait_hint: Duration) {
    let Some(handle) = STATUS.get() else {
        return;
    };
    let controls_accepted = if state == ServiceState::Running {
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
    } else {
        ServiceControlAccept::empty()
    };
    let _ = handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted,
        exit_code: ServiceExitCode::Win32(exit_code),
        checkpoint: 0,
        wait_hint,
        process_id: None,
    });
}

fn control(event: ServiceControl) -> ServiceControlHandlerResult {
    match event {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            report(ServiceState::StopPending, 0, STOP_WAIT_HINT);
            let _ = crate::service::request_shutdown();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    }
}

fn service_main(_arguments: Vec<OsString>) {
    let Ok(handle) = service_control_handler::register(SERVICE_NAME, control) else {
        return;
    };
    let _ = STATUS.set(handle);
    report(ServiceState::StartPending, 0, Duration::from_secs(10));
    let result = serve();
    if let Err(error) = &result {
        tracing::error!("Daemon stopped with an error: {error:#}");
    }
    report(
        ServiceState::Stopped,
        u32::from(result.is_err()),
        Duration::ZERO,
    );
}

fn serve() -> Result<()> {
    let (launch, log_level) = take_launch().context("Daemon launch settings are missing")?;
    let state = lianli_shared::windows_security::secure_state_directory()
        .context("Preparing the protected daemon state directory")?;
    let log = open_log(&state.join("logs")).context("Opening the daemon log")?;
    let _ = LOG_PATH.set(state.join("logs").join("daemon.log"));
    tracing_subscriber::fmt()
        .with_env_filter(crate::log_filter(&log_level))
        .with_ansi(false)
        .with_writer(Mutex::new(log))
        .init();
    report(ServiceState::Running, 0, Duration::ZERO);
    crate::run_daemon(launch)
}

static LOG_PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// The log this process writes, when it runs as the service.
pub(crate) fn log_path() -> Option<&'static std::path::Path> {
    LOG_PATH.get().map(std::path::PathBuf::as_path)
}

/// Keeps the log of this start and of the one before it.
fn open_log(directory: &std::path::Path) -> std::io::Result<BoundedLog> {
    std::fs::create_dir_all(directory)?;
    let current = directory.join("daemon.log");
    if current.exists() {
        std::fs::rename(&current, directory.join("daemon.previous.log"))?;
    }
    Ok(BoundedLog {
        file: File::create(current)?,
        remaining: LOG_LIMIT_BYTES,
        limited: false,
    })
}

/// Drops output past the limit so a long-running service cannot fill the disk.
struct BoundedLog {
    file: File,
    remaining: u64,
    limited: bool,
}

impl Write for BoundedLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.limited {
            return Ok(bytes.len());
        }
        if self.remaining >= bytes.len() as u64 {
            self.file.write_all(bytes)?;
            self.remaining -= bytes.len() as u64;
        } else {
            self.file
                .write_all(b"Log limit reached; later messages are not recorded\n")?;
            self.limited = true;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_previous_start_and_stops_growing_at_its_limit() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("logs");
        open_log(&directory).unwrap().write_all(b"first\n").unwrap();
        let mut log = open_log(&directory).unwrap();
        assert_eq!(
            std::fs::read(directory.join("daemon.previous.log")).unwrap(),
            b"first\n"
        );
        log.remaining = 8;
        log.write_all(b"12345678").unwrap();
        log.write_all(b"overflow").unwrap();
        log.write_all(b"more").unwrap();
        let text = std::fs::read_to_string(directory.join("daemon.log")).unwrap();
        assert_eq!(
            text,
            "12345678Log limit reached; later messages are not recorded\n"
        );
    }
}
