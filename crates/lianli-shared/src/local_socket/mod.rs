//! The stream transport between the daemon and its clients: a Unix domain
//! socket, or a named pipe on Windows with the same blocking interface.

#[cfg(windows)]
pub(crate) mod pipe;

#[cfg(windows)]
pub use pipe::{Listener, Stream};
#[cfg(unix)]
pub use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};
