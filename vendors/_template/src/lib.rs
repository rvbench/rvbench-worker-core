//! 厂家骨架：一个最小但**完整**的厂家（PLAN v3 §4.4）。
//!
//! 形状 = **6 个文件、3 个函数、1 个 BoardProfile**：
//! - 6 个文件：Cargo.toml / build.rs / vendor.toml / src/main.rs / src/vendor.rs /
//!   src/chips/example.rs；
//! - 3 个函数：`CHIPS` 常量、`open()`、`providers()`（从 [`vendor`] re-export）；
//! - 1 个 BoardProfile：`example-a` 的板级数据（`chips::example::profile`）。
//!
//! 模块边界与真实厂家相同：板级差异只放 `chips/`，通用机制放 `metal.rs`，
//! 装配在 `worker-cli`。
//!
//! **把本目录复制为 `vendors/<vendor>/` 后，按 README 的 6 个文件清单改名**；
//! 不要在 `vendors/<vendor>/` 之外改任何文件（红线 18）。

pub mod chips;
pub mod config;
pub mod metal;
pub mod providers;
pub mod vendor;

pub use vendor::{CHIPS, ExampleVendor, open};
