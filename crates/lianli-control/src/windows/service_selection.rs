//! Windows has one daemon service, so there is no user or system selection
//! to honour. The vendor's own service is the competing hardware owner.

use anyhow::Result;
use lianli_shared::installation::InstallationContext;
use lianli_shared::services::ServiceScope;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_HANDLE,
    SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_STATUS, SERVICE_STOPPED,
};

const VENDOR_SERVICES: [&str; 2] = ["LConnectService", "LConnectServiceWatcher"];

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // The handle came from the service manager and is closed once.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `None` when the service is not installed or cannot be queried.
fn service_is_active(manager: &Handle, name: &str) -> Option<bool> {
    let name = wide(name);
    // `name` is a NUL-terminated string that outlives the call.
    let service = unsafe { OpenServiceW(manager.0, name.as_ptr(), SERVICE_QUERY_STATUS) };
    if service.is_null() {
        return None;
    }
    let service = Handle(service);
    let mut status = SERVICE_STATUS::default();
    // `status` is a plain structure the call fills in.
    if unsafe { QueryServiceStatus(service.0, &mut status) } == 0 {
        return None;
    }
    Some(status.dwCurrentState != SERVICE_STOPPED)
}

/// Vendor services that are running and would contend for the devices.
pub fn active_vendor_services() -> Vec<&'static str> {
    // Connecting needs no special rights; a null name is the local machine.
    let manager = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Vec::new();
    }
    let manager = Handle(manager);
    VENDOR_SERVICES
        .into_iter()
        .filter(|name| service_is_active(&manager, name) == Some(true))
        .collect()
}

pub fn launch_block_reason(
    _context: &InstallationContext,
    _scope: ServiceScope,
) -> Result<Option<String>> {
    let active = active_vendor_services();
    if active.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "L-Connect is running ({}) and controls the Lian Li devices. Stop and disable its services, then start this daemon again",
        active.join(", ")
    )))
}

pub fn launch_allowed(context: &InstallationContext, scope: ServiceScope) -> Result<bool> {
    Ok(launch_block_reason(context, scope)?.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_that_is_not_installed_is_not_reported_active() {
        let manager =
            unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
        assert!(!manager.is_null());
        let manager = Handle(manager);
        assert_eq!(service_is_active(&manager, "lianli-no-such-service"), None);
        assert_eq!(service_is_active(&manager, "EventLog"), Some(true));
    }
}
