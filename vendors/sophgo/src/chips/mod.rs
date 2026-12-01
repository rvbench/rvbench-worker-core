//! 每芯片一份数据（PLAN v3 §5.2）。
//!
//! Sophgo 骨架是 Planned（Q5）：只登记 descriptor 事实（状态 + wire 身份），
//! **不构造 `BoardProfile`**——profile 只属于真正能运行的芯片。

pub mod sg2044;
