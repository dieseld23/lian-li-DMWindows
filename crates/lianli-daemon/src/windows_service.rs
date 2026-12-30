//! Runs the system daemon under the Windows service control manager, or in
//! the console when it was started by hand.

use crate::Launch;
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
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
const LOG_NAME: &str = "daemon.log";
const PREVIOUS_LOG_NAME: &str = "daemon.previous.log";
const LOG_LIMIT_BYTES: u64 = 8 * 1024 * 1024;
const LOG_START_BYTES: u64 = 1024 * 1024;
const LOG_LATEST_BYTES: u64 = 3 * 1024 * 1024;
const LOG_GAP_NOTE: &[u8] = b"Earlier messages were dropped here to keep the log small\n";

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
    // Windows waits for a service that takes the notice before shutdown, and
    // gives one that takes only the shutdown itself a few seconds.
    let controls_accepted = if state == ServiceState::Running {
        ServiceControlAccept::STOP
            | ServiceControlAccept::PRESHUTDOWN
            | ServiceControlAccept::SHUTDOWN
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
        ServiceControl::Stop | ServiceControl::Preshutdown | ServiceControl::Shutdown => {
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
    let log = open_log(&state.join("logs"));
    let _ = LOG_PATH.set(state.join("logs").join(LOG_NAME));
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

/// Keeps the log of this start and of the one before it. The service runs
/// without a log where none can be opened: another program may hold the file,
/// and the fans and pumps need the daemon more than its log.
fn open_log(directory: &std::path::Path) -> BoundedLog {
    let current = directory.join(LOG_NAME);
    let _ = std::fs::create_dir_all(directory);
    let _ = std::fs::rename(&current, directory.join(PREVIOUS_LOG_NAME));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(current);
    BoundedLog {
        file: file.ok(),
        written: 0,
        limit: LOG_LIMIT_BYTES,
        kept_start: LOG_START_BYTES,
        kept_latest: LOG_LATEST_BYTES,
    }
}

/// Holds the log to a size, so a long-running service cannot fill the disk.
/// At the limit the middle goes: the start says which devices were found, and
/// the latest lines say what went wrong.
struct BoundedLog {
    file: Option<File>,
    written: u64,
    limit: u64,
    kept_start: u64,
    kept_latest: u64,
}

impl BoundedLog {
    /// What the file holds afterwards, and how much of that is its start.
    fn drop_the_middle(
        file: &mut File,
        kept_start: u64,
        kept_latest: u64,
    ) -> std::io::Result<(u64, u64)> {
        let length = file.seek(SeekFrom::End(0))?;
        let mut start = vec![0; kept_start.min(length) as usize];
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut start)?;
        let whole_lines = start.iter().rposition(|byte| *byte == b'\n');
        start.truncate(whole_lines.map_or(0, |end| end + 1));
        let mut latest = vec![0; kept_latest.min(length - start.len() as u64) as usize];
        file.seek(SeekFrom::End(-(latest.len() as i64)))?;
        file.read_exact(&mut latest)?;
        let first_line = latest.iter().position(|byte| *byte == b'\n');
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&start)?;
        file.write_all(LOG_GAP_NOTE)?;
        file.write_all(&latest[first_line.map_or(0, |end| end + 1)..])?;
        Ok((file.stream_position()?, start.len() as u64))
    }
}

impl Write for BoundedLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let Some(file) = &mut self.file else {
            return Ok(bytes.len());
        };
        let mut kept = Ok((self.written, self.kept_start));
        if self.written + bytes.len() as u64 > self.limit {
            kept = Self::drop_the_middle(file, self.kept_start, self.kept_latest);
        }
        match kept.and_then(|kept| file.write_all(bytes).map(|()| kept)) {
            // The start is cut at a line once and stays that long, so an
            // earlier gap note is never taken for part of it.
            Ok((written, start)) => {
                self.written = written + bytes.len() as u64;
                self.kept_start = start;
            }
            // A log that can no longer be written is given up, not the daemon.
            Err(_) => self.file = None,
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), File::flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_previous_start_and_at_its_limit_the_start_and_the_latest() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("logs");
        open_log(&directory).write_all(b"first\n").unwrap();
        let mut log = open_log(&directory);
        assert_eq!(
            std::fs::read(directory.join("daemon.previous.log")).unwrap(),
            b"first\n"
        );
        let gap = String::from_utf8(LOG_GAP_NOTE.to_vec()).unwrap();
        (log.limit, log.kept_start, log.kept_latest) = (gap.len() as u64 + 60, 20, 16);
        log.write_all(b"devices found\n").unwrap();
        for line in 1..=40 {
            log.write_all(format!("line {line:02}\n").as_bytes())
                .unwrap();
            let size = std::fs::metadata(directory.join("daemon.log"))
                .unwrap()
                .len();
            assert!(size <= log.limit, "{size} bytes after line {line}");
        }
        let text = std::fs::read_to_string(directory.join("daemon.log")).unwrap();
        assert!(text.starts_with(&format!("devices found\n{gap}")), "{text}");
        assert!(text.ends_with("line 39\nline 40\n"), "{text}");
        assert_eq!(text.matches(&gap).count(), 1, "{text}");
    }

    #[test]
    fn a_log_that_cannot_be_opened_does_not_stop_the_service() {
        let root = tempfile::tempdir().unwrap();
        let taken = root.path().join("logs");
        std::fs::write(&taken, b"not a folder").unwrap();
        let mut log = open_log(&taken);
        log.write_all(b"lost\n").unwrap();
        log.flush().unwrap();
        assert_eq!(std::fs::read(&taken).unwrap(), b"not a folder");
    }
}
