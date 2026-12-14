//! SpacemiT K3（Ga）：五段 board profile + K3 事件表与派生公式（PLAN v3 §7.3）。
//!
//! `spec` 作为 K3 测量语义的唯一来源（由 `worker-engine` 的 `pipeline.rs` / `feedback.rs` /
//! `trace.rs` 统一透传）：本仓 `vendors/spacemit/src/metal.rs` 尚未启用 ROI 门控
//! （`roi_gated` 恒为 `false`，保持全进程 `perf stat` 口径），因此维持 `hw/1`；
//! 当下游厂家 fork（如 `rvbench-worker-spacemit`）在 K3 上启用真实 ROI 门控采集时，
//! 应在本处明确升为 `hw/2`（符合 P4 `^hw/[0-9]+$`），上层将自动一致透传。

use rvbench_worker_cli::metal::{
    BoardProfile, CaptureBudget, ChipDescriptor, ChipStatus, ClusterKind, ContextDecl, CounterDecl,
    CounterValue, CpuFacts, DerivedDecl, DerivedValue, ExecutionSet, MeasurementSet, ToolchainSet,
    TopologySet,
};

use rvbench_worker_cli::metal::profile::AffinityDecl;

use super::CapturePlan;

/// 芯片生命周期：Ga = 完整 profile、可注册、可采计数器。
pub const STATUS: ChipStatus = ChipStatus::Ga;
/// wire 的 backend 字符串（不是 wire 枚举；engine 装配期解析成 `BackendId`）。
pub const WIRE_BACKEND: Option<&'static str> = Some("k3");

/// (扁平名, perf 事件名, 单位)，顺序即上报顺序。迁自旧 `hw/perf.rs::EVENTS`。
///
/// 12 个硬件事件 = 文档口径的上限。`cycles`/`instructions` 在 X100 上占专用槽位，
/// 其余事件共享 14 个通用槽位，超过就会多路复用、把数值外推成估算值。
pub const EVENTS: &[(&str, &str, &str)] = &[
    ("cycles", "cycles", "count"),
    ("instructions", "instructions", "count"),
    ("branches", "branches", "count"),
    ("branch_misses", "branch-misses", "count"),
    ("l1d_loads", "L1-dcache-loads", "count"),
    ("l1d_load_misses", "L1-dcache-load-misses", "count"),
    ("l1i_misses", "L1-icache-load-misses", "count"),
    ("dtlb_loads", "dTLB-loads", "count"),
    ("dtlb_stores", "dTLB-stores", "count"),
    ("dtlb_store_misses", "dTLB-store-misses", "count"),
    ("itlb_misses", "iTLB-load-misses", "count"),
    (
        "stalled_cycles_frontend",
        "stalled-cycles-frontend",
        "count",
    ),
];

/// 只上报、不参与派生的事件。迁自旧 `hw/perf.rs::EXTRA`。
///
/// `stalled-cycles-backend` 在 K3 上只有指针追逐场景的 0.06%，与 x86 语义相反，
/// 带 `semantics_unverified` 一起上报，让前端知道"有这个数但别拿它下结论"。
pub const EXTRA: &[(&str, &str, &str)] = &[
    ("stalled_cycles_backend", "stalled-cycles-backend", "count"),
    ("task_clock", "task-clock", "ms"),
];

/// 本机没有相应计数器、但前端需要画灰块的单元；永远 `supported: false`。
/// 迁自旧 `hw/perf.rs::ABSENT`。
pub const ABSENT: &[(&str, &str)] = &[
    ("l2_cache_misses", "no_counter_on_k3"),
    ("l2_cache_references", "no_counter_on_k3"),
    ("ddr_bytes", "needs_ddrc_register"),
    ("bus_transactions", "needs_soc_pmu"),
];

/// perf 能同时开的事件上限（含软件事件）。超限即报错，不静默复用。
pub const MAX_EVENTS: usize = 14;

/// capture 默认预算：与旧 `HwConfig::default()` 一致（PLAN §7.3，spec 不 bump）。
pub const CAPTURE_BUDGET: CaptureBudget = CaptureBudget {
    enabled: true,
    samples: 3,
    repeat_above_ms: 5000.0,
    budget_ms: 120_000.0,
    timeout_secs: 300,
    clusters: None,
    events: None,
    roi_gated: false,
};

/// K3 的采集计划：事件表 + 恒不可测单元 + 派生公式。
pub const CAPTURE: CapturePlan = CapturePlan {
    events: EVENTS,
    extra: EXTRA,
    absent: ABSENT,
    max_events: MAX_EVENTS,
    derive,
};

/// K3 的 BoardProfile：identity / execution / topology / measurement / toolchain 五段。
///
/// 簇顺序是拓扑顺序（X100 在前、A100 在后）；"执行簇优先"是 capture 的事
/// （见 `metal::SpacemitMetal` 的采样顺序），不在 profile 里重排。
pub fn profile(identity: &'static ChipDescriptor) -> BoardProfile {
    BoardProfile {
        identity,
        execution: ExecutionSet {
            contexts: vec![
                ContextDecl::new("x100").cpus("0-7").cluster("X100"),
                ContextDecl::new("a100")
                    .cpus("8-15")
                    .ai_thread(true)
                    .cluster("A100"),
            ],
            affinity: Some(AffinityDecl {
                cluster: Some("A100".to_string()),
                ai_thread: true,
            }),
            isolation: Some("process-group".to_string()),
        },
        topology: TopologySet::dual_cluster(
            ("X100", ClusterKind::Performance, 8),
            ("A100", ClusterKind::Efficiency, 8),
            CpuFacts {
                arch: "riscv64".to_string(),
                isa: Some("rv64gcv".to_string()),
                vlen_bits: Some(256),
            },
            Some(4),
        ),
        measurement: MeasurementSet {
            spec: "hw/1".to_string(),
            pmu: None,
            counters: counters(),
            derived: derived(),
            capture: CAPTURE_BUDGET,
            no_counter: false,
        },
        toolchain: ToolchainSet {
            collector: Some("perf".to_string()),
            compiler: Some("cc".to_string()),
            fingerprint: Some(
                "collector=perf --version; compiler=cc --version (first line)".to_string(),
            ),
        },
    }
}

/// 事件表 -> profile 的 counters（名字 + perf 事件；单位在 [`CAPTURE`] 里）。
pub fn counters() -> Vec<CounterDecl> {
    EVENTS
        .iter()
        .chain(EXTRA)
        .map(|(name, event, _unit)| CounterDecl::event(name, event))
        .collect()
}

/// 派生值声明。口径只在这里定义一次（旧 `hw/perf.rs::Sample` 的五个字段）。
pub fn derived() -> Vec<DerivedDecl> {
    vec![
        DerivedDecl {
            name: "ipc",
            unit: Some("ratio"),
        },
        DerivedDecl {
            name: "l1d_miss_rate",
            unit: Some("ratio"),
        },
        DerivedDecl {
            name: "stall_ratio",
            unit: Some("ratio"),
        },
        DerivedDecl {
            name: "branch_miss_rate",
            unit: Some("ratio"),
        },
        DerivedDecl {
            name: "core_busy",
            unit: Some("ratio"),
        },
    ]
}

/// 由中位计数与墙钟算派生值；分母缺失或为 0 就留 `None`，不补 0（旧 `perf::derive`）。
pub fn derive(counters: &[CounterValue], wall_ms: Option<f64>) -> Vec<DerivedValue> {
    let get = |name: &str| {
        counters
            .iter()
            .find(|counter| counter.name == name)
            .and_then(|counter| counter.value)
    };
    let ratio = |numerator: Option<f64>, denominator: Option<f64>| match (numerator, denominator) {
        (Some(numerator), Some(denominator)) if denominator > 0.0 => Some(numerator / denominator),
        _ => None,
    };
    let value = |name: &'static str, value: Option<f64>| DerivedValue {
        name: name.to_string(),
        unit: Some("ratio"),
        value,
        insufficient: None,
    };
    vec![
        value("ipc", ratio(get("instructions"), get("cycles"))),
        value(
            "l1d_miss_rate",
            ratio(get("l1d_load_misses"), get("l1d_loads")),
        ),
        value(
            "stall_ratio",
            ratio(get("stalled_cycles_frontend"), get("cycles")),
        ),
        value(
            "branch_miss_rate",
            ratio(get("branch_misses"), get("branches")),
        ),
        // task-clock 单位是毫秒；多线程进程可以超过墙钟，按 100% 截断。
        value(
            "core_busy",
            ratio(get("task_clock"), wall_ms).map(|value| value.min(1.0)),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_CHIP: ChipDescriptor = ChipDescriptor::new(
        "spacemit-k3",
        "spacemit",
        "K3 (test)",
        ChipStatus::Ga,
        Some("k3"),
    );

    fn counter(name: &str, value: f64) -> CounterValue {
        CounterValue {
            name: name.to_string(),
            unit: None,
            supported: true,
            value: Some(value),
            reason: None,
        }
    }

    #[test]
    fn event_table_is_the_old_perf_table() {
        assert_eq!(EVENTS.len(), 12);
        assert_eq!(EXTRA.len(), 2);
        assert_eq!(MAX_EVENTS, EVENTS.len() + EXTRA.len());
        assert_eq!(EVENTS[0], ("cycles", "cycles", "count"));
        assert_eq!(EVENTS[3], ("branch_misses", "branch-misses", "count"));
        assert_eq!(EXTRA[1], ("task_clock", "task-clock", "ms"));
        assert_eq!(ABSENT.len(), 4);
        assert!(ABSENT.contains(&("l2_cache_misses", "no_counter_on_k3")));
    }

    #[test]
    fn counters_declare_every_measured_event_without_absent_ones() {
        let counters = counters();
        assert_eq!(counters.len(), MAX_EVENTS);
        assert_eq!(counters[0].name, "cycles");
        assert_eq!(counters[0].event, Some("cycles"));
        assert!(counters.iter().all(|counter| counter.event.is_some()));
        // ABSENT 单元不能进 counters：CounterDecl 需要 event/selector（P5）。
        assert!(
            !counters
                .iter()
                .any(|counter| counter.name == "l2_cache_misses")
        );
    }

    #[test]
    fn derived_ratios_leave_gaps_and_cap_core_busy() {
        let counters = vec![
            counter("cycles", 100.0),
            counter("instructions", 70.0),
            counter("task_clock", 900.0),
        ];
        let derived = derive(&counters, Some(426.0));
        let by_name = |name: &str| {
            derived
                .iter()
                .find(|value| value.name == name)
                .and_then(|value| value.value)
        };
        assert!((by_name("ipc").unwrap() - 0.7).abs() < 1e-9);
        assert_eq!(
            by_name("l1d_miss_rate"),
            None,
            "没有 L1D loads 就没有缺失率"
        );
        assert_eq!(by_name("stall_ratio"), None);
        assert_eq!(by_name("branch_miss_rate"), None);
        assert!((by_name("core_busy").unwrap() - 1.0).abs() < 1e-9);
        // 分母为 0 同样留空。
        let zero = derive(
            &[counter("cycles", 0.0), counter("instructions", 1.0)],
            None,
        );
        assert_eq!(zero[0].value, None);
    }

    #[test]
    fn profile_passes_p1_to_p6_and_carries_both_clusters() {
        let profile = profile(&TEST_CHIP);
        profile
            .validate(TEST_CHIP.id)
            .expect("K3 profile must pass P1-P6");
        assert_eq!(profile.measurement.spec, "hw/1");
        assert!(!profile.measurement.no_counter);
        assert_eq!(profile.measurement.counters.len(), MAX_EVENTS);
        assert_eq!(profile.measurement.derived.len(), 5);
        assert_eq!(profile.measurement.capture, CaptureBudget::default());
        assert_eq!(profile.topology.cpus_total, 16);
        assert_eq!(profile.topology.cpu.arch, "riscv64");
        assert_eq!(profile.topology.clusters[0].id, "X100");
        assert_eq!(
            profile.topology.clusters[0].cpus,
            (0_i64..8).collect::<Vec<_>>()
        );
        assert_eq!(profile.topology.clusters[1].id, "A100");
        assert_eq!(
            profile.topology.clusters[1].cpus,
            (8_i64..16).collect::<Vec<_>>()
        );
        assert_eq!(profile.topology.clusters[1].kind, ClusterKind::Efficiency);
        assert_eq!(profile.execution.contexts[0].cpus.as_deref(), Some("0-7"));
        assert_eq!(profile.execution.contexts[1].cpus.as_deref(), Some("8-15"));
        assert_eq!(profile.execution.contexts[1].ai_thread, Some(true));
        assert_eq!(profile.toolchain.collector.as_deref(), Some("perf"));
        assert!(profile.toolchain.compiler.is_some());
    }
}
