//! Windows runs a single daemon service, so no service switch can pause
//! settings writes. The gate still bounds how many writes may be pending and
//! lets a restore or removal exclude them.

use anyhow::Result;
use lianli_shared::daemon::FileIdentity;
use lianli_shared::installation::InstallationContext;
use lianli_shared::ipc::IpcRequest;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const MAX_PENDING_WRITES: usize = 64;

pub struct ServiceWriteGate {
    pending: Arc<AtomicUsize>,
}

#[must_use = "Keep the permit alive until the settings write finishes"]
pub struct ServiceWritePermit {
    _slot: PendingWrite,
}

struct PendingWrite(Arc<AtomicUsize>, usize);

impl Drop for PendingWrite {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::Release);
    }
}

impl std::fmt::Debug for ServiceWritePermit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServiceWritePermit")
            .finish_non_exhaustive()
    }
}

impl ServiceWriteGate {
    pub fn from_path(_path: PathBuf, _require_root: bool) -> Self {
        Self {
            pending: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn new(_context: &InstallationContext) -> Self {
        Self {
            pending: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn identity(&self) -> Result<FileIdentity> {
        anyhow::bail!("Windows has no service operation lock")
    }

    pub fn guard(&self, request: &IpcRequest) -> Result<Option<ServiceWritePermit>> {
        if request.is_read_only() || matches!(request, IpcRequest::StopService { .. }) {
            return Ok(None);
        }
        let slots = if matches!(
            request,
            IpcRequest::RestoreStateBackup { .. }
                | IpcRequest::StartCatalogRemoval { .. }
                | IpcRequest::StartManagedMediaRemoval { .. }
        ) {
            MAX_PENDING_WRITES
        } else {
            1
        };
        self.pending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count + slots <= MAX_PENDING_WRITES).then_some(count + slots)
            })
            .map_err(|_| {
                anyhow::anyhow!(
                    "Too many pending settings changes. Wait for them to finish, then retry"
                )
            })?;
        Ok(Some(ServiceWritePermit {
            _slot: PendingWrite(self.pending.clone(), slots),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write() -> IpcRequest {
        IpcRequest::SetLcdTemplates { templates: vec![] }
    }

    #[test]
    fn a_restore_excludes_pending_saves_until_they_finish() {
        let gate = ServiceWriteGate::from_path(PathBuf::new(), false);
        let restore = IpcRequest::RestoreStateBackup {
            target: lianli_shared::backups::BackupTarget::Configuration,
            sha256: "reviewed".into(),
        };
        let save = gate.guard(&write()).unwrap();
        assert!(save.is_some());
        assert!(gate.guard(&restore).is_err());
        drop(save);
        let restoring = gate.guard(&restore).unwrap();
        assert!(gate.guard(&write()).is_err());
        drop(restoring);
        assert!(gate.guard(&write()).unwrap().is_some());
    }

    #[test]
    fn pending_writes_are_bounded() {
        let gate = ServiceWriteGate::from_path(PathBuf::new(), false);
        let permits: Vec<_> = (0..MAX_PENDING_WRITES)
            .map(|_| gate.guard(&write()).unwrap())
            .collect();
        assert!(gate.guard(&write()).is_err());
        drop(permits);
        assert!(gate.guard(&write()).unwrap().is_some());
    }
}
