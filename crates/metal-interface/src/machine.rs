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

/// 机器能回答的唯一一件"执行"事实：跑一条命令，按预算超时，带回 stdout。
///
/// 返回 stdout；非零退出、超时、spawn 失败都是带 stderr 的错误——runtime 不能把失败的
/// 一次执行当成测量值。
pub trait CommandHost: Send + Sync {
    fn run(&self, invocation: &Invocation<'_>) -> Result<String>;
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
        Self {
            at: Instant::now() + Duration::from_secs(seconds),
        }
    }

    /// 永不低于 1 秒：0 预算会让子进程还没来得及报"为什么起不来"就被判超时，
    /// 错误信息就会指向时钟而不是工具链。
    pub fn remaining(&self) -> Duration {
        self.at
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(1))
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
    pub fn merged_run(&self, invocation: &Invocation<'_>) -> Result<String> {
        if self.environment.is_empty() {
            return self.inner.run(invocation);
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
        self.inner.run(&merged)
    }
}

impl<M: CommandHost + ?Sized> CommandHost for WithAffinity<M> {
    fn run(&self, invocation: &Invocation<'_>) -> Result<String> {
        self.merged_run(invocation)
    }
}
