//! Process trees are isolated so timeout cannot leave a benchmark running.
//!
//! Linux only. The board is riscv64 Linux; a second platform would need its own
//! process-group story (Windows Job objects), and carrying an untested one costs
//! more than it has ever paid for.
//!
//! **这是 metal-interface 里唯一允许出现 unsafe 的模块**（红线 11）：
//! setsid / kill 的既有豁免从旧 worker 的 process.rs 原样搬入。
use anyhow::Result;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Give the child its own process group, so a timeout can kill the whole tree.
///
/// Without setsid, kill only reaches the direct child: a perf stat that spawned a
/// python that spawned a kernel would leave the grandchildren running and
/// measuring, which would corrupt the next job's numbers.
pub fn isolate(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Signal the whole group, then reap the direct child so it does not linger.
pub fn kill_tree(child: &mut Child) {
    unsafe {
        // Negative pid = process group, which isolate made equal to the child.
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub struct ProcessOutput {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
    pub timed_out: bool,
}

pub fn run(command: &mut Command, timeout: Duration) -> Result<ProcessOutput> {
    isolate(command);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    // Both pipes are drained on their own thread: reading them in sequence would
    // deadlock as soon as the child fills the one nobody is reading.
    let out = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).map(|_| bytes)
    });
    let err = thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr.read_to_end(&mut bytes).map(|_| bytes)
    });
    let started = Instant::now();
    let mut timed_out = false;
    let mut exited = None;
    let status = loop {
        if exited.is_none() {
            exited = child.try_wait()?;
        }
        // Exit alone is not enough: the readers must also have hit EOF, or the
        // captured output would be truncated for whoever reads it next.
        if let Some(status) = exited
            && out.is_finished()
            && err.is_finished()
        {
            break status;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            kill_tree(&mut child);
            break child.wait()?;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let bytes = out
        .join()
        .map_err(|_| anyhow::anyhow!("stdout reader panicked"))??;
    let errors = err
        .join()
        .map_err(|_| anyhow::anyhow!("stderr reader panicked"))??;
    // A signal death has no exit code; keeping it negative makes it distinct from
    // a real code without inventing one.
    let code = status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or(1));
    Ok(ProcessOutput {
        stdout: String::from_utf8_lossy(&bytes).into_owned(),
        stderr: String::from_utf8_lossy(&errors).into_owned(),
        code,
        timed_out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_stdout_and_exit_code() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo hello; exit 0"]);
        let out = run(&mut command, Duration::from_secs(10)).unwrap();
        assert_eq!(out.stdout.trim(), "hello");
        assert_eq!(out.code, 0);
        assert!(!out.timed_out);
    }

    #[test]
    fn non_zero_exit_is_reported_not_swallowed() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo boom >&2; exit 3"]);
        let out = run(&mut command, Duration::from_secs(10)).unwrap();
        assert_eq!(out.code, 3);
        assert!(out.stderr.contains("boom"));
    }

    #[test]
    fn timeout_kills_the_whole_tree() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 30"]);
        let started = Instant::now();
        let out = run(&mut command, Duration::from_millis(200)).unwrap();
        assert!(out.timed_out);
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
