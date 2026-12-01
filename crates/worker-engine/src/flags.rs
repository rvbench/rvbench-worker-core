//! 运行期 ops flag 注册表（PLAN §8）。
//!
//! 唯一注册表在 engine；厂家不得定义第二套（`grep -rn FlagSpec vendors/` 为空）。
//! `flags.rs` 不 import wire 类型（F3）。
//!
//! **W50 落地**：本文件由 W50 填充。

/// L9: 占位类型，W50 用真正的 `FlagKey` 替换。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FlagKey {}

/// 占位：W50 用真正的 `FlagSpec` 替换。
#[derive(Clone, Debug)]
pub struct FlagSpec {}

/// 占位：W50 用真正的 `Flags` 替换。
#[derive(Clone, Debug, Default)]
pub struct Flags {}
