//! compile-manifest.json（FINAL §5.4）的 **worker 侧校验**（R04 build 阶段使用）。
//!
//! 校验目标：manifest 必须与本次 build 的真实输入/产物一致，且 profile 只含
//! CLOCK_MONOTONIC 时间（禁止 wall clock、禁止 total_ms < Σphases）。
//! 失败分类：契约/哈希/install 不一致 -> `protocol-mismatch`；artifacts/profile ->
//! `static-check-failed`（FINAL §5.4 / R04 任务口径）。
//!
//! 本模块不 import runtime-core；用 `runtime-core/protocol/conformance/` 的 fixtures 对齐。

use std::collections::BTreeSet;
use std::path::Path;

use rvbench_worker_contract::Artifact;
use serde_json::Value;

use crate::evidence::sha256_hex;
use crate::program::{
    CLOCK_MONOTONIC, InstallMirror, PROTOCOL, ProgramJson, ProgramViolation, RuntimeRef,
    is_safe_relative_path, is_sha256_hex,
};

/// 单文件 artifact 上限 8 MiB（FINAL §5.1 / §5.4）。
pub const ARTIFACT_MAX_BYTES: i64 = 8 * 1024 * 1024;
/// 单作业 artifacts 总量上限 64 MiB（FINAL §5.1）。
pub const ARTIFACTS_MAX_TOTAL_BYTES: i64 = 64 * 1024 * 1024;
/// 允许出现在 profile.phases[].name 的固定阶段名（FINAL §5.4）。
pub const PROFILE_PHASES: [&str; 7] = [
    "resolve-env",
    "write-sources",
    "compile",
    "link",
    "launcher-gen",
    "py-compile",
    "static-check",
];

fn protocol_mismatch(check: impl Into<String>, detail: Value) -> ProgramViolation {
    ProgramViolation::new("protocol-mismatch", check, detail)
}

fn static_check(check: impl Into<String>, detail: Value) -> ProgramViolation {
    ProgramViolation::new("static-check-failed", check, detail)
}

/// FINAL §5.4 的保留字段命名禁令：profile / 构建耗时不得命名为 samples / samples_ms /
/// timing / elapsed（测量与剖析是两件事）。runtime-core parse_manifest 同样在解析期拒绝。
const RESERVED_PROFILE_KEYS: [&str; 4] = ["samples", "samples_ms", "timing", "elapsed"];

/// 检查 manifest 顶层与 profile 对象里是否出现保留键（FINAL §5.4）。
fn check_reserved_profile_keys(value: &Value) -> Result<(), ProgramViolation> {
    let inspect = |object: &serde_json::Map<String, Value>, location: &str| {
        for key in RESERVED_PROFILE_KEYS {
            if object.contains_key(key) {
                return Err(static_check(
                    "manifest-reserved-key",
                    serde_json::json!({
                        "where": location,
                        "key": key,
                        "rule": "profile/build timing must not be named samples/samples_ms/timing/elapsed (FINAL §5.4)",
                    }),
                ));
            }
        }
        Ok(())
    };
    if let Some(object) = value.as_object() {
        inspect(object, "manifest")?;
        if let Some(profile) = object.get("profile").and_then(Value::as_object) {
            inspect(profile, "profile")?;
        }
    }
    Ok(())
}

/// manifest 的 bytes 解析（要求 JSON 对象；拒绝 FINAL §5.4 的保留字段名）。
pub fn parse_manifest(bytes: &[u8]) -> Result<Value, ProgramViolation> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| {
        protocol_mismatch(
            "manifest-json-parse",
            serde_json::json!({"error": error.to_string()}),
        )
    })?;
    if !value.is_object() {
        return Err(protocol_mismatch(
            "manifest-json-parse",
            serde_json::json!({"rule": "not-an-object"}),
        ));
    }
    check_reserved_profile_keys(&value)?;
    Ok(value)
}

/// 校验 compile-manifest.json 与本次构建的输入/产物一致（FINAL §5.4 全表）。
///
/// - `workspace`：作业目录（artifacts 的相对根）；
/// - `request`：request.json 的原始字节（校验 request_sha256）；
/// - `program_json_path`：program.json 路径（校验 program_json_sha256）；
/// - `program`：已校验的 program.json（install/runtime/backend/deferred 必须逐字段一致）。
pub fn validate_manifest(
    workspace: &Path,
    manifest: &Value,
    request: &[u8],
    program_json_path: &Path,
    program: &ProgramJson,
) -> Result<(), ProgramViolation> {
    // 0) FINAL §5.4 的保留字段命名禁令（parse_manifest 已查一遍；直接传 Value 的调用也覆盖）。
    check_reserved_profile_keys(manifest)?;
    // 1) protocol / runtime。
    let protocol = manifest
        .get("protocol")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            protocol_mismatch(
                "manifest-protocol",
                serde_json::json!({"rule": "missing-protocol"}),
            )
        })?;
    if protocol != PROTOCOL {
        return Err(protocol_mismatch(
            "manifest-protocol",
            serde_json::json!({"expected": PROTOCOL, "got": protocol}),
        ));
    }
    let runtime: RuntimeRef =
        serde_json::from_value(manifest.get("runtime").cloned().ok_or_else(|| {
            protocol_mismatch(
                "manifest-runtime",
                serde_json::json!({"rule": "missing-runtime"}),
            )
        })?)
        .map_err(|error| {
            protocol_mismatch(
                "manifest-runtime",
                serde_json::json!({"error": error.to_string()}),
            )
        })?;
    if runtime != program.runtime {
        return Err(protocol_mismatch(
            "manifest-runtime",
            serde_json::json!({"expected": program.runtime, "got": runtime}),
        ));
    }
    // 2) install 与 program.json.install 逐字段相同。
    let install: InstallMirror =
        serde_json::from_value(manifest.get("install").cloned().ok_or_else(|| {
            protocol_mismatch(
                "manifest-install",
                serde_json::json!({"rule": "missing-install"}),
            )
        })?)
        .map_err(|error| {
            protocol_mismatch(
                "manifest-install",
                serde_json::json!({"error": error.to_string()}),
            )
        })?;
    if install != program.install {
        return Err(protocol_mismatch(
            "manifest-install",
            serde_json::json!({"expected": program.install, "got": install}),
        ));
    }
    // 3) request_sha256 / program_json_sha256。
    let request_sha256 = required_sha256(manifest, "request_sha256")?;
    let expected_request = sha256_hex(request);
    if request_sha256 != expected_request {
        return Err(protocol_mismatch(
            "request_sha256",
            serde_json::json!({"expected": expected_request, "got": request_sha256}),
        ));
    }
    let program_json_sha256 = required_sha256(manifest, "program_json_sha256")?;
    let program_json_bytes = std::fs::read(program_json_path).map_err(|error| {
        protocol_mismatch(
            "program_json_sha256",
            serde_json::json!({"path": program_json_path, "error": error.to_string()}),
        )
    })?;
    let expected_program_json = sha256_hex(&program_json_bytes);
    if program_json_sha256 != expected_program_json {
        return Err(protocol_mismatch(
            "program_json_sha256",
            serde_json::json!({
                "expected": expected_program_json,
                "got": program_json_sha256,
            }),
        ));
    }
    // 4) sources / harness / toolchain 形状。
    let sources = manifest
        .get("sources")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            protocol_mismatch(
                "manifest-sources",
                serde_json::json!({"rule": "missing-sources"}),
            )
        })?;
    if sources.is_empty() {
        return Err(static_check(
            "manifest-sources",
            serde_json::json!({"rule": "empty-sources"}),
        ));
    }
    for source in sources {
        let path = source.get("path").and_then(Value::as_str).ok_or_else(|| {
            protocol_mismatch(
                "manifest-sources",
                serde_json::json!({"rule": "missing-path"}),
            )
        })?;
        if !is_safe_relative_path(path) {
            return Err(static_check(
                "manifest-sources",
                serde_json::json!({"path": path}),
            ));
        }
        let sha = source
            .get("sha256")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                protocol_mismatch(
                    "manifest-sources",
                    serde_json::json!({"path": path, "rule": "missing-sha256"}),
                )
            })?;
        if !is_sha256_hex(sha) {
            return Err(protocol_mismatch(
                "manifest-sources",
                serde_json::json!({"path": path, "sha256": sha}),
            ));
        }
    }
    let harness_sha256 = manifest
        .get("harness")
        .and_then(|harness| harness.get("sha256"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            protocol_mismatch(
                "manifest-harness",
                serde_json::json!({"rule": "missing-harness-sha256"}),
            )
        })?;
    if !is_sha256_hex(harness_sha256) {
        return Err(protocol_mismatch(
            "manifest-harness",
            serde_json::json!({"sha256": harness_sha256}),
        ));
    }
    let toolchain = manifest.get("toolchain").ok_or_else(|| {
        protocol_mismatch(
            "manifest-toolchain",
            serde_json::json!({"rule": "missing-toolchain"}),
        )
    })?;
    if toolchain.get("program").and_then(Value::as_str).is_none() {
        return Err(protocol_mismatch(
            "manifest-toolchain",
            serde_json::json!({"rule": "missing-program"}),
        ));
    }
    // 6) backend / sdk_abi / deferred_compilation 与 program.json 一致。
    if required_str(manifest, "backend")? != program.backend {
        return Err(protocol_mismatch(
            "manifest-backend",
            serde_json::json!({
                "expected": program.backend,
                "got": required_str(manifest, "backend")?,
            }),
        ));
    }
    let sdk_abi = match manifest.get("sdk_abi") {
        None | Some(Value::Null) => None,
        Some(other) => {
            let parsed = other
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v >= 1);
            match parsed {
                Some(v) => Some(v),
                None => {
                    return Err(protocol_mismatch(
                        "sdk-abi",
                        serde_json::json!({
                            "expected": program.install.sdk_abi,
                            "got": other,
                        }),
                    ));
                }
            }
        }
    };
    if sdk_abi != program.install.sdk_abi {
        return Err(protocol_mismatch(
            "sdk-abi",
            serde_json::json!({
                "expected": program.install.sdk_abi,
                "got": sdk_abi,
            }),
        ));
    }
    let deferred = manifest
        .get("deferred_compilation")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            protocol_mismatch(
                "manifest-deferred",
                serde_json::json!({"rule": "missing-deferred_compilation"}),
            )
        })?;
    if deferred != program.deferred_compilation {
        return Err(protocol_mismatch(
            "manifest-deferred",
            serde_json::json!({
                "expected": program.deferred_compilation,
                "got": deferred,
            }),
        ));
    }
    // 7) profile：clock 必须 CLOCK_MONOTONIC；total_ms >= Σphases。
    validate_profile(manifest)?;
    // 5) artifacts：相对路径 + 单文件/总量上限 + 真实文件（存在/size/sha）+ build.log 必填。
    let artifacts = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            protocol_mismatch(
                "manifest-artifacts",
                serde_json::json!({"rule": "missing-artifacts"}),
            )
        })?;
    let artifacts = verify_artifacts(workspace, artifacts)?;
    if !artifacts
        .iter()
        .any(|artifact| artifact.path == "build.log")
    {
        return Err(static_check(
            "manifest-artifacts",
            serde_json::json!({"rule": "missing-build-log"}),
        ));
    }
    Ok(())
}

/// 校验 profile（clock / total_ms / phases；FINAL §5.4）。
pub fn validate_profile(manifest: &Value) -> Result<(), ProgramViolation> {
    let profile = manifest.get("profile").ok_or_else(|| {
        protocol_mismatch(
            "profile-missing",
            serde_json::json!({"rule": "missing-profile"}),
        )
    })?;
    let clock = profile.get("clock").and_then(Value::as_str).unwrap_or("");
    if clock != CLOCK_MONOTONIC {
        return Err(static_check(
            "profile-clock",
            serde_json::json!({"expected": CLOCK_MONOTONIC, "got": clock}),
        ));
    }
    let total_ms = profile.get("total_ms").and_then(Value::as_f64);
    let Some(total_ms) = total_ms.filter(|value| value.is_finite() && *value >= 0.0) else {
        return Err(static_check(
            "profile-total",
            serde_json::json!({"rule": "invalid-total_ms"}),
        ));
    };
    let mut sum_ms = 0.0f64;
    if let Some(phases) = profile.get("phases").and_then(Value::as_array) {
        for phase in phases {
            let name = phase.get("name").and_then(Value::as_str).unwrap_or("");
            if !PROFILE_PHASES.contains(&name) && !name.starts_with("x-") {
                return Err(static_check(
                    "profile-phase",
                    serde_json::json!({"name": name}),
                ));
            }
            let ms = phase.get("ms").and_then(Value::as_f64);
            let Some(ms) = ms.filter(|value| value.is_finite() && *value >= 0.0) else {
                return Err(static_check(
                    "profile-phase",
                    serde_json::json!({"name": name, "rule": "invalid-ms"}),
                ));
            };
            sum_ms += ms;
        }
    }
    // 允许浮点误差（1e-6 ms 级别）。
    if total_ms + 1e-6 < sum_ms {
        return Err(static_check(
            "profile-total",
            serde_json::json!({
                "total_ms": total_ms,
                "sum_ms": sum_ms,
            }),
        ));
    }
    Ok(())
}

/// 校验 artifacts 数组并核对真实文件：路径相对/无 ..、单文件 ≤8MiB、总量 ≤64MiB、
/// 文件存在且 size/sha256 与 manifest 一致。
pub fn verify_artifacts(
    workspace: &Path,
    artifacts: &[Value],
) -> Result<Vec<Artifact>, ProgramViolation> {
    let mut checked: Vec<Artifact> = Vec::new();
    let mut paths = BTreeSet::new();
    let mut total: i64 = 0;
    // artifact 的相对根必须是真实存在的目录（canonicalize 后做 containment 比较）。
    let workspace_root = std::fs::canonicalize(workspace).map_err(|error| {
        protocol_mismatch(
            "artifact-workspace",
            serde_json::json!({"workspace": workspace, "error": error.to_string()}),
        )
    })?;
    for raw in artifacts {
        let path = raw.get("path").and_then(Value::as_str).ok_or_else(|| {
            protocol_mismatch("artifact-path", serde_json::json!({"rule": "missing-path"}))
        })?;
        if !is_safe_relative_path(path) {
            return Err(static_check(
                "artifact-path",
                serde_json::json!({"path": path}),
            ));
        }
        if !paths.insert(path.to_string()) {
            return Err(static_check(
                "artifact-path",
                serde_json::json!({"path": path, "rule": "duplicate"}),
            ));
        }
        let sha = raw.get("sha256").and_then(Value::as_str).ok_or_else(|| {
            protocol_mismatch(
                "artifact-sha256",
                serde_json::json!({"path": path, "rule": "missing-sha256"}),
            )
        })?;
        if !is_sha256_hex(sha) {
            return Err(protocol_mismatch(
                "artifact-sha256",
                serde_json::json!({"path": path, "sha256": sha}),
            ));
        }
        let size = raw
            .get("size_bytes")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                protocol_mismatch(
                    "artifact-size",
                    serde_json::json!({"path": path, "rule": "missing-size"}),
                )
            })?;
        if !(0..=ARTIFACT_MAX_BYTES).contains(&size) {
            return Err(static_check(
                "artifact-size",
                serde_json::json!({
                    "path": path,
                    "size_bytes": size,
                    "max": ARTIFACT_MAX_BYTES,
                }),
            ));
        }
        total = total.saturating_add(size);
        if total > ARTIFACTS_MAX_TOTAL_BYTES {
            return Err(static_check(
                "artifact-total",
                serde_json::json!({"total_bytes": total, "max": ARTIFACTS_MAX_TOTAL_BYTES}),
            ));
        }
        // artifact containment（FINAL §5.1）：相对路径解析后 canonicalize 必须仍在
        // workspace 前缀内（拒绝 ".." 与 symlink 逃逸）；读取前按真实文件长度检查上限，
        // 避免一个声明成小文件的实际 1 GiB 文件把 worker 读爆（FINAL §9.2）。
        let file = workspace.join(path);
        let canonical = std::fs::canonicalize(&file).map_err(|error| {
            static_check(
                "artifact-missing",
                serde_json::json!({"path": path, "error": error.to_string()}),
            )
        })?;
        if !canonical.starts_with(&workspace_root) {
            return Err(static_check(
                "artifact-containment",
                serde_json::json!({
                    "path": path,
                    "workspace": workspace.display().to_string(),
                    "resolved": canonical.display().to_string(),
                }),
            ));
        }
        let metadata = std::fs::metadata(&canonical).map_err(|error| {
            static_check(
                "artifact-missing",
                serde_json::json!({"path": path, "error": error.to_string()}),
            )
        })?;
        if metadata.len() > ARTIFACT_MAX_BYTES as u64 {
            return Err(static_check(
                "artifact-size",
                serde_json::json!({
                    "path": path,
                    "size_bytes": metadata.len(),
                    "max": ARTIFACT_MAX_BYTES,
                }),
            ));
        }
        let data = std::fs::read(&canonical).map_err(|error| {
            static_check(
                "artifact-missing",
                serde_json::json!({"path": path, "error": error.to_string()}),
            )
        })?;
        if data.len() as i64 != size {
            return Err(static_check(
                "artifact-size",
                serde_json::json!({
                    "path": path,
                    "expected": size,
                    "actual": data.len(),
                }),
            ));
        }
        let actual = sha256_hex(&data);
        if actual != sha {
            return Err(static_check(
                "artifact-sha256",
                serde_json::json!({"path": path, "expected": sha, "actual": actual}),
            ));
        }
        checked.push(Artifact {
            path: path.to_string(),
            sha256: sha.to_string(),
            size_bytes: size,
        });
    }
    Ok(checked)
}

fn required_sha256(manifest: &Value, field: &str) -> Result<String, ProgramViolation> {
    let value = manifest.get(field).and_then(Value::as_str).ok_or_else(|| {
        protocol_mismatch(
            format!("manifest-{field}"),
            serde_json::json!({"rule": "missing"}),
        )
    })?;
    if !is_sha256_hex(value) {
        return Err(protocol_mismatch(
            format!("manifest-{field}"),
            serde_json::json!({field: value}),
        ));
    }
    Ok(value.to_string())
}

fn required_str<'a>(manifest: &'a Value, field: &str) -> Result<&'a str, ProgramViolation> {
    manifest.get(field).and_then(Value::as_str).ok_or_else(|| {
        protocol_mismatch(
            format!("manifest-{field}"),
            serde_json::json!({"rule": "missing"}),
        )
    })
}
