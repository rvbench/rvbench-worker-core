//! 机器事实：一个 runtime 能向机器要求的全部东西，加上厂家的扩展点。
//!
//! 硬边界（PLAN v3 §5.3）：`Metal` **不认识** `JobRequest` / `RuntimeDecl`。
//! 认识 `JobRequest` 就会替 engine 调度；认识 `RuntimeDecl` 就会替 provider 声明能力。

use anyhow::Result;
use std::{
    collections::BTreeMap,
    process::Command,
    time::{Duration, Instant},
};

use crate::chip::ChipDescriptor;
use crate::process::{OutputLimits, ProcessOutput};
use crate::profile::{BoardProfile, Cluster};

/// One child-process invocation.
///
/// 一个 struct 而不是五个位置参数：上一次给 run 签名追加 `env`（2026-11-19）时只给两个
/// trait 中的一个加了，之后一直不同步。加 stdin / 输出上限 / 资源限制时不能再重演。
pub struct Invocation<'a> {
    pub program: &'a str,
    pub args: &'a [&'a str],
    pub dir: &'a std::path::Path,
    /// 只属于这一次调用的墙钟预算。一个 phase 里多次调用时，调用方必须自己按
    /// [`Deadline`] 缩小每次的预算。
    pub timeout: Duration,
    /// runtime 自己贡献的环境增量（`TRITON_CACHE_DIR` 等）。板级环境由实现合并，
    /// 永远不出现在这里。
    pub env: &'a [(String, String)],
}

/// 机器能回答的唯一一件"执行"事实：跑一条命令，按预算超时，带回**有界**捕获的输出。
///
/// R02（INTERFACES §4.1）：
/// - [`CommandHost::run_captured`] 是唯一必需方法：返回 `ProcessOutput`，非零退出/超时
///   都不算错误——调用方必须看到 `code`/`timed_out` 才能按协议分类失败（FINAL §7.2
///   禁止用错误字符串猜类型）；
/// - 输出上限由调用方传入 [`OutputLimits`]（作业路径 = program.json.limits）；
/// - [`CommandHost::run`] 是兼容门面（provided method）：非零退出/超时/signal 都转
///   anyhow 错误，返回 stdout。旧 provider 的 "run 成功即视为执行成功" 语义不变。
pub trait CommandHost: Send + Sync {
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput>;

    /// 兼容门面：把 `ProcessOutput` 收敛成 "成功 => stdout / 失败 => Err"。
    ///
    /// 新代码（engine 的作业执行路径）必须用 [`CommandHost::run_captured`]，因为只有它
    /// 能区分 timeout / exit code / signal；本方法只服务尚未迁移的旧 provider。
    fn run(&self, invocation: &Invocation<'_>) -> Result<String> {
        let output = self.run_captured(invocation, OutputLimits::default())?;
        checked_stdout(invocation, output)
    }
}

/// [`CommandHost::run`] 的失败判定：超时 / 非零退出都是错误，错误里带 stderr 尾部证据。
pub(crate) fn checked_stdout(invocation: &Invocation<'_>, output: ProcessOutput) -> Result<String> {
    if output.timed_out {
        anyhow::bail!(
            "{} timed out after {:?}",
            invocation.program,
            invocation.timeout
        );
    }
    if output.code != 0 {
        anyhow::bail!(
            "{} exited with {}: {}",
            invocation.program,
            output.code,
            output.stderr.trim()
        );
    }
    Ok(output.stdout)
}

/// 机器事实全集。``extra`` **不进** `environment` 摘要，仅供展示与排障（PLAN §5.5）。
#[derive(Clone, Debug, Default)]
pub struct HostFacts {
    pub kernel: Option<String>,
    /// 观测到的架构（`std::env::consts::ARCH`）。
    pub arch: String,
    pub perf_version: Option<String>,
    /// 厂家字串，例如旧 worker 的 `platform: "spacemit-k3"`。不允许进 `environment`。
    pub extra: BTreeMap<String, String>,
}

/// 当这个 phase 用完的时间点。
///
/// 取代三个 provider 各自解读的 `started: Instant`（一个减了一次、一个减了两次、
/// 一个完全忽略导致允许请求跑成两倍超时）。`Deadline` 只给"剩余量"，
/// 减法只能发生在一个地方，provider 也就忘不掉。
#[derive(Clone, Copy, Debug)]
pub struct Deadline {
    at: Instant,
}

impl Deadline {
    pub fn after(seconds: u64) -> Self {
        Self::new(Instant::now() + Duration::from_secs(seconds))
    }

    /// 显式时间点。R02 起 worker 侧把 `job.timeout` 折算成一个 `Deadline` 传给
    /// provider；runtime 只读 `remaining()`，不能自己再减一次（旧 worker 的教训）。
    pub fn new(at: Instant) -> Self {
        Self { at }
    }

    /// 永不低于 1 秒：0 预算会让子进程还没来得及报"为什么起不来"就被判超时，
    /// 错误信息就会指向时钟而不是工具链。
    pub fn remaining(&self) -> Duration {
        self.at
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(1))
    }

    /// 预算是否真的用完（`remaining()` 有 1 秒下限，不能拿它判断超时）。
    ///
    /// engine 用它在 build 失败后区分 `build-timeout` 与 `build-failed`（FINAL §6.5）。
    pub fn expired(&self) -> bool {
        Instant::now() >= self.at
    }
}

/// 绑核计划：把"用哪些核、要不要走 AI-thread"从写死的 shell 片段里拿出来。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AffinityRequest<'a> {
    /// 目标簇；`None` 表示沿用板级默认绑定。
    pub cluster: Option<&'a Cluster>,
    /// 板级默认 CPU 串（K1 的 `cpus` 配置）。簇给定时以簇为准。
    pub fallback_cpus: Option<&'a str>,
}

/// 绑核结果：直接可用的启动前缀。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AffinityPlan {
    /// 实际执行的程序；默认 = 原程序。需要 `bash -c` 包装时指向 `bash`。
    pub program: String,
    /// 插在 `program` 之后、原参数之前的参数。
    pub args_prefix: Vec<String>,
    /// `taskset -c` 的 CPU 串；`None` = 不绑核。
    pub cpus: Option<String>,
    /// 是否写 `/proc/set_ai_thread`。
    pub ai_thread: bool,
}

/// 绑核策略。厂家实现（SpacemiT 的 AI-thread 版本放 `vendors/spacemit/src/metal.rs`）。
pub trait Affinity: Send + Sync {
    fn plan(&self, request: &AffinityRequest<'_>) -> AffinityPlan;
    /// 把计划落到 `std::process::Command` 上（追加 `taskset` / `bash -c` 前缀）。
    fn apply(&self, command: &mut Command, plan: &AffinityPlan);
}

/// ``CommandHost`` 的可组合包装：厂家想额外做 cgroup / env / wrapper 时不必替换整个 `Metal`。
pub struct WithAffinity<M: ?Sized> {
    inner: Box<M>,
    affinity: Box<dyn Affinity>,
    /// 板级环境变量（旧 worker 的 `Hardware::environment`）。
    environment: BTreeMap<String, String>,
}

impl<M: ?Sized> WithAffinity<M> {
    pub fn new(inner: Box<M>, affinity: Box<dyn Affinity>) -> Self {
        Self {
            inner,
            affinity,
            environment: BTreeMap::new(),
        }
    }

    pub fn with_environment(mut self, environment: BTreeMap<String, String>) -> Self {
        self.environment = environment;
        self
    }

    /// 组合里的内层 host（`Box<dyn Metal>` 之类的胖指针）。
    pub fn inner(&self) -> &M {
        &self.inner
    }

    /// 组合里的绑核策略。
    pub fn affinity(&self) -> &dyn Affinity {
        self.affinity.as_ref()
    }

    /// 板级环境变量。
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.environment
    }
}

/// 某厂家有额外机器事实（固件版本、NUMA、加速器句柄）时的扩展 trait。
/// engine 只需要在组装 `HostFacts` 时调用一次；不要新增 trait 方法。
pub trait MetalExt {
    fn ext(&self) -> Option<&dyn std::any::Any>;
}

/// 机器事实接口。`Metal` 是 `CommandHost` 的超集：能跑命令，才能谈采集。
pub trait Metal: CommandHost {
    /// 芯片身份、状态、wire 映射都从这里取；profile 是它的展开。
    fn descriptor(&self) -> &'static ChipDescriptor;
    fn profile(&self) -> &BoardProfile;
    /// 在给定命令上做采集。采集失败不阻断评测（调用方记 reason）。
    fn capture(
        &self,
        invocation: &Invocation<'_>,
        budget: crate::capture::CaptureBudget,
    ) -> Result<crate::capture::Capture>;
    /// kernel / arch / perf version / extra。
    fn facts(&self) -> HostFacts;
}
impl<M: CommandHost + ?Sized> WithAffinity<M> {
    /// 把板级环境合并进 runtime 自己的 env：板级在前，runtime 覆盖同名键。
    pub fn merged_run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        if self.environment.is_empty() {
            return self.inner.run_captured(invocation, limits);
        }
        let mut env: Vec<(String, String)> = self
            .environment
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        env.extend(invocation.env.iter().cloned());
        let merged = Invocation {
            program: invocation.program,
            args: invocation.args,
            dir: invocation.dir,
            timeout: invocation.timeout,
            env: &env,
        };
        self.inner.run_captured(&merged, limits)
    }

    /// 合并板级环境后的兼容门面（[`CommandHost::run`] 语义）。
    pub fn merged_run(&self, invocation: &Invocation<'_>) -> Result<String> {
        let output = self.merged_run_captured(invocation, OutputLimits::default())?;
        checked_stdout(invocation, output)
    }
}

impl<M: CommandHost + ?Sized> CommandHost for WithAffinity<M> {
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        self.merged_run_captured(invocation, limits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::OutputLimits;
    use std::sync::Mutex;

    struct EchoHost {
        envs: Mutex<Vec<Vec<(String, String)>>>,
        output: ProcessOutput,
    }

    impl EchoHost {
        fn new(code: i32, timed_out: bool) -> Self {
            Self {
                envs: Mutex::new(Vec::new()),
                output: ProcessOutput {
                    stdout: "captured".into(),
                    stderr: "boom".into(),
                    code,
                    timed_out,
                },
            }
        }
    }

    impl CommandHost for EchoHost {
        fn run_captured(
            &self,
            invocation: &Invocation<'_>,
            _limits: OutputLimits,
        ) -> Result<ProcessOutput> {
            self.envs
                .lock()
                .expect("env log")
                .push(invocation.env.to_vec());
            Ok(self.output.clone())
        }
    }

    struct FixedAffinity;

    impl Affinity for FixedAffinity {
        fn plan(&self, _request: &AffinityRequest<'_>) -> AffinityPlan {
            AffinityPlan::default()
        }
        fn apply(&self, _command: &mut Command, _plan: &AffinityPlan) {}
    }

    fn invocation<'a>(program: &'a str, env: &'a [(String, String)]) -> Invocation<'a> {
        Invocation {
            program,
            args: &[],
            dir: std::path::Path::new("."),
            timeout: Duration::from_secs(1),
            env,
        }
    }

    #[test]
    fn deadline_reports_remaining_and_expiry_with_a_one_second_floor() {
        let future = Deadline::after(60);
        assert!(!future.expired());
        assert!(future.remaining() >= Duration::from_secs(59));

        let past = Deadline::new(Instant::now() - Duration::from_secs(5));
        assert!(past.expired());
        // remaining() 的 1 秒下限是给子进程留错误信息的机会，不能用来判超时。
        assert_eq!(past.remaining(), Duration::from_secs(1));
    }

    #[test]
    fn with_affinity_merges_board_env_and_delegates_run_captured() {
        let host = EchoHost::new(0, false);
        let board: BTreeMap<String, String> = [("BOARD".to_string(), "1".to_string())]
            .into_iter()
            .collect();
        let composed =
            WithAffinity::new(Box::new(host), Box::new(FixedAffinity)).with_environment(board);
        let runtime = [("RUNTIME".to_string(), "2".to_string())];
        let output = composed
            .run(&invocation("tool", &runtime))
            .expect("exit 0 => stdout");
        assert_eq!(output, "captured");
        let envs = composed.inner().envs.lock().expect("env log").clone();
        assert_eq!(
            envs,
            vec![vec![
                ("BOARD".to_string(), "1".to_string()),
                ("RUNTIME".to_string(), "2".to_string()),
            ]],
            "board env first, runtime env can override the same key"
        );
    }

    #[test]
    fn the_run_facade_turns_exit_codes_and_timeouts_into_errors() {
        let failed = WithAffinity::new(Box::new(EchoHost::new(3, false)), Box::new(FixedAffinity));
        let error = failed.run(&invocation("tool", &[])).expect_err("exit 3");
        assert!(format!("{error:#}").contains("exited with 3"), "{error:#}");
        assert!(format!("{error:#}").contains("boom"));

        let timed_out =
            WithAffinity::new(Box::new(EchoHost::new(0, true)), Box::new(FixedAffinity));
        let error = timed_out
            .run(&invocation("tool", &[]))
            .expect_err("timeout is an error");
        assert!(format!("{error:#}").contains("timed out"), "{error:#}");
    }
}
