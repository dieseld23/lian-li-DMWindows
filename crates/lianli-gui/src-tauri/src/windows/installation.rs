//! Installation Health on Windows: the vendor software that competes for the
//! devices, the daemon itself, and what the daemon reports about its runtime.

use crate::command_error::CommandError;
use lianli_shared::daemon::{DaemonInfo, DaemonMode};
use lianli_shared::installation::{
    CheckState, FindingSeverity, InstallationContext, InstallationFinding, InstallationGuide,
    InstallationReport, RuntimeInstallationReport,
};
use lianli_shared::ui_message::UiMessage;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CONTEXT: &str = "Windows";

#[derive(Default)]
struct Cache {
    report: Option<(Instant, InstallationReport)>,
    running: bool,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    report: None,
    running: false,
});

struct CheckGuard;

impl Drop for CheckGuard {
    fn drop(&mut self) {
        CACHE
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .running = false;
    }
}

fn cache_unavailable() -> CommandError {
    CommandError::ui(
        "Installation cache is unavailable",
        UiMessage::new("gui.installation.cacheUnavailable"),
    )
}

fn finding(
    code: &str,
    state: CheckState,
    severity: FindingSeverity,
    feature: &str,
    title: &str,
    evidence: String,
    remediation: &str,
) -> InstallationFinding {
    InstallationFinding {
        code: code.into(),
        state,
        severity,
        feature: feature.into(),
        context: CONTEXT.into(),
        title: title.into(),
        evidence,
        remediation: remediation.into(),
        guide: InstallationGuide::Troubleshooting,
        message_key: None,
        message_params: BTreeMap::new(),
    }
}

fn vendor_software(active: &[&str]) -> InstallationFinding {
    if active.is_empty() {
        return finding(
            "windows.vendor_software",
            CheckState::Passed,
            FindingSeverity::Info,
            "Device ownership",
            "L-Connect is not running",
            "Neither L-Connect service is active.".into(),
            "",
        );
    }
    finding(
        "windows.vendor_software",
        CheckState::Failed,
        FindingSeverity::Error,
        "Device ownership",
        "L-Connect is running",
        format!("Active services: {}.", active.join(", ")),
        "Stop the L-Connect services and set them to Disabled or Manual in the Windows Services console. Only one program can control the devices, and the daemon will not start while they run.",
    )
}

fn daemon_unavailable(error: &str) -> InstallationFinding {
    finding(
        "daemon.unavailable",
        CheckState::Failed,
        FindingSeverity::Error,
        "Daemon",
        "The daemon is not running",
        error.into(),
        "Start the LianLIDMDaemon service from the Windows Services console, or run lianli-daemon in a terminal.",
    )
}

fn privileges(info: &DaemonInfo) -> InstallationFinding {
    if info.mode == DaemonMode::System {
        return finding(
            "windows.daemon_mode",
            CheckState::Passed,
            FindingSeverity::Info,
            "CPU temperature",
            "The daemon runs as the system service",
            "The system daemon can read the CPU temperature through the PawnIO driver.".into(),
            "",
        );
    }
    finding(
        "windows.daemon_mode",
        CheckState::Unavailable,
        FindingSeverity::Warning,
        "CPU temperature",
        "The daemon was started from a console",
        "A daemon without administrator rights cannot read the CPU temperature.".into(),
        "Run the daemon as the LianLIDMDaemon service to use CPU temperature in fan curves. Curves that depend on an unreadable temperature run their fans at full speed.",
    )
}

fn runtime(info: &DaemonInfo) -> Result<Vec<InstallationFinding>, String> {
    let report: RuntimeInstallationReport = serde_json::from_value(crate::ipc::request(
        "GetInstallationHealth",
        serde_json::Value::Null,
    )?)
    .map_err(|error| error.to_string())?;
    if report.instance_id != info.instance_id {
        return Err("The daemon restarted during the check. Check again".into());
    }
    Ok(report.findings)
}

pub fn check() -> Result<InstallationReport, CommandError> {
    {
        let mut cache = CACHE.lock().map_err(|_| cache_unavailable())?;
        if let Some((time, report)) = &cache.report {
            if time.elapsed() < Duration::from_secs(2) {
                return Ok(report.clone());
            }
        }
        if cache.running {
            return Err(CommandError::ui(
                "An installation check is already running. Try again shortly.",
                UiMessage::new("gui.installation.alreadyRunning"),
            ));
        }
        cache.running = true;
    }
    let _guard = CheckGuard;
    let mut findings = vec![vendor_software(
        &lianli_control::service_selection::active_vendor_services(),
    )];
    let info = crate::ipc::request("GetDaemonInfo", serde_json::Value::Null).and_then(|data| {
        serde_json::from_value::<DaemonInfo>(data).map_err(|error| error.to_string())
    });
    match info {
        Ok(info) => {
            findings.push(privileges(&info));
            match runtime(&info) {
                Ok(checks) => findings.extend(checks),
                Err(error) => findings.push(finding(
                    "runtime.unavailable",
                    CheckState::Unavailable,
                    FindingSeverity::Warning,
                    "Daemon",
                    "Runtime checks are unavailable",
                    error,
                    "Check again. If this persists, restart the daemon.",
                )),
            }
        }
        Err(error) => findings.push(daemon_unavailable(&error)),
    }
    let report = InstallationReport {
        services: None,
        context: InstallationContext::Native,
        daemon_context: None,
        checked_at_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64,
        findings,
    };
    CACHE.lock().map_err(|_| cache_unavailable())?.report = Some((Instant::now(), report.clone()));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_vendor_services_fail_the_ownership_check_and_are_named() {
        let clear = vendor_software(&[]);
        assert_eq!(clear.state, CheckState::Passed);
        let blocked = vendor_software(&["LConnectService"]);
        assert_eq!(blocked.state, CheckState::Failed);
        assert_eq!(blocked.severity, FindingSeverity::Error);
        assert!(blocked.evidence.contains("LConnectService"));
        assert!(!blocked.remediation.is_empty());
    }
}
