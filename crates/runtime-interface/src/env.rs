//! env.json 装载与 discover_installs 的 worker 侧实现（FINAL §5.5；INTERFACES §4.2）。
//!
//! 启动期只做**快检**（结构校验 + env.json 字节 hash），不重算大文件 digest（FINAL §6.2：
//! "禁止在 probe 里重算大文件 digest"）。完整 digest 校验由安装器 / runtime-core 的 xtask
//! 负责；worker 侧保留 [`validate_env_digest`] 供单测与对齐 conformance fixtures 使用。
//!
//! 目录约定：`envs_root/<env_dir>/env.json`（env_dir 名任意）；[`discover_installs`]
//! 递归最多两层收集，每个 runtime id 取**唯一** `default=true` 的 env.json。
//! 缺失 env.json / 目录不存在属可迁移状态：返回空映射（engine 把该 runtime 标 not-ready，
//! alpha 不崩溃；0.1.0 起启动失败）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::program::{
    canonical_or_lexical, is_safe_relative_path, is_sha256_hex, is_sha256_prefixed,
};
use crate::provider::{Install, InstallKind};

/// env.json 的 schema 标识（FINAL §5.5）。
pub const ENV_SCHEMA: &str = "rvbench-env/0.1";
/// env digest 算法标识（FINAL §5.5，固定）。
pub const DIGEST_ALGORITHM: &str = "sha256-path-nul";
/// discover_installs 的递归深度上限（envs_root 下最多两层目录）。
const MAX_SCAN_DEPTH: usize = 3;

/// env.json 装载/校验错误（worker 侧；失败即"该 runtime not-ready"或部署错误）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvError {
    /// 检查点标识（env-json-read / env-json-parse / env-default / env-digest…）。
    pub check: String,
    /// 人类可读诊断。
    pub message: String,
    /// 结构化细节。
    pub detail: Value,
}

impl EnvError {
    /// 构造。
    pub fn new(check: impl Into<String>, message: impl Into<String>, detail: Value) -> Self {
        Self {
            check: check.into(),
            message: message.into(),
            detail,
        }
    }
}

impl std::fmt::Display for EnvError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.check, self.message)
    }
}

impl std::error::Error for EnvError {}

/// env 来源（FINAL §5.5：git / tarball / distro / local）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum EnvSource {
    /// 从 git 仓库安装。
    Git {
        /// 仓库 URL。
        url: String,
        /// 40 位 commit。
        commit: String,
    },
    /// 从 tarball 安装。
    Tarball {
        /// 下载 URL。
        url: String,
        /// tarball 的 sha256（裸 64 位 hex）。
        sha256: String,
    },
    /// 发行版包。
    Distro {
        /// 包名 + 版本。
        package: String,
    },
    /// 本地路径（只允许开发机）。
    Local {
        /// 本地路径。
        path: String,
    },
}

/// env.json 正本（FINAL §5.5；worker 只读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvManifest {
    /// 清单自身版本（= [`ENV_SCHEMA`]）。
    pub schema: String,
    /// 环境名（env_id 前半段；禁止 `#`；同一 runtime 下唯一）。
    pub name: String,
    /// 所属 runtime id。
    pub runtime: String,
    /// toolchain / python / sdk。
    pub kind: InstallKind,
    /// 同一 runtime id 下恰好一个 true。
    pub default: bool,
    /// env root（绝对路径）。
    pub root: PathBuf,
    /// 相对 root 的程序路径。
    pub program_path: String,
    /// `program --version` 输出（诊断用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_output: Option<String>,
    /// 目标 triple。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_triple: Option<String>,
    /// 内置 march。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin_march: Option<String>,
    /// sdk ABI 主版本（仅 kind=sdk）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdk_abi: Option<u32>,
    /// sdk 的 backend 声明（诊断用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    /// digest 算法标识，必须等于 [`DIGEST_ALGORITHM`]。
    pub digest_algorithm: String,
    /// 身份文件清单（相对 root；不是整目录）。
    pub digest_files: Vec<String>,
    /// 固定算法算出的 digest（`sha256:<64hex>`）。
    pub digest: String,
    /// 外部依赖版本。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
    /// 来源记录。
    pub source: EnvSource,
    /// 注册时间（UTC RFC3339）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_at: Option<String>,
    /// 备注。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// env.json 字节的 sha256（裸 64 位 hex；写进 `Install.env_json_sha256`）。
pub fn env_json_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// env_id = `name#digest_hex[0..8]`（FINAL §5.5）。
pub fn env_id(env: &EnvManifest) -> String {
    let hex = env.digest.strip_prefix("sha256:").unwrap_or(&env.digest);
    let short: String = hex.chars().take(8).collect();
    format!("{}#{}", env.name, short)
}

/// 由 env.json 派生 Install（install 轴 = env_id）。
pub fn install_from_env(env: &EnvManifest, env_json_sha256: String) -> Install {
    Install {
        id: env_id(env),
        kind: env.kind,
        root: env.root.clone(),
        program_path: env.program_path.clone(),
        digest: env.digest.clone(),
        env_json_sha256,
        sdk_abi: env.sdk_abi,
    }
}

/// 解析 env.json 字节（结构校验；不碰文件系统）。
pub fn parse_env_json(bytes: &[u8]) -> Result<EnvManifest, EnvError> {
    let env: EnvManifest = serde_json::from_slice(bytes).map_err(|error| {
        EnvError::new(
            "env-json-parse",
            format!("env.json is not a valid manifest: {error}"),
            serde_json::json!({"error": error.to_string()}),
        )
    })?;
    validate_env_manifest(&env)?;
    Ok(env)
}

/// 校验 env.json 字段形状（FINAL §5.5；不触碰文件系统）。
pub fn validate_env_manifest(env: &EnvManifest) -> Result<(), EnvError> {
    if env.schema != ENV_SCHEMA {
        return Err(EnvError::new(
            "schema",
            "env.json.schema must equal rvbench-env/0.1",
            serde_json::json!({"expected": ENV_SCHEMA, "got": env.schema}),
        ));
    }
    if env.name.is_empty() || env.name.contains('#') || env.name.chars().any(char::is_whitespace) {
        return Err(EnvError::new(
            "name",
            "env.json.name must be non-empty, contain no '#' and no whitespace",
            serde_json::json!({"name": env.name}),
        ));
    }
    if !crate::program::is_runtime_id(&env.runtime) {
        return Err(EnvError::new(
            "runtime",
            "env.json.runtime must be a runtime id",
            serde_json::json!({"runtime": env.runtime}),
        ));
    }
    if !env.root.is_absolute() {
        return Err(EnvError::new(
            "root",
            "env.json.root must be an absolute path",
            serde_json::json!({"root": env.root}),
        ));
    }
    if !is_safe_relative_path(&env.program_path) {
        return Err(EnvError::new(
            "program-path",
            "env.json.program_path must be a safe relative path",
            serde_json::json!({"program_path": env.program_path}),
        ));
    }
    if env.digest_algorithm != DIGEST_ALGORITHM {
        return Err(EnvError::new(
            "digest-algorithm",
            "env.json.digest_algorithm is fixed by the protocol",
            serde_json::json!({"expected": DIGEST_ALGORITHM, "got": env.digest_algorithm}),
        ));
    }
    if env.digest_files.is_empty() {
        return Err(EnvError::new(
            "digest-files",
            "env.json.digest_files must be non-empty",
            Value::Null,
        ));
    }
    let mut seen = BTreeSet::new();
    for relative in &env.digest_files {
        if !is_safe_relative_path(relative) {
            return Err(EnvError::new(
                "digest-files",
                "env.json.digest_files entries must be safe relative paths",
                serde_json::json!({"path": relative}),
            ));
        }
        if !seen.insert(relative) {
            return Err(EnvError::new(
                "digest-files",
                "env.json.digest_files entries must be unique",
                serde_json::json!({"path": relative}),
            ));
        }
    }
    if !is_sha256_prefixed(&env.digest) {
        return Err(EnvError::new(
            "digest",
            "env.json.digest must be sha256:<64 lowercase hex>",
            serde_json::json!({"digest": env.digest}),
        ));
    }
    match (env.kind, env.sdk_abi) {
        (InstallKind::Sdk, Some(abi)) if abi >= 1 => {}
        (InstallKind::Sdk, other) => {
            return Err(EnvError::new(
                "sdk-abi",
                "env.json kind=sdk requires sdk_abi >= 1",
                serde_json::json!({"sdk_abi": other}),
            ));
        }
        (_, Some(abi)) => {
            return Err(EnvError::new(
                "sdk-abi",
                "non-sdk env.json must not carry sdk_abi",
                serde_json::json!({"sdk_abi": abi}),
            ));
        }
        (_, None) => {}
    }
    validate_source(&env.source)?;
    if let Some(registered_at) = &env.registered_at
        && !is_rfc3339_utc(registered_at)
    {
        return Err(EnvError::new(
            "registered-at",
            "env.json.registered_at must be RFC3339 UTC",
            serde_json::json!({"registered_at": registered_at}),
        ));
    }
    Ok(())
}

fn validate_source(source: &EnvSource) -> Result<(), EnvError> {
    match source {
        EnvSource::Git { url, commit } => {
            validate_source_url(url)?;
            if commit.len() != 40 || !crate::program::is_lower_hex(commit) {
                return Err(EnvError::new(
                    "source-commit",
                    "git source commit must be 40 lowercase hex chars",
                    serde_json::json!({"commit": commit}),
                ));
            }
        }
        EnvSource::Tarball { url, sha256 } => {
            validate_source_url(url)?;
            if !is_sha256_hex(sha256) {
                return Err(EnvError::new(
                    "source-sha256",
                    "tarball source sha256 must be 64 lowercase hex chars",
                    serde_json::json!({"sha256": sha256}),
                ));
            }
        }
        EnvSource::Distro { package } => {
            if package.trim().is_empty() {
                return Err(EnvError::new(
                    "source-package",
                    "distro source package must be non-empty",
                    Value::Null,
                ));
            }
        }
        EnvSource::Local { path } => {
            if path.trim().is_empty() {
                return Err(EnvError::new(
                    "source-path",
                    "local source path must be non-empty",
                    Value::Null,
                ));
            }
        }
    }
    Ok(())
}

fn validate_source_url(url: &str) -> Result<(), EnvError> {
    if url.trim().is_empty() || url.contains('\0') || url.chars().any(char::is_whitespace) {
        return Err(EnvError::new(
            "source-url",
            "source url must be non-empty without whitespace",
            serde_json::json!({"url": url}),
        ));
    }
    if let Some((_scheme, rest)) = url.split_once("://") {
        let authority = rest.split('/').next().unwrap_or_default();
        if authority.contains('@') {
            return Err(EnvError::new(
                "source-credentials",
                "source url must not embed credentials",
                serde_json::json!({"url": url}),
            ));
        }
    }
    Ok(())
}

fn is_rfc3339_utc(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 20 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            4 | 7 => {
                if *byte != b'-' {
                    return false;
                }
            }
            10 => {
                if *byte != b'T' {
                    return false;
                }
            }
            13 | 16 => {
                if *byte != b':' {
                    return false;
                }
            }
            19 => {
                if *byte != b'Z' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_digit() {
                    return false;
                }
            }
        }
    }
    true
}

/// 读取 [`env_dir`]/env.json 并派生 Install（快检；不重算文件 digest）。
///
/// 返回 `(原始 JSON Value, Install, env_id)`；engine 把 Install 存进 catalogue，
/// 其余字段用于审计/详情。
pub fn load_env(env_dir: &Path) -> Result<(Value, Install, String), EnvError> {
    let path = env_dir.join("env.json");
    let bytes = std::fs::read(&path).map_err(|error| {
        EnvError::new(
            "env-json-read",
            format!("cannot read env.json: {error}"),
            serde_json::json!({"path": path}),
        )
    })?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        EnvError::new(
            "env-json-parse",
            format!("env.json is not valid JSON: {error}"),
            serde_json::json!({"path": path, "error": error.to_string()}),
        )
    })?;
    let env = parse_env_json(&bytes)?;
    let install = install_from_env(&env, env_json_sha256(&bytes));
    Ok((value, install, env_id(&env)))
}

/// 扫描 envs_root，返回 `runtime id -> Install`（每个 runtime 取唯一 default=true）。
///
/// - envs_root 不存在 / 没有任何 env.json：返回空映射（alpha：该 runtime not-ready，不崩溃）；
/// - 某 runtime 的 env.json 存在但没有 `default=true`：跳过该 runtime（not-ready，
///   FINAL §5.5 alpha 口径）；
/// - 单个 env.json 结构错误 / 同一 runtime 多个 default / 同 runtime name 重复：返回错误
///   （安装器 bug；engine 在 alpha 期把发现失败降级为全部 not-ready，不崩溃）。
pub fn discover_installs(envs_root: &Path) -> Result<BTreeMap<String, Install>, EnvError> {
    let mut manifests: Vec<(PathBuf, EnvManifest)> = Vec::new();
    if envs_root.is_dir() {
        collect_env_manifests(envs_root, 0, &mut manifests)?;
    }
    let mut by_runtime: BTreeMap<String, Vec<(PathBuf, EnvManifest)>> = BTreeMap::new();
    for (path, env) in manifests {
        by_runtime
            .entry(env.runtime.clone())
            .or_default()
            .push((path, env));
    }
    let mut installs = BTreeMap::new();
    for (runtime, group) in by_runtime {
        let mut names = BTreeSet::new();
        for (_, env) in &group {
            if !names.insert(env.name.clone()) {
                return Err(EnvError::new(
                    "env-name-unique",
                    "env.json name must be unique per runtime id",
                    serde_json::json!({"runtime": runtime, "name": env.name}),
                ));
            }
        }
        let defaults: Vec<&(PathBuf, EnvManifest)> =
            group.iter().filter(|(_, env)| env.default).collect();
        // FINAL §5.5：alpha 期「没有 default」= 该 runtime not-ready（不启动失败、不崩溃）。
        // 多个 default 是安装器 bug（集合级不变量），仍按部署错误上报。
        if defaults.is_empty() {
            continue;
        }
        if defaults.len() > 1 {
            return Err(EnvError::new(
                "env-default",
                "exactly one env.json per runtime id must set default=true (found several)",
                serde_json::json!({
                    "runtime": runtime,
                    "defaults": defaults.iter().map(|(_, env)| env.name.clone()).collect::<Vec<_>>(),
                }),
            ));
        }
        let (path, default) = defaults[0];
        // 重新读取字节算 env_json_sha256（快检；≤几 KiB）。
        let bytes = std::fs::read(path).map_err(|error| {
            EnvError::new(
                "env-json-read",
                format!("cannot re-read env.json: {error}"),
                serde_json::json!({"path": path}),
            )
        })?;
        installs.insert(
            runtime.clone(),
            install_from_env(default, env_json_sha256(&bytes)),
        );
    }
    Ok(installs)
}

fn collect_env_manifests(
    dir: &Path,
    depth: usize,
    out: &mut Vec<(PathBuf, EnvManifest)>,
) -> Result<(), EnvError> {
    if depth > MAX_SCAN_DEPTH {
        return Ok(());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_env_manifests(&path, depth + 1, out)?;
        } else if file_type.is_file() && entry.file_name() == "env.json" {
            let bytes = std::fs::read(&path).map_err(|error| {
                EnvError::new(
                    "env-json-read",
                    format!("cannot read env.json: {error}"),
                    serde_json::json!({"path": path}),
                )
            })?;
            let env = parse_env_json(&bytes)?;
            out.push((path, env));
        }
    }
    Ok(())
}

/// 计算 env digest：sha256 over sorted (rel_path, file_sha256)，NUL 分隔（FINAL §5.5）。
///
/// 供 conformance/对齐测试使用；启动期不调用（FINAL §6.2 禁重算大文件 digest）。
pub fn digest_env_files(root: &Path, files: &[String]) -> Result<String, EnvError> {
    if files.is_empty() {
        return Err(EnvError::new(
            "env-digest-files",
            "digest_files must be non-empty",
            Value::Null,
        ));
    }
    let canonical_root = std::fs::canonicalize(root).map_err(|error| {
        EnvError::new(
            "env-root",
            format!("env root is not readable: {error}"),
            serde_json::json!({"root": root}),
        )
    })?;
    let mut sorted: Vec<&String> = files.iter().collect();
    sorted.sort();
    let mut hasher = Sha256::new();
    for relative in sorted {
        if !is_safe_relative_path(relative) {
            return Err(EnvError::new(
                "env-digest-files",
                "digest_files entries must be safe relative paths",
                serde_json::json!({"path": relative}),
            ));
        }
        let resolved = safe_join(&canonical_root, relative)?;
        let bytes = std::fs::read(&resolved).map_err(|error| {
            EnvError::new(
                "env-digest-file-read",
                format!("cannot read digest file: {error}"),
                serde_json::json!({"path": relative}),
            )
        })?;
        hasher.update(relative.as_bytes());
        hasher.update([0u8]);
        hasher.update(env_json_sha256(&bytes).as_bytes());
        hasher.update([0u8]);
    }
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

/// 校验 env.json 声明的 digest 与磁盘上的 digest_files 一致（测试/安装校验用）。
pub fn validate_env_digest(root: &Path, env: &EnvManifest) -> Result<(), EnvError> {
    let computed = digest_env_files(root, &env.digest_files)?;
    if computed != env.digest {
        return Err(EnvError::new(
            "env-digest",
            "env.json digest does not match digest_files under root",
            serde_json::json!({
                "expected": env.digest,
                "got": computed,
                "env_id": env_id(env),
            }),
        ));
    }
    Ok(())
}

fn safe_join(root: &Path, relative: &str) -> Result<PathBuf, EnvError> {
    let canonical_root = std::fs::canonicalize(root).map_err(|error| {
        EnvError::new(
            "env-root",
            format!("env root is not readable: {error}"),
            serde_json::json!({"root": root}),
        )
    })?;
    let candidate = canonical_root.join(relative);
    let canonical = std::fs::canonicalize(&candidate).map_err(|error| {
        EnvError::new(
            "env-digest-file-missing",
            format!("digest_files entry does not exist: {error}"),
            serde_json::json!({"path": relative}),
        )
    })?;
    if !canonical.starts_with(&canonical_root) {
        return Err(EnvError::new(
            "env-digest-containment",
            "digest_files entry escapes the env root (symlink or '..')",
            serde_json::json!({"path": relative}),
        ));
    }
    Ok(canonical)
}

/// 把 [`Value`] 形式的 env.json 转成 [`EnvManifest`]（已解析过 JSON 的调用点用）。
pub fn env_manifest_from_value(value: &Value) -> Result<EnvManifest, EnvError> {
    let env: EnvManifest = serde_json::from_value(value.clone()).map_err(|error| {
        EnvError::new(
            "env-json-parse",
            format!("env.json is not a valid manifest: {error}"),
            serde_json::json!({"error": error.to_string()}),
        )
    })?;
    validate_env_manifest(&env)?;
    Ok(env)
}

// 供 engine 的 not-ready 判定使用：env root 是否存在（只 stat 一次，不读文件内容）。
/// env root 是否可读（目录存在）。probe 用它把"环境目录不在了"报成 not-ready。
pub fn env_root_available(install: &Install) -> bool {
    let root = canonical_or_lexical(&install.root);
    root.is_dir() && {
        let program = root.join(&install.program_path);
        program.exists() || install.kind == InstallKind::Python
    }
}
