//! Runtime provider 合同：`RuntimeProvider` / `Prepared` / `Probe` / `Bench` / `Registry`。
//!
//! 依赖方向（PLAN v3 §2.4）：`runtime-interface` → `metal-interface` + `worker-contract`。
//! provider 只拿 `CommandHost`，看不到 `BoardProfile`，因此可以跨厂家复用。
//!
//! 模块：
//! - [`provider`]：`RuntimeProvider` trait 与三个 phase 的返回类型；
//! - [`registry`]：按 runtime id 选 provider（版本 pin 只影响兼容性，不影响选择）；
//! - [`evidence`]：`artifact` / `phase` / `evaluation` / `validate_shape`。

pub mod evidence;
pub mod provider;
pub mod registry;

pub use evidence::{artifact, evaluation, phase, validate_shape};
pub use provider::{Bench, Prepared, Probe, RuntimeProvider};
pub use registry::Registry;
