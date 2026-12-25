//! Named pipe transport. Every pipe handle is opened for overlapped I/O so
//! reads, writes and accepts can be bounded.

use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    FILE_WRITE_DATA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

const PIPE_PREFIX: &str = r"\\.\pipe\";
const BUFFER_BYTES: u32 = 64 * 1024;
const CONNECT_WAIT: Duration = Duration::from_secs(5);
const NO_TIMEOUT: u64 = u64::MAX;

/// SYSTEM, administrators and the pipe's owner have full control. Interactive
/// users may read and write but not create instances, so they cannot stand in
/// for the daemon. Clients therefore ask for `FILE_WRITE_DATA`, not
/// `GENERIC_WRITE`, which would include the right to create an instance.
const ACCESS_RULES: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;0x12008b;;;IU)";
const CLIENT_ACCESS: u32 = GENERIC_READ | FILE_WRITE_DATA;

fn pipe_name(path: &Path) -> io::Result<Vec<u16>> {
    let valid = path
        .to_str()
        .and_then(|text| text.strip_prefix(PIPE_PREFIX))
        .is_some_and(|name| !name.is_empty() && !name.contains(['\\', '/', '\0']));
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("IPC path must look like {PIPE_PREFIX}name"),
        ));
    }
    Ok(path.as_os_str().encode_wide().chain([0]).collect())
}

struct Event(HANDLE);

// An event handle may be waited on and closed from any thread.
unsafe impl Send for Event {}

impl Event {
    fn new() -> io::Result<Self> {
        // A manual-reset, initially unsignalled event with no name.
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // Owners settle their operation before dropping the event it signals.
        unsafe { CloseHandle(self.0) };
    }
}

/// Runs one overlapped transfer and cancels it at the timeout. Returns the
/// bytes moved, or `TimedOut` when none were.
pub(crate) fn complete_overlapped(
    handle: HANDLE,
    timeout: Option<Duration>,
    start: impl FnOnce(*mut OVERLAPPED, *mut u32) -> i32,
) -> io::Result<usize> {
    let event = Event::new()?;
    let mut overlapped = OVERLAPPED {
        hEvent: event.0,
        ..Default::default()
    };
    let mut transferred = 0u32;
    // The caller's buffer and `overlapped` outlive the operation: every path
    // below waits for it to complete or be cancelled before returning.
    if start(&mut overlapped, &mut transferred) != 0 {
        return Ok(transferred as usize);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
        return Err(error);
    }
    let millis = timeout.map_or(INFINITE, |timeout| {
        timeout.as_millis().clamp(1, (INFINITE - 1) as u128) as u32
    });
    let waited = unsafe { WaitForSingleObject(event.0, millis) };
    if waited != WAIT_OBJECT_0 {
        unsafe { CancelIoEx(handle, &overlapped) };
    }
    // Returns as soon as the completed or cancelled operation has settled.
    let finished = unsafe { GetOverlappedResult(handle, &overlapped, &mut transferred, 1) };
    if waited == WAIT_TIMEOUT {
        return if transferred > 0 {
            Ok(transferred as usize)
        } else {
            Err(io::ErrorKind::TimedOut.into())
        };
    }
    if finished == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(transferred as usize)
}

pub struct Stream {
    pipe: OwnedHandle,
    read_timeout_ms: AtomicU64,
    write_timeout_ms: AtomicU64,
}

fn timeout_of(cell: &AtomicU64) -> Option<Duration> {
    match cell.load(Ordering::Relaxed) {
        NO_TIMEOUT => None,
        millis => Some(Duration::from_millis(millis)),
    }
}

fn store_timeout(cell: &AtomicU64, timeout: Option<Duration>) -> io::Result<()> {
    let millis = match timeout {
        None => NO_TIMEOUT,
        Some(timeout) if timeout.is_zero() => return Err(io::ErrorKind::InvalidInput.into()),
        Some(timeout) => (timeout.as_millis() as u64).clamp(1, NO_TIMEOUT - 1),
    };
    cell.store(millis, Ordering::Relaxed);
    Ok(())
}

impl Stream {
    fn new(pipe: OwnedHandle) -> Self {
        Self {
            pipe,
            read_timeout_ms: AtomicU64::new(NO_TIMEOUT),
            write_timeout_ms: AtomicU64::new(NO_TIMEOUT),
        }
    }

    /// Waits up to five seconds for a free pipe instance while the daemon is
    /// between accepts.
    pub fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        let name = pipe_name(path.as_ref())?;
        let deadline = Instant::now() + CONNECT_WAIT;
        loop {
            // The identification level stops a process that owns the pipe
            // name from acting with the client's rights.
            let handle = unsafe {
                CreateFileW(
                    name.as_ptr(),
                    CLIENT_ACCESS,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                // The handle is valid and owned from here on.
                return Ok(Self::new(unsafe { OwnedHandle::from_raw_handle(handle) }));
            }
            let error = io::Error::last_os_error();
            let remaining = deadline.saturating_duration_since(Instant::now());
            if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32) || remaining.is_zero() {
                return Err(error);
            }
            let millis = remaining.as_millis().clamp(1, 1000) as u32;
            // Failure here is handled by the next open attempt or the deadline.
            unsafe { WaitNamedPipeW(name.as_ptr(), millis) };
        }
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        store_timeout(&self.read_timeout_ms, timeout)
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        store_timeout(&self.write_timeout_ms, timeout)
    }

    /// Present for parity with sockets. Pipe transfers always block until
    /// they finish or reach their timeout.
    pub fn set_nonblocking(&self, _nonblocking: bool) -> io::Result<()> {
        Ok(())
    }

    /// Present for parity with sockets. A pipe cannot close one direction;
    /// dropping the stream ends both.
    pub fn shutdown(&self, _how: std::net::Shutdown) -> io::Result<()> {
        Ok(())
    }

    fn read_some(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let handle = self.pipe.as_raw_handle();
        let length = buffer.len().min(u32::MAX as usize) as u32;
        let result = complete_overlapped(
            handle,
            timeout_of(&self.read_timeout_ms),
            |overlapped, transferred| unsafe {
                ReadFile(handle, buffer.as_mut_ptr(), length, transferred, overlapped)
            },
        );
        match result {
            // The peer closing its end is how a pipe reports end of stream.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(0),
            other => other,
        }
    }

    fn write_some(&self, bytes: &[u8]) -> io::Result<usize> {
        let handle = self.pipe.as_raw_handle();
        let length = bytes.len().min(u32::MAX as usize) as u32;
        complete_overlapped(
            handle,
            timeout_of(&self.write_timeout_ms),
            |overlapped, transferred| unsafe {
                WriteFile(handle, bytes.as_ptr(), length, transferred, overlapped)
            },
        )
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read_some(buffer)
    }
}

impl Read for &Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.read_some(buffer)
    }
}

impl Write for Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_some(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Write for &Stream {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_some(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct AccessRules(*mut core::ffi::c_void);

// The descriptor is immutable after creation.
unsafe impl Send for AccessRules {}
unsafe impl Sync for AccessRules {}

impl AccessRules {
    fn new() -> io::Result<Self> {
        let rules: Vec<u16> = ACCESS_RULES.encode_utf16().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        // On success the system allocates the descriptor, freed in `drop`.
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
        Ok(Self(descriptor))
    }
}

impl Drop for AccessRules {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

/// One pipe instance waiting for its client.
struct Pending {
    pipe: Option<OwnedHandle>,
    event: Event,
    overlapped: Box<OVERLAPPED>,
    connected: bool,
    settled: bool,
}

// The raw pointers inside `OVERLAPPED` are only used by the owning listener.
unsafe impl Send for Pending {}

impl Pending {
    fn start(name: &[u16], access: &AccessRules, first: bool) -> io::Result<Self> {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: access.0,
            bInheritHandle: 0,
        };
        let first_instance = if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
        // `name` is NUL-terminated and `attributes` outlives the call.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | first_instance,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                BUFFER_BYTES,
                BUFFER_BYTES,
                0,
                &attributes,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // The handle is valid and owned from here on.
        let pipe = unsafe { OwnedHandle::from_raw_handle(handle) };
        let event = Event::new()?;
        let mut overlapped = Box::new(OVERLAPPED {
            hEvent: event.0,
            ..Default::default()
        });
        // The boxed `overlapped` stays in place until the connect settles.
        let connected = unsafe { ConnectNamedPipe(handle, &mut *overlapped) } != 0;
        let error = io::Error::last_os_error();
        let (connected, settled) = match error.raw_os_error() {
            _ if connected => (true, true),
            Some(code) if code == ERROR_PIPE_CONNECTED as i32 => (true, true),
            Some(code) if code == ERROR_IO_PENDING as i32 => (false, false),
            _ => return Err(error),
        };
        Ok(Self {
            pipe: Some(pipe),
            event,
            overlapped,
            connected,
            settled,
        })
    }

    /// Returns whether a client has connected, waiting up to `millis`.
    fn wait(&mut self, millis: u32) -> io::Result<bool> {
        if self.connected {
            return Ok(true);
        }
        let pipe = self.pipe.as_ref().expect("pending pipe").as_raw_handle();
        match unsafe { WaitForSingleObject(self.event.0, millis) } {
            WAIT_OBJECT_0 => {
                let mut ignored = 0u32;
                self.settled = true;
                // The connect has completed, so this does not wait.
                if unsafe { GetOverlappedResult(pipe, &*self.overlapped, &mut ignored, 0) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                self.connected = true;
                Ok(true)
            }
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let (false, Some(pipe)) = (self.settled, &self.pipe) {
            let mut ignored = 0u32;
            // The kernel must stop using `overlapped` before it is freed.
            unsafe {
                CancelIoEx(pipe.as_raw_handle(), &*self.overlapped);
                GetOverlappedResult(pipe.as_raw_handle(), &*self.overlapped, &mut ignored, 1);
            }
        }
    }
}

pub struct Listener {
    name: Vec<u16>,
    access: AccessRules,
    nonblocking: AtomicBool,
    pending: Mutex<Option<Pending>>,
}

impl Listener {
    /// Fails when another process already serves this pipe name.
    pub fn bind(path: impl AsRef<Path>) -> io::Result<Self> {
        let name = pipe_name(path.as_ref())?;
        let access = AccessRules::new()?;
        let pending = Pending::start(&name, &access, true)?;
        Ok(Self {
            name,
            access,
            nonblocking: AtomicBool::new(false),
            pending: Mutex::new(Some(pending)),
        })
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.nonblocking.store(nonblocking, Ordering::Relaxed);
        Ok(())
    }

    /// In nonblocking mode returns `WouldBlock` when no client is waiting.
    pub fn accept(&self) -> io::Result<(Stream, ())> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if pending.is_none() {
            *pending = Some(Pending::start(&self.name, &self.access, false)?);
        }
        let millis = if self.nonblocking.load(Ordering::Relaxed) {
            0
        } else {
            INFINITE
        };
        match pending.as_mut().expect("pending instance").wait(millis) {
            Ok(true) => {}
            Ok(false) => return Err(io::ErrorKind::WouldBlock.into()),
            Err(error) => {
                *pending = None;
                return Err(error);
            }
        }
        let pipe = pending
            .as_mut()
            .and_then(|instance| instance.pipe.take())
            .expect("connected pipe");
        // A failure here is retried by the next accept.
        *pending = Pending::start(&self.name, &self.access, false).ok();
        Ok((Stream::new(pipe), ()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU32;

    fn unique_path() -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        PathBuf::from(format!(
            r"\\.\pipe\lianli-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn a_request_line_gets_its_response_line_for_several_clients_in_turn() {
        let path = unique_path();
        let listener = Listener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (stream, ()) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                (&stream)
                    .write_all(format!("echo {line}").as_bytes())
                    .unwrap();
            }
        });
        for index in 0..3 {
            let mut client = Stream::connect(&path).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            client
                .write_all(format!("ping {index}\n").as_bytes())
                .unwrap();
            let mut response = String::new();
            BufReader::new(&client).read_line(&mut response).unwrap();
            assert_eq!(response, format!("echo ping {index}\n"));
        }
        server.join().unwrap();
    }

    #[test]
    fn a_nonblocking_accept_reports_that_no_client_is_waiting() {
        let listener = Listener::bind(unique_path()).unwrap();
        listener.set_nonblocking(true).unwrap();
        let error = listener.accept().err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }

    #[test]
    fn a_silent_peer_ends_a_read_at_its_timeout_and_a_closed_peer_ends_the_stream() {
        let path = unique_path();
        let listener = Listener::bind(&path).unwrap();
        let mut client = Stream::connect(&path).unwrap();
        let (server, ()) = listener.accept().unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(150)))
            .unwrap();
        let started = Instant::now();
        let mut buffer = [0u8; 16];
        let error = client.read(&mut buffer).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(server);
        assert_eq!(client.read(&mut buffer).unwrap(), 0);
    }

    #[test]
    fn a_second_server_cannot_take_over_a_served_name() {
        let path = unique_path();
        let _listener = Listener::bind(&path).unwrap();
        assert!(Listener::bind(&path).is_err());
    }

    #[test]
    fn connecting_without_a_server_fails_at_once_and_bad_paths_are_rejected() {
        let started = Instant::now();
        let error = Stream::connect(unique_path()).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(started.elapsed() < Duration::from_secs(1));
        for path in [r"C:\lianli.sock", r"\\.\pipe\", r"\\.\pipe\a\b", "lianli"] {
            assert!(Listener::bind(path).is_err(), "{path}");
            assert!(Stream::connect(path).is_err(), "{path}");
        }
    }
}
