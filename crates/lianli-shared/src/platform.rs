use std::fs::{File, OpenOptions};
use std::path::Path;

/// Opens `path` for reading without following a final symlink and without
/// blocking on a FIFO. Callers must still check the opened file's type.
#[cfg(unix)]
pub fn open_read_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Opens `path` for reading. A final symlink or junction is opened as the
/// link itself, so its metadata never reports a regular file.
#[cfg(windows)]
pub fn open_read_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Opens `path` for reading, following symlinks, without blocking on a FIFO
/// or acquiring a controlling terminal. Callers check the opened file's type.
#[cfg(unix)]
pub fn open_read_nonblocking(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC)
        .open(path)
}

/// Opening for reading never blocks on Windows. Directories open too, as on
/// Unix, so callers report them as non-regular files.
#[cfg(windows)]
pub fn open_read_nonblocking(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// A directory held open so that files reached through [`Self::path`] stay
/// inside it even if its name is swapped for a symlink meanwhile. Linux pins
/// through the descriptor; Windows rejects a link and uses the given path.
pub struct PinnedDirectory {
    #[cfg(unix)]
    handle: File,
    path: std::path::PathBuf,
}

impl PinnedDirectory {
    #[cfg(unix)]
    pub fn open(path: &Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let path = format!("/proc/self/fd/{}", handle.as_raw_fd()).into();
        Ok(Self { handle, path })
    }

    #[cfg(windows)]
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(std::io::ErrorKind::NotADirectory.into());
        }
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Makes a rename or removal inside the directory durable.
    pub fn sync(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        return self.handle.sync_all();
        // Windows records directory changes in the file system journal.
        #[cfg(windows)]
        Ok(())
    }
}

/// Makes a rename or removal inside `directory` durable.
pub fn sync_directory(directory: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return File::open(directory)?.sync_all();
    #[cfg(windows)]
    {
        let _ = directory;
        Ok(())
    }
}

/// Opens `path` for inspection without following a final symlink. On Linux
/// the handle cannot read; use [`reopen_for_read`] once it has been checked.
#[cfg(unix)]
pub fn open_path_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(windows)]
pub fn open_path_nofollow(path: &Path) -> std::io::Result<File> {
    open_read_nofollow(path)
}

/// A readable handle to the very file `file` refers to.
#[cfg(unix)]
pub fn reopen_for_read(file: &File) -> std::io::Result<File> {
    use std::os::fd::AsRawFd;
    File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(windows)]
pub fn reopen_for_read(file: &File) -> std::io::Result<File> {
    file.try_clone()
}

/// Whether two metadata snapshots describe the same file.
#[cfg(unix)]
pub fn same_file(first: &std::fs::Metadata, second: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    first.dev() == second.dev() && first.ino() == second.ino()
}

/// Windows exposes no stable file identity here, so creation time, size and
/// modification time stand in for it.
#[cfg(windows)]
pub fn same_file(first: &std::fs::Metadata, second: &std::fs::Metadata) -> bool {
    first.len() == second.len()
        && first.created().ok() == second.created().ok()
        && first.modified().ok() == second.modified().ok()
}

/// A key that is equal for every path naming the same directory.
#[cfg(unix)]
pub fn directory_identity(directory: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(directory)?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
pub fn directory_identity(directory: &Path) -> std::io::Result<(u64, u64)> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::fs::canonicalize(directory)?.hash(&mut hasher);
    Ok((0, hasher.finish()))
}

/// The permission bits to carry onto a replacement file. Windows files
/// inherit their access rules from the directory instead.
pub fn carried_permissions(metadata: &std::fs::Metadata) -> Option<std::fs::Permissions> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(std::fs::Permissions::from_mode(
            metadata.permissions().mode() & 0o777,
        ))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        None
    }
}

/// Cumulative (total, idle) time per logical processor.
#[cfg(windows)]
pub fn processor_times() -> Vec<(u64, u64)> {
    use windows_sys::Wdk::System::SystemInformation::{
        NtQuerySystemInformation, SystemProcessorPerformanceInformation,
    };
    use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION;

    let count = std::thread::available_parallelism().map_or(1, usize::from);
    let mut times = vec![SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); count];
    let mut returned = 0u32;
    // The buffer is sized for `count` entries and the kernel reports how many it filled.
    let status = unsafe {
        NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            times.as_mut_ptr().cast(),
            std::mem::size_of_val(times.as_slice()) as u32,
            &mut returned,
        )
    };
    if status < 0 {
        return Vec::new();
    }
    times.truncate(
        returned as usize / std::mem::size_of::<SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION>(),
    );
    times
        .iter()
        .map(|time| {
            // Kernel time already includes idle time.
            let total = time.KernelTime.saturating_add(time.UserTime).max(0) as u64;
            (total, time.IdleTime.max(0) as u64)
        })
        .collect()
}

/// Physical memory as (total, available) in KiB.
#[cfg(windows)]
pub fn memory_kib() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // `dwLength` is set as the API requires and the struct outlives the call.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    Some((status.ullTotalPhys / 1024, status.ullAvailPhys / 1024))
}

/// Kills every process in the job, including grandchildren, when dropped.
#[cfg(windows)]
pub struct KillOnDropJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for KillOnDropJob {}

#[cfg(windows)]
impl KillOnDropJob {
    pub fn new() -> std::io::Result<Self> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        // An unnamed job with default security; the handle is owned by `Self`.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Self(handle);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // `limits` matches the information class and outlives the call.
        let configured = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        };
        if configured == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    pub fn assign(&self, child: &std::process::Child) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        // Both handles are open for the duration of the call.
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        // Terminating an already empty job is harmless.
        unsafe { TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for KillOnDropJob {
    fn drop(&mut self) {
        // Closing the last handle applies KILL_ON_JOB_CLOSE.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// Writes to a pipe opened for overlapped I/O, as the standard library opens
/// its end of a child's pipes, and cancels the write at the timeout. Returns
/// the bytes accepted, or `TimedOut` when none were.
#[cfg(windows)]
pub fn write_pipe_timeout(
    pipe: &impl std::os::windows::io::AsRawHandle,
    bytes: &[u8],
    timeout: std::time::Duration,
) -> std::io::Result<usize> {
    use windows_sys::Win32::Storage::FileSystem::WriteFile;

    let handle = pipe.as_raw_handle();
    let length = bytes.len().min(u32::MAX as usize) as u32;
    crate::local_socket::pipe::complete_overlapped(
        handle,
        Some(timeout),
        |overlapped, written| unsafe {
            WriteFile(handle, bytes.as_ptr(), length, written, overlapped)
        },
    )
}

/// The one pipe every daemon mode serves, since only one daemon may own the
/// hardware.
#[cfg(windows)]
pub const DAEMON_PIPE: &str = r"\\.\pipe\lianli-daemon";

/// Machine-wide daemon state: `%ProgramData%\lianli`.
#[cfg(windows)]
pub fn state_directory() -> std::path::PathBuf {
    let root = std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into());
    std::path::PathBuf::from(root).join("lianli")
}

/// Per-user settings: `%APPDATA%\lianli`.
#[cfg(windows)]
pub fn user_config_directory() -> std::path::PathBuf {
    std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(state_directory)
        .join("lianli")
}

/// Total time the system has spent suspended since boot.
#[cfg(windows)]
pub fn suspended_time() -> Option<std::time::Duration> {
    use windows_sys::Win32::System::WindowsProgramming::{
        QueryInterruptTime, QueryUnbiasedInterruptTime,
    };

    let mut unbiased = 0u64;
    let mut total = 0u64;
    // Both calls write one 100 ns tick count. Reading the suspend-free clock
    // first keeps the difference from going negative.
    unsafe {
        if QueryUnbiasedInterruptTime(&mut unbiased) == 0 {
            return None;
        }
        QueryInterruptTime(&mut total);
    }
    Some(std::time::Duration::from_nanos(
        total.saturating_sub(unbiased).saturating_mul(100),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn child_with_stdin(script: &str) -> std::process::Child {
        std::process::Command::new("cmd")
            .args(["/C", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn pipe_write_gives_up_at_the_timeout_when_the_reader_stalls() {
        let mut child = child_with_stdin("ping -n 8 127.0.0.1 >NUL");
        let stdin = child.stdin.take().unwrap();
        let payload = vec![0u8; 4 << 20];
        let started = std::time::Instant::now();
        let mut sent = 0;
        let error = loop {
            let timeout = std::time::Duration::from_millis(150);
            match write_pipe_timeout(&stdin, &payload[sent..], timeout) {
                Ok(written) => sent += written,
                Err(error) => break error,
            }
            assert!(sent < payload.len(), "A stalled reader accepted everything");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(windows)]
    #[test]
    fn pipe_write_delivers_everything_to_a_reading_child() {
        let mut child = child_with_stdin("findstr x");
        let stdin = child.stdin.take().unwrap();
        let payload = vec![b'\n'; 1 << 20];
        let mut sent = 0;
        while sent < payload.len() {
            let timeout = std::time::Duration::from_secs(5);
            sent += write_pipe_timeout(&stdin, &payload[sent..], timeout).unwrap();
        }
        drop(stdin);
        child.wait().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn reports_processor_and_memory_totals() {
        let times = processor_times();
        assert!(!times.is_empty());
        assert!(times.iter().all(|(total, idle)| total >= idle));
        let (total, available) = memory_kib().unwrap();
        assert!(total > 0 && available <= total);
    }

    #[cfg(windows)]
    #[test]
    fn dropping_a_job_kills_its_processes() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .spawn()
            .unwrap();
        let job = KillOnDropJob::new().unwrap();
        job.assign(&child).unwrap();
        drop(job);
        let started = std::time::Instant::now();
        child.wait().unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn opens_a_regular_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("reading");
        std::fs::write(&path, b"41.5").unwrap();
        assert!(open_read_nofollow(&path)
            .unwrap()
            .metadata()
            .unwrap()
            .is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_symlink_is_not_reported_as_a_regular_file() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        std::fs::write(&target, b"secret").unwrap();
        let link = directory.path().join("link");
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            return;
        }
        let opened = open_read_nofollow(&link).unwrap();
        assert!(!opened.metadata().unwrap().is_file());
    }
}
