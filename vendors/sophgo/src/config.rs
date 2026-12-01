//! Sophgo 配置：engine 通用段（`#[serde(flatten)]`）+ 最小 `board` 段（Q5）。
//!
//! Planned 骨架只认 `board.chip`；不引入任何 provider 块（Provider 待定），
//! 未知的 board 键直接启动失败，不给"配了但没生效"留空间。

use std::collections::BTreeMap;

use rvbench_worker_cli::engine::EngineConfig;
use rvbench_worker_cli::serde::{Deserialize, Serialize};

/// 板级配置（新格式的 `board` 段）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde", deny_unknown_fields, default)]
pub struct SophgoBoardConfig {
    /// 芯片 id：`sophgo-sg2044`（新格式，PLAN §7.2）。
    #[serde(default)]
    pub chip: Option<String>,
    /// 板级环境变量（所有子进程合并，runtime 自己的 env 覆盖同名键）。
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
}

impl SophgoBoardConfig {
    /// 新格式的便利构造器（单测与 `config.example.json` 用）。
    pub fn new(chip: impl Into<String>) -> Self {
        Self {
            chip: Some(chip.into()),
            ..Self::default()
        }
    }

    /// 解析芯片 id；未配置返回 `None`（由 `vendor::open` 报显式错误）。
    pub fn chip_id(&self) -> Option<&str> {
        self.chip.as_deref()
    }
}

/// 厂家完整配置：engine 通用段（flatten）+ board（PLAN §5.4 / §7.1）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde")]
pub struct SophgoConfig {
    #[serde(flatten)]
    pub engine: EngineConfig,
    /// 板级选择；整个字段可缺省（缺省时启动报"board.chip 必须指向已编入的芯片"）。
    #[serde(default)]
    pub board: SophgoBoardConfig,
}
