mod catalog_references;
mod controllers;
#[cfg(unix)]
mod desktop_display;
#[cfg(windows)]
#[path = "desktop_display_windows.rs"]
mod desktop_display;
mod ipc;
mod media_access;
mod media_decode;
mod openrgb_server;
mod persistence;
#[cfg(unix)]
mod pidlock;
#[cfg(windows)]
#[path = "pidlock_windows.rs"]
mod pidlock;
mod pixel_cleaner;
mod service;
mod state_backups;
mod state_health;
mod template_store;
mod thermal_alert;
#[cfg(windows)]
mod windows_service;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

/// Zero on Windows, where accounts are not numbered and no IPC peer is ever
/// treated as the daemon's own account.
pub(crate) fn effective_uid() -> u32 {
    #[cfg(unix)]
    return unsafe { libc::geteuid() };
    #[cfg(windows)]
    0
}

#[cfg(windows)]
fn default_config_path(system: bool) -> PathBuf {
    let directory = if system {
        lianli_shared::platform::state_directory()
    } else {
        lianli_shared::platform::user_config_directory()
    };
    directory.join("config.json")
}

#[cfg(windows)]
fn default_socket_path(_system: bool) -> PathBuf {
    lianli_shared::installation::InstallationContext::detect().system_socket_path()
}

#[cfg(unix)]
fn default_config_path(system: bool) -> PathBuf {
    if system {
        return PathBuf::from("/var/lib/lianli/config.json");
    }
    let config_dir = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
            PathBuf::from(home).join(".config")
        });
    config_dir.join("lianli").join("config.json")
}

#[cfg(unix)]
fn default_socket_path(system: bool) -> PathBuf {
    if system {
        lianli_shared::installation::InstallationContext::detect().system_socket_path()
    } else {
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
        PathBuf::from(runtime_dir).join("lianli-daemon.sock")
    }
}

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "Linux daemon for Lian Li fan control and LCD streaming"
)]
struct Cli {
    /// Path to the configuration file
    #[arg(long)]
    config: Option<PathBuf>,

    /// IPC socket path
    #[arg(long)]
    socket: Option<PathBuf>,

    /// Run as a system service
    #[arg(long)]
    system: bool,

    /// Runtime invocation ID supplied by the host service wrapper
    #[arg(long, hide = true, value_parser = lianli_shared::daemon::parse_service_invocation)]
    service_invocation: Option<String>,

    /// Logging verbosity (error, warn, info, debug, trace)
    #[arg(long, default_value = "info")]
    log_level: String,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print build and IPC capabilities without loading configuration or accessing hardware
    Capabilities,
    /// Validate an opened media file without starting hardware control
    #[command(hide = true)]
    CheckMediaDecode {
        #[arg(long, value_enum)]
        kind: media_decode::Kind,
        #[arg(long)]
        extension: Option<String>,
    },
    /// Check JSON media dependencies from stdin without starting hardware control
    #[command(hide = true)]
    CheckMediaAccess,
    /// LCD utilities and maintenance
    Lcd {
        #[command(subcommand)]
        command: LcdCommands,
    },
}

pub const MAX_CLEAN_MINUTES: u16 = lianli_shared::ipc::MAX_CLEAN_MINUTES;

fn parse_clean_minutes(s: &str) -> Result<u16, String> {
    let value: u64 = s
        .trim()
        .parse()
        .map_err(|_| "Duration must be a positive integer".to_string())?;
    if value == 0 {
        return Err("Duration must be positive".into());
    }
    Ok(value.min(u64::from(MAX_CLEAN_MINUTES)) as u16)
}

#[derive(Subcommand, Debug)]
enum LcdCommands {
    /// Run pixel conditioning / exercise loop to clear image retention
    Clean {
        /// Target device ID (or all detected LCDs if omitted)
        #[arg(long)]
        device_id: Option<String>,

        /// Duration in minutes to run cleaner (default: 30)
        #[arg(
            long,
            default_value = "30",
            allow_hyphen_values = true,
            value_parser = parse_clean_minutes
        )]
        minutes: u16,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let system = cli.system;
    let config = cli.config.unwrap_or_else(|| default_config_path(system));
    let socket = cli.socket.unwrap_or_else(|| default_socket_path(system));

    match cli.command {
        Some(Commands::Capabilities) => {
            serde_json::to_writer(std::io::stdout().lock(), &ipc::build_info())?;
            return Ok(());
        }
        Some(Commands::CheckMediaAccess) => return media_access::run_cli(),
        Some(Commands::CheckMediaDecode { kind, extension }) => {
            return media_decode::run(kind, extension.as_deref())
        }
        Some(Commands::Lcd {
            command: LcdCommands::Clean { device_id, minutes },
        }) => {
            return pixel_cleaner::run_clean_command(socket, device_id, minutes);
        }
        None => {}
    }

    let launch = Launch {
        config,
        socket,
        system,
        service_invocation: cli.service_invocation,
    };
    #[cfg(windows)]
    if system {
        return windows_service::run(launch, &cli.log_level);
    }
    init_console_logging(&cli.log_level);
    run_daemon(launch)
}

pub(crate) struct Launch {
    config: PathBuf,
    socket: PathBuf,
    system: bool,
    service_invocation: Option<String>,
}

pub(crate) fn log_filter(level: &str) -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level))
}

pub(crate) fn init_console_logging(level: &str) {
    tracing_subscriber::fmt()
        .with_env_filter(log_filter(level))
        .with_timer(tracing_subscriber::fmt::time::uptime())
        .init();
}

/// A Windows daemon with administrator rights serves clients that have none,
/// so it runs none of their scripts and keeps its state where only
/// administrators can write.
#[cfg(windows)]
fn restrict_privileged_daemon(system: bool) -> anyhow::Result<()> {
    use anyhow::Context;
    if lianli_shared::windows_security::is_elevated() {
        lianli_shared::sensors::forbid_commands();
    }
    if system {
        lianli_shared::windows_security::secure_state_directory()
            .context("Preparing the protected daemon state directory")?;
    }
    Ok(())
}

// The wireless status reply is read in short timed chunks. At normal priority
// CPU-bound programs delay those reads and the reply is lost.
#[cfg(windows)]
fn raise_process_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS,
    };
    if unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) } == 0 {
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "Could not raise the daemon priority. Wireless polling may fail under CPU load"
        );
    }
}

// Only Windows iterates. Unix replaces the process image instead.
#[cfg_attr(unix, allow(clippy::never_loop))]
pub(crate) fn run_daemon(launch: Launch) -> anyhow::Result<()> {
    let Launch {
        config,
        socket,
        system,
        service_invocation,
    } = launch;
    #[cfg(windows)]
    restrict_privileged_daemon(system)?;
    #[cfg(windows)]
    raise_process_priority();

    let signals = service::SignalMonitor::new()?;
    let context = lianli_shared::installation::InstallationContext::detect();
    let scope = if system {
        lianli_shared::services::ServiceScope::System
    } else {
        lianli_shared::services::ServiceScope::User
    };
    if let Some(reason) = lianli_control::service_selection::launch_block_reason(&context, scope)? {
        tracing::info!("{reason}");
        return Ok(());
    }
    let pidlock = pidlock::PidLock::acquire()?;
    if let Some(reason) = lianli_control::service_selection::launch_block_reason(&context, scope)? {
        tracing::info!("Host selection changed before startup. {reason}");
        return Ok(());
    }
    if let Some(backup) = lianli_control::state_transaction::recover(&config)? {
        tracing::warn!(backup = %backup, "Recovered interrupted state publication before starting hardware control");
    }

    let mode = if system {
        lianli_shared::daemon::DaemonMode::System
    } else {
        lianli_shared::daemon::DaemonMode::User
    };
    loop {
        let mut manager = service::ServiceManager::new(config.clone(), socket.clone(), mode)?;
        manager.set_ownership_lock(pidlock.identity()?, pidlock.owners.clone());
        manager.set_service_invocation(service_invocation.clone());
        let restart = manager.run(&signals)?;
        if !restart || signals.requested() {
            return Ok(());
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let exe = std::env::current_exe()?;
            let args: Vec<String> = std::env::args().skip(1).collect();
            tracing::info!("Re-executing daemon: {} {}", exe.display(), args.join(" "));
            let err = std::process::Command::new(exe).args(args).exec();
            // exec() only returns on error
            anyhow::bail!("Failed to re-exec daemon: {err}");
        }
        // Windows cannot replace a process image, and the service manager
        // tracks this process, so the daemon is rebuilt in place.
        #[cfg(windows)]
        {
            drop(manager);
            tracing::info!("Restarting the daemon in place");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_invocation_is_optional_but_must_be_valid_before_startup() {
        assert!(Cli::try_parse_from(["lianli-daemon"])
            .unwrap()
            .service_invocation
            .is_none());
        assert!(Cli::try_parse_from(["lianli-daemon", "--service-invocation", "invalid"]).is_err());
        let parsed = Cli::try_parse_from([
            "lianli-daemon",
            "--service-invocation",
            "ABCDEF0123456789ABCDEF0123456789",
        ])
        .unwrap();
        assert_eq!(
            parsed.service_invocation.as_deref(),
            Some("abcdef0123456789abcdef0123456789")
        );
    }

    #[test]
    fn cleaner_duration_rejects_nonpositive_and_invalid_input() {
        for value in ["0", "-0", "-1", "-5000", "abc", "1.5", ""] {
            assert!(parse_clean_minutes(value).is_err(), "{value}");
        }
    }

    #[test]
    fn cleaner_duration_preserves_positive_values_and_clamps_upper_bound() {
        assert_eq!(parse_clean_minutes("30").unwrap(), 30);
        assert_eq!(parse_clean_minutes("+45").unwrap(), 45);
        assert_eq!(
            parse_clean_minutes("4294967306").unwrap(),
            MAX_CLEAN_MINUTES
        );
    }
}
