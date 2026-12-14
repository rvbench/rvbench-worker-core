//! Runtime provider 合同：一个软件栈的安装面（probe / build）。
//!
//! provider 不认识 worker，也不认识板卡：方法只拿到 [`rvbench_metal_interface::CommandHost`]
//! （跑命令 + 有界输出）与 [`rvbench_metal_interface::Deadline`]（剩余预算），因此同一个
//! provider 可以被不同厂家、不同板卡复用（PLAN v3 §5.3 / §6.1）。
//!
//! 失败分类（lead 2026-12-03 冻结补充 · INTERFACES §7.3）：
//! - [`RuntimeProvider`] 的 `accepts` / `probe` / `build` 返回 [`RuntimeFailure`]，
//!   禁止裸 anyhow 丢分类；
//! - probe 的**可预期**失败（env 缺失 / 工具链不可用）返回 `Ok(Probe { ready: false, ... })`，
//!   `Err` 只表示内部错误；
//! - 运行阶段的失败（run-failed / measurement-invalid / timeout / cancel）不由 runtime 产生，
//!   属于 worker（见 worker-engine 的 RunFailureKind）。
//!
//! 依赖方向（PLAN v3 §2.4）：本 crate 只依赖 `metal-interface` + `worker-contract` +
//! `serde` / `serde_json` / `sha2` / `anyhow`；不依赖 engine / cli / 任何 provider 实现。

use std::path::{Path, PathBuf};

use rvbench_metal_interface::{CommandHost, Deadline, Requirement};
use rvbench_worker_contract::{Artifact, JobRequest, RuntimeDecl, RuntimeDeclEntry, SourceKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::program::ProgramViolation;

/// 构建期失败分类（FINAL §6.5；serde kebab-case，Display = wire 上的 failure.kind 字符串）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureKind {
    /// 契约版本不符 / 字段缺失。
    ProtocolMismatch,
    /// op/dtype/shape/source/backend 不支持。
    Reject,
    /// 工具链缺失 / 版本低。
    ProbeFailed,
    /// cc / python / SDK 编译失败。
    BuildFailed,
    /// 产物不可执行 / 语法错 / 越界。
    StaticCheckFailed,
    /// deadline 到。
    BuildTimeout,
    /// 其余实现内部错误。
    Internal,
}

impl FailureKind {
    /// wire 字符串（FINAL §6.5 的 failure.kind）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProtocolMismatch => "protocol-mismatch",
            Self::Reject => "reject",
            Self::ProbeFailed => "probe-failed",
            Self::BuildFailed => "build-failed",
            Self::StaticCheckFailed => "static-check-failed",
            Self::BuildTimeout => "build-timeout",
            Self::Internal => "internal",
        }
    }

    /// FINAL §6.5「可重试」列。
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::ProbeFailed | Self::BuildTimeout | Self::Internal
        )
    }

    /// 全部 7 个取值（FINAL §6.5 表顺序）。
    pub const ALL: [FailureKind; 7] = [
        Self::ProtocolMismatch,
        Self::Reject,
        Self::ProbeFailed,
        Self::BuildFailed,
        Self::StaticCheckFailed,
        Self::BuildTimeout,
        Self::Internal,
    ];

    /// 把 [`crate::program::ProgramViolation`] 的 wire 字符串还原成分类。
    pub fn from_wire(value: &str) -> Self {
        value.parse().unwrap_or(Self::Internal)
    }
}

impl std::fmt::Display for FailureKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::str::FromStr for FailureKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == value)
            .ok_or_else(|| format!("unknown FailureKind: {value}"))
    }
}

/// runtime 侧失败：分类 + 结构化诊断（写进 `details.failure`，engine 直接使用）。
///
/// 形状与 runtime-core 的 `BuildError.failure_json()` 一致：`{"kind":..., ...details}`；
/// runtime-host 负责把 runtime-core 的 BuildError/Reject 映射成它（R06/R07）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuntimeFailure {
    /// 失败分类。
    pub kind: FailureKind,
    /// 结构化细节（建议是 JSON object；`{"check": ...}` 是固定检查点标识）。
    #[serde(default)]
    pub details: Value,
}

impl RuntimeFailure {
    /// 只有分类，无结构化细节。
    pub fn new(kind: FailureKind) -> Self {
        Self {
            kind,
            details: Value::Null,
        }
    }

    /// 带 `details.check` 检查点标识的失败。
    pub fn with_check(kind: FailureKind, check: impl Into<String>, details: Value) -> Self {
        let mut details = match details {
            Value::Object(map) => map,
            Value::Null => serde_json::Map::new(),
            other => {
                let mut map = serde_json::Map::new();
                map.insert("detail".to_string(), other);
                map
            }
        };
        details.insert("check".to_string(), Value::String(check.into()));
        Self {
            kind,
            details: Value::Object(details),
        }
    }

    /// 契约版本/字段不匹配。
    pub fn protocol_mismatch(check: impl Into<String>, details: Value) -> Self {
        Self::with_check(FailureKind::ProtocolMismatch, check, details)
    }

    /// 请求不受支持（details = {field, value, supported}）。
    pub fn reject(field: impl Into<String>, value: Value, supported: Value) -> Self {
        let field: String = field.into();
        Self::with_check(
            FailureKind::Reject,
            field.clone(),
            serde_json::json!({"field": field, "value": value, "supported": supported}),
        )
    }

    /// 工具链探测失败（probe 的 Err 只用于内部错误；可预期失败走 ready=false）。
    pub fn probe_failed(check: impl Into<String>, details: Value) -> Self {
        Self::with_check(FailureKind::ProbeFailed, check, details)
    }

    /// 编译失败。
    pub fn build_failed(check: impl Into<String>, details: Value) -> Self {
        Self::with_check(FailureKind::BuildFailed, check, details)
    }

    /// 静态校验失败。
    pub fn static_check(check: impl Into<String>, details: Value) -> Self {
        Self::with_check(FailureKind::StaticCheckFailed, check, details)
    }

    /// deadline 到。
    pub fn timeout(phase: impl Into<String>, budget_ms: u64) -> Self {
        let phase: String = phase.into();
        Self::with_check(
            FailureKind::BuildTimeout,
            "deadline",
            serde_json::json!({"phase": phase, "budget_ms": budget_ms}),
        )
    }

    /// 实现内部错误。
    pub fn internal(check: impl Into<String>, details: Value) -> Self {
        Self::with_check(FailureKind::Internal, check, details)
    }

    /// 检查点标识。
    pub fn check(&self) -> Option<&str> {
        self.details.get("check").and_then(Value::as_str)
    }

    /// `details.failure` 形状：`{"kind": ..., ...details}`（details.check 保留）。
    pub fn failure_json(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert(
            "kind".to_string(),
            Value::String(self.kind.as_str().to_string()),
        );
        match &self.details {
            Value::Object(map) => {
                for (key, value) in map {
                    if key != "kind" {
                        out.insert(key.clone(), value.clone());
                    }
                }
            }
            Value::Null => {}
            other => {
                out.insert("details".to_string(), other.clone());
            }
        }
        Value::Object(out)
    }
}

impl std::fmt::Display for RuntimeFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.kind.as_str(), self.details)
    }
}

impl std::error::Error for RuntimeFailure {}

impl From<ProgramViolation> for RuntimeFailure {
    fn from(violation: ProgramViolation) -> Self {
        Self::with_check(
            FailureKind::from_wire(violation.failure_kind),
            violation.check,
            violation.detail,
        )
    }
}

/// 安装类型（env.kind / Install.kind；FINAL §5.5）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallKind {
    /// C/C++ 工具链（llvm）。
    Toolchain,
    /// Python 解释器环境（triton）。
    Python,
    /// 预编译 SDK（spine，D20/D21）。
    Sdk,
}

impl InstallKind {
    /// wire 字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Toolchain => "toolchain",
            Self::Python => "python",
            Self::Sdk => "sdk",
        }
    }

    /// 解析 wire 字符串（env.json / program.json.install.kind）。
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "toolchain" => Some(Self::Toolchain),
            "python" => Some(Self::Python),
            "sdk" => Some(Self::Sdk),
            _ => None,
        }
    }
}

/// env.json 派生出的安装身份（FINAL §5.3 install 字段；worker 侧独立镜像）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Install {
    /// env_id（`name#digest_hex[0..8]`）。
    pub id: String,
    /// toolchain / python / sdk。
    pub kind: InstallKind,
    /// env root（绝对路径）。
    pub root: PathBuf,
    /// 相对 root 的程序路径（构建期实际调用的 cc/解释器/launcher）。
    pub program_path: String,
    /// env digest（`sha256:<64hex>`）。
    pub digest: String,
    /// env.json 字节的 sha256（裸 64 位 hex）。
    pub env_json_sha256: String,
    /// sdk ABI 主版本（仅 kind=sdk）。
    pub sdk_abi: Option<u32>,
}

/// 一次 probe 的结果：runtime 声明 + 结构化 details（形状不变）。
#[derive(Debug)]
pub struct Probe {
    /// wire 的 RuntimeDecl（engine 投影到 /capabilities）。
    pub runtime: RuntimeDecl,
    /// provider 自报的 details（env / backend / probe_ms / reason 等）。
    pub details: Value,
}

/// 一次 build 的产物：program.json / compile-manifest.json 的路径 + artifacts。
#[derive(Debug)]
pub struct Build {
    /// program.json 路径（runtime 写；worker 只读）。
    pub program_json: PathBuf,
    /// compile-manifest.json 路径（runtime 写；worker 只读）。
    pub manifest: PathBuf,
    /// 构建产物（相对 workspace 的 path + sha256 + size；必须含 request.json 与 build.log）。
    pub artifacts: Vec<Artifact>,
    /// true 表示首次运行会编译（triton）。
    pub deferred_compilation: bool,
}

/// 一个软件栈：源码 + install 进，程序契约与构建证据出。
///
/// 它不拥有机器：方法拿 `&dyn CommandHost` + `Deadline`，而不是 worker/board 类型。
pub trait RuntimeProvider: Send + Sync {
    /// 稳定 id。`&str` 而不是 `&'static str`：一个 crate 可以按配置服务两个 id。
    fn id(&self) -> &str;

    fn version(&self) -> &str;

    /// `&[..]` 同理：由配置切换方言的栈不能返回 `'static` 切片。
    fn source_kinds(&self) -> &[SourceKind];

    /// 入口 ABI（`c` / `python` / …），写进 `RuntimeDecl.entry.abi`。
    fn entry_abi(&self) -> &'static str;

    /// 机器要求（默认空；不满足时 probe 报 not-ready）。
    fn requirements(&self) -> &[Requirement] {
        &[]
    }

    /// 准入检查：不支持就是 `RuntimeFailure { kind: Reject, ... }`（禁裸 anyhow）。
    fn accepts(&self, request: &JobRequest) -> Result<(), RuntimeFailure>;

    /// 工具链自检（禁止执行候选；预算 ≤20s）。
    ///
    /// `install` 由 engine 经 `discover_installs` 发现后传入：`None` 表示当前部署未发现该
    /// runtime 的 `env.json`，provider 应返回自定义的不可用声明
    /// `Ok(Probe { runtime: unavailable_decl, details })`（`runtime.ready == false`），
    /// 避免在 provider 内部重复扫描 `envs_root` 或丢失自定义 `unavailable_decl()`（D-04）。
    /// env 缺失 / 工具链不可用是可预期状态：返回
    /// `Ok(Probe { runtime.ready: false, details.reason })`，`Err` 只给内部错误（INTERFACES §7.3）。
    fn probe(
        &self,
        host: &dyn CommandHost,
        dir: &Path,
        install: Option<&Install>,
        deadline: Deadline,
    ) -> Result<Probe, RuntimeFailure>;

    /// 构建：产出 program.json + compile-manifest.json + artifacts（禁止执行候选/测量）。
    ///
    /// build 预算 = `min(job.timeout, 300s)`，由 engine 折算成 `deadline` 传入。
    fn build(
        &self,
        request: &JobRequest,
        host: &dyn CommandHost,
        dir: &Path,
        install: &Install,
        deadline: Deadline,
    ) -> Result<Build, RuntimeFailure>;

    /// probe 失败时仍然声明的身份：有 id / version / source_kinds，ready=false。
    ///
    /// 契约 1.5.0：`RuntimeDecl.default` 字段已删除（没有默认 runtime）。
    fn unavailable(&self) -> RuntimeDecl {
        RuntimeDecl {
            dtypes: Vec::new(),
            entry: RuntimeDeclEntry {
                abi: self.entry_abi().into(),
                symbol: "candidate".into(),
            },
            evidence: None,
            id: self.id().into(),
            isolation: None,
            kinds: None,
            limits: None,
            ops: Vec::new(),
            ready: false,
            source_kinds: self.source_kinds().to_vec(),
            timing_profile: None,
            toolchain: None,
            version: self.version().into(),
        }
    }
}
