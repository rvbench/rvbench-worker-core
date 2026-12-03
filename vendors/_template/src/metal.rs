//! 通用 `Metal` 实现：跑命令 + 空采集。**板级差异不在这里**，只在 `chips/` 的 profile。
//!
//! 真实厂家通常从本文件开始改两处：
//! 1. `run_captured()`：绑核 / 环境 / cgroup 等执行细节（参考 vendors/spacemit/src/metal.rs
//!    的 `Affinity` 策略）；
//! 2. `capture()`：用 `budget` 跑 perf 或读加速器计数器（参考 vendors/spacemit/）。
//!
//! 进程超时、进程组隔离与**有界输出读取**由 metal-interface 的 `process::run_bounded`
//! 统一负责（红线 11 唯一允许 unsafe 的地方），厂家不要自己写 setsid / kill / 读管道。

use std::process::Command;

use rvbench_worker_cli::anyhow::Result;
use rvbench_worker_cli::metal::process;
use rvbench_worker_cli::metal::{
    BoardProfile, Capture, CaptureBudget, ChipDescriptor, CommandHost, HostFacts, Invocation,
    Metal, OutputLimits, ProcessOutput,
};

/// 一个最小 Metal：descriptor + profile 是数据，命令执行复用共享机制。
pub struct ExampleMetal {
    descriptor: &'static ChipDescriptor,
    profile: BoardProfile,
}

impl ExampleMetal {
    pub fn new(descriptor: &'static ChipDescriptor, profile: BoardProfile) -> Self {
        Self {
            descriptor,
            profile,
        }
    }
}

impl CommandHost for ExampleMetal {
    /// 跑命令并返回有界捕获的 [`ProcessOutput`]：超时/非零退出都在数据里，
    /// 由调用方按 FINAL §7.2 分类；兼容门面 `run()` 由 trait 提供。
    fn run_captured(
        &self,
        invocation: &Invocation<'_>,
        limits: OutputLimits,
    ) -> Result<ProcessOutput> {
        let mut command = Command::new(invocation.program);
        command.args(invocation.args).current_dir(invocation.dir);
        for (key, value) in invocation.env {
            command.env(key, value);
        }
        process::run_bounded(&mut command, invocation.timeout, limits)
    }
}

impl Metal for ExampleMetal {
    fn descriptor(&self) -> &'static ChipDescriptor {
        self.descriptor
    }

    fn profile(&self) -> &BoardProfile {
        &self.profile
    }

    /// 模板不采计数器（profile 声明了 `no_counter`）：返回空采集 + 原因，
    /// 不用 0 冒充读数（PLAN §5.2 的 "supported=false" 精神）。
    fn capture(&self, _invocation: &Invocation<'_>, _budget: CaptureBudget) -> Result<Capture> {
        Ok(Capture {
            reason: Some("example vendor: no counter capture (profile declares no_counter)".into()),
            ..Capture::default()
        })
    }

    fn facts(&self) -> HostFacts {
        HostFacts {
            kernel: std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .ok()
                .map(|text| text.trim().to_string()),
            arch: std::env::consts::ARCH.to_string(),
            perf_version: None,
            extra: Default::default(),
        }
    }
}
