//! 厂家无关的 worker 引擎：`EngineConfig` / `Pipeline` / `Executor` / `Control` / `Http` /
//! `Flags` / `WorkerBuilder`。
//!
//! 硬规则（PLAN v3 §6.2）：
//! - 本 crate **不得**出现任何厂家名或板卡常量（红线 3）；
//! - 准入、状态机、租约、outbox、HTTP 只在这里实现一份，厂家不得复制（红线 12）；
//! - 装配入口是 `WorkerBuilder`，厂家通过 `Metal` + `Box<dyn RuntimeProvider>` 注入。

pub mod config;
pub mod flags;
pub mod pipeline;

pub use config::EngineConfig;
pub use flags::{FlagKey, FlagSpec, Flags};
pub use pipeline::{Catalogue, Pipeline};
