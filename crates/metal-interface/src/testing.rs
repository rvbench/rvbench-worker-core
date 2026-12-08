//! FakeMetal：engine 的防污染阀（PLAN v3 §5.7）。
//!
//! 两个 context、一个 cluster、两个 counter、一个 fake CommandHost。用它跑通：
//! 1. WorkerBuilder 接受非 SpacemiT 的 Metal；
//! 2. /capabilities 的 registration 含 fake 的 backend / board_id；
//! 3. 一次 fake 作业从提交到终态；
//! 4. cargo tree -p rvbench-worker-engine 里没有 spacemit/zhihe/sophgo。
//!
//! 这是"engine 不依赖厂家"的唯一硬证据。

use anyhow::Result;
use std::{process::Command, sync::Mutex};

use crate::capture::{
    Capture, CaptureBudget, CaptureScope, ClusterCapture, CounterValue, DerivedValue,
};
use crate::chip::{ChipDescriptor, ChipStatus};
use crate::machine::{CommandHost, HostFacts, Invocation, Metal};
use crate::process::{self, OutputLimits, ProcessOutput};
use crate::profile::{
    AffinityDecl, BoardProfile, Cluster, ClusterKind, ContextDecl, CounterDecl, CpuFacts,
    DerivedDecl, ExecutionSet, MeasurementSet, ToolchainSet, TopologySet,
};

/// 假芯片的 descriptor（不是任何真实厂家）。
pub const FAKE_CHIP: ChipDescriptor =
    ChipDescriptor::new("fake-chip", "fake", "Fake Chip", ChipStatus::Ga, Some("k3"));

pub const FAKE_BACKEND: &str = "k3";
pub const FAKE_BOARD_ID: &str = "fake-board";
pub const FAKE_CONTEXTS: &[&str] = &["fake-x", "fake-a"];
pub const FAKE_COUNTERS: &[&str] = &["fake.cycles", "fake.instructions"];

/// 一个非厂家的 Metal 实现。
pub struct FakeMetal {
    profile: BoardProfile,
    runs: Mutex<Vec<String>>,
}

impl Default for FakeMetal {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeMetal {
    pub fn new() -> Self {
        let topology = TopologySet::new(
            vec![Cluster::new(
                "fake-cluster",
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
        let measurement = MeasurementSet {
            spec: "hw/1".to_string(),
            pmu: None,
            counters: vec![
                CounterDecl::event("fake.cycles", "cycles"),
                CounterDecl::event("fake.instructions", "instructions"),
            ],
            derived: vec![DerivedDecl {
                name: "fake.ipc",
                unit: Some("ratio"),
            }],
            capture: CaptureBudget::default(),
            no_counter: false,
        };
        let profile = BoardProfile {
            identity: &FAKE_CHIP,
            execution: ExecutionSet {
                contexts: vec![
                    ContextDecl::new("fake-x")
                        .cpus("0-1")
                        .cluster("fake-cluster"),
                    ContextDecl::new("fake-a")
                        .cpus("2-3")
                        .cluster("fake-cluster"),
                ],
                affinity: Some(AffinityDecl {
                    cluster: Some("fake-cluster".to_string()),
                    ai_thread: false,
                }),
                isolation: None,
            },
            topology,
            measurement,
            toolchain: ToolchainSet {
                collector: Some("perf".to_string()),
                compiler: Some("cc".to_string()),
                fingerprint: None,
            },
        };
        Self {
            profile,
            runs: Mutex::new(Vec::new()),
        }
    }

    /// 记录下来的命令行（engine 测试用来断言"确实跑了命令"）。
    pub fn runs(&self) -> Vec<String> {
        self.runs
            .lock()
            .map(|runs| runs.clone())
            .unwrap_or_default()
    }
}

impl CommandHost for FakeMetal {
    /// 记录命令行后**真实执行**它（宿主上跑普通进程；不绑核、不采集）。
    ///
    /// 真实执行让 engine 的集成测试可以用一段 shell "候选程序"跑完
    /// argv -> 输出 -> worker 校验的整条链路，而不是让 fake 返回一句固定文本。
    /// 有界读取/超时/进程组隔离都复用 [`process::run_bounded`]。
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        if let Ok(mut runs) = self.runs.lock() {
            runs.push(format!(
                "{} {}",
                invocation.program,
                invocation.args.join(" ")
            ));
        }
        let mut command = Command::new(invocation.program);
        command.args(invocation.args).current_dir(invocation.dir);
        for (key, value) in invocation.env {
            command.env(key, value);
        }
        process::run_bounded(&mut command, invocation.timeout, limits)
    }
}

impl Metal for FakeMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        &FAKE_CHIP
    }

    fn profile(&self) -> &BoardProfile {
        &self.profile
    }

    fn capture(&self, _invocation: &Invocation<'_>, _budget: CaptureBudget) -> Result<Capture> {
        let counters = FAKE_COUNTERS
            .iter()
            .map(|name| CounterValue {
                name: (*name).to_string(),
                unit: None,
                supported: true,
                value: Some(1.0),
                reason: None,
            })
            .collect::<Vec<_>>();
        Ok(Capture {
            scope: CaptureScope {
                cluster: Some("fake-cluster".to_string()),
                duration_ms: Some(1.0),
                samples: 1,
                cv_max: Some(0.0),
            },
            clusters: vec![ClusterCapture {
                id: "fake-cluster".to_string(),
                kind: ClusterKind::Performance,
                sampled: true,
                counters: counters.clone(),
                derived: vec![DerivedValue {
                    name: "fake.ipc".to_string(),
                    unit: Some("ratio"),
                    value: Some(1.0),
                    insufficient: None,
                }],
                cv: Some(0.0),
                wall_ms: Some(1.0),
                rounds: 1,
            }],
            counters,
            derived: vec![DerivedValue {
                name: "fake.ipc".to_string(),
                unit: Some("ratio"),
                value: Some(1.0),
                insufficient: None,
            }],
            reason: None,
            unstable: false,
            elapsed_ms: 1.0,
            roi_gated: false,
            roi_requested: false,
            roi_degradation: None,
            roi_window_ms: None,
            telemetry_before: None,
            telemetry_after: None,
        })
    }

    fn facts(&self) -> HostFacts {
        HostFacts {
            kernel: Some("fake-kernel".to_string()),
            arch: std::env::consts::ARCH.to_string(),
            perf_version: Some("perf version 6.0".to_string()),
            extra: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_metal_satisfies_the_profile_invariants() {
        let metal = FakeMetal::new();
        metal
            .profile()
            .validate(FAKE_CHIP.id)
            .expect("fake profile must pass P1-P6");
        assert_eq!(metal.descriptor().wire_backend, Some(FAKE_BACKEND));
        assert_eq!(metal.profile().execution.contexts.len(), 2);
        assert_eq!(metal.profile().measurement.counters.len(), 2);
    }

    #[test]
    fn fake_metal_runs_commands_and_records_them() {
        let metal = FakeMetal::new();
        let invocation = Invocation {
            program: "echo",
            args: &["hi"],
            dir: std::path::Path::new("."),
            timeout: std::time::Duration::from_secs(1),
            env: &[],
        };
        let out = metal.run(&invocation).unwrap();
        assert_eq!(out, "hi\n");
        assert_eq!(metal.runs(), vec!["echo hi".to_string()]);

        // run_captured 保留 code / stderr / timeout 事实，交给 engine 分类（FINAL §7.2）。
        let mut failed = Invocation {
            program: "sh",
            args: &["-c", "echo boom >&2; exit 7"],
            dir: std::path::Path::new("."),
            timeout: std::time::Duration::from_secs(1),
            env: &[],
        };
        let output = metal
            .run_captured(&failed, OutputLimits::default())
            .unwrap();
        assert_eq!(output.code, 7);
        assert!(output.stderr.contains("boom"));
        assert!(!output.timed_out);
        // 兼容门面把非零退出变成错误。
        assert!(metal.run(&failed).is_err());
        failed.args = &["-c", "true"];
        assert_eq!(metal.run(&failed).unwrap(), "");
    }

    #[test]
    fn fake_capture_reports_both_counters() {
        let metal = FakeMetal::new();
        let invocation = Invocation {
            program: "true",
            args: &[],
            dir: std::path::Path::new("."),
            timeout: std::time::Duration::from_secs(1),
            env: &[],
        };
        let capture = metal
            .capture(&invocation, CaptureBudget::default())
            .unwrap();
        assert_eq!(capture.counters.len(), 2);
        assert!(capture.counters.iter().all(|c| c.supported));
        assert!(!capture.unstable);
    }
}
