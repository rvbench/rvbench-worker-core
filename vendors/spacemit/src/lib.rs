//! SpacemiT（进迭）worker：K1 / K3 / K5 三芯片 metal + 板级 profile + llvm provider（PLAN v3 §7）。
//!
//! 模块边界：
//! - [`chips`]：每芯片一份数据（`BoardProfile` + 采集计划），板级差异只在这里；
//! - [`config`]：`SpacemitConfig`（engine flatten + board + provider 块）；
//! - [`metal`]：通用 `Metal` / `CommandHost` / `Affinity` 实现（跑命令、跑 perf）；
//! - [`providers`]：厂家 provider。本轮实现 `llvm`（旧 `spacemit-ep` 已按 D4 改名）；
//! - [`vendor`]：`CHIPS` + `open()` + `providers()` + 三种显式失败 + `SpacemitVendor` 入口。
//!
//! `main.rs` 是 PLAN §7.7 的薄入口：`worker_cli::main::<SpacemitVendor>()`。

pub mod chips;
pub mod config;
pub mod metal;
pub mod providers;
pub mod vendor;

#[cfg(feature = "provider-llvm")]
pub use providers::llvm::{HARNESS_OPS, Llvm, NATIVE_BINARY};
pub use vendor::{CHIPS, SpacemitVendor, open, providers};
