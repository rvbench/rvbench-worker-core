//! program.json（normative，FINAL §5.3）的 **worker 侧独立镜像**与校验。
//!
//! 本模块不 import `rvbench-runtime-core`（INTERFACES §0 用户拍板）：worker 自带一份
//! 结构 + 校验器，用 `runtime-core/protocol/conformance/` 的 fixtures 对齐（R03 逐字节
//! 复制到 `crates/runtime-interface/tests/fixtures/conformance/`）。
//!
//! worker 组装命令的规则（FINAL §5.3，冻结）：
//!
//! `text
//! argv = [program] + argv_prefix
//!      + [op, kind, warmup, repetitions, seed, shape_csv, dtype]
//! `
//!
//! worker 只拼这 7 个位置参数；threads 走 `RVBENCH_THREADS`，backend 走 `RVBENCH_BACKEND`。
//! 失败分类映射（FINAL §5.3 worker 校验表）：协议/字段不一致 -> `protocol-mismatch`；
//! 越界/静态检查 -> `static-check-failed`；能力不支持 -> `reject`。

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use rvbench_worker_contract::JobKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::provider::InstallKind;
use crate::result::InvocationKey;

/// 协议版本（wire 上必须精确匹配；FINAL §2.1）。
pub const PROTOCOL: &str = "rvbench-runtime/0.1.0-alpha";

/// result JSON 的 schema 名（FINAL §5.3 result.schema）。
pub const RESULT_SCHEMA: &str = "rvbench-run-result/0.1.0-alpha";

/// argv 的 7 个位置参数顺序（FINAL §5.3；worker 与 harness 必须一致）。
pub const ARGV_ORDER: [&str; 7] = [
    "op",
    "kind",
    "warmup",
    "repetitions",
    "seed",
    "shape_csv",
    "dtype",
];

/// stdout 上限：256 KiB（FINAL §5.8 / §9.2）。
pub const MAX_STDOUT: usize = 262_144;
/// stderr 上限：256 KiB（与 stdout 对称）。
pub const MAX_STDERR: usize = 262_144;
/// 单作业线程上限（FINAL §8.3）。
pub const MAX_THREADS: u8 = 8;
/// 线程下限。
pub const MIN_THREADS: u8 = 1;
/// program.json.env 最多 32 项（FINAL §5.3）。
pub const MAX_ENV_ITEMS: usize = 32;
/// program.json.env 单个 value 上限 4 KiB（FINAL §5.3）。
pub const MAX_ENV_VALUE_BYTES: usize = 4096;
/// argv_prefix 单项上限 4 KiB（FINAL §5.3）。
pub const MAX_ARGV_PREFIX_ITEM_BYTES: usize = 4096;
/// argv_prefix 总长上限 32 KiB（FINAL §5.3）。
pub const MAX_ARGV_PREFIX_TOTAL_BYTES: usize = 32 * 1024;
/// entry 符号名最大长度。
pub const MAX_ENTRY_LEN: usize = 64;
/// 唯一允许的计时时钟（FINAL §5.4 / §5.7）。
pub const CLOCK_MONOTONIC: &str = "CLOCK_MONOTONIC";
/// 不允许被 runtime env 覆盖的环境变量（FINAL §5.3）。
pub const FORBIDDEN_ENV_KEYS: [&str; 5] = [
    "PATH",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "LD_DEBUG",
];
/// worker 注入的保留前缀（runtime 禁止自行设置）。
pub const RESERVED_ENV_PREFIX: &str = "RVBENCH_";

/// program.json.runtime：id + version（与 Describe/激活版本一致）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRef {
    /// runtime id（llvm / triton / spine）。
    pub id: String,
    /// 三段式 runtime 实现版本。
    pub version: String,
}

/// program.json.result：程序 stdout 契约。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultContract {
    /// 必须是 true：stdout 最后一个非空行是 JSON 对象（FINAL §5.8）。
    pub last_line_json: bool,
    /// result 对象的 schema 名，必须等于 [`RESULT_SCHEMA`]。
    pub schema: String,
}

/// program.json.exit：成功退出码契约。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExitContract {
    /// 成功退出码，必须为 0（FINAL §5.3）。
    pub success: i32,
}

/// program.json.limits：stdout/stderr 上限（默认 256 KiB）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputLimits {
    /// stdout 上限字节数（1..=262144）。
    pub stdout_bytes: usize,
    /// stderr 上限字节数（1..=262144）。
    pub stderr_bytes: usize,
}

impl Default for OutputLimits {
    fn default() -> Self {
        Self {
            stdout_bytes: MAX_STDOUT,
            stderr_bytes: MAX_STDERR,
        }
    }
}

/// program.json 正本（FINAL §5.3；worker 侧独立镜像）。
///
/// `deny_unknown_fields` 是"额外 argv 禁止"的机械保证：runtime 不能塞一个 worker 不认识
/// 的字段（例如 `args`）来偷偷追加参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramJson {
    /// 协议版本，精确匹配。
    pub protocol: String,
    /// runtime id + version。
    pub runtime: RuntimeRef,
    /// env.json 派生的 install（与 env.json 一致）。
    pub install: InstallMirror,
    /// 作业目录（绝对路径 = 作业根）。
    pub workspace: PathBuf,
    /// 可运行程序的绝对路径（llvm 在 workspace 内；python/sdk 在 install.root 内）。
    pub program: PathBuf,
    /// 程序参数前缀（可空；相对路径以 cwd 为基准；禁止 NUL/../）。
    pub argv_prefix: Vec<String>,
    /// 工作目录（绝对路径 = workspace）。
    pub cwd: PathBuf,
    /// runtime 附加环境变量（≤32 项；禁止改 PATH/LD_*）。
    pub env: BTreeMap<String, String>,
    /// 入口符号（llvm 链接期验证）。
    pub entry: String,
    /// 实际 backend（部署配置的 runtime 命名空间；sdk 的 SPERT_BACKEND）。
    pub backend: String,
    /// runtime 声明的默认线程数 1–8。
    pub threads: u8,
    /// worker 用部署配置覆盖后的线程数 1–8。
    pub requested_threads: u8,
    /// true 表示首次运行会编译（triton）。
    pub deferred_compilation: bool,
    /// 支持的 run kind 非空子集。
    pub kinds: Vec<JobKind>,
    /// stdout 契约。
    pub result: ResultContract,
    /// 退出码契约。
    pub exit: ExitContract,
    /// 输出上限。
    pub limits: OutputLimits,
}

/// program.json.install 的镜像形状（与 [`crate::provider::Install`] 逐字段相同）。
///
/// 单独定义是为了让 `ProgramJson` 的 serde 形状固定（provider 的 Install 复用同一组字段，
/// worker 在比较前做一次显式转换）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallMirror {
    /// env_id。
    pub id: String,
    /// toolchain / python / sdk。
    pub kind: InstallKind,
    /// env root（绝对路径）。
    pub root: PathBuf,
    /// 相对 root 的程序路径。
    pub program_path: String,
    /// env digest（`sha256:<64hex>`）。
    pub digest: String,
    /// env.json 字节的 sha256（裸 hex）。
    pub env_json_sha256: String,
    /// sdk ABI 主版本（仅 kind=sdk）。
    pub sdk_abi: Option<u32>,
}

impl From<&crate::provider::Install> for InstallMirror {
    fn from(install: &crate::provider::Install) -> Self {
        Self {
            id: install.id.clone(),
            kind: install.kind,
            root: install.root.clone(),
            program_path: install.program_path.clone(),
            digest: install.digest.clone(),
            env_json_sha256: install.env_json_sha256.clone(),
            sdk_abi: install.sdk_abi,
        }
    }
}

impl InstallMirror {
    /// 转成 provider 侧的 Install（install 比较/派生用）。
    pub fn to_install(&self) -> crate::provider::Install {
        crate::provider::Install {
            id: self.id.clone(),
            kind: self.kind,
            root: self.root.clone(),
            program_path: self.program_path.clone(),
            digest: self.digest.clone(),
            env_json_sha256: self.env_json_sha256.clone(),
            sdk_abi: self.sdk_abi,
        }
    }
}

/// worker 的 program.json 校验上下文（engine 从部署配置 + env.json + RuntimeDecl 填）。
#[derive(Debug, Clone)]
pub struct WorkerProgramContext {
    /// 作业目录（绝对路径；workspace/cwd 必须等于它）。
    pub workspace: PathBuf,
    /// worker 为本次 runtime 装载的 env.json 派生 install。
    pub install: crate::provider::Install,
    /// 本次选中的 runtime id。
    pub runtime_id: String,
    /// 本次激活的 runtime 版本。
    pub runtime_version: String,
    /// 部署配置的 runtime backend 命名空间（如 spacemit-k3）；program.backend 必须等于它。
    pub provider_backend: String,
    /// provider 声明的 backend 集合（RuntimeDecl.toolchain.backend；为空时用 provider_backend）。
    pub provider_backends: Vec<String>,
    /// provider 声明的 runtime kinds（program.kinds 必须是子集）。
    pub provider_kinds: Vec<JobKind>,
    /// provider 的有效状态（stable / dev；qemu 只允许 dev）。
    pub provider_status: String,
    /// 部署配置的 effective requested_threads（program.requested_threads 必须等于它）。
    pub requested_threads: u8,
    /// provider 声明的 max_threads（program.threads 不得超过）。
    pub max_threads: u8,
    /// provider 声明的 deferred_compilation（program 必须一致）。
    pub deferred_compilation: bool,
}

/// worker 侧契约违约：固定失败分类 + 检查点 + 结构化细节。
///
/// `failure_kind` 是 wire 字符串（FINAL §6.5 的 7 类之一；result 违约按 §5.7 用
/// `measurement-invalid`）。engine 直接把它写进 `details.failure`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgramViolation {
    /// 失败分类（wire 字符串）。
    pub failure_kind: &'static str,
    /// 检查点标识（docs/protocol.md 的错误码映射表）。
    pub check: String,
    /// 结构化细节。
    pub detail: Value,
}

impl ProgramViolation {
    /// 构造。
    pub fn new(failure_kind: &'static str, check: impl Into<String>, detail: Value) -> Self {
        Self {
            failure_kind,
            check: check.into(),
            detail,
        }
    }

    /// `details.failure` 形状：`{"kind": ..., "check": ..., ...detail}`。
    pub fn failure_json(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert(
            "kind".to_string(),
            Value::String(self.failure_kind.to_string()),
        );
        out.insert("check".to_string(), Value::String(self.check.clone()));
        if let Value::Object(map) = &self.detail {
            for (key, value) in map {
                if key != "kind" && key != "check" {
                    out.insert(key.clone(), value.clone());
                }
            }
        } else if !self.detail.is_null() {
            out.insert("detail".to_string(), self.detail.clone());
        }
        Value::Object(out)
    }
}

impl std::fmt::Display for ProgramViolation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}: {} ({})",
            self.failure_kind, self.check, self.detail
        )
    }
}

impl std::error::Error for ProgramViolation {}

fn protocol_mismatch(check: impl Into<String>, detail: Value) -> ProgramViolation {
    ProgramViolation::new("protocol-mismatch", check, detail)
}

fn static_check(check: impl Into<String>, detail: Value) -> ProgramViolation {
    ProgramViolation::new("static-check-failed", check, detail)
}

fn reject(check: impl Into<String>, detail: Value) -> ProgramViolation {
    ProgramViolation::new("reject", check, detail)
}

/// 读取并解析 program.json（字段缺失/类型错 -> protocol-mismatch `program-json-parse`）。
pub fn parse_program_json(path: &Path) -> Result<ProgramJson, ProgramViolation> {
    let bytes = std::fs::read(path).map_err(|error| {
        protocol_mismatch(
            "program-json-read",
            serde_json::json!({"path": path, "error": error.to_string()}),
        )
    })?;
    parse_program_json_bytes(&bytes)
}

/// 解析 program.json 字节（不碰文件系统）。
pub fn parse_program_json_bytes(bytes: &[u8]) -> Result<ProgramJson, ProgramViolation> {
    serde_json::from_slice(bytes).map_err(|error| {
        protocol_mismatch(
            "program-json-parse",
            serde_json::json!({"error": error.to_string()}),
        )
    })
}

/// 校验 program.json（FINAL §5.3 worker 校验表；首个失败即返回）。
pub fn validate_program_json(
    program: &ProgramJson,
    context: &WorkerProgramContext,
) -> Result<(), ProgramViolation> {
    // 1) protocol（protocol-mismatch）。
    if program.protocol != PROTOCOL {
        return Err(protocol_mismatch(
            "protocol",
            serde_json::json!({"expected": PROTOCOL, "got": program.protocol}),
        ));
    }
    // 2) runtime id/version 与本次选中的 provider 一致。
    if program.runtime.id != context.runtime_id {
        return Err(protocol_mismatch(
            "runtime-id",
            serde_json::json!({"expected": context.runtime_id, "got": program.runtime.id}),
        ));
    }
    if program.runtime.version != context.runtime_version {
        return Err(protocol_mismatch(
            "runtime-version",
            serde_json::json!({
                "expected": context.runtime_version,
                "got": program.runtime.version,
            }),
        ));
    }
    // 3) install 与 env.json 派生的 install 逐字段一致。
    validate_install(&program.install)?;
    if program.install.to_install() != context.install {
        return Err(protocol_mismatch(
            "install",
            serde_json::json!({
                "expected": context.install,
                "got": program.install,
            }),
        ));
    }
    // 4) workspace / cwd 都等于作业目录（canonicalize 后；禁止 symlink 逃逸）。
    if !program.workspace.is_absolute() {
        return Err(static_check(
            "workspace",
            serde_json::json!({"workspace": program.workspace}),
        ));
    }
    if !same_path(&program.workspace, &context.workspace) {
        return Err(static_check(
            "workspace",
            serde_json::json!({
                "expected": context.workspace,
                "got": program.workspace,
            }),
        ));
    }
    if !program.cwd.is_absolute() {
        return Err(static_check("cwd", serde_json::json!({"cwd": program.cwd})));
    }
    if !same_path(&program.cwd, &context.workspace) {
        return Err(static_check(
            "cwd-workspace",
            serde_json::json!({
                "expected": context.workspace,
                "got": program.cwd,
            }),
        ));
    }
    // 5) program 的 containment（按 install.kind 分流）。
    validate_program_containment(program)?;
    // 6) argv_prefix：无 NUL / 每项 ≤4096 / 总长 ≤32 KiB / 无 ..。
    validate_argv_prefix(&program.argv_prefix)?;
    // 7) env：key 形态 / 禁 PATH/LD_*/RVBENCH_* / ≤32 项 / value ≤4 KiB。
    validate_program_env(&program.env)?;
    // 8) entry 符号名。
    if !is_entry_ident(&program.entry) {
        return Err(static_check(
            "entry",
            serde_json::json!({"entry": program.entry}),
        ));
    }
    // 9) threads / requested_threads。
    if !(MIN_THREADS..=MAX_THREADS).contains(&program.threads) {
        return Err(static_check(
            "threads",
            serde_json::json!({"threads": program.threads}),
        ));
    }
    if !(MIN_THREADS..=MAX_THREADS).contains(&program.requested_threads) {
        return Err(static_check(
            "requested-threads",
            serde_json::json!({"requested_threads": program.requested_threads}),
        ));
    }
    if program.requested_threads != context.requested_threads {
        return Err(static_check(
            "requested-threads-override",
            serde_json::json!({
                "expected": context.requested_threads,
                "got": program.requested_threads,
            }),
        ));
    }
    if context.max_threads > 0 && program.threads > context.max_threads {
        return Err(static_check(
            "threads-declared-max",
            serde_json::json!({
                "threads": program.threads,
                "max_threads": context.max_threads,
            }),
        ));
    }
    // 10) backend：必须是 provider 声明的之一；qemu 只允许 dev（reject）。
    validate_backend(program, context)?;
    // 11) deferred_compilation 与 runtime 声明一致（protocol-mismatch）。
    if program.deferred_compilation != context.deferred_compilation {
        return Err(protocol_mismatch(
            "deferred-compilation",
            serde_json::json!({
                "expected": context.deferred_compilation,
                "got": program.deferred_compilation,
            }),
        ));
    }
    // 12) kinds 非空且是 provider kinds 的子集（reject）。
    if program.kinds.is_empty() {
        return Err(reject(
            "kinds",
            serde_json::json!({
                "value": [],
                "supported": context.provider_kinds.iter().map(JobKind::as_str).collect::<Vec<_>>(),
            }),
        ));
    }
    if let Some(extra) = program
        .kinds
        .iter()
        .find(|kind| !context.provider_kinds.contains(kind))
    {
        return Err(reject(
            "kinds",
            serde_json::json!({
                "value": extra.as_str(),
                "supported": context.provider_kinds.iter().map(JobKind::as_str).collect::<Vec<_>>(),
            }),
        ));
    }
    // 13) result 契约。
    if !program.result.last_line_json {
        return Err(protocol_mismatch(
            "result-last-line-json",
            serde_json::json!({"got": program.result.last_line_json}),
        ));
    }
    if program.result.schema != RESULT_SCHEMA {
        return Err(protocol_mismatch(
            "result-schema",
            serde_json::json!({"expected": RESULT_SCHEMA, "got": program.result.schema}),
        ));
    }
    // 14) exit.success 必须为 0。
    if program.exit.success != 0 {
        return Err(protocol_mismatch(
            "exit",
            serde_json::json!({"got": program.exit.success}),
        ));
    }
    // 15) limits 必须为 1..=256 KiB（超限由 worker 截断，程序禁止假设无限缓冲）。
    if program.limits.stdout_bytes == 0 || program.limits.stdout_bytes > MAX_STDOUT {
        return Err(static_check(
            "limits",
            serde_json::json!({"stdout_bytes": program.limits.stdout_bytes}),
        ));
    }
    if program.limits.stderr_bytes == 0 || program.limits.stderr_bytes > MAX_STDERR {
        return Err(static_check(
            "limits",
            serde_json::json!({"stderr_bytes": program.limits.stderr_bytes}),
        ));
    }
    Ok(())
}

/// install 字段结构校验（与 env.json 派生的 Install 对齐；FINAL §5.3 install 行）。
fn validate_install(install: &InstallMirror) -> Result<(), ProgramViolation> {
    if install.id.is_empty() || install.id.matches('#').count() != 1 {
        return Err(protocol_mismatch(
            "install-id",
            serde_json::json!({"id": install.id}),
        ));
    }
    if !install.root.is_absolute() {
        return Err(protocol_mismatch(
            "install-root",
            serde_json::json!({"root": install.root}),
        ));
    }
    if !is_safe_relative_path(&install.program_path) {
        return Err(protocol_mismatch(
            "install-program-path",
            serde_json::json!({"program_path": install.program_path}),
        ));
    }
    if !is_sha256_prefixed(&install.digest) {
        return Err(protocol_mismatch(
            "install-digest",
            serde_json::json!({"digest": install.digest}),
        ));
    }
    if !is_sha256_hex(&install.env_json_sha256) {
        return Err(protocol_mismatch(
            "install-env-json-sha256",
            serde_json::json!({"env_json_sha256": install.env_json_sha256}),
        ));
    }
    match (install.kind, install.sdk_abi) {
        (InstallKind::Sdk, Some(abi)) if abi >= 1 => Ok(()),
        (InstallKind::Sdk, other) => Err(protocol_mismatch(
            "sdk-abi",
            serde_json::json!({"sdk_abi": other}),
        )),
        (_, Some(abi)) => Err(protocol_mismatch(
            "sdk-abi",
            serde_json::json!({"sdk_abi": abi}),
        )),
        (_, None) => Ok(()),
    }
}

fn validate_program_containment(program: &ProgramJson) -> Result<(), ProgramViolation> {
    if !program.program.is_absolute() {
        return Err(static_check(
            "program-absolute",
            serde_json::json!({"program": program.program}),
        ));
    }
    let inside = match program.install.kind {
        InstallKind::Toolchain => contains(&program.workspace, &program.program),
        InstallKind::Python => contains(&program.install.root, &program.program),
        InstallKind::Sdk => {
            let root = canonical_or_lexical(&program.install.root);
            let resolved = canonical_or_lexical(&program.program);
            match resolved.strip_prefix(&root) {
                Ok(relative) => matches!(
                    relative.components().next(),
                    Some(Component::Normal(first)) if first == "bin" || first == "libexec"
                ),
                Err(_) => false,
            }
        }
    };
    if !inside {
        let rule = match program.install.kind {
            InstallKind::Toolchain => "toolchain program must live inside workspace",
            InstallKind::Python => "python program realpath must live inside install.root",
            InstallKind::Sdk => "sdk program must live under install.root/bin or libexec",
        };
        return Err(static_check(
            "program-containment",
            serde_json::json!({
                "rule": rule,
                "program": program.program,
                "workspace": program.workspace,
                "install_root": program.install.root,
            }),
        ));
    }
    Ok(())
}

/// argv_prefix 校验（FINAL §5.3：无 NUL、每项 ≤4096、总长 ≤32 KiB、无 ..）。
pub fn validate_argv_prefix(prefix: &[String]) -> Result<(), ProgramViolation> {
    let mut total = 0usize;
    for item in prefix {
        if item.contains('\0') {
            return Err(static_check(
                "argv-prefix",
                serde_json::json!({"rule": "NUL", "item": item}),
            ));
        }
        if item.is_empty() {
            return Err(static_check(
                "argv-prefix",
                serde_json::json!({"rule": "empty-item"}),
            ));
        }
        if item.len() > MAX_ARGV_PREFIX_ITEM_BYTES {
            return Err(static_check(
                "argv-prefix",
                serde_json::json!({"rule": "item-too-long", "len": item.len()}),
            ));
        }
        if Path::new(item)
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(static_check(
                "argv-prefix",
                serde_json::json!({"rule": "parent-dir", "item": item}),
            ));
        }
        total = total.saturating_add(item.len());
    }
    if total > MAX_ARGV_PREFIX_TOTAL_BYTES {
        return Err(static_check(
            "argv-prefix",
            serde_json::json!({"rule": "total-too-long", "total": total}),
        ));
    }
    Ok(())
}

/// program.env 校验（FINAL §5.3：key 形态、禁 PATH/LD_*、≤32 项、value ≤4 KiB）。
pub fn validate_program_env(env: &BTreeMap<String, String>) -> Result<(), ProgramViolation> {
    if env.len() > MAX_ENV_ITEMS {
        return Err(static_check(
            "env-items",
            serde_json::json!({"len": env.len()}),
        ));
    }
    for (key, value) in env {
        if !is_env_key(key) {
            return Err(static_check("env-key", serde_json::json!({"key": key})));
        }
        if FORBIDDEN_ENV_KEYS.contains(&key.as_str()) {
            return Err(static_check("env-path", serde_json::json!({"key": key})));
        }
        if key.starts_with(RESERVED_ENV_PREFIX) {
            return Err(static_check(
                "env-reserved",
                serde_json::json!({"key": key}),
            ));
        }
        if value.len() > MAX_ENV_VALUE_BYTES {
            return Err(static_check(
                "env-value",
                serde_json::json!({"key": key, "len": value.len()}),
            ));
        }
        const CREDENTIAL_HINTS: [&str; 8] = [
            "TOKEN",
            "SECRET",
            "PASSWORD",
            "PASSWD",
            "CREDENTIAL",
            "API_KEY",
            "PRIVATE_KEY",
            "ACCESS_KEY",
        ];
        if CREDENTIAL_HINTS.iter().any(|hint| key.contains(hint)) {
            return Err(static_check(
                "env-credentials",
                serde_json::json!({"key": key}),
            ));
        }
    }
    Ok(())
}

/// backend 校验（FINAL §5.3：属于 provider 声明；qemu 只能 dev；失败 kind=reject）。
pub fn validate_backend(
    program: &ProgramJson,
    context: &WorkerProgramContext,
) -> Result<(), ProgramViolation> {
    let allowed: Vec<&str> = if context.provider_backends.is_empty() {
        vec![context.provider_backend.as_str()]
    } else {
        context
            .provider_backends
            .iter()
            .map(String::as_str)
            .collect()
    };
    if !allowed.iter().any(|backend| *backend == program.backend) {
        return Err(reject(
            "backend",
            serde_json::json!({"value": program.backend, "supported": allowed}),
        ));
    }
    if program.backend == "generic-qemu" && context.provider_status != "dev" {
        return Err(reject(
            "backend-qemu-dev",
            serde_json::json!({
                "value": program.backend,
                "status": context.provider_status,
                "supported": ["dev"],
            }),
        ));
    }
    Ok(())
}

/// 组装 argv：[program] + argv_prefix + [op, kind, warmup, repetitions, seed, shape_csv, dtype]。
///
/// 7 个位置参数全部来自 request.json / worker 决策；除这 7 个外禁止追加（FINAL §5.3）。
pub fn argv_for(
    program: &ProgramJson,
    key: &InvocationKey,
) -> Result<Vec<String>, ProgramViolation> {
    validate_invocation(key)?;
    let mut argv = Vec::with_capacity(1 + program.argv_prefix.len() + ARGV_ORDER.len());
    argv.push(program.program.to_string_lossy().into_owned());
    argv.extend(program.argv_prefix.iter().cloned());
    argv.push(key.op.clone());
    argv.push(key.kind.as_str().to_string());
    argv.push(key.warmup.to_string());
    argv.push(key.repetitions.to_string());
    argv.push(key.seed.to_string());
    argv.push(shape_csv(&key.shape));
    argv.push(key.dtype.clone());
    Ok(argv)
}

/// shape -> shape_csv（以 `,` 连接；FINAL §5.3）。
pub fn shape_csv(shape: &[i64]) -> String {
    shape
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn validate_invocation(key: &InvocationKey) -> Result<(), ProgramViolation> {
    if key.op.is_empty() || key.op.len() > 48 {
        return Err(static_check(
            "invocation-op",
            serde_json::json!({"op": key.op}),
        ));
    }
    if key.shape.is_empty() || key.shape.len() > 6 {
        return Err(static_check(
            "invocation-shape",
            serde_json::json!({"shape": key.shape}),
        ));
    }
    if key.shape.iter().any(|dim| *dim < 1) {
        return Err(static_check(
            "invocation-shape",
            serde_json::json!({"shape": key.shape}),
        ));
    }
    if key.warmup > 1000 || key.repetitions == 0 || key.repetitions > 1000 {
        return Err(static_check(
            "invocation-counts",
            serde_json::json!({
                "warmup": key.warmup,
                "repetitions": key.repetitions,
            }),
        ));
    }
    if key.dtype != "float32" && key.dtype != "float16" {
        return Err(static_check(
            "invocation-dtype",
            serde_json::json!({"dtype": key.dtype}),
        ));
    }
    if !(MIN_THREADS..=MAX_THREADS).contains(&key.requested_threads) {
        return Err(static_check(
            "invocation-requested-threads",
            serde_json::json!({"requested_threads": key.requested_threads}),
        ));
    }
    Ok(())
}

/// 派生 replay.sh：自包含执行脚本（绝对路径 + 7 位 argv + env），仅供人工重放。
///
/// worker 写它、**不读它执行**（FINAL §5.1）。脚本内容确定性：同一 program.json + argv
/// 生成同一份字节。
pub fn replay_script(program: &ProgramJson, argv: &[String]) -> String {
    let mut script = String::new();
    script.push_str("#!/bin/sh\n");
    script.push_str(
        "# rvbench replay: generated from program.json by the worker; for manual replay only.\n",
    );
    script.push_str(&format!(
        "# runtime {}@{}; backend {}; threads {}\n",
        program.runtime.id, program.runtime.version, program.backend, program.requested_threads
    ));
    script.push_str(&format!(
        "cd {}\n",
        shell_quote(&program.cwd.to_string_lossy())
    ));
    // 板级 env 不在 program.json 里；worker 注入的 RVBENCH_* 写进来便于复现。
    for (key, value) in &program.env {
        script.push_str(&format!("export {}={}\n", key, shell_quote(value)));
    }
    script.push_str(&format!(
        "export RVBENCH_THREADS={}\n",
        program.requested_threads
    ));
    script.push_str(&format!(
        "export RVBENCH_BACKEND={}\n",
        shell_quote(&program.backend)
    ));
    script.push_str("exec");
    for argument in argv {
        script.push(' ');
        script.push_str(&shell_quote(argument));
    }
    script.push('\n');
    script
}

/// POSIX shell 单引号转义（`'` -> `'\\''`）。
fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('\'');
    for character in value.chars() {
        if character == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(character);
        }
    }
    quoted.push('\'');
    quoted
}

// ---------------------------------------------------------------------------
// 小的路径 / 字符串工具（worker 侧独立实现，不 import runtime-core）
// ---------------------------------------------------------------------------

/// 判断是否为 syscall 可见的 64 位小写 hex。
pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// 判断是否为 `sha256:<64hex>`。
pub fn is_sha256_prefixed(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(is_sha256_hex)
}

/// 判断是否为小写 hex（非空）。
pub fn is_lower_hex(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// entry 符号名规则 `^[A-Za-z_][A-Za-z0-9_]{0,63}$`（FINAL §5.2）。
pub fn is_entry_ident(value: &str) -> bool {
    let length = value.len();
    if length == 0 || length > MAX_ENTRY_LEN {
        return false;
    }
    let mut bytes = value.bytes();
    match bytes.next() {
        Some(byte) if byte.is_ascii_alphabetic() || byte == b'_' => {}
        _ => return false,
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// program.json.env 键名规则 `^[A-Z_][A-Z0-9_]*$`（FINAL §5.3）。
pub fn is_env_key(value: &str) -> bool {
    let mut bytes = value.bytes();
    match bytes.next() {
        Some(byte) if byte.is_ascii_uppercase() || byte == b'_' => {}
        _ => return false,
    }
    bytes.all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

/// runtime id 规则 `^[a-z][a-z0-9-]*$`。
pub fn is_runtime_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    match bytes.next() {
        Some(byte) if byte.is_ascii_lowercase() => {}
        _ => return false,
    }
    bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// runtime 版本三段式 `^[0-9]+\.[0-9]+\.[0-9]+$`（FINAL §2.1）。
pub fn is_version_triplet(value: &str) -> bool {
    let mut parts = value.split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [major, minor, patch]
        .into_iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// 安全相对路径（artifact / digest_files / argv_prefix 相对项）：非空、非绝对、无 NUL、
/// 无 `.`/`..` 分量、无连续/尾随 `/`。
pub fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_ARGV_PREFIX_TOTAL_BYTES {
        return false;
    }
    if path.contains('\0') || path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    if path.as_bytes().get(1) == Some(&b':') {
        return false;
    }
    path.split('/')
        .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\\'))
}

/// 词法归一 `.` / `..`（不触碰文件系统）。
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR.to_string()),
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                None => out.push(".."),
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                Some(_) => {
                    out.pop();
                }
            },
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

/// 已存在则 canonicalize；否则「最深的已存在祖先 canonicalize + 其余分量词法归一」。
pub fn canonical_or_lexical(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let normalized = normalize_lexical(path);
    let mut ancestor = normalized.as_path();
    let mut suffix: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(ancestor) {
            let mut out = canonical;
            for part in suffix.iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(parent) = ancestor.parent() else {
            return normalized;
        };
        if let Some(name) = ancestor.file_name() {
            suffix.push(name);
        }
        if parent == ancestor {
            return normalized;
        }
        ancestor = parent;
    }
}

/// `parent` 是否包含 `child`（canonicalize 后前缀比较；解 symlink 逃逸）。
pub fn contains(parent: &Path, child: &Path) -> bool {
    let parent = canonical_or_lexical(parent);
    let child = canonical_or_lexical(child);
    child.starts_with(&parent)
}

/// 两个路径是否指向同一位置（canonicalize 后相等）。
pub fn same_path(a: &Path, b: &Path) -> bool {
    canonical_or_lexical(a) == canonical_or_lexical(b)
}
