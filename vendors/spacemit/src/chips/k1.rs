//! SpacemiT K1（Legacy）：单 context、单簇、无独立簇事件表（PLAN v3 §7.4）。
//!
//! 保留旧 K1 分支（不删除：现有配置/测试引用 `BackendId::K1`）：核数由配置
//! `board.cpus` 钉住，未配置时数 /proc/cpuinfo。计数器为空 + `no_counter`（P6）——
//! 不声称 K3 的计数器，也不允许静默空采集。K1 后续转 Ga 时只改本文件，不改 engine。

use rvbench_worker_cli::metal::{
    BoardProfile, CaptureBudget, ChipDescriptor, ChipStatus, ClusterKind, ContextDecl,
    CounterValue, CpuFacts, DerivedValue, ExecutionSet, MeasurementSet, ToolchainSet, TopologySet,
    profile::parse_cpus,
};

use rvbench_worker_cli::metal::profile::AffinityDecl;

use super::CapturePlan;
use crate::config::SpacemitBoardConfig;

/// 芯片生命周期：Legacy = 可用但不作为验收目标，能力/计数器按 profile 如实声明。
pub const STATUS: ChipStatus = ChipStatus::Legacy;
/// wire backend（K1 的 wire 身份仍在，§7.4：不删除 K1）。
pub const WIRE_BACKEND: Option<&'static str> = Some("k1");

/// K1 不采计数器：空计划（capture 直接返回 `no_counter`，不跑 perf）。
pub const CAPTURE: CapturePlan = CapturePlan::NONE;

/// K1 的空派生函数（保留给 `CapturePlan` 的类型完整性；K1 没有 counters 就没有 derived）。
pub fn derive(_counters: &[CounterValue], _wall_ms: Option<f64>) -> Vec<DerivedValue> {
    Vec::new()
}

/// K1 的 BoardProfile：单簇单 context；`cpus` 由配置决定。
pub fn profile(identity: &'static ChipDescriptor, config: &SpacemitBoardConfig) -> BoardProfile {
    let configured = config.cpus.as_deref();
    // 旧 hardware.rs：配置了 cpus 就按它展开簇；没配置就数 /proc/cpuinfo（不信 cpuset 限制的
    // available_parallelism）。
    let cluster_cpus = configured
        .and_then(parse_cpus)
        .unwrap_or_else(|| (0..all_cpus() as i64).collect());
    // 旧 hardware.rs 的 `child` 语义：只有真的会绑核时才声明 affinity（cpus 或 ai_thread）。
    let ai_thread = config.ai_thread.unwrap_or(false);
    let affinity = (configured.is_some() || ai_thread).then(|| AffinityDecl {
        cluster: Some("cpu".to_string()),
        ai_thread,
    });
    BoardProfile {
        identity,
        execution: ExecutionSet {
            contexts: vec![{
                let mut context = ContextDecl::new("x100").cluster("cpu");
                if let Some(cpus) = configured {
                    context = context.cpus(cpus);
                }
                context
            }],
            affinity,
            isolation: Some("process-group".to_string()),
        },
        topology: TopologySet::single(
            "cpu",
            ClusterKind::Unknown,
            cluster_cpus,
            CpuFacts {
                arch: "riscv64".to_string(),
                isa: None,
                vlen_bits: None,
            },
        ),
        measurement: MeasurementSet {
            spec: "hw/1".to_string(),
            pmu: None,
            counters: Vec::new(),
            derived: Vec::new(),
            capture: CaptureBudget::default(),
            // P6：counters 为空必须显式声明，不允许静默空采集。
            no_counter: true,
        },
        toolchain: ToolchainSet {
            collector: Some("perf".to_string()),
            compiler: Some("cc".to_string()),
            fingerprint: None,
        },
    }
}

/// 拓扑的逻辑 CPU 数：优先数 /proc/cpuinfo（`available_parallelism` 在 K3 上受 cpuset
/// 限制只报 8，旧 `hw/mod.rs::cpus_total` 因此不信它）。
fn all_cpus() -> usize {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .map(|body| {
            body.lines()
                .filter(|line| line.starts_with("processor"))
                .count()
        })
        .filter(|count| *count > 0)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|count| count.get())
                .unwrap_or(1)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_CHIP: ChipDescriptor = ChipDescriptor::new(
        "spacemit-k1",
        "spacemit",
        "K1 (test)",
        ChipStatus::Legacy,
        Some("k1"),
    );

    #[test]
    fn configured_cpus_pin_the_single_context_and_cluster() {
        let config = SpacemitBoardConfig {
            cpus: Some("0-3".to_string()),
            ..SpacemitBoardConfig::default()
        };
        let profile = profile(&TEST_CHIP, &config);
        profile
            .validate(TEST_CHIP.id)
            .expect("K1 profile must pass P1-P6");
        assert_eq!(profile.topology.clusters.len(), 1);
        assert_eq!(profile.topology.clusters[0].id, "cpu");
        assert_eq!(profile.topology.clusters[0].kind, ClusterKind::Unknown);
        assert_eq!(profile.topology.cpus_total, 4);
        assert_eq!(profile.execution.contexts.len(), 1);
        assert_eq!(profile.execution.contexts[0].cpus.as_deref(), Some("0-3"));
        assert_eq!(profile.execution.contexts[0].ai_thread, None);
        assert!(profile.measurement.counters.is_empty());
        assert!(profile.measurement.no_counter);
        assert_eq!(profile.measurement.capture, CaptureBudget::default());
    }

    #[test]
    fn without_config_the_cpu_count_comes_from_proc_cpuinfo() {
        let config = SpacemitBoardConfig::default();
        let profile = profile(&TEST_CHIP, &config);
        profile
            .validate(TEST_CHIP.id)
            .expect("K1 profile must pass P1-P6");
        assert!(profile.topology.cpus_total >= 1);
        assert_eq!(
            profile.topology.cpus_total as usize,
            profile.topology.clusters[0].cpus.len()
        );
        assert_eq!(profile.execution.contexts[0].cpus, None, "未配置就不绑核");
        assert_eq!(profile.execution.affinity, None);
    }

    #[test]
    fn ai_thread_from_config_is_declared_on_the_execution_set() {
        let config = SpacemitBoardConfig {
            cpus: Some("0-3".to_string()),
            ai_thread: Some(true),
            ..SpacemitBoardConfig::default()
        };
        let profile = profile(&TEST_CHIP, &config);
        let affinity = profile.execution.affinity.expect("affinity declared");
        assert_eq!(affinity.cluster.as_deref(), Some("cpu"));
        assert!(affinity.ai_thread);
    }
}
