//! L4 `trace/` 剖析包的落盘。
//!
//! 物理隔离红线：
//! - 只写 Worker 本地磁盘 `jobs/<job_id>/trace/`，**不进 Manager、没有 `/trace` 路由**；
//! - **默认不生成**：只有 ROI 门控真的生效（`capture.roi_gated == true`）才落盘，
//!   否则连目录都不建 —— 常规作业不该为没人消费的 trace 付磁盘与耗时；
//! - 采集失败或超预算**绝不导致作业失败**：本模块所有 IO 失败都只记在
//!   `trace-manifest.json` 的 `degradation_reason` 里，函数本身返回 `()`。
//!
//! 产物（对齐 `rvbench/contracts/schemas/trace_manifest.schema.json`）：
//! ```text
//! trace/
//! ├── trace-manifest.json    口径与文件清单（roi_gated / privilege / hw_spec / files[]）
//! ├── pmu-raw.json           分簇逐轮原始计数（含 status/reason 与 pcnt_running）
//! └── board-telemetry.json   采样前后温频快照与 freq_dropped
//! ```

use std::path::Path;

use rvbench_metal_interface::Capture;
use rvbench_worker_contract::HardwareMetrics;
use serde_json::{Value, json};

/// L4 的 schema 版本。
pub const TRACE_SCHEMA: &str = "rvbench-trace/1.0";

/// 是否应该落盘 L4。
///
/// 三个条件缺一不可：
/// 1. 真的采到了硬件计数（有 `HardwareMetrics`）；
/// 2. ROI 门控真的生效（`roi_gated == true`）—— 否则计数含 import/JIT/reference，
///    写进 trace 会让人误以为这是干净的算子剖析；
/// 3. 不是 hidden/redacted 用例（本字段由上层保证；L4 不做脱敏，因为它不进 Manager）。
pub fn should_write(hardware: Option<&HardwareMetrics>, roi_gated: bool) -> bool {
    hardware.is_some() && roi_gated
}

/// 落盘 L4 剖析包。任何失败都只影响 trace 自身，绝不影响作业结论。
#[allow(clippy::too_many_arguments)]
pub fn write_trace(
    job_id: &str,
    attempt_id: &str,
    dir: &Path,
    hardware: Option<&HardwareMetrics>,
    capture: &Capture,
    roi_gated: bool,
    physical: &Value,
    hw_spec: &str,
) -> bool {
    if !should_write(hardware, roi_gated) {
        return false;
    }
    let Some(hardware) = hardware else {
        return false;
    };
    let trace_dir = dir.join("trace");
    if std::fs::create_dir_all(&trace_dir).is_err() {
        return false;
    }

    let pmu_raw = pmu_raw(job_id, hardware, capture);
    let telemetry = board_telemetry(capture);
    let mut files: Vec<Value> = Vec::new();
    let mut degradation: Option<String> = capture.roi_degradation.clone();

    for (name, kind, body, contains_user_code) in [
        ("pmu-raw.json", "pmu", &pmu_raw, false),
        ("board-telemetry.json", "telemetry", &telemetry, false),
    ] {
        match serde_json::to_vec_pretty(body) {
            Ok(bytes) => {
                if std::fs::write(trace_dir.join(name), &bytes).is_err() {
                    degradation = Some("trace_write_failed".to_string());
                    continue;
                }
                files.push(json!({
                    "path": name,
                    "kind": kind,
                    "contains_user_code": contains_user_code,
                    "sha256": rvbench_runtime_interface::sha256_hex(&bytes),
                    "size_bytes": bytes.len(),
                }));
            }
            Err(_) => degradation = Some("trace_serialize_failed".to_string()),
        }
    }

    let manifest = json!({
        "schema_version": TRACE_SCHEMA,
        "job_id": job_id,
        "attempt_id": attempt_id,
        "profile": "pmu",
        "platform": hardware.platform,
        "kernel": hardware.kernel,
        "perf_version": hardware.perf_version,
        "hw_spec": hw_spec,
        "scope": {
            "mode": "process",
            "roi_gated": true,
            "roi_window_ms": capture.roi_window_ms,
            // 权限口径：perf_event_paranoid 决定能否读到内核态计数。
            // K3 默认 paranoid=2 → 只有用户态（:u 修饰符），如实报 user。
            "privilege": privilege(),
            "clusters_requested": clusters_requested(hardware),
            "clusters_sampled": clusters_sampled(hardware),
            "physical_clusters": physical_clusters(physical),
            "rounds": hardware.scope.samples,
            "cv_max": hardware.scope.cv_max,
            "stability": stability_of(hardware),
        },
        "degradation_reason": degradation,
        // 逐簇绑定说明：v0.1.0-alpha 过渡约定（metal D3）——当前由 metal 侧经
        // Capture.reason / hardware.reason 透传 `pass_clusters=...`，在此拆分到
        // 独立字段 cluster_notes；待 v0.2.0-alpha 在 ClusterCapture 补齐结构化字段。
        "cluster_notes": hardware.reason.as_ref().and_then(|reason| {
            reason
                .split(';')
                .map(str::trim)
                .find(|part| part.starts_with("pass_clusters="))
                .map(|part| part.trim_start_matches("pass_clusters=").to_string())
        }),
        "files": files,
    });
    if manifest["files"].as_array().is_none_or(Vec::is_empty) {
        return false;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&manifest) {
        let _ = std::fs::write(trace_dir.join("trace-manifest.json"), bytes);
    }
    true
}

/// 分簇原始计数：逐事件一条，含 `status`/`reason`/`pcnt_running`。
///
/// `pcnt_running` 是"这一轮计数有没有被多路复用"的证据：低于 100% 说明
/// 硬件计数器不够用、perf 做了外推，那种数值不能当精确读数用。
fn pmu_raw(job_id: &str, hardware: &HardwareMetrics, capture: &Capture) -> Value {
    let counters: Vec<Value> = hardware
        .counters
        .iter()
        .map(|counter| {
            let ok = counter.supported && counter.value.is_some();
            json!({
                "name": counter.name,
                "event": counter.event,
                "selector": counter.selector,
                "cluster": counter.cluster,
                "unit": counter.unit,
                "status": if ok {
                    "ok"
                } else if counter.supported {
                    "unavailable"
                } else {
                    "unsupported"
                },
                "value": if ok { counter.value } else { None },
                "reason": counter.reason,
                "pcnt_running": pcnt_running(capture),
            })
        })
        .collect();
    let per_cluster: Vec<Value> = hardware
        .per_cluster
        .iter()
        .map(|cluster| {
            json!({
                "cluster": cluster.cluster,
                "derived": {
                    "ipc": cluster.derived.ipc,
                    "l1d_miss_rate": cluster.derived.l1d_miss_rate,
                    "branch_miss_rate": cluster.derived.branch_miss_rate,
                    "stall_ratio": cluster.derived.stall_ratio,
                    "core_busy": cluster.derived.core_busy,
                },
            })
        })
        .collect();
    json!({
        "schema_version": TRACE_SCHEMA,
        "job_id": job_id,
        "platform": hardware.platform,
        "counters": counters,
        "per_cluster": per_cluster,
        "scope": {
            "cluster": hardware.scope.cluster,
            "samples": hardware.scope.samples,
            "duration_ms": hardware.scope.duration_ms,
            "cv_max": hardware.scope.cv_max,
        },
    })
}

/// 板卡温频：采样前后两次快照 + 是否发生降频。
fn board_telemetry(capture: &Capture) -> Value {
    let to_map = |pairs: &Option<Vec<(String, String)>>| -> Value {
        let mut map = serde_json::Map::new();
        if let Some(pairs) = pairs {
            for (key, value) in pairs {
                map.insert(key.clone(), Value::String(value.clone()));
            }
        }
        Value::Object(map)
    };
    let before = to_map(&capture.telemetry_before);
    let after = to_map(&capture.telemetry_after);
    let freq_dropped = freq_dropped(&before, &after);
    json!({
        "schema_version": TRACE_SCHEMA,
        "before": before,
        "after": after,
        "freq_dropped": freq_dropped,
        "note": "读不到的项直接缺席；freq_dropped=null 表示前后频点无法对比",
    })
}

/// 对比前后频点：任一核下降超过 1% 记为降频。
fn freq_dropped(before: &Value, after: &Value) -> Value {
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return Value::Null;
    };
    let mut compared = 0usize;
    let mut dropped = false;
    for (key, after_value) in after {
        let Some(name) = key.strip_prefix("cpu_freq_khz:") else {
            continue;
        };
        let (Some(after_khz), Some(before_khz)) = (
            after_value.as_str().and_then(|v| v.parse::<f64>().ok()),
            before
                .get(key)
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<f64>().ok()),
        ) else {
            continue;
        };
        compared += 1;
        let _ = name;
        if before_khz > 0.0 && after_khz < before_khz * 0.99 {
            dropped = true;
        }
    }
    if compared == 0 {
        return Value::Null;
    }
    Value::Bool(dropped)
}

/// `perf_event_paranoid` 决定能不能读到内核态计数：读不到就如实报 `user`。
///
/// `pub` 是因为 L1 指纹的 `hw_privilege` 要用同一个口径：两处各写一份，
/// 迟早会在"权限变了但只有一处更新"时把不同口径的数据放进同一张榜。
pub fn privilege() -> &'static str {
    match std::fs::read_to_string("/proc/sys/kernel/perf_event_paranoid") {
        Ok(text) => match text.trim().parse::<i32>() {
            // <=0 才能读内核态；K3 默认 2，只有用户态。
            Ok(level) if level <= 0 => "root",
            Ok(_) => "user",
            Err(_) => "user",
        },
        Err(_) => "user",
    }
}

fn clusters_requested(hardware: &HardwareMetrics) -> Vec<String> {
    hardware
        .topology
        .clusters
        .iter()
        .map(|cluster| cluster.id.clone())
        .collect()
}

fn clusters_sampled(hardware: &HardwareMetrics) -> Vec<String> {
    hardware
        .topology
        .clusters
        .iter()
        .filter(|cluster| cluster.sampled)
        .map(|cluster| cluster.id.clone())
        .collect()
}

fn physical_clusters(physical: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(map) = physical.as_object() {
        for (core_arch, entries) in map {
            let Some(entries) = entries.as_array() else {
                continue;
            };
            for entry in entries {
                out.push(json!({
                    "id": entry.get("id"),
                    "core_arch": core_arch,
                    "cpus": entry.get("cpus"),
                }));
            }
        }
    }
    out
}

fn stability_of(hardware: &HardwareMetrics) -> &'static str {
    let Some(cv) = hardware.scope.cv_max else {
        return if hardware.unstable {
            "unstable"
        } else {
            "stable"
        };
    };
    if cv > 0.10 {
        "unstable"
    } else if cv >= 0.05 {
        "warning"
    } else {
        "stable"
    }
}

/// 多路复用占比：v0.1.0-alpha 暂未纳入 `ClusterCapture` / `CounterValue`（metal D3），
/// 因此保持返回 `null`（未知、不猜 100%），待 `v0.2.0-alpha` 补齐。
fn pcnt_running(capture: &Capture) -> Value {
    let _ = capture;
    Value::Null
}
