//! 每芯片一份板级数据（PLAN v3 §5.2）：芯片差异是数据，不是代码分支。
//!
//! 本模板把两颗假芯片放在同一个模块里，便于一眼看到"1 个 BoardProfile"的形状；
//! 真实厂家通常一颗芯片一个文件（例如 vendors/spacemit/src/chips/k3.rs）。

pub mod example;
