use super::{MAX_MEMBER_BYTES, Result};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
const PROCESS_TIMEOUT: Duration = Duration::from_secs(90);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const STDERR_LIMIT: u64 = 1024 * 1024;

pub fn run(command: &mut Command) -> Result<Vec<u8>> {
    run_with_timeout(command, PROCESS_TIMEOUT)
}
pub fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let exceeded = Arc::new(AtomicBool::new(false));
    fn reader(
        input: impl Read + Send + 'static,
        limit: u64,
        exceeded: Arc<AtomicBool>,
    ) -> thread::JoinHandle<std::io::Result<Vec<u8>>> {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            input.take(limit + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                exceeded.store(true, Ordering::Relaxed);
            }
            Ok(bytes)
        })
    }
    let stdout = reader(
        child.stdout.take().ok_or("missing stdout")?,
        MAX_MEMBER_BYTES,
        exceeded.clone(),
    );
    let stderr = reader(
        child.stderr.take().ok_or("missing stderr")?,
        STDERR_LIMIT,
        exceeded.clone(),
    );
    let started = Instant::now();
    let mut failure = None;
    let mut status = None;
    loop {
        if exceeded.load(Ordering::Relaxed) || started.elapsed() > timeout {
            failure = Some(if exceeded.load(Ordering::Relaxed) {
                "external process output exceeded its bound"
            } else {
                "external process timed out"
            });
            #[cfg(unix)]
            unsafe {
                // The child owns a new process group; kill descendants holding its pipes too.
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            #[cfg(not(unix))]
            let _ = child.kill();
            if status.is_none() {
                status = Some(child.wait()?);
            }
            break;
        }
        if status.is_none() {
            status = child.try_wait()?;
        }
        if status.is_some() && stdout.is_finished() && stderr.is_finished() {
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let status = status.ok_or("missing child status")?;
    let bytes = stdout.join().map_err(|_| "output reader panicked")??;
    let error = stderr.join().map_err(|_| "error reader panicked")??;
    if exceeded.load(Ordering::Relaxed) {
        return Err("external process output exceeded its bound".into());
    }
    if let Some(failure) = failure {
        return Err(failure.into());
    }
    if !status.success() {
        return Err(format!(
            "external process failed: {}",
            String::from_utf8_lossy(&error)
        )
        .into());
    }
    Ok(bytes)
}
