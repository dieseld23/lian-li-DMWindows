//! An IN transfer submitted before the command that triggers its response.
//!
//! Some devices stream a response without waiting for the host to ask and
//! drop every packet that is not collected at once. A read started after the
//! write returns loses the head of that response whenever the calling thread
//! is scheduled late.

use crate::UsbContext;
use rusb::constants::{
    LIBUSB_TRANSFER_CANCELLED, LIBUSB_TRANSFER_COMPLETED, LIBUSB_TRANSFER_NO_DEVICE,
    LIBUSB_TRANSFER_OVERFLOW, LIBUSB_TRANSFER_STALL, LIBUSB_TRANSFER_TIMED_OUT,
};
use rusb::{ffi, DeviceHandle, UsbContext as _};
use std::os::raw::{c_int, c_uint, c_void};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};
use tracing::error;

const EVENT_WAIT: libc::timeval = libc::timeval {
    tv_sec: 0,
    tv_usec: 100_000,
};
const COMPLETION_GRACE: Duration = Duration::from_secs(2);

struct Shared {
    completed: AtomicI32,
    buffer: Vec<u8>,
}

pub(crate) struct PendingRead {
    transfer: NonNull<ffi::libusb_transfer>,
    shared: Option<Box<Shared>>,
    context: UsbContext,
    deadline: Instant,
}

extern "system" fn mark_completed(transfer: *mut ffi::libusb_transfer) {
    // SAFETY: `user_data` points at the `completed` flag of a `Shared` that
    // stays allocated until this callback has run.
    let completed = unsafe { &*((*transfer).user_data as *const AtomicI32) };
    completed.store(1, Ordering::Release);
}

impl PendingRead {
    pub(crate) fn submit(
        handle: &DeviceHandle<UsbContext>,
        endpoint: u8,
        interrupt: bool,
        len: usize,
        timeout: Duration,
    ) -> rusb::Result<Self> {
        let length = c_int::try_from(len).map_err(|_| rusb::Error::InvalidParam)?;
        let timeout_ms = c_uint::try_from(timeout.as_millis().max(1)).unwrap_or(c_uint::MAX);
        let mut shared = Box::new(Shared {
            completed: AtomicI32::new(0),
            buffer: vec![0; len],
        });
        // SAFETY: a zero-packet transfer is valid for bulk and interrupt use.
        let transfer =
            NonNull::new(unsafe { ffi::libusb_alloc_transfer(0) }).ok_or(rusb::Error::NoMem)?;
        let user_data = std::ptr::from_ref(&shared.completed) as *mut c_void;
        // SAFETY: the transfer was just allocated, and the buffer and flag
        // live in `shared`, which is kept until the callback has run.
        let submitted = unsafe {
            let fill = if interrupt {
                ffi::libusb_fill_interrupt_transfer
            } else {
                ffi::libusb_fill_bulk_transfer
            };
            fill(
                transfer.as_ptr(),
                handle.as_raw(),
                endpoint,
                shared.buffer.as_mut_ptr(),
                length,
                mark_completed,
                user_data,
                timeout_ms,
            );
            ffi::libusb_submit_transfer(transfer.as_ptr())
        };
        if submitted != 0 {
            // SAFETY: a transfer that was never submitted has no callback pending.
            unsafe { ffi::libusb_free_transfer(transfer.as_ptr()) };
            return Err(submit_error(submitted));
        }
        Ok(Self {
            transfer,
            shared: Some(shared),
            context: handle.context().clone(),
            deadline: Instant::now() + timeout + COMPLETION_GRACE,
        })
    }

    /// Waits for the transfer to end and copies what arrived into `out`.
    pub(crate) fn finish(self, out: &mut [u8]) -> rusb::Result<usize> {
        if !self.wait_until(self.deadline) {
            return Err(rusb::Error::Io);
        }
        let Some(shared) = self.shared.as_ref() else {
            return Err(rusb::Error::Io);
        };
        // SAFETY: the callback has run, so libusb no longer writes the transfer.
        let (status, actual) = unsafe {
            let transfer = self.transfer.as_ref();
            (transfer.status, transfer.actual_length)
        };
        let received = usize::try_from(actual)
            .unwrap_or(0)
            .min(shared.buffer.len())
            .min(out.len());
        let received = transfer_result(status, received)?;
        out[..received].copy_from_slice(&shared.buffer[..received]);
        Ok(received)
    }

    fn completed(&self) -> bool {
        self.shared
            .as_ref()
            .is_none_or(|shared| shared.completed.load(Ordering::Acquire) != 0)
    }

    fn wait_until(&self, deadline: Instant) -> bool {
        let Some(shared) = self.shared.as_ref() else {
            return true;
        };
        while !self.completed() && Instant::now() < deadline {
            // SAFETY: the flag outlives the call, and libusb only reads it.
            unsafe {
                ffi::libusb_handle_events_timeout_completed(
                    self.context.as_raw(),
                    &EVENT_WAIT,
                    shared.completed.as_ptr(),
                );
            }
        }
        self.completed()
    }
}

impl Drop for PendingRead {
    fn drop(&mut self) {
        if !self.completed() {
            // SAFETY: the transfer is still submitted and owned by this value.
            unsafe { ffi::libusb_cancel_transfer(self.transfer.as_ptr()) };
            self.wait_until(Instant::now() + COMPLETION_GRACE);
        }
        if self.completed() {
            // SAFETY: the callback has run, so libusb holds no reference.
            unsafe { ffi::libusb_free_transfer(self.transfer.as_ptr()) };
        } else {
            // libusb may still write the buffer and call back, so both stay allocated.
            error!("A pending USB read did not end after cancellation. Its buffer is leaked");
            std::mem::forget(self.shared.take());
        }
    }
}

fn submit_error(code: c_int) -> rusb::Error {
    match code {
        rusb::constants::LIBUSB_ERROR_NO_DEVICE => rusb::Error::NoDevice,
        rusb::constants::LIBUSB_ERROR_BUSY => rusb::Error::Busy,
        rusb::constants::LIBUSB_ERROR_NOT_SUPPORTED => rusb::Error::NotSupported,
        rusb::constants::LIBUSB_ERROR_INVALID_PARAM => rusb::Error::InvalidParam,
        _ => rusb::Error::Io,
    }
}

fn transfer_result(status: c_int, received: usize) -> rusb::Result<usize> {
    match status {
        LIBUSB_TRANSFER_COMPLETED => Ok(received),
        // A response shorter than the request ends by timeout, as with a
        // synchronous bulk read.
        LIBUSB_TRANSFER_TIMED_OUT if received > 0 => Ok(received),
        LIBUSB_TRANSFER_TIMED_OUT => Err(rusb::Error::Timeout),
        LIBUSB_TRANSFER_CANCELLED => Err(rusb::Error::Interrupted),
        LIBUSB_TRANSFER_STALL => Err(rusb::Error::Pipe),
        LIBUSB_TRANSFER_NO_DEVICE => Err(rusb::Error::NoDevice),
        LIBUSB_TRANSFER_OVERFLOW => Err(rusb::Error::Overflow),
        _ => Err(rusb::Error::Io),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_read_reports_what_arrived_and_why_it_ended() {
        assert_eq!(transfer_result(LIBUSB_TRANSFER_COMPLETED, 448), Ok(448));
        assert_eq!(transfer_result(LIBUSB_TRANSFER_TIMED_OUT, 448), Ok(448));
        assert_eq!(
            transfer_result(LIBUSB_TRANSFER_TIMED_OUT, 0),
            Err(rusb::Error::Timeout)
        );
        assert_eq!(
            transfer_result(LIBUSB_TRANSFER_NO_DEVICE, 64),
            Err(rusb::Error::NoDevice)
        );
        assert_eq!(
            transfer_result(LIBUSB_TRANSFER_CANCELLED, 64),
            Err(rusb::Error::Interrupted)
        );
        assert_eq!(
            transfer_result(LIBUSB_TRANSFER_STALL, 0),
            Err(rusb::Error::Pipe)
        );
        assert_eq!(
            transfer_result(LIBUSB_TRANSFER_OVERFLOW, 512),
            Err(rusb::Error::Overflow)
        );
    }
}
