//! SpacemiT（进迭）worker：K1 / K3 / K5 三芯片 metal + 板级 profile（PLAN v3 §7）。
//!
//! **worker-core 是非厂家实现无关的共享内核仓**（FINAL §1.1/§1.6）：本目录只保留
//! 板级事实（chips）与 Metal（跑命令 / 跑 perf），不再携带任何具体 runtime 实现。
//! 真实 runtime（llvm / triton）由 `runtime-spine-runtime` 的 `runtime-host` 以
//! `Box<dyn RuntimeProvider>` 注入；fork 在 R05 的 `vendors/spacemit` 里声明并组装。
//!
//! 模块边界：
//! - [`chips`]：每芯片一份数据（`BoardProfile` + 采集计划），板级差异只在这里；
//! - [`config`]：`SpacemitConfig`（engine flatten + board）；
//! - [`metal`]：通用 `Metal` / `CommandHost` / `Affinity` 实现（跑命令、跑 perf）；
//! - [`providers`]：**空 provider 骨架**（与 zhihe / sophgo 相同；真实 runtime 在 fork 注入）；
//! - [`vendor`]：`CHIPS` + `open()` + `providers()` + 三种显式失败 + `SpacemitVendor` 入口。
//!
//! `main.rs` 是 PLAN §7.7 的薄入口：`worker_cli::main::<SpacemitVendor>()`。

pub mod chips;
pub mod config;
pub mod metal;
pub mod providers;
pub mod vendor;

pub use vendor::{CHIPS, SpacemitVendor, open, providers};
