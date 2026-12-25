//! Bounded helper execution. A job object ends the helper and anything it
//! started when the deadline passes.

use anyhow::{bail, ensure, Context, Result};
use lianli_shared::platform::KillOnDropJob;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 64 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

struct Process {
    child: Child,
    job: KillOnDropJob,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.job.terminate();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn run(command: Command, timeout: Duration) -> Result<Output> {
    run_with_stdin(command, Stdio::null(), timeout)
}

pub fn run_with_stdin(command: Command, stdin: Stdio, timeout: Duration) -> Result<Output> {
    run_with_stdin_limit(command, stdin, timeout, MAX_OUTPUT)
}

pub fn run_with_stdin_limit(
    mut command: Command,
    stdin: Stdio,
    timeout: Duration,
    stdout_limit: usize,
) -> Result<Output> {
    ensure!(
        (1..=16 * 1024 * 1024).contains(&stdout_limit),
        "Helper stdout limit must be between 1 byte and 16 MiB"
    );
    let job = KillOnDropJob::new().context("Creating helper job")?;
    let child = command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("Starting helper process")?;
    let mut process = Process { child, job };
    process
        .job
        .assign(&process.child)
        .context("Containing helper process")?;

    let (sender, receiver) = channel();
    let stdout = process.child.stdout.take().expect("stdout was piped");
    let stderr = process.child.stderr.take().expect("stderr was piped");
    capture(stdout, stdout_limit, Stream::Stdout, sender.clone())?;
    capture(stderr, MAX_OUTPUT, Stream::Stderr, sender)?;

    let deadline = Instant::now() + timeout;
    let mut stdout = None;
    let mut stderr = None;
    while stdout.is_none() || stderr.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok((Stream::Stdout, bytes)) => stdout = Some(bytes?),
            Ok((Stream::Stderr, bytes)) => stderr = Some(bytes?),
            Err(RecvTimeoutError::Timeout) => bail!("Helper process timed out"),
            Err(RecvTimeoutError::Disconnected) => bail!("Helper output reader stopped"),
        }
    }
    let status = loop {
        if let Some(status) = process.child.try_wait().context("Waiting for helper")? {
            break status;
        }
        ensure!(Instant::now() < deadline, "Helper process timed out");
        std::thread::sleep(Duration::from_millis(5));
    };
    Ok(Output {
        status,
        stdout: String::from_utf8_lossy(&stdout.unwrap_or_default()).into_owned(),
        stderr: String::from_utf8_lossy(&stderr.unwrap_or_default()).into_owned(),
    })
}

#[derive(Clone, Copy)]
enum Stream {
    Stdout,
    Stderr,
}

/// Detached: the thread ends at pipe EOF, which ending the job forces.
fn capture(
    mut pipe: impl Read + Send + 'static,
    limit: usize,
    stream: Stream,
    sender: Sender<(Stream, Result<Vec<u8>>)>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("helper-output".into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let mut buffer = [0u8; 8192];
            let result = loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break Ok(bytes),
                    Ok(length) if bytes.len() + length > limit => {
                        break Err(anyhow::anyhow!("Helper output exceeds {limit} bytes"));
                    }
                    Ok(length) => bytes.extend_from_slice(&buffer[..length]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                        break Ok(bytes);
                    }
                    Err(error) => break Err(error).context("Reading helper output"),
                }
            };
            let _ = sender.send((stream, result));
        })
        .map(drop)
        .context("Starting helper output reader")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("cmd");
        command.arg("/C").raw_arg(script);
        command
    }

    #[test]
    fn returns_both_streams_and_the_exit_status() {
        let output = run(
            shell("echo out& echo err 1>&2& exit 3"),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout.trim(), "out");
        assert_eq!(output.stderr.trim(), "err");
    }

    #[test]
    fn a_stuck_helper_and_its_children_end_at_the_deadline() {
        let started = Instant::now();
        let error = run(
            shell("cmd /C ping -n 30 127.0.0.1 >NUL"),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn oversized_stdout_is_an_error() {
        let error = run_with_stdin_limit(
            shell("for /L %i in (1,1,200) do @echo 0123456789"),
            Stdio::null(),
            Duration::from_secs(5),
            1024,
        )
        .unwrap_err();
        assert!(error.to_string().contains("exceeds"), "{error}");
    }

    #[test]
    fn stdin_reaches_the_helper() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("input");
        std::fs::write(&path, "needle\r\n").unwrap();
        let input = std::fs::File::open(&path).unwrap();
        let output = run_with_stdin(
            shell("findstr needle"),
            input.into(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout.trim(), "needle");
    }
}
