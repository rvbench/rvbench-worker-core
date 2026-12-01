//! 通用流水线：catalogue / prepare / evaluate / attach。
//!
//! 从旧 worker 的 `backend.rs` 迁入，但不再认识任何厂家配置：
//! - `catalogue` 在启动期逐个 probe，产出 `/capabilities` 需要的 runtime 声明与环境摘要；
//! - `prepare` / `evaluate` 只通过 [`Registry`] 选 provider，把机器封成
//!   [`rvbench_metal_interface::CommandHost`] 交给它；
//! - `attach` 把 metal 的 wire-free [`Capture`] 投影成 wire 的 `HardwareMetrics`，
//!   失败只降级为 `details.hardware_reason`，从不改变作业结论。
//!
//! 红线 3：本文件不出现任何厂家名 / 板卡常量；板级事实全部来自 `Metal`。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, ensure};
use rvbench_metal_interface::{
    BoardProperties, Capture, CaptureBudget, ClusterKind, Deadline, DerivedValue, Invocation,
    Metal, unmet,
};
use rvbench_runtime_interface::{Prepared, Probe, Registry, RuntimeProvider};
use rvbench_worker_contract::{
    BackendId, EXAMPLE_JOB, ExecutionContext, HardwareMetrics, HwClusterMetrics, HwCounter,
    HwDerived, HwScope, HwScopeMode, HwTopology, HwTopologyClustersItem,
    HwTopologyClustersItemKind, JobKind, JobRequest, PhaseResult, PhaseStatus, RuntimeDecl,
    default_implementation, id, validate_request,
};
use serde_json::{Value, json};

use crate::config::HwConfig;

/// 一次 probe 的结果：`/capabilities` 的环境摘要 + runtime 声明。
#[derive(Clone, Debug)]
pub struct Catalogue {
    pub environment: Value,
    pub runtimes: Vec<RuntimeDecl>,
}

/// 厂家无关的流水线：一个 wire backend + 一台机器 + 一组注入的 provider。
pub struct Pipeline {
    backend: BackendId,
    metal: Box<dyn Metal>,
    registry: Registry,
    hw: HwConfig,
}

impl Pipeline {
    pub fn new(
        backend: BackendId,
        metal: Box<dyn Metal>,
        providers: Vec<Box<dyn RuntimeProvider>>,
        hw: HwConfig,
    ) -> Self {
        Self {
            backend,
            metal,
            registry: Registry::new(providers),
            hw,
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

    /// 准入前的静态检查：wire 校验 + backend 一致性 + provider 的 accepts。
    pub fn supported(&self, request: &JobRequest) -> Result<()> {
        validate_request(request)?;
        ensure!(request.backend == self.backend, "backend mismatch");
        self.select(request)?.accepts(request)
    }

    /// 启动期一次：逐个 probe / 冒烟编译，产出 runtime 目录与环境摘要。
    ///
    /// probe 失败仍声明身份（`ready=false` + 原因）：能力不匹配是"装了但用不了"，
    /// 不是"不存在"（PLAN v3 §5.2 / R-14）。
    pub fn catalogue(&self, dir: &Path) -> Result<Catalogue> {
        std::fs::create_dir_all(dir)?;
        ensure!(
            !self.registry.is_empty(),
            "worker declares no runtime installation: inject at least one RuntimeProvider"
        );
        let profile = self.metal.profile();
        let properties = BoardProperties::from_profile(profile);
        let mut runtimes: Vec<RuntimeDecl> = Vec::new();
        let mut details_by_runtime: BTreeMap<String, Value> = BTreeMap::new();
        let mut implementations = serde_json::Map::new();
        for provider in self.registry.all() {
            // Never reuse a candidate or JIT cache left by a previous probe.
            let probe_dir = dir.join(provider.id()).join(id());
            std::fs::create_dir_all(&probe_dir)?;
            let blocked = unmet(provider.requirements(), &properties);
            let outcome = if blocked.is_empty() {
                self.probe_and_smoke(provider, &probe_dir)
            } else {
                Err(anyhow!("requirements not met: {}", blocked.join("; ")))
            };
            let (runtime, details) = match outcome {
                Ok(probe) => (probe.runtime, probe.details),
                Err(error) => (
                    provider.unavailable(),
                    json!({"ready": false, "error": format!("{error:#}")}),
                ),
            };
            if let Some(implementation) = provider.implementation() {
                implementations.insert(implementation.as_str().to_string(), details.clone());
            }
            details_by_runtime.insert(provider.id().to_string(), details);
            runtimes.push(runtime);
        }
        ensure!(
            details_by_runtime
                .values()
                .any(|details| details["ready"] == true),
            "no usable operator implementation: {}",
            json!(details_by_runtime)
        );

        let default = default_implementation(&self.backend);
        let default_id = self
            .registry
            .all()
            .find(|provider| provider.implementation().as_ref() == Some(&default))
            .map(|provider| provider.id().to_string());
        // 旧 manager 只读"默认 implementation 的那一份" details；没有就退化成空能力。
        let mut environment = default_id
            .as_deref()
            .and_then(|runtime| details_by_runtime.get(runtime))
            .cloned()
            .unwrap_or_else(|| json!({"ready": false, "ops": [], "dtypes": []}));
        if environment["ready"] != true {
            environment["ops"] = json!([]);
            environment["dtypes"] = json!([]);
        }
        environment["default_implementation"] = json!(default.as_str());
        environment["implementations"] = Value::Object(implementations);
        // 旧契约里的 components 段：worker 自带 compiler + evaluator。
        environment["components"] =
            json!({"compiler": true, "evaluator": ["correctness", "performance"]});

        let facts = self.metal.facts();
        environment["architecture"] = json!(facts.arch);
        environment["host_kernel"] = json!(facts.kernel);
        environment["contexts"] = serde_json::to_value(self.contexts())?;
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

        for runtime in &mut runtimes {
            runtime.default = Some(default_id.as_deref() == Some(runtime.id.as_str()));
        }
        environment["runtimes"] = serde_json::to_value(&runtimes)?;
        Ok(Catalogue {
            environment,
            runtimes,
        })
    }

    /// 一个 provider 的 probe + 冒烟准备；任何失败都只影响这一条声明。
    fn probe_and_smoke(&self, provider: &dyn RuntimeProvider, probe_dir: &Path) -> Result<Probe> {
        let mut probe = provider.probe(self.metal.as_ref(), probe_dir)?;
        let mut request: JobRequest = serde_json::from_str(EXAMPLE_JOB)?;
        request.backend = self.backend.clone();
        request.implementation = provider.implementation();
        // Without an explicit runtime the registry would fall back to the wire
        // default, and the smoke run would exercise the wrong provider.
        request.runtime = Some(provider.id().to_string());
        request.kind = JobKind::Func;
        request.shape = vec![128];
        request.timeout_secs = 120;
        let prepared = self.prepare(&request, probe_dir)?;
        insert_detail(
            &mut probe.details,
            "probe_compilation",
            serde_json::to_value(prepared.compilation)?,
        );
        insert_detail(&mut probe.details, "ready", json!(true));
        probe.runtime.ready = true;
        Ok(probe)
    }

    /// 选 provider 并跑编译阶段。
    pub fn prepare(&self, request: &JobRequest, dir: &Path) -> Result<Prepared> {
        // One deadline per phase. Providers that make several calls shrink it per
        // call, so the phase cannot quietly cost a multiple of the request's timeout.
        let deadline = Deadline::after(request.timeout_secs.max(0) as u64);
        validate_request(request)?;
        ensure!(request.backend == self.backend, "backend mismatch");
        let provider = self.select(request)?;
        provider.accepts(request)?;
        std::fs::create_dir_all(dir)?;
        std::fs::write(
            dir.join("request.json"),
            serde_json::to_vec_pretty(request)?,
        )?;
        provider.prepare(request, self.metal.as_ref(), dir, deadline)
    }

    /// 跑评测阶段（不附加硬件指标）。
    pub fn evaluate(&self, request: &JobRequest, prepared: &Prepared) -> Result<PhaseResult> {
        self.select(request)?
            .evaluate(request, self.metal.as_ref(), prepared)
    }

    /// Attach hardware counters to a finished evaluation phase.
    ///
    /// Never fails the job: a board without `perf`, a board where the counters
    /// are not exposed, or a budget overrun all degrade to `hardware: null`
    /// plus a machine-readable reason in `details.hardware_reason`.
    pub fn attach_hardware(
        &self,
        request: &JobRequest,
        prepared: &Prepared,
        phase: &mut PhaseResult,
    ) {
        if !self.hw.enabled || request.kind == JobKind::Func {
            return;
        }
        // A failed run has no meaningful denominator; counting it would invite
        // conclusions about a kernel that never finished.
        if phase.status != PhaseStatus::Passed {
            return;
        }
        let Some(bench) = prepared.bench.as_ref() else {
            return;
        };
        let mut budget = self.capture_budget(&prepared.runtime);
        // 旧 hw/mod.rs 的口径：中位延迟超过 repeat_above_ms 只采一轮，别让大 kernel
        // 重复采样把 job 拖成预算超支。metal 的 capture 拿不到 median（只拿 invocation），
        // 所以在 engine 这一层用 CaptureBudget::rounds_for 折算好轮数再传。
        if let Some(median) = median_ms(&phase.details.additional_properties) {
            budget.samples = budget.rounds_for(Some(median));
        }
        let args: Vec<&str> = bench.args.iter().map(String::as_str).collect();
        let invocation = Invocation {
            program: &bench.program,
            args: &args,
            dir: &bench.dir,
            timeout: Duration::from_secs(budget.timeout_secs.max(1)),
            env: &bench.env,
        };
        match self.metal.capture(&invocation, budget) {
            Ok(capture) => {
                let metrics = self.project_capture(&capture);
                if let Ok(value) = serde_json::to_value(&metrics) {
                    phase
                        .details
                        .additional_properties
                        .insert("hardware".into(), value);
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

    fn select(&self, request: &JobRequest) -> Result<&dyn RuntimeProvider> {
        self.registry
            .select(request)
            .map_err(|reason| anyhow!("runtime rejected: {reason}"))
    }

    /// `HwConfig`（含 per-runtime 覆盖）→ metal 的采集预算。
    fn capture_budget(&self, runtime: &str) -> CaptureBudget {
        let hw = self.hw.for_runtime(runtime);
        CaptureBudget {
            enabled: hw.enabled,
            samples: hw.samples,
            repeat_above_ms: hw.repeat_above_ms,
            budget_ms: hw.budget_ms,
            timeout_secs: hw.timeout_secs,
            clusters: hw.clusters,
            events: hw.events,
        }
    }

    /// metal 的 wire-free 采集结果 → wire 的 `HardwareMetrics`。
    ///
    /// 逐簇派生值按 wire 的固定字段名（`ipc` / `l1d_miss_rate` / …）匹配：
    /// 名字就是测量口径的一部分（`DerivedDecl.name`），不认识的名字不臆测。
    fn project_capture(&self, capture: &Capture) -> HardwareMetrics {
        let profile = self.metal.profile();
        let facts = self.metal.facts();
        let sampled: std::collections::BTreeSet<&str> = capture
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
        HardwareMetrics {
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
        }
    }
}

/// 从 phase details 的 samples_ms 取中位数（没有或不是数组时返回 None）。
fn median_ms(details: &std::collections::BTreeMap<String, Value>) -> Option<f64> {
    let samples = details.get("samples_ms")?.as_array()?;
    rvbench_worker_contract::console::median(samples.iter().filter_map(Value::as_f64).collect())
}

/// 把一条 details 键写进 provider 的 details 对象（provider 返回非对象时重建）。
fn insert_detail(details: &mut Value, key: &str, value: Value) {
    match details.as_object_mut() {
        Some(map) => {
            map.insert(key.to_string(), value);
        }
        None => {
            let mut map = serde_json::Map::new();
            map.insert(key.to_string(), value);
            *details = Value::Object(map);
        }
    }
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
