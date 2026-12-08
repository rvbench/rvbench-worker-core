//! result 对象（FINAL §5.7 / §5.8）的 **worker 侧独立镜像**与校验。
//!
//! 程序 stdout 最后一个非空行必须是 JSON 对象；worker 在 smoke/measure 后校验它。
//! 失败分类（lead 冻结补充）：
//! - protocol / runtime / runtime_version 契约字段不符 -> `protocol-mismatch`；
//! - 其余 result 违约（echo、线程、样本、clock…）-> `measurement-invalid`（FINAL §5.7 末段）。
//!
//! 本模块不 import `rvbench-runtime-core`；用 conformance fixtures 对齐。

use std::collections::BTreeMap;

use rvbench_worker_contract::JobKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::program::{
    CLOCK_MONOTONIC, MAX_THREADS, MIN_THREADS, PROTOCOL, ProgramViolation, is_runtime_id,
    is_version_triplet,
};
use crate::provider::InstallKind;

/// 一次 invocation 的完整期望（argv 的 7 个位置参数 + §5.7 回显/范围校验所需字段）。
///
/// 说明（相对 INTERFACES §4.2 的字段清单）：worker 要覆盖 FINAL §5.7 **全表**（runtime /
/// status / backend echo、线程上下界、sdk granted 规则），这些期望值必须随 invocation
/// 一起传入，因此这里补了 7 个字段；argv 的 7 个位置参数仍由前 8 个字段给出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvocationKey {
    /// op 名。
    pub op: String,
    /// 本次 invocation 的 kind（冒烟=func；正式测量=job.kind）。
    pub kind: JobKind,
    /// warmup 次数。
    pub warmup: u32,
    /// repetitions 次数。
    pub repetitions: u32,
    /// seed。
    pub seed: u64,
    /// shape。
    pub shape: Vec<i64>,
    /// dtype wire 字符串（float32 / float16）。
    pub dtype: String,
    /// 部署配置的 effective requested_threads。
    pub requested_threads: u8,
    /// 本次选中的 runtime id（来自 program.json / Describe）。
    pub runtime_id: String,
    /// 本次激活的 runtime 版本。
    pub runtime_version: String,
    /// 期望的 runtime 有效状态（stable / dev）。
    pub status: String,
    /// 期望的 backend（program.json.backend）。
    pub backend: String,
    /// install 类型（sdk 时 requested/granted threads 必填）。
    pub install_kind: InstallKind,
    /// 允许的线程下限。
    pub threads_min: u8,
    /// 允许的线程上限。
    pub threads_max: u8,
}

impl InvocationKey {
    /// 冒烟 invocation：kind=func、warmup=0、repetitions=1（FINAL §7.1：冒烟吸收冷启动）。
    pub fn smoke(&self) -> Self {
        Self {
            kind: JobKind::Func,
            warmup: 0,
            repetitions: 1,
            ..self.clone()
        }
    }
}

/// 校验通过的 result（保留原 JSON 供 evaluation.json "原样写"）。
#[derive(Debug, Clone)]
pub struct ValidatedResult {
    /// 原始 result 对象（额外字段保留）。
    pub value: Value,
    /// performance 样本（correctness/func 为 None 或省略）。
    pub samples_ms: Option<Vec<f64>>,
    /// performance 参考样本（用于 speedup）。
    pub reference_samples_ms: Option<Vec<f64>>,
    /// 正确性判定（false -> 阶段 Failed，不是校验失败）。
    pub correct: bool,
}

/// result 对象的内部镜像（未知字段用 `extra` 收集：FINAL §5.7 允许额外字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResultMirror {
    protocol: String,
    runtime: String,
    runtime_version: String,
    status: String,
    backend: String,
    kind: JobKind,
    op: String,
    shape: Vec<i64>,
    dtype: String,
    seed: u64,
    threads: u8,
    #[serde(default)]
    requested_threads: Option<u8>,
    #[serde(default)]
    granted_threads: Option<u8>,
    correct: bool,
    reference: String,
    atol: f64,
    rtol: f64,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    samples_ms: Option<Vec<f64>>,
    #[serde(default)]
    reference_samples_ms: Option<Vec<f64>>,
    warmup: u32,
    repetitions: u32,
    compilation_excluded: bool,
    clock: String,
    #[serde(default)]
    checksum: Option<f64>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

fn measurement_invalid(check: impl Into<String>, detail: Value) -> ProgramViolation {
    ProgramViolation::new("measurement-invalid", check, detail)
}

fn protocol_mismatch(check: impl Into<String>, detail: Value) -> ProgramViolation {
    ProgramViolation::new("protocol-mismatch", check, detail)
}

/// 解析 stdout 最后一个非空行为 JSON 对象（FINAL §5.8）。
pub fn parse_result_line(stdout: &str) -> Result<Value, ProgramViolation> {
    let line = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| {
            measurement_invalid(
                "result-line-missing",
                serde_json::json!({"stdout_len": stdout.len()}),
            )
        })?;
    parse_result_json(line.as_bytes())
}

/// 解析 result JSON 字节（必须是 JSON 对象；额外字段允许）。
pub fn parse_result_json(raw: &[u8]) -> Result<Value, ProgramViolation> {
    let value: Value = serde_json::from_slice(raw).map_err(|error| {
        measurement_invalid(
            "result-parse",
            serde_json::json!({"error": error.to_string()}),
        )
    })?;
    if !value.is_object() {
        return Err(measurement_invalid(
            "result-parse",
            serde_json::json!({"rule": "not-an-object"}),
        ));
    }
    Ok(value)
}

/// 校验 result 对象（FINAL §5.7 全表；失败分类见模块文档）。
pub fn validate_result(
    value: &Value,
    expect: &InvocationKey,
) -> Result<ValidatedResult, ProgramViolation> {
    let result: ResultMirror = serde_json::from_value(value.clone()).map_err(|error| {
        measurement_invalid(
            "result-parse",
            serde_json::json!({"error": error.to_string()}),
        )
    })?;
    // 1) protocol / runtime / runtime_version：契约字段 -> protocol-mismatch。
    if result.protocol != PROTOCOL {
        return Err(protocol_mismatch(
            "protocol",
            serde_json::json!({"expected": PROTOCOL, "got": result.protocol}),
        ));
    }
    if result.runtime != expect.runtime_id {
        return Err(protocol_mismatch(
            "runtime",
            serde_json::json!({"expected": expect.runtime_id, "got": result.runtime}),
        ));
    }
    if result.runtime_version != expect.runtime_version {
        return Err(protocol_mismatch(
            "runtime-version",
            serde_json::json!({
                "expected": expect.runtime_version,
                "got": result.runtime_version,
            }),
        ));
    }
    if !is_runtime_id(&result.runtime) || !is_version_triplet(&result.runtime_version) {
        return Err(protocol_mismatch(
            "runtime-shape",
            serde_json::json!({
                "runtime": result.runtime,
                "runtime_version": result.runtime_version,
            }),
        ));
    }
    // 2) status：stable/dev；与有效状态一致；not-ready 禁止。
    if result.status != expect.status || !matches!(result.status.as_str(), "stable" | "dev") {
        return Err(measurement_invalid(
            "status",
            serde_json::json!({"expected": expect.status, "got": result.status}),
        ));
    }
    // 3) echo 字段必须与本次 invocation 逐项相等（不是与 request：smoke 的 kind=func）。
    if result.backend != expect.backend {
        return Err(measurement_invalid(
            "echo-backend",
            serde_json::json!({"expected": expect.backend, "got": result.backend}),
        ));
    }
    if result.kind != expect.kind {
        return Err(measurement_invalid(
            "echo-kind",
            serde_json::json!({
                "expected": expect.kind.as_str(),
                "got": result.kind.as_str(),
            }),
        ));
    }
    if result.op != expect.op {
        return Err(measurement_invalid(
            "echo-op",
            serde_json::json!({"expected": expect.op, "got": result.op}),
        ));
    }
    if result.shape != expect.shape {
        return Err(measurement_invalid(
            "echo-shape",
            serde_json::json!({"expected": expect.shape, "got": result.shape}),
        ));
    }
    if result.dtype != expect.dtype {
        return Err(measurement_invalid(
            "echo-dtype",
            serde_json::json!({"expected": expect.dtype, "got": result.dtype}),
        ));
    }
    if result.seed != expect.seed {
        return Err(measurement_invalid(
            "echo-seed",
            serde_json::json!({"expected": expect.seed, "got": result.seed}),
        ));
    }
    if result.warmup != expect.warmup {
        return Err(measurement_invalid(
            "echo-warmup",
            serde_json::json!({"expected": expect.warmup, "got": result.warmup}),
        ));
    }
    if result.repetitions != expect.repetitions {
        return Err(measurement_invalid(
            "echo-repetitions",
            serde_json::json!({"expected": expect.repetitions, "got": result.repetitions}),
        ));
    }
    // 4) 线程数（FINAL §5.7 / §7.3）：1–8；threads = 本次 invocation 的有效线程数：
    //    - toolchain / python：有效值 = 部署 requested_threads（程序经 RVBENCH_THREADS 获得）；
    //    - sdk：有效值 = granted_threads（backend 实际授予），granted <= requested 且 >=1。
    if !(MIN_THREADS..=MAX_THREADS).contains(&result.threads) {
        return Err(measurement_invalid(
            "threads",
            serde_json::json!({"threads": result.threads}),
        ));
    }
    if result.threads < expect.threads_min || result.threads > expect.threads_max {
        return Err(measurement_invalid(
            "threads-bounds",
            serde_json::json!({
                "threads": result.threads,
                "min": expect.threads_min,
                "max": expect.threads_max,
            }),
        ));
    }
    if let Some(requested) = result.requested_threads {
        if requested != expect.requested_threads {
            return Err(measurement_invalid(
                "requested-threads",
                serde_json::json!({"expected": expect.requested_threads, "got": requested}),
            ));
        }
        if result.threads > requested {
            return Err(measurement_invalid(
                "threads-exceed-requested",
                serde_json::json!({"threads": result.threads, "requested": requested}),
            ));
        }
    }
    match expect.install_kind {
        InstallKind::Sdk => {
            let Some(requested) = result.requested_threads else {
                return Err(measurement_invalid(
                    "requested-threads-required",
                    serde_json::json!({"install_kind": "sdk"}),
                ));
            };
            let Some(granted) = result.granted_threads else {
                return Err(measurement_invalid(
                    "granted-threads-required",
                    serde_json::json!({"install_kind": "sdk"}),
                ));
            };
            if !(MIN_THREADS..=MAX_THREADS).contains(&granted) {
                return Err(measurement_invalid(
                    "granted-threads",
                    serde_json::json!({"granted_threads": granted}),
                ));
            }
            if granted > requested {
                return Err(measurement_invalid(
                    "granted-threads",
                    serde_json::json!({
                        "granted_threads": granted,
                        "requested_threads": requested,
                    }),
                ));
            }
            if result.threads != granted {
                return Err(measurement_invalid(
                    "threads-granted",
                    serde_json::json!({
                        "threads": result.threads,
                        "granted_threads": granted,
                    }),
                ));
            }
        }
        _ => {
            // 非 sdk 的 granted_threads 是可选回显；出现时也必须 <= requested 且 1–8。
            if let Some(granted) = result.granted_threads {
                if !(MIN_THREADS..=MAX_THREADS).contains(&granted) {
                    return Err(measurement_invalid(
                        "granted-threads",
                        serde_json::json!({"granted_threads": granted}),
                    ));
                }
                if granted > expect.requested_threads {
                    return Err(measurement_invalid(
                        "granted-threads",
                        serde_json::json!({
                            "granted_threads": granted,
                            "requested_threads": expect.requested_threads,
                        }),
                    ));
                }
            }
            if result.threads != expect.requested_threads {
                return Err(measurement_invalid(
                    "threads-effective",
                    serde_json::json!({
                        "expected": expect.requested_threads,
                        "got": result.threads,
                    }),
                ));
            }
        }
    }
    // 5) 参考实现与容差。
    if result.reference.trim().is_empty() {
        return Err(measurement_invalid(
            "reference",
            serde_json::json!({"reference": result.reference}),
        ));
    }
    if !result.atol.is_finite() || result.atol < 0.0 {
        return Err(measurement_invalid(
            "atol",
            serde_json::json!({"atol": result.atol}),
        ));
    }
    if !result.rtol.is_finite() || result.rtol < 0.0 {
        return Err(measurement_invalid(
            "rtol",
            serde_json::json!({"rtol": result.rtol}),
        ));
    }
    // 6) 计时口径：compilation_excluded=true；clock=CLOCK_MONOTONIC。
    if !result.compilation_excluded {
        return Err(measurement_invalid(
            "compilation-excluded",
            serde_json::json!({"compilation_excluded": false}),
        ));
    }
    if result.clock != CLOCK_MONOTONIC {
        return Err(measurement_invalid(
            "clock",
            serde_json::json!({"expected": CLOCK_MONOTONIC, "got": result.clock}),
        ));
    }
    // 7) samples：performance 必填且长度 == repetitions；correctness/func 可省。
    //
    // Pass 1 例外（与 runtime-core 的 `result_skipped` 同口径）：harness 在
    // `RVBENCH_SKIP_REFERENCE=1` 下不跑 reference，必须显式声明
    // `reference_skipped: true`，此时 reference_samples_ms 允许缺省。
    // 这不是"校验通过"，而是"本次没校验"——由 Pass 2 补上。
    let reference_skipped = result
        .extra
        .get("reference_skipped")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    match expect.kind {
        JobKind::Performance => {
            let samples = result.samples_ms.as_ref().ok_or_else(|| {
                measurement_invalid(
                    "samples-required",
                    serde_json::json!({"kind": "performance"}),
                )
            })?;
            validate_samples("samples_ms", samples, expect.repetitions)?;
            if reference_skipped {
                if result.reference_samples_ms.is_some() {
                    return Err(measurement_invalid(
                        "reference-samples-with-skip",
                        serde_json::json!({"kind": "performance"}),
                    ));
                }
            } else {
                let reference = result.reference_samples_ms.as_ref().ok_or_else(|| {
                    measurement_invalid(
                        "reference-samples-required",
                        serde_json::json!({"kind": "performance"}),
                    )
                })?;
                // 两侧都先按 repetitions 校验长度，因此长度相等由上面的 checks 保证
                // （与 runtime-core F-4 同口径：不再保留不可达的二次长度分支）。
                validate_samples("reference_samples_ms", reference, expect.repetitions)?;
            }
        }
        JobKind::Correctness | JobKind::Func => {
            if let Some(samples) = &result.samples_ms {
                validate_samples("samples_ms", samples, expect.repetitions)?;
            }
            if let Some(reference) = &result.reference_samples_ms {
                validate_samples("reference_samples_ms", reference, expect.repetitions)?;
            }
        }
    }
    // 8) checksum 可选但必须有限。
    if let Some(checksum) = result.checksum
        && !checksum.is_finite()
    {
        return Err(measurement_invalid(
            "checksum",
            serde_json::json!({"checksum": checksum}),
        ));
    }
    // 9) qemu 只能 dev（FINAL §5.7 backend 行）。
    if result.backend == "generic-qemu" && result.status != "dev" {
        return Err(measurement_invalid(
            "backend-qemu-dev",
            serde_json::json!({"status": result.status}),
        ));
    }
    Ok(ValidatedResult {
        value: value.clone(),
        samples_ms: result.samples_ms,
        reference_samples_ms: result.reference_samples_ms,
        correct: result.correct,
    })
}

fn validate_samples(
    field: &str,
    samples: &[f64],
    repetitions: u32,
) -> Result<(), ProgramViolation> {
    if samples.len() != repetitions as usize {
        return Err(measurement_invalid(
            "samples-length",
            serde_json::json!({
                "field": field,
                "len": samples.len(),
                "repetitions": repetitions,
            }),
        ));
    }
    for (index, sample) in samples.iter().enumerate() {
        if !sample.is_finite() || *sample <= 0.0 {
            return Err(measurement_invalid(
                "samples-finite",
                serde_json::json!({"field": field, "index": index, "value": sample}),
            ));
        }
    }
    Ok(())
}
