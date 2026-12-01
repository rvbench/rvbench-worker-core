//! 芯片清单 + 打开函数（PLAN v3 §5.4 / §5.6）。
//!
//! Sophgo 是 **Planned 骨架**（Q5）：`CHIPS` 里有 descriptor，`open()` 一律显式失败；
//! 不构造 profile、不写"空 Metal"、不回退到别的芯片。
//!
//! 芯片清单必须写在本文件、且每颗芯片恰好一次——`tools/xtask check` 用
//! "id 键 + 冒号 + 字符串字面量"比对 `vendor.toml` 的 `chips`（红线 20）。

use rvbench_worker_cli::anyhow::{self, Result};
use rvbench_worker_cli::metal::{ChipDescriptor, ChipStatus, Metal};
use rvbench_worker_cli::runtime::RuntimeProvider;

use crate::chips;
use crate::config::{SophgoBoardConfig, SophgoConfig};

/// 厂家 id（与 vendor.toml 的 name 一致）。
pub const VENDOR: &str = "sophgo";

/// SG2044（Planned）：只有 descriptor，没有 profile；`open()` 必须失败（§5.6 / Q5）。
pub const SG2044: ChipDescriptor = ChipDescriptor {
    id: "sophgo-sg2044",
    vendor: VENDOR,
    display_name: "Sophgo SG2044",
    status: chips::sg2044::STATUS,
    wire_backend: chips::sg2044::WIRE_BACKEND,
};

/// 本二进制编入的芯片（feature 决定编入哪些，不是"选唯一芯片"）。
pub const CHIPS: &[ChipDescriptor] = &[SG2044];

/// 按 id 找已编入的芯片（装配校验与单测用）。
pub fn descriptor(chip: &str) -> Option<&'static ChipDescriptor> {
    CHIPS.iter().find(|descriptor| descriptor.id == chip)
}

/// 打开配置选中的芯片：Planned 骨架在任何路径都返回显式错误。
pub fn open(config: &SophgoConfig) -> Result<Box<dyn Metal>> {
    open_with(CHIPS, &config.board)
}

/// 同 [`open`]，但芯片清单可注入。
///
/// 单测用它证明 `WireBackendMissing` / `ChipNotCompiled` 路径也存在：默认二进制里
/// 只有一颗 Planned 芯片，没有这两条路径的真实入口。
fn open_with(
    chips: &'static [ChipDescriptor],
    board: &SophgoBoardConfig,
) -> Result<Box<dyn Metal>> {
    let Some(chip) = board.chip_id() else {
        return Err(anyhow::anyhow!(
            "board config has no chip: set board.chip = \"sophgo-sg2044\""
        ));
    };
    let Some(descriptor) = chips.iter().find(|descriptor| descriptor.id == chip) else {
        return Err(ChipNotCompiled {
            chip: chip.to_string(),
            compiled: chips
                .iter()
                .map(|descriptor| descriptor.id)
                .collect::<Vec<_>>(),
        }
        .into());
    };
    // 顺序：先编译集，再 Planned，再 wire（§5.6）。Planned 优先于 wire：`open()` 返回
    // ChipUnsupported 是更准确的事实（这颗芯片根本没有实现）。
    if descriptor.status == ChipStatus::Planned {
        return Err(ChipUnsupported {
            chip: chip.to_string(),
            status: descriptor.status,
        }
        .into());
    }
    let Some(_wire_backend) = descriptor.wire_backend else {
        return Err(WireBackendMissing {
            chip: chip.to_string(),
        }
        .into());
    };
    // Ga/Legacy 芯片会走到这里：本骨架没有 Metal 实现，仍然显式失败，绝不伪造。
    Err(anyhow::anyhow!(
        "chip {} is {} but vendors/sophgo has no metal implementation yet: descriptor only",
        descriptor.id,
        descriptor.status
    ))
}

/// 配置选了 Planned 芯片：只有 descriptor，没有 metal 实现（PLAN §5.6）。
#[derive(Debug)]
pub struct ChipUnsupported {
    pub chip: String,
    pub status: ChipStatus,
}

impl std::fmt::Display for ChipUnsupported {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "chip {} is {}: descriptor only, no metal implementation (planned chips cannot run; \
             refusing to fall back to another chip)",
            self.chip, self.status
        )
    }
}

impl std::error::Error for ChipUnsupported {}

/// 芯片有 Ga/Legacy 状态，但 wire 还没有它的 backend（PLAN §5.6）。
#[derive(Debug)]
pub struct WireBackendMissing {
    pub chip: String,
}

impl std::fmt::Display for WireBackendMissing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "chip {} has no wire backend: add a BackendId to the wire contract first \
             (wire_backend = None)",
            self.chip
        )
    }
}

impl std::error::Error for WireBackendMissing {}

/// 配置选了本二进制未编入的芯片（PLAN §5.6）。
#[derive(Debug)]
pub struct ChipNotCompiled {
    pub chip: String,
    pub compiled: Vec<&'static str>,
}

impl std::fmt::Display for ChipNotCompiled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "chip {} is not compiled into this binary; compiled chips: [{}] \
             (rebuild with the matching chip-* feature)",
            self.chip,
            self.compiled.join(", ")
        )
    }
}

impl std::error::Error for ChipNotCompiled {}

/// 厂家入口：`worker_cli::main::<SophgoVendor>()` 注入的三项（PLAN v3 §5.4 / §7.7）。
pub struct SophgoVendor;

impl rvbench_worker_cli::Vendor for SophgoVendor {
    type Config = SophgoConfig;

    fn name() -> &'static str {
        VENDOR
    }

    fn chips() -> &'static [ChipDescriptor] {
        CHIPS
    }

    fn engine(config: &Self::Config) -> &rvbench_worker_cli::engine::EngineConfig {
        &config.engine
    }

    fn board(config: &Self::Config) -> rvbench_worker_cli::BoardSelection<'_> {
        rvbench_worker_cli::BoardSelection {
            chip: config.board.chip_id().unwrap_or(""),
            cpus: None,
            ai_thread: None,
            environment: &config.board.environment,
        }
    }

    fn open(config: &Self::Config) -> Result<Box<dyn Metal>> {
        open(config)
    }

    fn providers(config: &Self::Config) -> Result<Vec<Box<dyn RuntimeProvider>>> {
        crate::providers::providers(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvbench_worker_cli::Vendor;

    fn config(chip: &str) -> SophgoConfig {
        SophgoConfig {
            board: SophgoBoardConfig::new(chip),
            ..SophgoConfig::default()
        }
    }

    fn open_err(config: &SophgoConfig) -> anyhow::Error {
        open(config)
            .err()
            .expect("open must fail: sophgo is a planned skeleton")
    }

    #[test]
    fn chips_have_one_planned_descriptor_without_wire_identity() {
        let ids: Vec<&str> = CHIPS.iter().map(|descriptor| descriptor.id).collect();
        assert_eq!(ids, vec!["sophgo-sg2044"]);
        for descriptor in CHIPS {
            assert_eq!(descriptor.vendor, VENDOR);
            assert!(!descriptor.display_name.is_empty());
            assert_eq!(descriptor.status, ChipStatus::Planned);
            assert_eq!(descriptor.wire_backend, None);
        }
        assert_eq!(
            descriptor("sophgo-sg2044").map(|d| d.id),
            Some("sophgo-sg2044")
        );
        assert!(descriptor("sophgo-a999").is_none());
    }

    #[test]
    fn sg2044_reports_chip_unsupported_and_never_a_metal() {
        let error = open_err(&config("sophgo-sg2044"));
        let unsupported = error
            .downcast_ref::<ChipUnsupported>()
            .expect("SG2044 must be ChipUnsupported");
        assert_eq!(unsupported.chip, "sophgo-sg2044");
        assert_eq!(unsupported.status, ChipStatus::Planned);
        let message = error.to_string();
        assert!(message.contains("sophgo-sg2044"), "{message}");
        assert!(message.contains("planned"), "{message}");
        assert!(message.contains("no metal implementation"), "{message}");
        // Planned 优先于 wire：错误必须是 ChipUnsupported，不是 WireBackendMissing。
        assert!(error.downcast_ref::<WireBackendMissing>().is_none());
    }

    #[test]
    fn unknown_chip_reports_chip_not_compiled_with_the_compiled_list() {
        let error = open_err(&config("sophgo-a999"));
        let not_compiled = error
            .downcast_ref::<ChipNotCompiled>()
            .expect("unknown chip must be ChipNotCompiled");
        assert_eq!(not_compiled.chip, "sophgo-a999");
        assert_eq!(not_compiled.compiled, vec!["sophgo-sg2044"]);
        assert!(
            error.to_string().contains("sophgo-sg2044"),
            "message must list compiled chips: {error}"
        );
    }

    #[test]
    fn missing_chip_names_the_config_key() {
        let error = open_err(&SophgoConfig::default());
        assert!(error.to_string().contains("board.chip"), "{error}");
    }

    #[test]
    fn wire_backend_none_reports_wire_backend_missing() {
        // 用 ChipDescriptor::new 而不是结构体字面量：本文件被 tools/xtask 扫描，
        // 多一个 id 冒号字符串字面量会被当成重复的 chip id。
        const WIRELESS: [ChipDescriptor; 1] = [ChipDescriptor::new(
            "sophgo-sg2044",
            VENDOR,
            "SG2044 without a wire backend",
            ChipStatus::Ga,
            None,
        )];
        const WIRELESS_CHIPS: &[ChipDescriptor] = &WIRELESS;
        let error = open_with(WIRELESS_CHIPS, &SophgoBoardConfig::new("sophgo-sg2044"))
            .err()
            .expect("wire-less chip must fail");
        let missing = error
            .downcast_ref::<WireBackendMissing>()
            .expect("must be WireBackendMissing");
        assert_eq!(missing.chip, "sophgo-sg2044");
        let message = error.to_string();
        assert!(message.contains("sophgo-sg2044"), "{message}");
        assert!(message.contains("wire backend"), "{message}");
    }

    #[test]
    fn providers_are_empty_for_the_planned_skeleton() {
        let providers =
            crate::providers::providers(&config("sophgo-sg2044")).expect("empty provider list");
        assert!(
            providers.is_empty(),
            "Q5: the planned skeleton has no provider"
        );
    }

    #[test]
    fn vendor_entry_wires_the_three_symbols() {
        assert_eq!(SophgoVendor::name(), "sophgo");
        assert_eq!(SophgoVendor::chips().len(), 1);
        let config = config("sophgo-sg2044");
        assert!(
            SophgoVendor::open(&config).is_err(),
            "the vendor entry must fail before any profile is built"
        );
        assert!(
            SophgoVendor::providers(&config)
                .expect("providers")
                .is_empty()
        );
        assert_eq!(
            SophgoVendor::board(&config).chip,
            "sophgo-sg2044",
            "board() only projects board.chip"
        );
    }

    #[test]
    fn minimal_board_chip_config_parses_and_keeps_engine_defaults() {
        let config: SophgoConfig =
            rvbench_worker_cli::serde_json::from_str(r#"{"board": {"chip": "sophgo-sg2044"}}"#)
                .expect("minimal new-format config");
        assert_eq!(config.board.chip_id(), Some("sophgo-sg2044"));
        assert!(config.engine.manager.is_none());
        assert_eq!(config.engine.capacity, 1);
        assert_eq!(config.engine.poll_interval_secs, 2);

        let engine: SophgoConfig = rvbench_worker_cli::serde_json::from_str(
            r#"{"listen": "127.0.0.1:18802", "worker_id": "w-sg2044"}"#,
        )
        .expect("engine-only config");
        assert_eq!(engine.engine.listen.as_deref(), Some("127.0.0.1:18802"));
        assert_eq!(engine.engine.worker_id.as_deref(), Some("w-sg2044"));
        assert_eq!(engine.board.chip_id(), None);
    }

    #[test]
    fn config_example_json_is_a_complete_sophgo_config() {
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/config.example.json"))
                .expect("config.example.json must exist");
        let config: SophgoConfig =
            rvbench_worker_cli::serde_json::from_str(&text).expect("example must parse");
        assert_eq!(config.board.chip_id(), Some("sophgo-sg2044"));
        assert_eq!(config.engine.listen.as_deref(), Some("0.0.0.0:18802"));
        assert!(config.engine.data_dir.is_some());
        assert!(config.engine.manager.is_none(), "manager:null = standalone");
        assert_eq!(config.engine.kinds.as_ref().map(Vec::len), Some(3));
    }
}
