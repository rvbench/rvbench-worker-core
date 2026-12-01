//! 芯片身份：厂家内稳定 id + 生命周期状态 + wire 映射（字符串，不是 wire 枚举）。

/// 厂家内稳定 id：`spacemit-k1` / `spacemit-k3` / `spacemit-k5` / `zhihe-a210` / `sophgo-sg2044`。
///
/// 不是 wire 的 `BackendId`。用 `&'static str` 而不是 `String`：`ChipDescriptor` 要在
/// `const` slice 里构造（厂家 `CHIPS` 常量）。
pub type ChipId = &'static str;

/// 芯片生命周期。决定 `open()` 能不能返回 `Metal`、能不能注册、有没有计数器。
///
/// | 状态 | open() | 注册 | 计数器 |
/// | --- | --- | --- | --- |
/// | `Ga` | 返回 Metal | 允许 | 按 profile |
/// | `Legacy` | 返回 Metal | 允许 | 按 profile，可为空 |
/// | `Planned` | 返回 `ChipUnsupported` | 禁止 | — |
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChipStatus {
    /// 完整 profile，可注册、可采计数器（K3）。
    Ga,
    /// 可用但不作为验收目标；能力/计数器按 profile 如实声明（K1）。
    Legacy,
    /// 只有 descriptor；`open()` 必须失败，禁止回退到别的芯片（K5 / A210 / SG2044）。
    Planned,
}

impl ChipStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChipStatus::Ga => "ga",
            ChipStatus::Legacy => "legacy",
            ChipStatus::Planned => "planned",
        }
    }
}

impl std::fmt::Display for ChipStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 芯片元数据。**只做元数据，不持有 `BoardProfile`**：
/// profile 由厂家的 `open(config)` 构造（K1 的 cpus 来自配置、K3 的簇是常量），
/// 用纯函数 `fn() -> BoardProfile` 会把 K1 卡死，也让"同一芯片不同绑定"无法表达。
#[derive(Clone, Copy, Debug)]
pub struct ChipDescriptor {
    pub id: ChipId,
    pub vendor: &'static str,
    pub display_name: &'static str,
    pub status: ChipStatus,
    /// `None` = wire 还没有这个 backend；启动时必须报 `WireBackendMissing`。
    /// 用字符串（`"k1"` / `"k3"`）而不是 wire 枚举，保持 metal-interface 不依赖 wire。
    pub wire_backend: Option<&'static str>,
}

impl ChipDescriptor {
    /// `const` 构造器：厂家的 `CHIPS` 常量用它拼 `&'static [ChipDescriptor]`。
    pub const fn new(
        id: ChipId,
        vendor: &'static str,
        display_name: &'static str,
        status: ChipStatus,
        wire_backend: Option<&'static str>,
    ) -> Self {
        Self {
            id,
            vendor,
            display_name,
            status,
            wire_backend,
        }
    }

    /// `Planned` 芯片必须没有 wire 身份（§7.5）：它连 wire 都还没定义。
    pub const fn is_planned(&self) -> bool {
        matches!(self.status, ChipStatus::Planned)
    }
}
