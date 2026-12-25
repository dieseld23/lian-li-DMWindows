//! One hardware-owning daemon per machine, enforced by a system-wide mutex
//! that the kernel releases if the process dies.

use anyhow::{bail, Context, Result};
use lianli_shared::windows_security::HeldMutex;
use tracing::info;

const OWNER_MUTEX: &str = "Global\\lianli-daemon-hardware-owner";

pub struct PidLock {
    _mutex: HeldMutex,
    /// Always `None`: a mutex carries no record of its previous holder.
    pub owners: Option<OwnerChange>,
}

#[derive(Clone, Debug)]
pub struct OwnerChange {
    pub previous: String,
    pub current: String,
}

impl PidLock {
    pub fn acquire() -> Result<Self> {
        let Some(mutex) =
            HeldMutex::try_acquire(OWNER_MUTEX).context("Opening the daemon ownership mutex")?
        else {
            bail!("Another lianli-daemon already controls the hardware. Stop it before starting this one.");
        };
        info!("Acquired the machine-wide daemon ownership mutex");
        Ok(Self {
            _mutex: mutex,
            owners: None,
        })
    }

    pub fn identity(&self) -> Result<lianli_shared::daemon::FileIdentity> {
        Ok(lianli_shared::daemon::FileIdentity {
            device: OWNER_MUTEX.into(),
            inode: std::process::id().to_string(),
        })
    }
}
