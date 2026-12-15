//! 机器事实接口：`Metal` / `ChipDescriptor` / `BoardProfile` / `CommandHost` / `Affinity`。
//!
//! 设计边界（PLAN v3 §5）：
//! - 只回答"这台机器怎么跑命令、有哪些簇与计数器"，不认识 `JobRequest` / `RuntimeDecl`；
//! - 不依赖 wire（本 crate 不依赖 `rvbench-worker-contract`、axum、rusqlite）；
//! - `ChipDescriptor.wire_backend` 是唯一与 wire 有关的字段，且只是字符串，
//!   由 engine 解析成 `BackendId`，解析失败即 `WireBackendMissing`。
//!
//! 模块：
//! - [`chip`]：`ChipId` / `ChipStatus` / `ChipDescriptor`（芯片身份）；
//! - [`profile`]：五个 profile set + 派生视图 + P1–P6 校验；
//! - [`machine`]：`CommandHost` / `Invocation` / `Deadline` / `Metal` / `Affinity` / `HostFacts`；
//! - [`capture`]：`CaptureBudget` / `Capture`（wire-free 的采集结果）；
//! - [`process`]：进程组隔离、超时与有界输出读取（唯一允许出现 unsafe 的模块，红线 11）；
//! - [`testing`]：`FakeMetal`（engine 的防污染阀，§5.7）。

pub mod capture;
pub mod chip;
pub mod machine;
pub mod process;
pub mod profile;
pub mod testing;

pub use capture::{
    Capture, CaptureBudget, CaptureScope, ClusterCapture, CounterValue, DerivedValue,
    MAX_CAPTURE_SAMPLES,
};
pub use chip::{ChipDescriptor, ChipId, ChipStatus};
pub use machine::{
    Affinity, AffinityPlan, AffinityRequest, CommandHost, Deadline, HostFacts, Invocation, Metal,
};
pub use process::{DEFAULT_LIMIT_BYTES, OutputLimits, ProcessOutput};
pub use profile::{
    AffinityDecl, BoardProfile, BoardProperties, Cluster, ClusterKind, ContextDecl, CounterDecl,
    CpuFacts, DerivedDecl, ExecutionSet, IdentitySet, MeasurementSet, PhysicalCluster, PmuFacts,
    ProfileError, Requirement, ToolchainSet, TopologySet, unmet,
};
pub use testing::FakeMetal;

#[cfg(test)]
mod reexport_tests {
    use crate::{AffinityDecl, CaptureScope, DEFAULT_LIMIT_BYTES, OutputLimits, PhysicalCluster};

    #[test]
    fn top_level_reexports_are_accessible() {
        assert_eq!(DEFAULT_LIMIT_BYTES, 256 * 1024);
        assert_eq!(OutputLimits::default().stdout, DEFAULT_LIMIT_BYTES);
        assert_eq!(OutputLimits::default().stderr, DEFAULT_LIMIT_BYTES);
        let _scope = CaptureScope::default();
        let _affinity = AffinityDecl {
            cluster: None,
            ai_thread: false,
        };
        let _pc = PhysicalCluster {
            id: "c0".into(),
            cpus: vec![0],
        };
    }
}
