//! Safeguards for a daemon that runs with administrator rights while taking
//! requests from ordinary users.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
    SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid, TokenElevation,
    WinBuiltinAdministratorsSid, WinLocalSystemSid, DACL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
    TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcessToken, ReleaseMutex, WaitForSingleObject,
};

/// Only SYSTEM and administrators may read or change the state directory.
/// The rules are protected, so nothing is inherited from `%ProgramData%`,
/// where ordinary users may create files.
const STATE_ACCESS_RULES: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

struct LocalMemory(*mut core::ffi::c_void);

impl Drop for LocalMemory {
    fn drop(&mut self) {
        // The pointer came from a system call that allocates with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

fn state_access_rules() -> io::Result<LocalMemory> {
    let rules = wide(STATE_ACCESS_RULES.as_ref());
    let mut descriptor = std::ptr::null_mut();
    // On success the system allocates the descriptor.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rules.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(LocalMemory(descriptor))
}

/// Whether this process holds administrator rights, as a service account or
/// an elevated administrator does.
pub fn is_elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // The pseudo handle needs no closing; the token handle is closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut length = 0u32;
    // `elevation` is the structure this information class fills in.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            std::ptr::from_mut(&mut elevation).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut length,
        )
    };
    unsafe { CloseHandle(token) };
    read != 0 && elevation.TokenIsElevated != 0
}

fn trusted_owner(directory: &Path) -> io::Result<bool> {
    let name = wide(directory.as_os_str());
    let mut owner = std::ptr::null_mut();
    let mut descriptor = std::ptr::null_mut();
    // `owner` points into `descriptor`, which is freed after the checks.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let _descriptor = LocalMemory(descriptor);
    Ok(unsafe {
        IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(owner, WinLocalSystemSid) != 0
    })
}

/// Creates or adopts the machine-wide state directory for a privileged
/// daemon. A directory that an ordinary account created is refused, because
/// that account could have planted the settings the daemon would then trust.
pub fn secure_state_directory() -> io::Result<PathBuf> {
    secure_directory(&crate::platform::state_directory())
}

fn secure_directory(directory: &Path) -> io::Result<PathBuf> {
    if !is_elevated() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The system daemon must run as a service or as an elevated administrator",
        ));
    }
    let rules = state_access_rules()?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: rules.0,
        bInheritHandle: 0,
    };
    let name = wide(directory.as_os_str());
    // `name` is NUL-terminated and `attributes` outlives the call.
    if unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } != 0 {
        return Ok(directory.to_path_buf());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
        return Err(error);
    }
    let metadata = std::fs::symlink_metadata(directory)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() || !trusted_owner(directory)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} was not created by an administrator. Inspect it, delete it, then start the daemon again",
                directory.display()
            ),
        ));
    }
    let mut present = 0;
    let mut defaulted = 0;
    let mut access = std::ptr::null_mut();
    // `access` points into `rules`, which outlives both calls.
    let status = unsafe {
        if GetSecurityDescriptorDacl(rules.0, &mut present, &mut access, &mut defaulted) == 0 {
            return Err(io::Error::last_os_error());
        }
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            access,
            std::ptr::null(),
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(directory.to_path_buf())
}

/// A system-wide named mutex held for as long as the value lives.
pub struct HeldMutex(HANDLE);

// The mutex is released by the thread that drops the value; daemon code
// creates and drops it on its main thread.
unsafe impl Send for HeldMutex {}

impl HeldMutex {
    /// Returns `None` when another process or thread already holds `name`.
    pub fn try_acquire(name: &str) -> io::Result<Option<Self>> {
        let name = wide(name.as_ref());
        // Opens the existing mutex when one was already created.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // A mutex abandoned by a dead owner is acquired by this thread.
        let waited = unsafe { WaitForSingleObject(handle, 0) };
        if waited == WAIT_OBJECT_0 || waited == WAIT_ABANDONED {
            return Ok(Some(Self(handle)));
        }
        unsafe { CloseHandle(handle) };
        Ok(None)
    }
}

impl Drop for HeldMutex {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_mutex_excludes_other_holders_until_it_is_dropped() {
        let name = format!("Local\\lianli-test-{}", std::process::id());
        let held = HeldMutex::try_acquire(&name).unwrap().unwrap();
        let other = name.clone();
        let contender =
            std::thread::spawn(move || HeldMutex::try_acquire(&other).unwrap().is_none());
        assert!(contender.join().unwrap());
        drop(held);
        let other = name.clone();
        let successor =
            std::thread::spawn(move || HeldMutex::try_acquire(&other).unwrap().is_some());
        assert!(successor.join().unwrap());
    }

    #[test]
    fn an_unprivileged_process_cannot_claim_a_state_directory() {
        if is_elevated() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let error = secure_directory(&root.path().join("state")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!root.path().join("state").exists());
    }

    #[test]
    fn a_directory_created_by_this_user_is_not_a_trusted_owner() {
        if is_elevated() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        assert!(!trusted_owner(root.path()).unwrap());
        assert!(trusted_owner(Path::new(r"C:\Windows")).is_ok());
    }
}
