//! 两颗假芯片的板级数据（PLAN v3 §4.4 的模板内容）：
//!
//! - `example-a`：**Ga**，有 wire 身份，有 **1 个 BoardProfile**（真正能跑的示例）；
//! - `example-b`：**Planned**，只有 descriptor，没有 profile（Q5：启动必须报 ChipUnsupported）。
//!
//! 复制为真实厂家后：把 `STATUS_A` / `WIRE_BACKEND_A` 换成真实事实、改 `display_name`，
//! 并把 `profile()` 改成这块板的簇、核数、上下文与采集声明。

use rvbench_worker_cli::metal::{
    BoardProfile, CaptureBudget, ChipDescriptor, ChipStatus, Cluster, ClusterKind, ContextDecl,
    CpuFacts, ExecutionSet, MeasurementSet, ToolchainSet, TopologySet,
};

/// 芯片生命周期（PLAN §5.6）：Ga 能跑；Planned 只有 descriptor。
pub const STATUS_A: ChipStatus = ChipStatus::Ga;
/// Planned 芯片没有 profile（Q5）。
pub const STATUS_B: ChipStatus = ChipStatus::Planned;

/// wire 身份：当前 wire 的 `BackendId` 还是闭集（"k1"/"k3"），新 backend 要等 Track B
/// （ADR 0001）。模板先用 `"k3"` 占位，让复制出来的骨架能真正启动；
/// Track B 落地后改成 `<vendor>-<chip>`。
pub const WIRE_BACKEND_A: Option<&'static str> = Some("k3");
/// Planned 芯片连 wire 身份都还没有（§5.1）。
pub const WIRE_BACKEND_B: Option<&'static str> = None;

/// 模板芯片的簇 id（真实厂家用自己的名字）。
const CLUSTER: &str = "example-cluster";

/// 唯一的 BoardProfile：四个核、一个性能簇、两个执行上下文、不采计数器。
///
/// 为什么默认不采计数器：P6 要求"没有计数器必须声明 no_counter"，而模板没有真实 PMU
/// 事实可抄。要加计数器：在 `measurement.counters` 里加 `CounterDecl::event(...)`，
/// 在 `src/metal.rs` 的 `capture()` 里返回读数，并把 `no_counter` 改成 `false`。
pub fn profile(identity: &'static ChipDescriptor) -> BoardProfile {
    let topology = TopologySet::new(
        vec![Cluster::new(
            CLUSTER,
            ClusterKind::Performance,
            (0..4).collect(),
        )],
        4,
        CpuFacts {
            arch: std::env::consts::ARCH.to_string(),
            isa: None,
            vlen_bits: None,
        },
    );
    BoardProfile {
        identity,
        execution: ExecutionSet {
            contexts: vec![
                ContextDecl::new("example-x").cpus("0-1").cluster(CLUSTER),
                ContextDecl::new("example-a").cpus("2-3").cluster(CLUSTER),
            ],
            affinity: None,
            isolation: None,
        },
        topology,
        measurement: MeasurementSet {
            spec: "hw/1".to_string(),
            pmu: None,
            counters: Vec::new(),
            derived: Vec::new(),
            capture: CaptureBudget::default(),
            no_counter: true,
        },
        toolchain: ToolchainSet {
            collector: None,
            compiler: None,
            fingerprint: None,
        },
    }
}
