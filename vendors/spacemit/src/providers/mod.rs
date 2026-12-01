//! 厂家 provider 实现（PLAN v3 §7.6）。
//!
//! 本目录随厂家走：harness（adapters/native.c）、编译参数与派发表都是 SpacemiT 的部署事实；
//! provider 只看得到 `CommandHost`，因此同样的实现可以在别的厂家复用（id 已经不带厂家前缀）。
//!
//! 本轮（W11 第 2 部分）只实现 `llvm`（旧 `spacemit-ep`）；`triton` / `ruyi` 在
//! `vendor::providers()` 里显式报错，等 W40。
//!
//! `provider-llvm` feature 关掉时 `llvm` 模块不编入：配置里仍可写 `llvm` 块
//! （类型在 config.rs，永远可解析），但 `vendor::providers()` 会显式报"未编入"。

#[cfg(feature = "provider-llvm")]
pub mod llvm;
