//! 四级反馈的**落盘组装**：把一次 attempt 的事实投影成 L1 `result.json` 与 L2 `report.json`。
//!
//! 分工（DRAFT_feedback §2.3 / §3.2）：
//! - 本模块只做投影，不重新执行、不重新测量；所有数值来自 `JobRecord` 里已经算好的字段。
//! - L2 只投影 L1 的权威统计（`median` 只有一份，别名 `p50` 不存在）。
//! - `status != "ok"`（`unsupported` / `unavailable` / `insufficient`）的硬件指标**不得**触发
//!   `bottleneck_hints`（防误导红线）。
//! - 缺席一律 `status: "unavailable" | "unsupported"` + `reason` + `value: null`，不用 0 冒充。
//!
//! 红线：本模块不出现任何厂家芯片名；簇 id、`core_arch` 全部来自 metal 的拓扑与采集结果。

use std::collections::BTreeMap;
use std::path::Path;

use rvbench_worker_contract::{JobRecord, PhaseResult, PhaseStatus, split_runtime_ref};
use serde_json::{Value, json};

/// L1 的 schema 版本（与 `rvbench/contracts/schemas/job_result.schema.json` 对齐）。
pub const RESULT_SCHEMA: &str = "rvbench-result/1.0";
/// L2 的 schema 版本。
pub const REPORT_SCHEMA: &str = "rvbench-report/1.0";

/// 三态稳定性默认阈值（可由 suite / 作业覆盖；此处写的是当次生效值）。
const WARNING_CV: f64 = 0.05;
const UNSTABLE_CV: f64 = 0.10;

/// `logs/` 下允许的阶段，顺序即 UI 的展示顺序。
const STAGES: [&str; 4] = ["build", "smoke", "measure", "observe"];

/// 隐藏用例的 `attributes` 标记键。
///
/// 判据由提交方（suite runner）显式声明：worker 不解析 suite 目录，无法自己认出
/// 哪些 case 是隐藏的。缺省按公开处理——**默认不脱敏**，因为把公开结果误判成隐藏会
/// 毁掉可复现性，而把隐藏误判成公开只会在 Manager 侧被二次拦下。
pub const HIDDEN_ATTRIBUTE: &str = "hidden_case";

/// 本次 attempt 是否为隐藏用例。
fn is_hidden(record: &JobRecord) -> bool {
    is_hidden_request(&record.request)
}

/// 请求是否声明为隐藏用例（HTTP 层与落盘层共用同一判据）。
pub fn is_hidden_request(request: &rvbench_worker_contract::JobRequest) -> bool {
    request
        .attributes
        .as_ref()
        .and_then(|attributes| attributes.additional_properties.get(HIDDEN_ATTRIBUTE))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// 组装 L1 `result.json`。
pub fn build_result(record: &JobRecord, dir: &Path, environment: &Value) -> Value {
    let request = &record.request;
    let request_value = serde_json::to_value(request).unwrap_or(Value::Null);
    let source = request.source.clone().unwrap_or_default();
    let details = evaluation_details(record);

    let candidate_ms = latency_block(&details, "samples_ms", "median_ms");
    let reference_ms = reference_block(&details);
    let hidden = is_hidden(record);
    let hardware = record
        .evaluation
        .as_ref()
        .and_then(|phase| phase.hardware.clone());
    // 回放血缘由提交方写在 attributes 里（manager 的 /replay 会写 replayed_from /
    // replay_mode）；worker 不从请求推到 job_id，但必须原样回显，否则 L1 永远丢血统。
    let attr = |key: &str| {
        request
            .attributes
            .as_ref()
            .and_then(|attributes| attributes.additional_properties.get(key))
            .and_then(Value::as_str)
            .map(|value| json!(value))
            .unwrap_or(Value::Null)
    };

    json!({
        "schema_version": RESULT_SCHEMA,
        "job_id": record.job_id,
        "attempt_id": record.attempt_id.clone().unwrap_or_else(|| record.job_id.clone()),
        "attempt_seq": 1,
        "lineage": {
            "parent_job_id": attr("parent_job_id"),
            "replayed_from": attr("replayed_from"),
            "replay_mode": attr("replay_mode"),
            "suite_run_id": attr("suite_run_id"),
        },
        "verdict": {
            "state": state_text(record),
            "failure_stage": failure_stage(record),
            "failure_code": failure_code(record),
            "formal": true,
            "leaderboard_eligible": ineligible_reasons(record, &details).is_empty(),
            "ineligible_reasons": ineligible_reasons(record, &details),
        },
        "replay_spec": {
            "request_sha256": rvbench_worker_contract::json::spec_digest(&request_value),
            "source": {
                "sha256": rvbench_runtime_interface::sha256_hex(source.as_bytes()),
                "size_bytes": source.len(),
                "source_kind": request.source_kind.as_ref().map(|kind| json!(kind)),
                "entry": request.entry.clone().unwrap_or_else(|| "candidate".to_string()),
            },
            "workload": {
                "op": request.op,
                // 隐藏用例必须清掉能反推测试集的形状/种子/case（契约 job_result.schema.json
                // 的 allOf 钉死了这一点）；op / dtype / suite 属于公开轴，保留以便归类。
                "shape": if hidden { json!([]) } else { json!(request.shape) },
                "dtype": request.dtype,
                "seed": if hidden { json!(0) } else { json!(request.seed) },
                "suite": request.suite,
                "case": if hidden { Value::Null } else { json!(request.case) },
                "redacted": hidden,
            },
            "execution": {
                "kind": request.kind,
                "warmup": request.warmup,
                "repetitions": request.repetitions,
                "timeout_secs": request.timeout_secs,
                "requested_threads": details.get("requested_threads"),
                "granted_threads": details.get("granted_threads"),
                "roi_trace": request
                    .attributes
                    .as_ref()
                    .and_then(|attributes| attributes.additional_properties.get("roi_trace"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
        },
        "environment_fingerprint": fingerprint(record, request_value.get("runtime"), environment),
        "metrics": {
            "correct": details.get("correct"),
            "atol": details.get("atol"),
            "rtol": details.get("rtol"),
            "max_abs_error": details.get("max_abs_error"),
            "max_rel_error": details.get("max_rel_error"),
            "output_sha256": details.get("output_sha256"),
            "checksum": details.get("checksum"),
            "candidate_ms": candidate_ms,
            "reference_ms": reference_ms,
            "speedup": speedup(&details, &reference_ms),
            "phase_timings_s": phase_timings(record, &details),
            "hw_summary": hw_summary(
                &hardware,
                &details.get("hw_insufficient").cloned().unwrap_or(Value::Null),
                &details
                    .get("hw_physical_clusters")
                    .cloned()
                    .unwrap_or(Value::Null),
                &roi_side_channel(&details),
                &details.get("hw_privilege").cloned().unwrap_or(Value::Null),
            ),
        },
        "refs": refs(dir),
        "timestamps": {
            "submitted_at": record.submitted_at,
            "started_at": record.started_at,
            "finished_at": record.finished_at,
        },
    })
}

/// 组装 L2 `report.json`（面向人类与 Agent，< 3 KiB 量级）。
pub fn build_report(record: &JobRecord, result: &Value, dir: &Path) -> Value {
    let details = evaluation_details(record);
    let compilation = compilation_details(record);
    let summary_metrics = result.get("metrics").cloned().unwrap_or(Value::Null);
    let hw = summary_metrics
        .get("hw_summary")
        .cloned()
        .unwrap_or(Value::Null);
    let hidden = is_hidden(record);

    json!({
        "schema_version": REPORT_SCHEMA,
        "job_id": record.job_id,
        "attempt_id": result.get("attempt_id").cloned().unwrap_or(Value::Null),
        "stage": report_stage(record),
        "outcome": report_outcome(record, &details),
        "summary": summary_line(record, &details),
        "error": report_error(record, &details),
        "compilation": report_compilation(&compilation, &details),
        "correctness": report_correctness(&details, hidden),
        "performance": report_performance(&details, &summary_metrics, &hw),
        // 隐藏用例不暴露任何日志入口：原始日志可能打印出 shape / seed。
        "available_logs": if hidden { json!([]) } else { available_logs(dir) },
        "redacted": hidden,
    })
}

/// 把两份产物写进作业目录。写失败不影响作业结论（只在 stderr 留痕）。
pub fn write_artifacts(record: &JobRecord, dir: &Path, environment: &Value) -> (Value, Value) {
    let result = build_result(record, dir, environment);
    let report = build_report(record, &result, dir);
    if let Ok(bytes) = serde_json::to_vec_pretty(&result) {
        let _ = std::fs::write(dir.join("result.json"), bytes);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&report) {
        let _ = std::fs::write(dir.join("report.json"), bytes);
    }
    (result, report)
}

// ---------------------------------------------------------------------------
// 投影细节
// ---------------------------------------------------------------------------

fn evaluation_details(record: &JobRecord) -> BTreeMap<String, Value> {
    record
        .evaluation
        .as_ref()
        .map(|phase| phase.details.additional_properties.clone())
        .unwrap_or_default()
}

fn compilation_details(record: &JobRecord) -> BTreeMap<String, Value> {
    record
        .compilation
        .as_ref()
        .map(|phase| phase.details.additional_properties.clone())
        .unwrap_or_default()
}

fn state_text(record: &JobRecord) -> String {
    serde_json::to_value(&record.state)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_string())
}

fn failure_stage(record: &JobRecord) -> Value {
    if record.compilation.as_ref().is_some_and(phase_failed) {
        return json!("build");
    }
    if record.evaluation.as_ref().is_some_and(phase_failed) {
        return json!("measure");
    }
    Value::Null
}

fn phase_failed(phase: &PhaseResult) -> bool {
    phase.status == PhaseStatus::Failed
}

fn failure_code(record: &JobRecord) -> Value {
    for phase in [record.evaluation.as_ref(), record.compilation.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Some(failure) = phase.details.additional_properties.get("failure")
            && let Some(kind) = failure.get("kind").and_then(Value::as_str)
        {
            return json!(kind);
        }
    }
    Value::Null
}

fn ineligible_reasons(record: &JobRecord, details: &BTreeMap<String, Value>) -> Vec<String> {
    let mut reasons = Vec::new();
    if record.state != rvbench_worker_contract::JobState::Done {
        reasons.push(format!("state={}", state_text(record)));
    }
    if details.get("correct").and_then(Value::as_bool) == Some(false) {
        reasons.push("correctness_failed".to_string());
    }
    if record
        .evaluation
        .as_ref()
        .and_then(|phase| phase.hardware.as_ref())
        .is_some_and(|hardware| hardware.unstable)
    {
        reasons.push("hardware_unstable".to_string());
    }
    reasons
}

fn fingerprint(record: &JobRecord, runtime_ref: Option<&Value>, environment: &Value) -> Value {
    let runtime_id = runtime_ref.and_then(Value::as_str).unwrap_or("");
    let (runtime_id, _pinned) = split_runtime_ref(runtime_id);
    let runtimes = environment
        .get("runtimes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let runtime = runtimes
        .iter()
        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(runtime_id));
    let install = runtime
        .and_then(|entry| entry.get("toolchain"))
        .and_then(|toolchain| toolchain.get("env_id"))
        .and_then(Value::as_str)
        .or_else(|| environment.get("env_id").and_then(Value::as_str));
    let contexts = environment
        .get("contexts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let primary = record
        .evaluation
        .as_ref()
        .and_then(|phase| phase.hardware.as_ref())
        .and_then(|hardware| hardware.scope.cluster.clone());
    let context = primary.or_else(|| {
        request_lane(record).or_else(|| {
            contexts
                .first()
                .and_then(|entry| entry.get("id").and_then(Value::as_str).map(str::to_owned))
        })
    });

    json!({
        "backend": record.request.backend.as_str(),
        "board_id": record.board_id,
        "worker_id": record.worker_id,
        "instance_id": record.instance_id,
        "context": context,
        "kernel": environment.get("host_kernel").cloned().unwrap_or(Value::Null),
        "runtime": {
            "id": runtime_id,
            "version": runtime
                .and_then(|entry| entry.get("version"))
                .cloned()
                .unwrap_or(Value::Null),
            "status": runtime
                .and_then(|entry| {
                    entry
                        .get("toolchain")
                        .and_then(|tc| tc.get("status"))
                        .or_else(|| entry.get("status"))
                })
                .cloned()
                .unwrap_or(Value::Null),
        },
        "env_id": install,
        "harness_sha256": runtime
            .and_then(|entry| entry.get("toolchain"))
            .and_then(|toolchain| toolchain.get("harness_sha256"))
            .cloned()
            .unwrap_or(Value::Null),
        "toolchain_fingerprint": environment.get("config_sha256").cloned().unwrap_or(Value::Null),
        "timing_profile": runtime
            .and_then(|entry| entry.get("timing_profile"))
            .cloned()
            .unwrap_or(Value::Null),
        "hw_spec": hw_spec(record),
        // 口径三件套如实透出：没有硬件快照时一律 null，
        // 绝不用 `false` / `null` 冒充"口径已知"，否则 Manager 的 /compare 会把
        // "没采到"误判成"口径不同"，把两次都不可比的作业说成可比。
        "hw_privilege": hw_privilege(record),
        "hw_roi_gated": hw_roi_gated(record),
        "execution_backend": Value::Null,
        // environment.targets 是数组（可能多目标）；指纹只留首个 SoC 标识。
        "soc": environment
            .get("targets")
            .and_then(Value::as_array)
            .and_then(|targets| targets.first())
            .and_then(Value::as_str)
            .map(str::to_owned),
        "isa": environment
            .get("architecture")
            .cloned()
            .unwrap_or(Value::Null),
        "vlen_bits": Value::Null,
        "cpufreq_governor": Value::Null,

    })
}

fn request_lane(record: &JobRecord) -> Option<String> {
    record
        .request
        .attributes
        .as_ref()
        .and_then(|attributes| attributes.additional_properties.get("lane"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// 测量语义版本（`^hw/[0-9]+$`），唯一来源为 `metal.profile().measurement.spec`，
/// 由 `pipeline::perf` 写入 details 侧信道；没有硬件快照时为 null，避免硬编码与板卡声明漂移。
fn hw_spec(record: &JobRecord) -> Value {
    if record
        .evaluation
        .as_ref()
        .and_then(|phase| phase.hardware.as_ref())
        .is_none()
    {
        return Value::Null;
    }
    evaluation_details(record)
        .get("hw_spec")
        .cloned()
        .unwrap_or(Value::Null)
}

/// 采集权限口径（`root` / `user`）。由 `pipeline::perf` 写进 details 侧信道；
/// 没有硬件快照时为 null——不同权限能读到的计数器集合不同，不能混榜。
fn hw_privilege(record: &JobRecord) -> Value {
    evaluation_details(record)
        .get("hw_privilege")
        .cloned()
        .unwrap_or(Value::Null)
}

/// ROI 门控是否真的生效。没有硬件快照时为 null（不是 `false`）：
/// `false` 的含义是"计了数但没门控"，与"根本没采"是两件事。
fn hw_roi_gated(record: &JobRecord) -> Value {
    if record
        .evaluation
        .as_ref()
        .and_then(|phase| phase.hardware.as_ref())
        .is_none()
    {
        return Value::Null;
    }
    evaluation_details(record)
        .get("hw_roi_gated")
        .cloned()
        .unwrap_or(Value::Null)
}

fn latency_block(details: &BTreeMap<String, Value>, samples_key: &str, median_key: &str) -> Value {
    let samples: Vec<f64> = details
        .get(samples_key)
        .and_then(Value::as_array)
        .map(|values| values.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let median = details.get(median_key).and_then(Value::as_f64);
    let stats = stats(&samples);
    json!({
        "median": median,
        "min": stats.min,
        "max": stats.max,
        "mean": stats.mean,
        "p95": stats.p95,
        "cv": stats.cv,
        "samples": samples,
    })
}

fn reference_block(details: &BTreeMap<String, Value>) -> Value {
    let samples: Vec<f64> = details
        .get("reference_samples_ms")
        .and_then(Value::as_array)
        .map(|values| values.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    if samples.is_empty() {
        // Pass 1 或 correctness 没有参考计时：整块为 null，而不是 median=0。
        return Value::Null;
    }
    let stats = stats(&samples);
    json!({
        "reference": details.get("reference"),
        "median": stats.median,
        "samples": samples,
    })
}

fn speedup(details: &BTreeMap<String, Value>, reference: &Value) -> Value {
    let Some(candidate) = details.get("median_ms").and_then(Value::as_f64) else {
        return Value::Null;
    };
    let Some(reference) = reference.get("median").and_then(Value::as_f64) else {
        return Value::Null;
    };
    if candidate <= 0.0 {
        return Value::Null;
    }
    json!(reference / candidate)
}

struct Stats {
    min: Option<f64>,
    max: Option<f64>,
    mean: Option<f64>,
    median: Option<f64>,
    p95: Option<f64>,
    cv: Option<f64>,
}

fn stats(samples: &[f64]) -> Stats {
    if samples.is_empty() {
        return Stats {
            min: None,
            max: None,
            mean: None,
            median: None,
            p95: None,
            cv: None,
        };
    }
    let mut sorted: Vec<f64> = samples.to_vec();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let count = sorted.len();
    let mean = sorted.iter().sum::<f64>() / count as f64;
    let median = if count.is_multiple_of(2) {
        (sorted[count / 2 - 1] + sorted[count / 2]) / 2.0
    } else {
        sorted[count / 2]
    };
    let p95_index = ((count as f64 - 1.0) * 0.95).round() as usize;
    let variance = sorted
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / count as f64;
    let stddev = variance.sqrt();
    Stats {
        min: Some(sorted[0]),
        max: Some(sorted[count - 1]),
        mean: Some(mean),
        median: Some(median),
        p95: Some(sorted[p95_index.min(count - 1)]),
        cv: if mean > 0.0 {
            Some(stddev / mean)
        } else {
            None
        },
    }
}

fn phase_timings(record: &JobRecord, details: &BTreeMap<String, Value>) -> Value {
    let timings = record.phase_timings_seconds.clone().unwrap_or_default();
    let pass = details.get("pass_timings_s");
    json!({
        "queue_wait": timings.queue_wait.unwrap_or(0.0),
        "build": timings.compiler.unwrap_or(0.0),
        "smoke": details
            .get("smoke_s")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        "measure_pure": pass
            .and_then(|value| value.get("measure_pure"))
            .and_then(Value::as_f64)
            .or(timings.evaluator)
            .unwrap_or(0.0),
        "observe_log_trace": pass
            .and_then(|value| value.get("observe"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
    })
}

/// 从 `details` 的 `hw_roi_*` 侧信道组装 L1 的 ROI 口径。
///
/// 形状（由 `pipeline::perf` 写入）：
/// - `hw_roi_gated: bool` —— 计数是否真的只覆盖了 enable/disable 窗口；
/// - `hw_roi_requested: bool` —— 是否真的建起了门控；
/// - `hw_roi_window_ms: number`（可选）—— 窗口实际时长；
/// - `hw_roi_degradation: string`（可选）—— 未生效的原因。
///
/// 缺失时一律按"没门控"处理：L1 的 `roi_gated` 报 false，绝不冒充。
fn roi_side_channel(details: &BTreeMap<String, Value>) -> Value {
    json!({
        "gated": details
            .get("hw_roi_gated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "requested": details
            .get("hw_roi_requested")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "window_ms": details.get("hw_roi_window_ms").cloned().unwrap_or(Value::Null),
        "degradation": details.get("hw_roi_degradation").cloned().unwrap_or(Value::Null),
    })
}

/// 分簇 `hw_summary`：字段级缺席协议 + 三态稳定性 + 逻辑簇内的物理分块 + ROI 口径。
fn hw_summary(
    hardware: &Option<rvbench_worker_contract::HardwareMetrics>,
    insufficient: &Value,
    physical: &Value,
    roi: &Value,
    privilege: &Value,
) -> Value {
    let Some(hardware) = hardware else {
        return json!({
            "captured": false,
            "primary_cluster": Value::Null,
            "stability_thresholds": {"warning_cv": WARNING_CV, "unstable_cv": UNSTABLE_CV},
            // 没采到硬件时口径一律 null，而不是 false：
            // `false` 会让 /compare 与排行榜把"没采"当成"未门控"而同榜。
            "roi_gated": Value::Null,
            "roi_window_ms": Value::Null,
            "privilege": Value::Null,
            "degradation_reason": "hardware_not_captured",
            "by_cluster": {},
        });
    };
    let topology: BTreeMap<String, (String, bool)> = hardware
        .topology
        .clusters
        .iter()
        .map(|cluster| {
            (
                cluster.id.clone(),
                (cpus_text(&cluster.cpus), cluster.sampled),
            )
        })
        .collect();
    let cv_max = hardware.scope.cv_max;
    let stability = stability_of(cv_max, hardware.unstable);

    let mut by_cluster = serde_json::Map::new();
    for cluster in &hardware.per_cluster {
        let (cpus, _sampled) = topology
            .get(&cluster.cluster)
            .cloned()
            .unwrap_or_else(|| (String::new(), false));
        let entry = json!({
            "core_arch": cluster.cluster,
            "cpus": cpus,
            // 厂家声明的物理分块（K3：每 4 核一个）。没声明就留空数组，不猜。
            "physical_clusters": physical
                .get(&cluster.cluster)
                .cloned()
                .unwrap_or_else(|| json!([])),
            "stability": stability,
            "cv_max": cv_max,
            "metrics": {
                "ipc": metric(cluster.derived.ipc, "derived_unavailable", insufficient_reason(insufficient, &cluster.cluster, "ipc", "denominator_zero_or_counter_unread")),
                "l1d_miss_rate": metric(cluster.derived.l1d_miss_rate, "derived_unavailable", insufficient_reason(insufficient, &cluster.cluster, "l1d_miss_rate", "denominator_zero_or_counter_unread")),
                "branch_miss_rate": metric(cluster.derived.branch_miss_rate, "derived_unavailable", insufficient_reason(insufficient, &cluster.cluster, "branch_miss_rate", "denominator_zero_or_counter_unread")),
                "stall_ratio": metric(cluster.derived.stall_ratio, "event_not_supported", insufficient_reason(insufficient, &cluster.cluster, "stall_ratio", "denominator_zero_or_counter_unread")),
                "core_busy": metric(cluster.derived.core_busy, "derived_unavailable", insufficient_reason(insufficient, &cluster.cluster, "core_busy", "wall_clock_missing")),
            },
        });
        by_cluster.insert(cluster.cluster.clone(), entry);
    }

    json!({
        "captured": true,
        "primary_cluster": hardware.scope.cluster.clone(),
        "stability_thresholds": {"warning_cv": WARNING_CV, "unstable_cv": UNSTABLE_CV},
        // ROI 口径如实透传：门控未触发时 false，并在 degradation_reason 里写明原因。
        "roi_gated": roi.get("gated").and_then(Value::as_bool).unwrap_or(false),
        "roi_window_ms": roi.get("window_ms").cloned().unwrap_or(Value::Null),
        "privilege": privilege,
        "degradation_reason": roi
            .get("degradation")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| hardware.reason.as_ref().map(|_| "collector_note".to_string())),
        "by_cluster": by_cluster,
    })
}

/// wire 的 CPU 列表是整数数组（`topology.clusters[].cpus`），紧凑成 `"8-15"` / `"0,2,4"`。
fn cpus_text(cpus: &[i64]) -> String {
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

fn stability_of(cv_max: Option<f64>, unstable: bool) -> &'static str {
    let Some(cv) = cv_max else {
        return if unstable { "unstable" } else { "stable" };
    };
    if cv > UNSTABLE_CV {
        "unstable"
    } else if cv >= WARNING_CV {
        "warning"
    } else {
        "stable"
    }
}

/// 字段级缺席协议：`ok` 才能带数值；其余三态一律 `value: null` + `reason`。
///
/// - `unsupported`：硬件没有这个计数器（`event_not_supported` / `no_counter_on_k3`）；
/// - `unavailable`：计数器存在但本次没采到（perf 缺失 / 权限 / 超预算）；
/// - `insufficient`：计数器存在且读到了，但**不足以支撑这个派生值**（分母为 0、
///   该簇恒 0、采样轮数不足）。这一态最容易误读成"0"，所以 reason 必填。
///
/// `insufficient_reason` 由 [`insufficient_reason`] 从 metal 侧信道取出；
/// 取不到时用调用方给的兜底文案。
fn metric(value: Option<f64>, unsupported_reason: &str, insufficient_reason: String) -> Value {
    match value {
        Some(value) => json!({
            "status": "ok",
            "value": value,
            "reason": Value::Null,
        }),
        None if unsupported_reason == "derived_unavailable" => json!({
            "status": "insufficient",
            "value": Value::Null,
            "reason": insufficient_reason,
        }),
        None => json!({
            "status": "unsupported",
            "value": Value::Null,
            "reason": unsupported_reason.to_string(),
        }),
    }
}

/// 从 `details.hw_insufficient` 侧信道取某簇某指标的缺席原因。
///
/// 形状：`{ "<cluster>": { "<metric>": "<reason>" } }`（由
/// `pipeline::project_capture` 写入）。取不到就回退到调用方给的兜底文案。
fn insufficient_reason(side: &Value, cluster: &str, metric: &str, fallback: &str) -> String {
    side.get(cluster)
        .and_then(|entry| entry.get(metric))
        .and_then(Value::as_str)
        .unwrap_or(fallback)
        .to_string()
}

fn refs(dir: &Path) -> Value {
    let stages: Vec<&str> = STAGES
        .iter()
        .copied()
        .filter(|stage| {
            let name = if *stage == "build" {
                "build.log".to_string()
            } else {
                format!("{stage}.stdout.log")
            };
            dir.join("logs").join(name).is_file()
        })
        .collect();
    let trace_manifest_path = dir.join("trace").join("trace-manifest.json");
    let trace_profile = std::fs::read(&trace_manifest_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|v| v.get("profile").and_then(Value::as_str).map(str::to_owned));
    let trace_recorded = trace_profile.as_deref().is_some_and(|p| p != "none");
    json!({
        "report_available": true,
        "log_stages": stages,
        "trace_recorded_on_worker": trace_recorded,
        "trace_profile": trace_profile.unwrap_or_else(|| "none".to_string()),
        "compile_manifest_sha256": std::fs::read(dir.join("compile-manifest.json"))
            .ok()
            .map(|bytes| rvbench_runtime_interface::sha256_hex(&bytes)),
    })
}

fn available_logs(dir: &Path) -> Value {
    let mut entries = Vec::new();
    // build 只有一份合并日志；其余阶段按 stdout/stderr 分开。
    let build = dir.join("logs").join("build.log");
    if let Ok(metadata) = std::fs::metadata(&build) {
        entries.push(json!({
            "stage": "build",
            "stream": "combined",
            "size_bytes": metadata.len(),
            "truncated": metadata.len() as usize >= 1024 * 1024,
        }));
    }
    for stage in ["smoke", "measure", "observe"] {
        for stream in ["stdout", "stderr"] {
            let path = dir.join("logs").join(format!("{stage}.{stream}.log"));
            if let Ok(metadata) = std::fs::metadata(&path) {
                entries.push(json!({
                    "stage": stage,
                    "stream": stream,
                    "size_bytes": metadata.len(),
                    "truncated": metadata.len() as usize >= 256 * 1024,
                }));
            }
        }
    }
    Value::Array(entries)
}

fn report_stage(record: &JobRecord) -> &'static str {
    if record.compilation.as_ref().is_some_and(phase_failed) {
        return "build";
    }
    if record.state == rvbench_worker_contract::JobState::Done {
        return "done";
    }
    "measure"
}

fn report_outcome(record: &JobRecord, details: &BTreeMap<String, Value>) -> &'static str {
    use rvbench_worker_contract::JobState;
    match &record.state {
        JobState::Done => {
            if details.get("correct").and_then(Value::as_bool) == Some(false) {
                "failed"
            } else {
                "passed"
            }
        }
        JobState::Failed => "failed",
        JobState::Timeout => "timeout",
        JobState::Canceled => "canceled",
        _ => "rejected",
    }
}

fn summary_line(record: &JobRecord, details: &BTreeMap<String, Value>) -> String {
    let correct = details.get("correct").and_then(Value::as_bool);
    let median = details.get("median_ms").and_then(Value::as_f64);
    let diagnostics = details.get("diagnostics");
    let mismatch = diagnostics
        .and_then(|diag| diag.get("mismatch_count"))
        .and_then(Value::as_i64);
    let total = diagnostics
        .and_then(|diag| diag.get("total_elements"))
        .and_then(Value::as_i64);
    let max_abs = details.get("max_abs_error").and_then(Value::as_f64);

    match (correct, median) {
        (Some(false), _) => format!(
            "Correctness failed on {}/{} elements{}.",
            mismatch.unwrap_or(-1),
            total.unwrap_or(-1),
            max_abs
                .map(|value| format!("; max_abs_error={value:.3e}"))
                .unwrap_or_default()
        ),
        (_, Some(median)) => format!(
            "Performance {median:.3} ms ({} samples){}.{}",
            details
                .get("samples_ms")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0),
            if correct == Some(true) {
                "; correctness PASS"
            } else {
                ""
            },
            if correct.is_none() {
                " (correctness not checked)"
            } else {
                ""
            },
        ),
        _ => format!(
            "Job {} at stage {}.",
            state_text(record),
            report_stage(record)
        ),
    }
}

fn report_error(record: &JobRecord, details: &BTreeMap<String, Value>) -> Value {
    let failure = record
        .evaluation
        .as_ref()
        .and_then(|phase| phase.details.additional_properties.get("failure"))
        .or_else(|| {
            record
                .compilation
                .as_ref()
                .and_then(|phase| phase.details.additional_properties.get("failure"))
        });
    let message = record
        .error
        .clone()
        .or_else(|| {
            failure
                .and_then(|value| value.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    if message.is_empty() && failure.is_none() {
        return Value::Null;
    }
    let code = failure
        .and_then(|value| value.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("internal")
        .to_string();
    let code = match code.as_str() {
        "run-failed" | "runtime_exception" => "runtime_exception",
        "build-failed" | "compile_error" => "compile_error",
        "static-check-failed" | "static_check_failed" => "static_check_failed",
        "protocol-mismatch" | "protocol_mismatch" => "protocol_mismatch",
        "build-timeout" | "timeout" => "timeout",
        "oom" => "oom",
        "grid_limit_exceeded" => "grid_limit_exceeded",
        "correctness_mismatch" => "correctness_mismatch",
        // job_report.schema.json error.code 闭集仅 9 个值；其余归口 internal（原 kind 保留于 message）。
        _ => "internal",
    };
    let (eventual_code, hint) = if details.get("correct").and_then(Value::as_bool) == Some(false) {
        (
            "correctness_mismatch",
            Some(
                "Compare worst_samples[].index against your tiling/mask; the first mismatching coordinate is usually the edge tile.",
            ),
        )
    } else {
        (code, None)
    };
    let retryable = matches!(eventual_code, "timeout" | "oom");
    // 正确性失败时 `record.error` 是空的（那是"作业失败"，不是"流程异常"）。
    // 这时候用诊断里的事实拼一句可执行的话，而不是留一句空洞的 "failed"。
    let message = if message.is_empty() {
        let diagnostics = details.get("diagnostics");
        let mismatch = diagnostics
            .and_then(|value| value.get("mismatch_count"))
            .and_then(Value::as_i64);
        let total = diagnostics
            .and_then(|value| value.get("total_elements"))
            .and_then(Value::as_i64);
        match (eventual_code, mismatch, total) {
            ("correctness_mismatch", Some(mismatch), Some(total)) => format!(
                "correctness failed: {mismatch}/{total} elements outside tolerance (max_abs_error={:.3e})",
                details
                    .get("max_abs_error")
                    .and_then(Value::as_f64)
                    .unwrap_or(f64::NAN)
            ),
            _ => "job failed without a message".to_string(),
        }
    } else {
        message
    };
    json!({
        "code": eventual_code,
        "retryable": retryable,
        "message": message,
        "location": Value::Null,
        "hint": hint,
    })
}

fn report_compilation(
    compilation: &BTreeMap<String, Value>,
    details: &BTreeMap<String, Value>,
) -> Value {
    let environment = compilation.get("environment");
    let compiler = environment
        .and_then(|env| env.get("cc_version"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let deferred = compilation
        .get("deferred_compilation")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    json!({
        "deferred": deferred,
        "compiler": compiler,
        "flags": compilation.get("flags").cloned().unwrap_or_else(|| json!([])),
        "build_ms": compilation
            .get("build_ms")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        "jit_compile_ms": details
            .get("diagnostics")
            .and_then(|diag| diag.get("runtime_breakdown_ms"))
            .and_then(|breakdown| breakdown.get("jit_compile_ms"))
            .cloned()
            .unwrap_or(Value::Null),
        "jit_cache_hit": Value::Null,
        "warnings_count": compilation
            .get("warnings_count")
            .cloned()
            .unwrap_or(Value::Null),
        "top_diagnostics": compilation
            .get("top_diagnostics")
            .cloned()
            .unwrap_or_else(|| json!([])),
        "optimization_hints": compilation
            .get("optimization_hints")
            .cloned()
            .unwrap_or_else(|| json!([])),
    })
}

fn report_correctness(details: &BTreeMap<String, Value>, hidden: bool) -> Value {
    let correct = details.get("correct").and_then(Value::as_bool);
    if correct.is_none() {
        return Value::Null;
    }
    let diagnostics = details.get("diagnostics").cloned().unwrap_or(Value::Null);
    json!({
        "checked": diagnostics != Value::Null || correct.is_some(),
        "passed": correct,
        "atol": details.get("atol"),
        "rtol": details.get("rtol"),
        // 隐藏用例：total_elements 会暴露 shape 的乘积，worst_samples 的 index 会直接
        // 指出测试集坐标。保留 passed / mismatch_ratio 这些能判断"是否失败"的事实。
        "total_elements": if hidden {
            Value::Null
        } else {
            diagnostics.get("total_elements").cloned().unwrap_or(Value::Null)
        },
        "mismatch_count": if hidden {
            Value::Null
        } else {
            diagnostics.get("mismatch_count").cloned().unwrap_or(Value::Null)
        },
        "mismatch_ratio": diagnostics.get("mismatch_ratio"),
        "nan_count": if hidden {
            Value::Null
        } else {
            diagnostics.get("nan_count").cloned().unwrap_or(Value::Null)
        },
        "inf_count": if hidden {
            Value::Null
        } else {
            diagnostics.get("inf_count").cloned().unwrap_or(Value::Null)
        },
        "max_abs_error": details
            .get("max_abs_error")
            .cloned()
            .or_else(|| diagnostics.get("max_abs_error").cloned()),
        "max_rel_error": diagnostics.get("max_rel_error"),
        "worst_samples": if hidden {
            json!([])
        } else {
            diagnostics
                .get("worst_samples")
                .cloned()
                .unwrap_or_else(|| json!([]))
        },
    })
}

fn report_performance(details: &BTreeMap<String, Value>, metrics: &Value, hw: &Value) -> Value {
    let median = details.get("median_ms").and_then(Value::as_f64);
    if median.is_none() && details.get("correct").and_then(Value::as_bool).is_none() {
        return Value::Null;
    }
    let candidate = metrics.get("candidate_ms").cloned().unwrap_or(Value::Null);
    let reference = metrics.get("reference_ms").cloned().unwrap_or(Value::Null);
    let cv = candidate.get("cv").and_then(Value::as_f64);
    let stability = if median.is_some() {
        Value::String(stability_of(cv, false).to_string())
    } else {
        Value::Null
    };
    let breakdown = details
        .get("diagnostics")
        .and_then(|diag| diag.get("runtime_breakdown_ms"))
        .cloned();
    json!({
        "measured": median.is_some(),
        "candidate_ms": {
            "min": candidate.get("min"),
            "median": candidate.get("median"),
            "p95": candidate.get("p95"),
            "max": candidate.get("max"),
            "mean": candidate.get("mean"),
            "cv": candidate.get("cv"),
        },
        "reference_ms": reference.get("median").map(|median| json!({
            "reference": reference.get("reference"),
            "median": median,
        })),
        "speedup": metrics.get("speedup").cloned().unwrap_or(Value::Null),
        "stability": stability,
        "stability_thresholds": {"warning_cv": WARNING_CV, "unstable_cv": UNSTABLE_CV},
        "runtime_breakdown_ms": breakdown,
        "bottleneck_hints": bottleneck_hints(hw),
        "trace_included": false,
    })
}

/// 只基于已校验的分簇 `hw_summary` 生成 0–3 条提示。
///
/// 红线：只有 `status == "ok"` 的指标能进规则。`unsupported`（硬件没有）、
/// `unavailable`（本次没采到）、`insufficient`（读到了但不足以支撑派生）一律跳过，
/// 否则会把"测不了/读数不可信"当成"算子有瓶颈"。
fn bottleneck_hints(hw: &Value) -> Value {
    let mut hints: Vec<Value> = Vec::new();
    let Some(clusters) = hw.get("by_cluster").and_then(Value::as_object) else {
        return json!([]);
    };
    for (cluster, entry) in clusters {
        if entry.get("stability").and_then(Value::as_str) == Some("unstable") {
            continue;
        }
        let Some(metrics) = entry.get("metrics").and_then(Value::as_object) else {
            continue;
        };
        let get = |name: &str| -> Option<f64> {
            let metric = metrics.get(name)?;
            if metric.get("status").and_then(Value::as_str) != Some("ok") {
                return None;
            }
            metric.get("value").and_then(Value::as_f64)
        };
        if let (Some(ipc), Some(miss)) = (get("ipc"), get("l1d_miss_rate"))
            && miss >= 0.10
            && ipc < 1.0
        {
            hints.push(json!({
                "severity": "warning",
                "source": "hw_summary",
                "cluster": cluster,
                "message": format!(
                    "[{cluster}] L1D load miss rate is {:.1}% (IPC={ipc:.2}); memory-bound pattern — consider tiling or stride alignment.",
                    miss * 100.0
                ),
            }));
        }
        if let Some(ipc) = get("ipc")
            && ipc < 0.5
            && hints.len() < 3
        {
            hints.push(json!({
                "severity": "info",
                "source": "hw_summary",
                "cluster": cluster,
                "message": format!("[{cluster}] IPC={ipc:.2}: 单周期产出偏低，先确认绑核与 lane 是否与预期一致。"),
            }));
        }
        if hints.len() >= 3 {
            break;
        }
    }
    Value::Array(hints)
}
