//! 通用流水线：catalogue / build / validate / smoke / measure / perf。
//!
//! R04（INTERFACES §4.3 / FINAL §7）：
//! - `catalogue` 在启动期 `discover_installs(envs_root)` 后逐个 probe；
//!   缺 env 的 runtime 声明 not-ready（alpha 不崩溃）；
//! - `build` 调 `RuntimeProvider::build`，再校 program.json / manifest / artifacts，
//!   并派生 `replay.sh`（worker 写、不读它执行）；
//! - `smoke` 用 kind=func、剩余预算 25%；`measure` 用 job.kind、剩余预算；
//! - `perf` 用独立 capture 预算，argv 与 measure 同一来源（program.json + 7 参数重建）。
//!
//! 失败映射（FINAL §7.2）：
//! - build 失败 -> compilation Failed + details.failure（runtime 分类：RuntimeFailure）；
//! - smoke 失败 -> compilation Passed、evaluation Failed，不 measure；
//! - measure 失败 -> evaluation Failed（measurement-invalid / run-failed / timeout）；
//! - perf 失败 -> 只降级 details.hardware_reason，不改变作业结论。
//!
//! 红线 3：本文件不出现任何厂家名 / 板卡常量；板级事实全部来自 `Metal`。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, ensure};
use rvbench_metal_interface::{
    BoardProperties, Capture, CaptureBudget, ClusterKind, Deadline, DerivedValue, Invocation,
    Metal, OutputLimits as MetalOutputLimits, ProcessOutput, unmet,
};
use rvbench_runtime_interface::{
    Install, InstallKind, MAX_THREADS, Probe, ProgramJson, ProgramViolation, Registry,
    RuntimeFailure, RuntimeProvider, WorkerProgramContext, argv_for, artifact, discover_installs,
    parse_program_json_bytes, parse_result_line, phase as passed_phase, replay_script, sha256_hex,
    validate_manifest, validate_program_json, validate_result,
};
use rvbench_worker_contract::{
    Artifact, BackendId, ExecutionContext, HardwareMetrics, HwClusterMetrics, HwCounter, HwDerived,
    HwScope, HwScopeMode, HwTopology, HwTopologyClustersItem, HwTopologyClustersItemKind, JobKind,
    JobRequest, PhaseResult, PhaseStatus, RuntimeDecl, id, runtime_ref, split_runtime_ref,
    validate_request,
};
use serde_json::{Value, json};

use crate::config::{EngineConfig, HwConfig};

// ---------------------------------------------------------------------------
// L3 分阶段日志（DRAFT_feedback §4.1）
// ---------------------------------------------------------------------------
//
// 每个阶段写自己的文件，互不覆盖：build / smoke / measure / observe。
// 单个文件有硬上限，超限保留头尾（中间截断标记写明丢了多少字节），
// 这样"编译失败"仍然能看到第一处 error，"进程被杀"也能看到最后一行栈。

/// build 日志上限 1 MiB。
const BUILD_LOG_CAP: usize = 1024 * 1024;
/// 运行期阶段日志上限 256 KiB。
const STAGE_LOG_CAP: usize = 256 * 1024;

/// 把一段输出按上限截断成"头 + 截断标记 + 尾"。
fn head_tail(bytes: &[u8], cap: usize) -> Vec<u8> {
    if bytes.len() <= cap {
        return bytes.to_vec();
    }
    let keep = cap / 2;
    let dropped = bytes.len() - keep * 2;
    let mut out = Vec::with_capacity(cap + 64);
    out.extend_from_slice(&bytes[..keep]);
    out.extend_from_slice(format!("\n…[truncated {dropped} bytes]…\n").as_bytes());
    out.extend_from_slice(&bytes[bytes.len() - keep..]);
    out
}

/// 写一个阶段日志。失败只记 debug 日志，绝不影响作业结论。
fn write_stage_log(dir: &std::path::Path, name: &str, body: &[u8], cap: usize) {
    if body.is_empty() {
        return;
    }
    let logs = dir.join("logs");
    if std::fs::create_dir_all(&logs).is_err() {
        return;
    }
    let _ = std::fs::write(logs.join(name), head_tail(body, cap));
}

/// 把 build 阶段写在作业根目录的 `build.log` 归档进 `logs/build.log`。
pub(crate) fn archive_build_log(dir: &std::path::Path) {
    if let Ok(bytes) = std::fs::read(dir.join("build.log")) {
        write_stage_log(dir, "build.log", &bytes, BUILD_LOG_CAP);
    }
}

/// 中位数：偶数个样本取中间两个的均值。L1 的权威聚合只在这里做一次。
fn median_of(samples: &[f64]) -> Option<f64> {
    let mut values: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let middle = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}

fn parse_manifest(bytes: &[u8]) -> Result<Value, ProgramViolation> {
    rvbench_runtime_interface::manifest::parse_manifest(bytes)
}

/// engine 的 build 预算上限（FINAL §6.4：min(job.timeout, 300s)）。
pub const BUILD_MAX_SECS: u64 = 300;
/// probe 预算（FINAL §6.2：总预算 ≤20s）。
pub const PROBE_MAX_SECS: u64 = 20;

/// 启动期安装好的一条 runtime（env.json 派生 + RuntimeDecl 的有效值）。
#[derive(Clone, Debug)]
pub struct InstalledRuntime {
    /// env.json 派生的 install（program.json.install 必须逐字段等于它）。
    pub install: Install,
    /// runtime 实现版本（program.json.runtime.version）。
    pub version: String,
    /// runtime 有效状态：stable / dev / not-ready。
    pub status: String,
    /// runtime backend 命名空间（program.json.backend / RVBENCH_BACKEND）。
    pub backend: String,
    /// provider 声明的 run kinds（program.kinds 必须是其子集）。
    pub kinds: Vec<JobKind>,
    /// provider 声明的 max_threads。
    pub max_threads: u8,
    /// 首次运行会编译（triton）。
    pub deferred_compilation: bool,
    /// 是否可用（env 存在 + probe 成功 + status != not-ready）。
    pub ready: bool,
}

/// 一次 probe 的结果：`/capabilities` 的环境摘要 + runtime 声明 + 安装信息。
#[derive(Clone, Debug)]
pub struct Catalogue {
    /// 旧 manager 读的 environment 摘要。
    pub environment: Value,
    /// wire 的 runtime 声明列表（顺序 = provider 注入顺序）。
    pub runtimes: Vec<RuntimeDecl>,
    /// runtime id -> 启动期安装信息（build/measure 用）。
    pub installed: BTreeMap<String, InstalledRuntime>,
}

/// 失败阶段（决定写 compilation 还是 evaluation，FINAL §7.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureStage {
    /// build 阶段（含 program.json/manifest 校验失败）。
    Build,
    /// 运行阶段（smoke / measure）。
    Run,
}

/// 运行阶段失败分类（FINAL §6.5 末段：runtime 不产生这些）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunFailureKind {
    /// 进程非零退出/信号。
    RunFailed,
    /// result 契约校验失败（FINAL §5.7）。
    MeasurementInvalid,
    /// 超时。
    Timeout,
    /// worker 内部错误。
    Internal,
    /// 取消。
    Cancel,
}

impl RunFailureKind {
    /// wire 字符串（`details.failure.kind`）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RunFailed => "run-failed",
            Self::MeasurementInvalid => "measurement-invalid",
            Self::Timeout => "timeout",
            Self::Internal => "internal",
            Self::Cancel => "cancel",
        }
    }
}

/// worker 侧作业失败：阶段 + `details.failure` 形状（FINAL §6.5 / §7.2）。
#[derive(Debug, Clone, PartialEq)]
pub struct JobFailure {
    /// 失败阶段。
    pub stage: FailureStage,
    /// `{"kind": ..., ...details}`。
    pub failure: Value,
}

impl JobFailure {
    /// build 阶段失败（runtime 已给分类）。
    pub fn build(failure: Value) -> Self {
        Self {
            stage: FailureStage::Build,
            failure,
        }
    }

    /// 运行阶段失败（worker 自己分类）。
    pub fn run(kind: RunFailureKind, check: impl Into<String>, detail: Value) -> Self {
        let check = check.into();
        let mut out = serde_json::Map::new();
        out.insert("kind".to_string(), Value::String(kind.as_str().to_string()));
        out.insert("check".to_string(), Value::String(check.clone()));
        if let Value::Object(map) = detail {
            for (key, value) in map {
                if key != "kind" && key != "check" {
                    out.insert(key, value);
                }
            }
        }
        Self {
            stage: FailureStage::Run,
            failure: Value::Object(out),
        }
    }

    /// 运行阶段的契约违约（result 解析/校验失败）。
    ///
    /// FINAL §5.7：worker 校验 result 失败 -> kind = `measurement-invalid`；FINAL §6.5
    /// 末段把运行阶段的失败分类限定为 run-failed / measurement-invalid / timeout /
    /// internal（runtime 不产生运行阶段分类）。校验器内部的细分 kind（protocol-mismatch /
    /// static-check-failed）保留在 `validator_kind` 里供审计，但 `failure.kind` 固定为
    /// measurement-invalid，避免 manager 把运行阶段错误误判成部署契约错误。
    pub fn run_result_violation(violation: ProgramViolation) -> Self {
        let mut failure = violation.failure_json();
        if let Value::Object(object) = &mut failure {
            object.insert(
                "kind".to_string(),
                Value::String(RunFailureKind::MeasurementInvalid.as_str().to_string()),
            );
            object.insert(
                "validator_kind".to_string(),
                Value::String(violation.failure_kind.to_string()),
            );
        }
        Self {
            stage: FailureStage::Run,
            failure,
        }
    }

    /// 失败分类字符串。
    pub fn kind(&self) -> &str {
        self.failure
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("internal")
    }

    /// 是否超时（决定 JobState::Timeout）。
    pub fn is_timeout(&self) -> bool {
        matches!(self.kind(), "build-timeout" | "timeout")
    }
}

impl std::fmt::Display for JobFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}: {}", self.stage, self.failure)
    }
}

impl std::error::Error for JobFailure {}

impl From<ProgramViolation> for JobFailure {
    fn from(violation: ProgramViolation) -> Self {
        Self::build(violation.failure_json())
    }
}

/// build 的产物：program.json / manifest / artifacts + 运行参数来源。
#[derive(Clone, Debug)]
pub struct BuiltJob {
    /// 已校验的 program.json。
    pub program: ProgramJson,
    /// program.json 路径。
    pub program_json_path: PathBuf,
    /// compile-manifest.json 路径。
    pub manifest_path: PathBuf,
    /// 已校验的 manifest（Value）。
    pub manifest: Value,
    /// 阶段 evidence（request.json / build.log / artifacts / replay.sh）。
    pub artifacts: Vec<Artifact>,
    /// 首次运行会编译（来自 provider 声明）。
    pub deferred_compilation: bool,
    /// runtime 附加 env + RVBENCH_THREADS / RVBENCH_BACKEND。
    pub invocation_env: Vec<(String, String)>,
    /// 作业请求（worker 写下的 request.json 的同一份）。
    pub request: JobRequest,
    /// 作业目录（绝对路径）。
    pub dir: PathBuf,
    /// 本次 attempt 的 wire id（直接提交没有 assignment，为空串；由 executor 回填）。
    pub attempt_id: String,
    /// runtime id。
    pub runtime_id: String,
    /// runtime 有效状态（stable/dev）。
    pub runtime_status: String,
    /// runtime backend 命名空间。
    pub runtime_backend: String,
    /// install 类型（sdk 的 granted_threads 规则）。
    pub install_kind: InstallKind,
    /// effective requested_threads。
    pub threads: u8,
    /// install 的 program 路径（diagnostic）。
    pub install: Install,
    /// 作业开始时间（预算折算用）。
    pub started: Instant,
    /// 作业预算（job.timeout；build 侧另受 300s 上限约束）。
    pub job_budget: Duration,
}

impl BuiltJob {
    /// 本 job 的执行 argv（kind 由调用方决定：smoke=func，measure=job.kind）。
    pub fn argv_for(&self, kind: JobKind) -> Result<Vec<String>, JobFailure> {
        let key = self.invocation_key(
            kind,
            self.request.warmup as u32,
            self.request.repetitions as u32,
        );
        argv_for(&self.program, &key).map_err(JobFailure::from)
    }

    fn invocation_key(
        &self,
        kind: JobKind,
        warmup: u32,
        repetitions: u32,
    ) -> rvbench_runtime_interface::InvocationKey {
        rvbench_runtime_interface::InvocationKey {
            op: self.request.op.clone(),
            kind,
            warmup,
            repetitions,
            seed: self.request.seed.max(0) as u64,
            shape: self.request.shape.clone(),
            dtype: self.request.dtype.as_str().to_string(),
            requested_threads: self.threads,
            runtime_id: self.runtime_id.clone(),
            runtime_version: self.program.runtime.version.clone(),
            status: self.runtime_status.clone(),
            backend: self.program.backend.clone(),
            install_kind: self.install_kind,
            // 有效 requested_threads 是部署配置；sdk 允许 granted < requested，因此上界是
            // requested，下界是 1（FINAL §5.7/§7.3；result 校验器再按 install kind 判等）。
            threads_min: 1,
            threads_max: self.threads,
        }
    }

    /// 剩余作业预算（至少 1 秒；FINAL §6.4）。
    fn remaining(&self) -> Duration {
        let elapsed = self.started.elapsed();
        self.job_budget
            .saturating_sub(elapsed)
            .max(Duration::from_secs(1))
    }

    /// smoke 预算：剩余 25%（FINAL §7.1）。
    fn smoke_budget(&self) -> Duration {
        let remaining = self.remaining();
        (remaining / 4).max(Duration::from_secs(1))
    }

    fn limits(&self) -> MetalOutputLimits {
        MetalOutputLimits {
            stdout: self.program.limits.stdout_bytes,
            stderr: self.program.limits.stderr_bytes,
        }
    }
}

/// 厂家无关的流水线：一个 wire backend + 一台机器 + 一组注入的 provider。
/// 一个阶段的运行结果（两遍执行需要各自的墙钟）。
struct StageRun {
    validated: rvbench_runtime_interface::ValidatedResult,
    elapsed_s: f64,
}

pub struct Pipeline {
    backend: BackendId,
    metal: Box<dyn Metal>,
    registry: Registry,
    hw: HwConfig,
    envs_root: Option<PathBuf>,
    threads: u8,
    runtime_backend: String,
    installed: RwLock<BTreeMap<String, InstalledRuntime>>,
}

impl Pipeline {
    /// 构造（catalogue 之前）。
    pub fn new(
        backend: BackendId,
        metal: Box<dyn Metal>,
        providers: Vec<Box<dyn RuntimeProvider>>,
        hw: HwConfig,
        config: &EngineConfig,
    ) -> Self {
        let runtime_backend = config
            .worker
            .backend
            .clone()
            .unwrap_or_else(|| backend.as_str().to_string());
        Self {
            backend,
            metal,
            registry: Registry::new(providers),
            hw,
            envs_root: config.envs_root.clone(),
            threads: config.worker.threads,
            runtime_backend,
            installed: RwLock::new(BTreeMap::new()),
        }
    }

    pub fn backend(&self) -> &BackendId {
        &self.backend
    }

    pub fn metal(&self) -> &dyn Metal {
        self.metal.as_ref()
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// effective requested_threads（部署配置）。
    pub fn threads(&self) -> u8 {
        self.threads
    }

    /// runtime backend 命名空间（部署配置；默认 = wire backend 字符串）。
    pub fn runtime_backend(&self) -> &str {
        &self.runtime_backend
    }

    /// 启动期发现到的安装信息（空 = 还没 catalogue）。
    pub fn installed(&self) -> BTreeMap<String, InstalledRuntime> {
        self.installed
            .read()
            .map(|map| map.clone())
            .unwrap_or_default()
    }

    /// manager 看到的执行上下文（metal profile 的 wire 投影）。
    pub fn contexts(&self) -> Vec<ExecutionContext> {
        self.metal
            .profile()
            .execution
            .contexts
            .iter()
            .map(|context| ExecutionContext {
                ai_thread: context.ai_thread,
                cluster: context.cluster.clone(),
                cpus: context.cpus.clone(),
                id: context.id.to_string(),
            })
            .collect()
    }

    /// 准入前的静态检查：wire 校验 + backend 一致性 + provider 的 accepts + runtime ready。
    pub fn supported(&self, request: &JobRequest) -> Result<()> {
        validate_request(request)?;
        ensure!(request.backend == self.backend, "backend mismatch");
        let provider = self.select(request)?;
        provider
            .accepts(request)
            .map_err(|failure| anyhow!("runtime rejected: {failure}"))?;
        let runtime = self.runtime_id(request)?;
        let installed = self.installed();
        let Some(runtime) = installed.get(&runtime) else {
            return Err(anyhow!(
                "runtime {runtime} has no installed env.json: status=not-ready (env-missing)"
            ));
        };
        ensure!(
            runtime.ready,
            "runtime {} is not ready (status={})",
            runtime.install.id,
            runtime.status
        );
        Ok(())
    }

    /// 启动期一次：discover_installs(envs_root) + 逐个 probe，产出 runtime 目录。
    ///
    /// probe 失败 / env 缺失仍声明身份（`ready=false` + 原因）：能力不匹配是"装了但用不了"，
    /// 不是"不存在"（PLAN v3 §5.2 / R-14）。alpha 期 env 缺失不崩溃。
    pub fn catalogue(&self, dir: &Path) -> Result<Catalogue> {
        std::fs::create_dir_all(dir)?;
        ensure!(
            !self.registry.is_empty(),
            "worker declares no runtime installation: inject at least one RuntimeProvider"
        );
        // alpha 口径（FINAL §5.5）：env.json 缺失/损坏都必须是 not-ready，而不是启动崩溃。
        // 发现失败时记录原因并把该部署判为 not-ready（engine 不 panic、不静默当 stable）。
        let mut env_discovery_error: Option<String> = None;
        let installs = match &self.envs_root {
            Some(root) => match discover_installs(root) {
                Ok(installs) => installs,
                Err(error) => {
                    env_discovery_error = Some(format!(
                        "env discovery failed under {}: {error}",
                        root.display()
                    ));
                    BTreeMap::new()
                }
            },
            None => BTreeMap::new(),
        };
        let profile = self.metal.profile();
        let properties = BoardProperties::from_profile(profile);
        let mut runtimes: Vec<RuntimeDecl> = Vec::new();
        let mut installed_map: BTreeMap<String, InstalledRuntime> = BTreeMap::new();
        let mut details_by_runtime: BTreeMap<String, Value> = BTreeMap::new();
        // INTERFACES §7.5 backward-compat：旧 registration 的 toolchain 没有 max_threads /
        // deferred_compilation；engine 用缺省值继续跑，但把降级原因写进 catalogue 供审计。
        let mut compatibility_warnings: Vec<String> = Vec::new();
        for provider in self.registry.all() {
            // Never reuse a candidate or JIT cache left by a previous probe.
            let probe_dir = dir.join(provider.id()).join(id());
            std::fs::create_dir_all(&probe_dir)?;
            let discovered_install = installs.get(provider.id()).cloned();
            let blocked = unmet(provider.requirements(), &properties);
            let deadline = Deadline::after(PROBE_MAX_SECS);
            // 即使 env.json 缺失（install == None）也调用 provider.probe(..., None, deadline)，
            // 以便保留 provider 自定义的 unavailable_decl()（runtime_manifest / max_threads /
            // deferred_compilation 等），避免跳过 probe 导致 unavailable_decl() 失效（D-04 / G-02）。
            let outcome = if blocked.is_empty() {
                provider.probe(
                    self.metal.as_ref(),
                    &probe_dir,
                    discovered_install.as_ref(),
                    deadline,
                )
            } else {
                Err(RuntimeFailure::probe_failed(
                    "requirements",
                    json!({"blocked": blocked}),
                ))
            };
            let (mut runtime, mut details, mut ready, mut status) = match outcome {
                Ok(probe) => {
                    let Probe {
                        mut runtime,
                        details,
                    } = probe;
                    let status = runtime_status(&runtime);
                    let ready = runtime.ready && status != "not-ready";
                    if !ready {
                        runtime.ready = false;
                    }
                    (runtime, details, ready, status)
                }
                Err(failure) => (
                    provider.unavailable(),
                    json!({"ready": false, "error": failure.failure_json()}),
                    false,
                    "not-ready".to_string(),
                ),
            };
            // 硬不变量：缺少 env.json（install == None）绝不允许 ready=true；
            // 同时保留 provider.probe 返回的 unavailable_decl() 元数据，并确保 reason 准确。
            let install = match discovered_install {
                Some(install) => install,
                None => {
                    ready = false;
                    runtime.ready = false;
                    status = "not-ready".to_string();
                    if let Some(toolchain) = runtime.toolchain.as_mut() {
                        toolchain
                            .additional_properties
                            .insert("status".to_string(), "not-ready".to_string());
                    }
                    let fallback_reason = if env_discovery_error.is_some() {
                        "env-discovery-failed"
                    } else {
                        "env-missing"
                    };
                    if let Some(object) = details.as_object_mut() {
                        object.insert("ready".into(), json!(false));
                        if env_discovery_error.is_some()
                            || object
                                .get("reason")
                                .and_then(Value::as_str)
                                .is_none_or(str::is_empty)
                        {
                            object.insert("reason".into(), json!(fallback_reason));
                        }
                    } else {
                        details = json!({"ready": false, "reason": fallback_reason});
                    }
                    missing_install(provider.id())
                }
            };
            // 部署配置的 runtime backend / status 必须进 toolchain（worker 只读+校验；
            // runtime-host 会写，engine 兜底补全）。
            let runtime = decorate_runtime(runtime, &self.runtime_backend, &status);
            if ready {
                let missing: Vec<&str> = ["max_threads", "deferred_compilation"]
                    .into_iter()
                    .filter(|key| {
                        runtime
                            .toolchain
                            .as_ref()
                            .and_then(|toolchain| toolchain.additional_properties.get(*key))
                            .is_none()
                    })
                    .collect();
                if !missing.is_empty() {
                    compatibility_warnings.push(format!(
                        "runtime {}: RuntimeDecl.toolchain 缺少 {}（legacy registration；max_threads 缺省 {}、deferred_compilation 缺省 false，INTERFACES §7.5）",
                        provider.id(),
                        missing.join(","),
                        MAX_THREADS,
                    ));
                }
            }
            details_by_runtime.insert(
                provider.id().to_string(),
                merge_ready(details, ready, provider.id()),
            );
            installed_map.insert(
                provider.id().to_string(),
                InstalledRuntime {
                    install,
                    version: provider.version().to_string(),
                    status: status.clone(),
                    backend: self.runtime_backend.clone(),
                    kinds: runtime_kinds(&runtime),
                    max_threads: runtime.max_threads(),
                    deferred_compilation: runtime_deferred(&runtime, provider),
                    ready,
                },
            );
            runtimes.push(runtime);
        }

        // 契约 1.5.0（D-T15）：没有默认 runtime，RuntimeDecl.default 字段已从 wire 删除，
        // engine 也不再重算它。准入只看请求显式声明的 runtime + runtimes[] 声明。
        for runtime in &mut runtimes {
            runtime.ready = installed_map
                .get(&runtime.id)
                .map(|installed| installed.ready)
                .unwrap_or(false);
        }
        // 旧 manager 只读 environment 顶层的"那一份" details。1.5.0 起它不再代表任何
        // 默认 runtime：取注入顺序里的第一个 provider（确定性），权威轴是 runtimes[] /
        // environment.runtimes[]；一个 runtime 都没有就退化成空能力。
        let mirror_id = self
            .registry
            .all()
            .next()
            .map(|provider| provider.id().to_string());
        let mut environment = mirror_id
            .as_deref()
            .and_then(|runtime| details_by_runtime.get(runtime))
            .cloned()
            .unwrap_or_else(|| json!({"ready": false, "ops": [], "dtypes": []}));
        if environment["ready"] != true {
            environment["ops"] = json!([]);
            environment["dtypes"] = json!([]);
        }
        environment["components"] =
            json!({"compiler": true, "evaluator": ["correctness", "performance"]});
        let facts = self.metal.facts();
        environment["architecture"] = json!(facts.arch);
        environment["host_kernel"] = json!(facts.kernel);
        environment["contexts"] = serde_json::to_value(self.contexts())?;
        environment["worker"] = json!({
            "threads": self.threads,
            "runtime_backend": self.runtime_backend,
            "envs_root": self.envs_root.as_ref().map(|root| root.display().to_string()),
        });
        environment["hw_metrics"] = json!({
            "enabled": self.hw.enabled,
            "perf_version": facts.perf_version,
            "clusters": profile
                .topology
                .clusters
                .iter()
                .map(|cluster| json!({
                    "cpus": cluster.cpus,
                    "id": cluster.id,
                    "kind": wire_cluster_kind(cluster.kind).as_str(),
                }))
                .collect::<Vec<Value>>(),
            "per_runtime_samples": self
                .hw
                .per_runtime
                .iter()
                .filter_map(|(runtime, overrides)| {
                    overrides.samples.map(|samples| (runtime.clone(), json!(samples)))
                })
                .collect::<serde_json::Map<String, Value>>(),
        });
        environment["runtimes"] = serde_json::to_value(&runtimes)?;
        if let Some(error) = &env_discovery_error {
            environment["env_discovery_error"] = json!(error);
        }
        if !compatibility_warnings.is_empty() {
            for warning in &compatibility_warnings {
                eprintln!("[rvbench] {warning}");
            }
            environment["compatibility_warnings"] = json!(compatibility_warnings);
        }
        if let Ok(mut guard) = self.installed.write() {
            *guard = installed_map.clone();
        }
        Ok(Catalogue {
            environment,
            runtimes,
            installed: installed_map,
        })
    }

    /// build 阶段：provider.build + program.json / manifest / artifacts 校验 + replay.sh。
    pub fn build(&self, request: &JobRequest, dir: &Path) -> Result<BuiltJob, JobFailure> {
        validate_request(request).map_err(|error| {
            JobFailure::build(json!({"kind": "protocol-mismatch", "check": "request", "error": error.to_string()}))
        })?;
        if request.backend != self.backend {
            return Err(JobFailure::build(json!({
                "kind": "protocol-mismatch",
                "check": "backend",
                "expected": self.backend,
                "got": request.backend,
            })));
        }
        let provider = self
            .select(request)
            .map_err(|error| internal_build_failure(error.to_string()))?;
        provider
            .accepts(request)
            .map_err(|failure| JobFailure::build(failure.failure_json()))?;
        let runtime_id = self
            .runtime_id(request)
            .map_err(|error| internal_build_failure(error.to_string()))?;
        let installed = self
            .installed
            .read()
            .ok()
            .and_then(|installed| installed.get(&runtime_id).cloned())
            .ok_or_else(|| {
                JobFailure::build(json!({
                    "kind": "probe-failed",
                    "check": "env-missing",
                    "runtime": runtime_id,
                }))
            })?;
        if !installed.ready {
            return Err(JobFailure::build(json!({
                "kind": "probe-failed",
                "check": "runtime-not-ready",
                "runtime": runtime_id,
                "status": installed.status,
            })));
        }
        std::fs::create_dir_all(dir).map_err(|error| internal_build_failure(error.to_string()))?;
        let dir = std::fs::canonicalize(dir)
            .map_err(|error| internal_build_failure(error.to_string()))?;
        let request_bytes = serde_json::to_vec_pretty(request)
            .map_err(|error| internal_build_failure(error.to_string()))?;
        std::fs::write(dir.join("request.json"), &request_bytes)
            .map_err(|error| internal_build_failure(error.to_string()))?;
        let job_budget = Duration::from_secs(request.timeout_secs.max(1) as u64);
        let build_budget = Duration::from_secs(request.timeout_secs.max(1) as u64);
        let build_budget = build_budget.min(Duration::from_secs(BUILD_MAX_SECS));
        let deadline = Deadline::after(build_budget.as_secs().max(1));
        let started = Instant::now();
        let build = provider
            .build(
                request,
                self.metal.as_ref(),
                &dir,
                &installed.install,
                deadline,
            )
            .map_err(|failure| {
                if deadline.expired() {
                    return JobFailure::build(json!({
                        "kind": "build-timeout",
                        "check": "deadline",
                        "budget_ms": build_budget.as_millis() as u64,
                    }));
                }
                JobFailure::build(failure.failure_json())
            })?;
        // program.json：解析 + worker 校验表。
        let program_bytes = std::fs::read(&build.program_json).map_err(|error| {
            JobFailure::build(json!({
                "kind": "protocol-mismatch",
                "check": "program-json-read",
                "path": build.program_json,
                "error": error.to_string(),
            }))
        })?;
        let program: ProgramJson = parse_program_json_bytes(&program_bytes)?;
        let context = WorkerProgramContext {
            workspace: dir.clone(),
            install: installed.install.clone(),
            runtime_id: runtime_id.clone(),
            runtime_version: installed.version.clone(),
            provider_backend: installed.backend.clone(),
            provider_backends: vec![installed.backend.clone()],
            provider_kinds: installed.kinds.clone(),
            provider_status: installed.status.clone(),
            requested_threads: self.threads,
            max_threads: installed.max_threads,
            deferred_compilation: installed.deferred_compilation,
        };
        validate_program_json(&program, &context)?;
        // compile-manifest.json：解析 + 校验（哈希/artifacts/profile）。
        let manifest_bytes = std::fs::read(&build.manifest).map_err(|error| {
            JobFailure::build(json!({
                "kind": "protocol-mismatch",
                "check": "manifest-json-read",
                "path": build.manifest,
                "error": error.to_string(),
            }))
        })?;
        let mut manifest_value = parse_manifest(&manifest_bytes)?;
        validate_manifest(
            &dir,
            &manifest_value,
            &request_bytes,
            &build.program_json,
            &program,
        )?;
        // Build.deferred_compilation 是 provider 对本次构建的声明，必须与 program.json /
        // 部署声明一致（triton 的首跑编译语义，FINAL §5.3 / §7.4）。
        if build.deferred_compilation != program.deferred_compilation {
            return Err(JobFailure::build(json!({
                "kind": "protocol-mismatch",
                "check": "deferred-compilation-build",
                "expected": program.deferred_compilation,
                "got": build.deferred_compilation,
            })));
        }
        // Build.artifacts 必须包含 worker 写下的 request.json 与 runtime 写的 build.log。
        let names: BTreeSet<&str> = build
            .artifacts
            .iter()
            .map(|artifact| artifact.path.as_str())
            .collect();
        for required in ["request.json", "build.log"] {
            if !names.contains(required) {
                return Err(JobFailure::build(json!({
                    "kind": "static-check-failed",
                    "check": "build-artifacts",
                    "missing": required,
                })));
            }
        }
        let mut invocation_env: Vec<(String, String)> = program
            .env
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        // FINAL §7.3：threads 经 `RVBENCH_THREADS` 注入；backend 经 `RVBENCH_BACKEND`
        // 注入（runtime env 不能覆盖这两个键：program.env 已校验过 RVBENCH_ 前缀）。
        invocation_env.push(("RVBENCH_THREADS".to_string(), self.threads.to_string()));
        invocation_env.push(("RVBENCH_BACKEND".to_string(), program.backend.clone()));
        // 把 worker 的部署配置回显进 compilation details（审计用，不进判定）。
        let build_config = json!({
            "backend": self.runtime_backend,
            "threads": self.threads,
            "kinds": installed.kinds.iter().map(JobKind::as_str).collect::<Vec<_>>(),
            "envs_root": self.envs_root.as_ref().map(|root| root.display().to_string()),
        });
        manifest_value["worker_build_config"] = build_config;
        let mut built = BuiltJob {
            program,
            program_json_path: build.program_json,
            manifest_path: build.manifest,
            manifest: manifest_value,
            artifacts: Vec::new(),
            deferred_compilation: build.deferred_compilation,
            invocation_env,
            request: request.clone(),
            dir,
            attempt_id: String::new(),
            runtime_id,
            runtime_status: installed.status,
            runtime_backend: installed.backend,
            install_kind: installed.install.kind,
            threads: self.threads,
            install: installed.install,
            started,
            job_budget,
        };
        // replay.sh：由 program.json + 7 位 argv 派生（worker 写、不读它执行，FINAL §5.1）。
        // 派生源与 measure 同一条 invocation（job.kind + request 的 warmup/repetitions），
        // 保证人工重放的是被测量/被评估的那一次调用。
        let replay_argv = built.argv_for(request.kind.clone())?;
        std::fs::write(
            built.dir.join("replay.sh"),
            replay_script(&built.program, &replay_argv),
        )
        .map_err(|error| internal_build_failure(error.to_string()))?;
        // 阶段 evidence：provider artifacts + worker 写的 request.json / replay.sh。
        let mut artifact_names: Vec<&str> = build
            .artifacts
            .iter()
            .map(|artifact| artifact.path.as_str())
            .collect();
        for name in ["request.json", "replay.sh"] {
            if !artifact_names.contains(&name) {
                artifact_names.push(name);
            }
        }
        let mut artifacts: Vec<Artifact> = Vec::with_capacity(artifact_names.len());
        for name in artifact_names {
            artifacts.push(artifact(&built.dir, name).map_err(|error| {
                JobFailure::build(json!({
                    "kind": "static-check-failed",
                    "check": "artifact-missing",
                    "path": name,
                    "error": error.to_string(),
                }))
            })?);
        }
        built.artifacts = artifacts;
        Ok(built)
    }

    /// 编译阶段 PhaseResult（build 成功）：artifacts + 不含判定的 details。
    pub fn compilation_phase(&self, built: &BuiltJob) -> Result<PhaseResult> {
        let details = json!({
            "runtime": built.program.runtime,
            "backend": built.program.backend,
            "install": built.install,
            "deferred_compilation": built.deferred_compilation,
            "program_json_sha256": sha256_hex(
                &std::fs::read(&built.program_json_path)
                    .map_err(|error| anyhow!("read program.json: {error}"))?,
            ),
            "manifest_sha256": rvbench_runtime_interface::sha256_hex(
                &std::fs::read(&built.manifest_path)
                    .map_err(|error| anyhow!("read manifest: {error}"))?,
            ),
            "worker_build_config": built.manifest.get("worker_build_config"),
        });
        passed_phase(details, built.artifacts.clone())
    }

    /// 冒烟阶段：kind=func、预算 = 剩余 25%；写 smoke.json（FINAL §7.1）。
    pub fn smoke(&self, built: &BuiltJob) -> Result<PhaseResult, JobFailure> {
        let key = built.invocation_key(JobKind::Func, 0, 1);
        let argv = argv_for(&built.program, &key).map_err(|violation| {
            JobFailure::run(
                RunFailureKind::Internal,
                "argv",
                json!({"violation": violation.failure_json()}),
            )
        })?;
        let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
        let invocation = Invocation {
            program: &argv[0],
            args: &args,
            dir: &built.dir,
            timeout: built.smoke_budget(),
            env: &built.invocation_env,
        };
        let output = self.run_captured(&invocation, built.limits())?;
        check_exit(&output, &built.program, "smoke")?;
        let value = parse_result_line(&output.stdout).map_err(JobFailure::run_result_violation)?;
        if value.get("smoke") != Some(&Value::Bool(true)) {
            return Err(JobFailure::run(
                RunFailureKind::MeasurementInvalid,
                "smoke-result",
                json!({"expected": {"smoke": true}, "got": value}),
            ));
        }
        let bytes = serde_json::to_vec_pretty(&value).map_err(|error| {
            JobFailure::run(
                RunFailureKind::Internal,
                "smoke-json",
                json!({"error": error.to_string()}),
            )
        })?;
        std::fs::write(built.dir.join("smoke.json"), &bytes).map_err(|error| {
            JobFailure::run(
                RunFailureKind::Internal,
                "smoke-json",
                json!({"error": error.to_string()}),
            )
        })?;
        let artifact =
            rvbench_runtime_interface::artifact(&built.dir, "smoke.json").map_err(|error| {
                JobFailure::run(
                    RunFailureKind::Internal,
                    "smoke-json",
                    json!({"error": error.to_string()}),
                )
            })?;
        rvbench_runtime_interface::phase(json!({"smoke": true}), vec![artifact]).map_err(|error| {
            JobFailure::run(
                RunFailureKind::Internal,
                "smoke-phase",
                json!({"error": error.to_string()}),
            )
        })
    }

    /// 测量阶段：按 kind 决定遍数。
    ///
    /// - `performance` 走**两遍解耦**：Pass 1 注入 `RVBENCH_SKIP_REFERENCE=1` 只测候选
    ///   （日志落 `logs/measure.*`），Pass 2 是观测遍，负责 reference 计时、数值校验与
    ///   诊断（日志落 `logs/observe.*`）。L1 的 `samples_ms` 一律取 Pass 1，
    ///   `reference_samples_ms` / `correct` / `diagnostics` 取 Pass 2。
    /// - `correctness` 单遍，日志落 `logs/observe.*`（它本来就含 reference 校验）。
    ///
    /// 兼容性：老 harness 不认 `RVBENCH_SKIP_REFERENCE` 时 Pass 1 会照常算 reference
    /// （多花一次参考实现的耗时，但结论正确），因此不会把"没升级的板子"判成失败。
    pub fn measure(&self, built: &BuiltJob) -> Result<PhaseResult, JobFailure> {
        match built.request.kind {
            JobKind::Performance => self.measure_two_pass(built),
            _ => self.measure_single(built, "observe"),
        }
    }

    /// 单遍测量（correctness / 兼容路径）。
    fn measure_single(&self, built: &BuiltJob, stage: &str) -> Result<PhaseResult, JobFailure> {
        let run = self.run_stage(
            built,
            built.request.kind.clone(),
            &built.invocation_env,
            stage,
        )?;
        if !run.validated.correct {
            let mut phase = rvbench_runtime_interface::phase(run.validated.value, Vec::new())
                .map_err(|error| {
                    JobFailure::run(
                        RunFailureKind::Internal,
                        "measure-phase",
                        json!({"error": error.to_string()}),
                    )
                })?;
            phase.status = PhaseStatus::Failed;
            phase.details.additional_properties.insert(
                "failure".into(),
                json!({"kind": "run-failed", "check": "correct"}),
            );
            return Ok(phase);
        }
        rvbench_runtime_interface::phase(run.validated.value, Vec::new()).map_err(|error| {
            JobFailure::run(
                RunFailureKind::Internal,
                "measure-phase",
                json!({"error": error.to_string()}),
            )
        })
    }

    /// 两遍解耦测量（kind=performance）。
    fn measure_two_pass(&self, built: &BuiltJob) -> Result<PhaseResult, JobFailure> {
        let mut pass1_env: Vec<(String, String)> = built
            .invocation_env
            .iter()
            .filter(|(key, _)| key != "RVBENCH_SKIP_REFERENCE")
            .cloned()
            .collect();
        pass1_env.push(("RVBENCH_SKIP_REFERENCE".to_string(), "1".to_string()));

        let pass1 = self.run_stage(built, JobKind::Performance, &pass1_env, "measure")?;
        if !pass1.validated.correct {
            // 老 harness 没有 skip 语义时，Pass 1 会真的做比较；判错就地结束，不空跑 Pass 2。
            let mut phase = rvbench_runtime_interface::phase(pass1.validated.value, Vec::new())
                .map_err(|error| {
                    JobFailure::run(
                        RunFailureKind::Internal,
                        "measure-phase",
                        json!({"error": error.to_string()}),
                    )
                })?;
            phase.status = PhaseStatus::Failed;
            phase.details.additional_properties.insert(
                "failure".into(),
                json!({"kind": "run-failed", "check": "correct", "pass": 1}),
            );
            return Ok(phase);
        }
        let median = median_of(pass1.validated.samples_ms.as_deref().unwrap_or(&[]));

        let pass2 = self.run_stage(
            built,
            JobKind::Performance,
            &built.invocation_env,
            "observe",
        )?;

        // L1 只留一份权威数据：样本与 median 取 Pass 1，参考与校验取 Pass 2。
        let mut value = pass1.validated.value.clone();
        if let Some(object) = value.as_object_mut() {
            object.remove("reference_skipped");
            object.insert("correct".into(), Value::Bool(pass2.validated.correct));
            if let Some(reference) = &pass2.validated.reference_samples_ms {
                object.insert("reference_samples_ms".into(), json!(reference));
            }
            if let Some(median) = median {
                object.insert("median_ms".into(), json!(median));
            }
            for key in [
                "diagnostics",
                "max_abs_error",
                "output_sha256",
                "coverage",
                "programs",
            ] {
                if let Some(field) = pass2.validated.value.get(key) {
                    object.insert(key.to_string(), field.clone());
                }
            }
            object.insert(
                "pass_timings_s".into(),
                json!({
                    "measure_pure": pass1.elapsed_s,
                    "observe": pass2.elapsed_s,
                }),
            );
        }
        let mut phase = rvbench_runtime_interface::phase(value, Vec::new()).map_err(|error| {
            JobFailure::run(
                RunFailureKind::Internal,
                "measure-phase",
                json!({"error": error.to_string()}),
            )
        })?;
        if !pass2.validated.correct {
            phase.status = PhaseStatus::Failed;
            phase.details.additional_properties.insert(
                "failure".into(),
                json!({"kind": "run-failed", "check": "correct", "pass": 2}),
            );
        }
        Ok(phase)
    }

    /// 跑一个阶段：argv 由 kind 决定，输出写 `logs/<stage>.{stdout,stderr}.log`，
    /// 退出码与 result 校验失败都翻成 `JobFailure`。
    fn run_stage(
        &self,
        built: &BuiltJob,
        kind: JobKind,
        env: &[(String, String)],
        stage: &str,
    ) -> Result<StageRun, JobFailure> {
        let key = built.invocation_key(
            kind,
            built.request.warmup as u32,
            built.request.repetitions as u32,
        );
        let argv = argv_for(&built.program, &key).map_err(|violation| {
            JobFailure::run(
                RunFailureKind::Internal,
                "argv",
                json!({"violation": violation.failure_json()}),
            )
        })?;
        let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
        let invocation = Invocation {
            program: &argv[0],
            args: &args,
            dir: &built.dir,
            timeout: built.remaining(),
            env,
        };
        let started = Instant::now();
        let output = self.run_captured(&invocation, built.limits())?;
        let elapsed_s = started.elapsed().as_secs_f64();
        write_stage_log(
            &built.dir,
            &format!("{stage}.stdout.log"),
            output.stdout.as_bytes(),
            STAGE_LOG_CAP,
        );
        write_stage_log(
            &built.dir,
            &format!("{stage}.stderr.log"),
            output.stderr.as_bytes(),
            STAGE_LOG_CAP,
        );
        check_exit(&output, &built.program, stage)?;
        let value = rvbench_runtime_interface::parse_result_line(&output.stdout)
            .map_err(JobFailure::run_result_violation)?;
        let validated = validate_result(&value, &key).map_err(JobFailure::run_result_violation)?;
        Ok(StageRun {
            validated,
            elapsed_s,
        })
    }

    /// perf：独立 capture 预算；argv/env/cwd/threads 与 measure 同源（FINAL §7.1）。
    ///
    /// ROI 门控是 **AND 门控**：worker 策略允许（`hw.enabled` 且本次作业能采硬件）
    /// **且**请求显式开启（`attributes.roi_trace`）。任一不满足就按全进程计数，
    /// L1 如实报 `roi_gated: false`。
    pub fn perf(&self, built: &BuiltJob, phase: &mut PhaseResult) {
        if built.request.kind != JobKind::Performance || phase.status != PhaseStatus::Passed {
            return;
        }
        let roi_requested = built
            .request
            .attributes
            .as_ref()
            .and_then(|attributes| attributes.additional_properties.get("roi_trace"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut budget = self.capture_budget(&built.runtime_id, roi_requested);
        if !budget.enabled {
            return;
        }
        if let Some(median) = median_ms(&phase.details.additional_properties) {
            budget.samples = budget.rounds_for(Some(median));
        }
        let Ok(argv) = built.argv_for(built.request.kind.clone()) else {
            return;
        };
        let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
        let invocation = Invocation {
            program: &argv[0],
            args: &args,
            dir: &built.dir,
            timeout: Duration::from_secs(budget.timeout_secs.max(1)),
            env: &built.invocation_env,
        };
        match self.metal.capture(&invocation, budget) {
            Ok(capture) => {
                let (metrics, insufficient, physical) = self.project_capture(&capture);
                if let Ok(value) = serde_json::to_value(&metrics) {
                    phase
                        .details
                        .additional_properties
                        .insert("hardware".into(), value);
                }
                // 派生值"读数不足"的原因：wire 1.5.0 带不了，走 details 侧信道。
                if !insufficient.is_null() {
                    phase
                        .details
                        .additional_properties
                        .insert("hw_insufficient".into(), insufficient);
                }
                // 逻辑簇内的物理分块（K3 4×4）：同样走侧信道。
                if !physical.is_null() {
                    phase
                        .details
                        .additional_properties
                        .insert("hw_physical_clusters".into(), physical.clone());
                }
                // ROI 门控的如实口径（wire 1.5.0 的 HardwareMetrics 带不了这三项）。
                phase
                    .details
                    .additional_properties
                    .insert("hw_roi_gated".into(), Value::Bool(capture.roi_gated));
                // 权限口径：与 L4 trace-manifest 用同一实现，避免两处口径漂移。
                phase.details.additional_properties.insert(
                    "hw_privilege".into(),
                    Value::String(crate::trace::privilege().to_string()),
                );
                // 计数器规格：唯一来源为 metal.profile().measurement.spec（P4 校验 ^hw/[0-9]+$），
                // 排行榜按它锁口径，跨 spec 的 IPC 不可比；缺失时 Manager 的 hw_context 永远是 None。
                let hw_spec = self.metal.profile().measurement.spec.clone();
                phase
                    .details
                    .additional_properties
                    .insert("hw_spec".into(), Value::String(hw_spec.clone()));
                phase.details.additional_properties.insert(
                    "hw_roi_requested".into(),
                    Value::Bool(capture.roi_requested),
                );
                if let Some(window) = capture.roi_window_ms {
                    phase
                        .details
                        .additional_properties
                        .insert("hw_roi_window_ms".into(), json!(window));
                }
                if let Some(reason) = &capture.roi_degradation {
                    phase
                        .details
                        .additional_properties
                        .insert("hw_roi_degradation".into(), Value::String(reason.clone()));
                }
                // L4 trace 包：只在非隐藏用例且 ROI 门控真的生效时落盘（默认不生成）。
                // 失败只影响 trace 自身，绝不影响作业结论。
                if !crate::feedback::is_hidden_request(&built.request) {
                    let _ = crate::trace::write_trace(
                        &built
                            .dir
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        &built.attempt_id,
                        &built.dir,
                        Some(&metrics),
                        &capture,
                        capture.roi_gated,
                        &physical,
                        &hw_spec,
                    );
                }
                phase.hardware = Some(metrics);
            }
            Err(error) => {
                phase.details.additional_properties.insert(
                    "hardware_reason".into(),
                    Value::String(format!("hardware not collected: {error:#}")),
                );
            }
        }
    }

    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: MetalOutputLimits,
    ) -> Result<ProcessOutput, JobFailure> {
        match self.metal.run_captured(invocation, limits) {
            Ok(output) => Ok(output),
            Err(error) => Err(JobFailure::run(
                RunFailureKind::Internal,
                "run-captured",
                json!({"program": invocation.program, "error": format!("{error:#}")}),
            )),
        }
    }

    fn select(&self, request: &JobRequest) -> Result<&dyn RuntimeProvider> {
        self.registry
            .select(request)
            .map_err(|reason| anyhow!("runtime rejected: {reason}"))
    }

    /// 请求显式声明的 runtime id（去掉版本钉）。
    ///
    /// 契约 1.5.0：没有 backend 默认 runtime 兜底；缺 runtime 的请求在
    /// \`validate_request\`（schema）处就已被拒绝，这里返回 Err 只是防御。
    fn runtime_id(&self, request: &JobRequest) -> Result<String> {
        let reference = runtime_ref(request)
            .ok_or_else(|| anyhow!("request declares no runtime (contract 1.5.0)"))?;
        let (runtime, _) = split_runtime_ref(reference);
        Ok(runtime.to_string())
    }

    /// `HwConfig`（含 per-runtime 覆盖）→ metal 的采集预算。
    ///
    /// `roi_gated` 由调用方按「worker 策略允许 AND 请求显式开启」的 AND 门控传入
    /// （见 [`Self::perf`]）；默认 false，不因为配置里 `hw.enabled` 就自动门控。
    fn capture_budget(&self, runtime: &str, roi_gated: bool) -> CaptureBudget {
        let hw = self.hw.for_runtime(runtime);
        CaptureBudget {
            enabled: hw.enabled,
            samples: hw.samples,
            repeat_above_ms: hw.repeat_above_ms,
            budget_ms: hw.budget_ms,
            timeout_secs: hw.timeout_secs,
            clusters: hw.clusters,
            events: hw.events,
            roi_gated,
        }
    }

    /// metal 的 wire-free 采集结果 → wire 的 `HardwareMetrics` + 侧信道。
    ///
    /// wire 1.5.0 的 `HwTopologyClustersItem` 与 `HwDerived` 都带不了这两类事实，
    /// 所以它们走 `PhaseResult.details` 的自由字段（`additionalProperties: true`），
    /// 由 L1 组装时读走：
    /// - `hw_insufficient`：`{ "<cluster>": { "<metric>": "<reason>" } }`；
    /// - `hw_physical_clusters`：`{ "<cluster>": [{ "id", "cpus" }] }`。
    fn project_capture(&self, capture: &Capture) -> (HardwareMetrics, Value, Value) {
        let profile = self.metal.profile();
        let facts = self.metal.facts();
        let mut hw_insufficient = Value::Null;
        let sampled: BTreeSet<&str> = capture
            .clusters
            .iter()
            .filter(|cluster| cluster.sampled)
            .map(|cluster| cluster.id.as_str())
            .collect();
        let topology = HwTopology {
            clusters: profile
                .topology
                .clusters
                .iter()
                .map(|cluster| HwTopologyClustersItem {
                    cpus: cluster.cpus.clone(),
                    id: cluster.id.clone(),
                    kind: wire_cluster_kind(cluster.kind),
                    sampled: sampled.contains(cluster.id.as_str()),
                })
                .collect(),
            cpus_total: profile.topology.cpus_total,
        };
        let scope = HwScope {
            cluster: capture.scope.cluster.clone(),
            cv_max: capture.scope.cv_max,
            duration_ms: capture.scope.duration_ms,
            mode: HwScopeMode::Process,
            samples: capture.scope.samples,
        };
        let counters: Vec<HwCounter> = capture
            .counters
            .iter()
            .map(|counter| HwCounter {
                cluster: capture.scope.cluster.clone(),
                event: None,
                name: counter.name.clone(),
                reason: counter.reason.clone(),
                selector: None,
                supported: counter.supported,
                unit: counter.unit.map(str::to_string),
                value: counter.value,
            })
            .collect();
        let per_cluster: Vec<HwClusterMetrics> = capture
            .clusters
            .iter()
            .filter(|cluster| cluster.sampled)
            .map(|cluster| HwClusterMetrics {
                cluster: cluster.id.clone(),
                derived: project_derived(&cluster.derived),
            })
            .collect();
        // wire 1.5.0 的 HwDerived 只有 Option<f64>，带不了「为什么没有」。
        // 派生值缺席的原因走 details 的自由字段侧信道（`PhaseResult.details`
        // 是 additionalProperties:true，契约允许），由 L1 组装时读走。
        let mut insufficient: serde_json::Map<String, Value> = serde_json::Map::new();
        for cluster in capture.clusters.iter().filter(|cluster| cluster.sampled) {
            let mut per_metric: serde_json::Map<String, Value> = serde_json::Map::new();
            for value in &cluster.derived {
                if value.value.is_none()
                    && let Some(reason) = &value.insufficient
                {
                    per_metric.insert(value.name.clone(), json!(reason));
                }
            }
            if !per_metric.is_empty() {
                insufficient.insert(cluster.id.clone(), Value::Object(per_metric));
            }
        }
        if !insufficient.is_empty() {
            hw_insufficient = Value::Object(insufficient);
        }
        // 逻辑簇内的物理分块（K3：每 4 核一个）。厂家没声明就留空，不猜。
        let mut physical: serde_json::Map<String, Value> = serde_json::Map::new();
        for cluster in &profile.topology.clusters {
            if cluster.physical_clusters.is_empty() {
                continue;
            }
            physical.insert(
                cluster.id.clone(),
                json!(
                    cluster
                        .physical_clusters
                        .iter()
                        .map(|entry| json!({
                            "id": entry.id,
                            "cpus": cpus_range(&entry.cpus),
                        }))
                        .collect::<Vec<_>>()
                ),
            );
        }
        let hw_physical = if physical.is_empty() {
            Value::Null
        } else {
            Value::Object(physical)
        };
        let metrics = HardwareMetrics {
            counters,
            derived: project_derived(&capture.derived),
            kernel: facts.kernel,
            per_cluster,
            perf_version: facts.perf_version,
            // 采集平台标识只做展示；厂家可以在 HostFacts.extra 里给出，否则用芯片 id。
            platform: facts
                .extra
                .get("platform")
                .cloned()
                .unwrap_or_else(|| profile.identity.id.to_string()),
            reason: capture.reason.clone(),
            scope,
            topology,
            unstable: capture.unstable,
        };
        (metrics, hw_insufficient, hw_physical)
    }
}

/// 物理簇的 CPU 列表压成 `8-11` / `0,2,4` 形式（L1 的 `physical_clusters[].cpus` 是字符串）。
fn cpus_range(cpus: &[i64]) -> String {
    if cpus.is_empty() {
        return String::new();
    }
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut parts: Vec<String> = Vec::new();
    let mut start = sorted[0];
    let mut previous = sorted[0];
    for value in sorted.iter().copied().skip(1) {
        if value == previous + 1 {
            previous = value;
            continue;
        }
        parts.push(if start == previous {
            start.to_string()
        } else {
            format!("{start}-{previous}")
        });
        start = value;
        previous = value;
    }
    parts.push(if start == previous {
        start.to_string()
    } else {
        format!("{start}-{previous}")
    });
    parts.join(",")
}

fn internal_build_failure(message: String) -> JobFailure {
    JobFailure::build(json!({"kind": "internal", "check": "build", "message": message}))
}

fn check_exit(
    output: &ProcessOutput,
    program: &ProgramJson,
    check: &str,
) -> Result<(), JobFailure> {
    if output.timed_out {
        return Err(JobFailure::run(
            RunFailureKind::Timeout,
            check,
            json!({"program": program.program, "stdout_tail": tail(&output.stdout)}),
        ));
    }
    if output.code != program.exit.success {
        return Err(JobFailure::run(
            RunFailureKind::RunFailed,
            check,
            json!({
                "program": program.program,
                "exit_code": output.code,
                "expected": program.exit.success,
                "stderr_tail": tail(&output.stderr),
            }),
        ));
    }
    Ok(())
}

fn tail(text: &str) -> String {
    match text.char_indices().rev().nth(1999) {
        Some((idx, _)) => text[idx..].to_string(),
        None => text.to_string(),
    }
}

fn missing_install(runtime: &str) -> Install {
    Install {
        id: format!("{runtime}#missing"),
        kind: rvbench_runtime_interface::InstallKind::Toolchain,
        root: PathBuf::from("/"),
        program_path: "missing".to_string(),
        digest: format!("sha256:{}", "0".repeat(64)),
        env_json_sha256: "0".repeat(64),
        sdk_abi: None,
    }
}

fn default_kinds() -> Vec<JobKind> {
    vec![JobKind::Func, JobKind::Correctness, JobKind::Performance]
}

fn runtime_status(runtime: &RuntimeDecl) -> String {
    runtime
        .toolchain
        .as_ref()
        .and_then(|toolchain| toolchain.additional_properties.get("status"))
        .cloned()
        .unwrap_or_else(|| {
            if runtime.ready {
                "stable".to_string()
            } else {
                "not-ready".to_string()
            }
        })
}

fn runtime_kinds(runtime: &RuntimeDecl) -> Vec<JobKind> {
    // RuntimeDecl.kinds = None 表示声明全部 run kind（wire 1.4.0）。
    runtime.kinds.clone().unwrap_or_else(default_kinds)
}

fn runtime_deferred(runtime: &RuntimeDecl, _provider: &dyn RuntimeProvider) -> bool {
    // INTERFACES §7.5；旧 registration 缺省 false（只有 triton 需要 true）。
    runtime
        .toolchain
        .as_ref()
        .and_then(|toolchain| toolchain.additional_properties.get("deferred_compilation"))
        .map(|value| value.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

trait RuntimeDeclExt {
    fn max_threads(&self) -> u8;
}

impl RuntimeDeclExt for RuntimeDecl {
    fn max_threads(&self) -> u8 {
        // INTERFACES §7.5：runtime-host 在 toolchain.additional_properties 里写 max_threads /
        // deferred_compilation（字符串）。旧 registration 没有这两个键时按 backward-compat
        // 取 wire 上限 8 / false，并在 catalogue 记一条 deprecated 提示（不误拒旧部署）。
        self.toolchain
            .as_ref()
            .and_then(|toolchain| toolchain.additional_properties.get("max_threads"))
            .and_then(|value| value.trim().parse::<u8>().ok())
            .filter(|threads| (1..=8).contains(threads))
            .unwrap_or(MAX_THREADS)
    }
}

fn decorate_runtime(mut runtime: RuntimeDecl, backend: &str, status: &str) -> RuntimeDecl {
    let toolchain = runtime.toolchain.get_or_insert_with(Default::default);
    toolchain
        .additional_properties
        .entry("backend".to_string())
        .or_insert_with(|| backend.to_string());
    toolchain
        .additional_properties
        .entry("status".to_string())
        .or_insert_with(|| status.to_string());
    runtime
}

fn merge_ready(mut details: Value, ready: bool, runtime: &str) -> Value {
    if !details.is_object() {
        details = json!({"details": details});
    }
    details["ready"] = json!(ready);
    if !ready && details.get("reason").is_none() {
        details["reason"] = json!("probe-failed");
    }
    let _ = runtime;
    details
}

/// 从 phase details 的 samples_ms 取中位数（没有或不是数组时返回 None）。
fn median_ms(details: &BTreeMap<String, Value>) -> Option<f64> {
    let samples = details.get("samples_ms")?.as_array()?;
    rvbench_worker_contract::console::median(samples.iter().filter_map(Value::as_f64).collect())
}

/// metal 的簇类型 → wire 的簇类型（PLAN v3 §5.1：映射在 engine）。
fn wire_cluster_kind(kind: ClusterKind) -> HwTopologyClustersItemKind {
    match kind {
        ClusterKind::Performance => HwTopologyClustersItemKind::Performance,
        ClusterKind::Efficiency => HwTopologyClustersItemKind::Efficiency,
        ClusterKind::Unknown => HwTopologyClustersItemKind::Unknown,
    }
}

/// 按 wire 的固定字段名取派生值；没有就是 `None`（不估算）。
fn project_derived(values: &[DerivedValue]) -> HwDerived {
    let value = |name: &str| -> Option<f64> {
        values
            .iter()
            .find(|value| value.name == name)
            .and_then(|value| value.value)
    };
    HwDerived {
        branch_miss_rate: value("branch_miss_rate"),
        core_busy: value("core_busy"),
        ipc: value("ipc"),
        l1d_miss_rate: value("l1d_miss_rate"),
        stall_ratio: value("stall_ratio"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_ms_reads_samples_from_phase_details() {
        let mut details = std::collections::BTreeMap::new();
        assert_eq!(median_ms(&details), None);
        details.insert("samples_ms".into(), json!([1.0, 2.0, 3.0]));
        assert_eq!(median_ms(&details), Some(2.0));
        details.insert("samples_ms".into(), json!("not-an-array"));
        assert_eq!(median_ms(&details), None);
    }

    #[test]
    fn rounds_for_shrinks_the_sample_count_for_slow_kernels() {
        let budget = CaptureBudget {
            samples: 3,
            repeat_above_ms: 5000.0,
            ..CaptureBudget::default()
        };
        assert_eq!(budget.rounds_for(Some(1.0)), 3);
        assert_eq!(budget.rounds_for(Some(9000.0)), 1);
        assert_eq!(budget.rounds_for(None), 3);
    }
}
