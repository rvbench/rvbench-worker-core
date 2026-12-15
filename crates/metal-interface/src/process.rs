//! Process trees are isolated so timeout cannot leave a benchmark running.
//!
//! Linux only. The board is riscv64 Linux; a second platform would need its own
//! process-group story (Windows Job objects), and carrying an untested one costs
//! more than it has ever paid for.
//!
//! **这是 metal-interface 里唯一允许出现 unsafe 的模块**（红线 11）：
//! setsid / kill 的既有豁免从旧 worker 的 process.rs 原样搬入。
//!
//! R02 起输出读取是**有界**的（[`OutputLimits`]）：
//! - 每个流最多保留 limit 字节，保留头部、丢弃尾部（FINAL §5.8/§9.2 的 256 KiB 预算）；
//! - 超出部分继续读到 EOF，避免子进程因为管道写满而阻塞（1 GiB 输出不得 OOM）；
//! - 截断提示只写 stderr 尾部（stdout 的最后一行 JSON 契约不能被污染）。
use anyhow::Result;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// 单个输出流的默认保留上限（256 KiB，FINAL §5.3 limits / §9.2）。
pub const DEFAULT_LIMIT_BYTES: usize = 256 * 1024;

/// 单个输出流的保留上限（字节）。默认 256 KiB / 256 KiB（FINAL §5.3 limits / §9.2）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputLimits {
    pub stdout: usize,
    pub stderr: usize,
}

impl OutputLimits {
    /// 不截断（测试与内部诊断用；作业执行路径禁止使用，否则 1 GiB 输出会 OOM）。
    pub const UNLIMITED: Self = Self {
        stdout: usize::MAX,
        stderr: usize::MAX,
    };
}

impl Default for OutputLimits {
    fn default() -> Self {
        Self {
            stdout: DEFAULT_LIMIT_BYTES,
            stderr: DEFAULT_LIMIT_BYTES,
        }
    }
}

/// 截断提示的固定前缀；完整行是 `[rvbench] output truncated at N bytes`（只写 stderr）。
pub const TRUNCATION_NOTICE_PREFIX: &str = "[rvbench] output truncated at ";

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessOutput {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
    pub timed_out: bool,
}

/// 无界读取（旧语义）：内部诊断与兼容入口；保留头部/丢弃尾部的有界读取见
/// [`run_bounded`]。
pub fn run(command: &mut Command, timeout: Duration) -> Result<ProcessOutput> {
    run_bounded(command, timeout, OutputLimits::UNLIMITED)
}

/// 跑一条命令：两个流各自有界读取、持续 drain 到 EOF，超时杀进程组。
///
/// 截断只影响返回的字符串，不影响退出码/超时判定；截断提示追加在
/// [`ProcessOutput::stderr`] 尾部（stdout 的"最后一行 JSON"契约保持原样）。
pub fn run_bounded(
    command: &mut Command,
    timeout: Duration,
    limits: OutputLimits,
) -> Result<ProcessOutput> {
    isolate(command);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    // Both pipes are drained on their own thread: reading them in sequence would
    // deadlock as soon as the child fills the one nobody is reading. The reader
    // keeps at most `limit` bytes but keeps reading until EOF, so a 1 GiB writer
    // never blocks on a full pipe and never grows the buffer past the limit.
    let out = thread::spawn(move || read_bounded(&mut stdout, limits.stdout));
    let err = thread::spawn(move || read_bounded(&mut stderr, limits.stderr));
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
    let (out_bytes, out_truncated) = out
        .join()
        .map_err(|_| anyhow::anyhow!("stdout reader panicked"))??;
    let (err_bytes, err_truncated) = err
        .join()
        .map_err(|_| anyhow::anyhow!("stderr reader panicked"))??;
    let mut errors = String::from_utf8_lossy(&err_bytes).into_owned();
    if out_truncated {
        append_notice(&mut errors, limits.stdout);
    }
    if err_truncated {
        append_notice(&mut errors, limits.stderr);
    }
    // A signal death has no exit code; keeping it negative makes it distinct from
    // a real code without inventing one.
    let code = status
        .code()
        .unwrap_or_else(|| -status.signal().unwrap_or(1));
    Ok(ProcessOutput {
        stdout: String::from_utf8_lossy(&out_bytes).into_owned(),
        stderr: errors,
        code,
        timed_out,
    })
}

/// 读一个管道：最多保留 `limit` 字节（头部），但一直读到 EOF。
///
/// 返回 `(保留的字节, 是否发生截断)`。`limit` 很大时按常规 Vec 增长（有界调用方
/// 请传 [`OutputLimits`]），因此 1 GiB 输出不会在这里积累。
fn read_bounded(reader: &mut impl Read, limit: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let remaining = limit.saturating_sub(kept.len());
        if read <= remaining {
            kept.extend_from_slice(&buffer[..read]);
        } else {
            kept.extend_from_slice(&buffer[..remaining]);
            truncated = true;
        }
    }
    Ok((kept, truncated))
}

/// 把固定的截断提示追加到 stderr 尾部；提示行本身不参与截断（它是唯一会让
/// 读者知道"还有输出被丢掉"的证据）。
fn append_notice(stderr: &mut String, limit: usize) {
    if !stderr.is_empty() && !stderr.ends_with('\n') {
        stderr.push('\n');
    }
    stderr.push_str(TRUNCATION_NOTICE_PREFIX);
    stderr.push_str(&limit.to_string());
    stderr.push_str(" bytes\n");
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

    #[test]
    fn bounded_read_keeps_the_head_and_drains_to_eof() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 4096 /dev/zero; printf tail-marker >&2"]);
        let limits = OutputLimits {
            stdout: 100,
            stderr: 100,
        };
        let out = run_bounded(&mut command, Duration::from_secs(10), limits).unwrap();
        assert_eq!(out.code, 0);
        assert_eq!(out.stdout.len(), 100, "stdout keeps exactly the head");
        assert!(out.stderr.contains("tail-marker"));
        assert!(
            out.stderr
                .contains("[rvbench] output truncated at 100 bytes"),
            "stdout truncation must be announced on stderr: {:?}",
            out.stderr
        );
    }

    #[test]
    fn truncated_stderr_is_announced_at_its_tail() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 4096 /dev/zero >&2; echo done"]);
        let limits = OutputLimits {
            stdout: 100,
            stderr: 100,
        };
        let out = run_bounded(&mut command, Duration::from_secs(10), limits).unwrap();
        assert_eq!(out.stdout.trim(), "done");
        // 保留的 100 字节压缩后的最后一行没有换行，提示行前补一个换行（141 = 100 + 1 + 40）。
        assert_eq!(
            out.stderr.len(),
            100 + "\n[rvbench] output truncated at 100 bytes\n".len()
        );
        assert!(
            out.stderr
                .ends_with("[rvbench] output truncated at 100 bytes\n"),
            "{:?}",
            out.stderr
        );
    }

    #[test]
    fn one_gibibyte_of_output_does_not_oom() {
        // 1 GiB 输出：读取器只保留头部但必须 drain 到 EOF，否则子进程会因管道写满
        // 永久阻塞，本测试会超时而不是 OOM。
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 1073741824 /dev/zero"]);
        let limits = OutputLimits {
            stdout: 1024,
            stderr: 1024,
        };
        let started = Instant::now();
        let out = run_bounded(&mut command, Duration::from_secs(120), limits).unwrap();
        assert!(!out.timed_out);
        assert_eq!(out.code, 0);
        assert_eq!(out.stdout.len(), 1024);
        assert!(out.stdout.bytes().all(|byte| byte == 0));
        assert!(out.stderr.contains("output truncated at 1024 bytes"));
        assert!(started.elapsed() < Duration::from_secs(120));
    }

    #[test]
    fn unlimited_limits_keep_the_whole_output() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf abc"]);
        let out = run_bounded(
            &mut command,
            Duration::from_secs(10),
            OutputLimits::UNLIMITED,
        )
        .unwrap();
        assert_eq!(out.stdout, "abc");
        assert!(out.stderr.is_empty());
        assert_eq!(OutputLimits::default().stdout, 256 * 1024);
    }
}
