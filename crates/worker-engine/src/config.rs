//! 厂家无关的引擎配置（EngineConfig）。
//!
//! 厂家配置用 `#[serde(flatten)] engine: EngineConfig` 组合：通用字段（listen / url /
//! worker_id / board_id / data_dir / kinds / delivery / manager / hw / flags）在这里，
//! 板级字段（board.chip / cpus / ai_thread）与 provider 块在厂家 crate。
//!
//! **W20 落地**：本文件由 W20 填充。

/// 占位：W20 用真正的 `EngineConfig` 替换。留空结构体让 workspace 先编译。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct EngineConfig {}
