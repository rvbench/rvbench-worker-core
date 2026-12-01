//! Sophgo（算能）SG2044 worker 骨架：Planned 芯片，启动即显式 `ChipUnsupported`
//! （PLAN v3 §4.2 / §5.6 / Q5）。
//!
//! 模块边界与 SpacemiT 相同，只是没有 metal/providers 实现：
//! - [`chips`]：每芯片一份 descriptor 事实（Planned 芯片没有 `BoardProfile`）；
//! - [`config`]：`SophgoConfig` = engine 通用段（flatten）+ 最小 `board` 段；
//! - [`providers`]：空 provider（Q5）；
//! - [`vendor`]：`CHIPS` + `open()` 的显式失败 + `SophgoVendor` 入口。

pub mod chips;
pub mod config;
pub mod providers;
pub mod vendor;

pub use vendor::{CHIPS, ChipNotCompiled, ChipUnsupported, SophgoVendor, WireBackendMissing, open};
