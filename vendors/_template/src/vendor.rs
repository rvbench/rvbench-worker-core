//! 芯片清单 + 打开函数 + 厂家入口（PLAN v3 §5.4 / §5.6 / §7.7）。
//!
//! 这是"3 个函数"的家：[`CHIPS`] / [`open`] / [`providers`]（providers 从
//! [`crate::providers`] re-export）。`open()` 的失败必须显式：Planned 芯片报
//! [`ChipUnsupported`]、未编入报 [`ChipNotCompiled`]、没有 wire 身份报
//! [`WireBackendMissing`]。**禁止回退到别的芯片**。
//!
//! 芯片清单必须写在本文件、且每颗芯片恰好一次——`tools/xtask check` 用
//! "id 键 + 冒号 + 字符串字面量"比对 `vendor.toml` 的 `chips`（红线 20）。

use rvbench_worker_cli::anyhow::{self, Result};
use rvbench_worker_cli::metal::{BoardProfile, ChipDescriptor, ChipStatus, Metal};
use rvbench_worker_cli::runtime::RuntimeProvider;

use crate::chips;
use crate::config::{ExampleBoardConfig, ExampleConfig};
use crate::metal::ExampleMetal;

/// 厂家 id（与 vendor.toml 的 name 一致）。复制后改这里 + vendor.toml。
pub const VENDOR: &str = "example";

/// example-a（Ga）：有 descriptor + **1 个 BoardProfile**，是模板里唯一能跑的芯片。
pub const EXAMPLE_A: ChipDescriptor = ChipDescriptor {
    id: "example-a",
    vendor: VENDOR,
    display_name: "Example A",
    status: chips::example::STATUS_A,
    wire_backend: chips::example::WIRE_BACKEND_A,
};

/// example-b（Planned）：只有 descriptor，`open()` 必须失败（PLAN §5.6）。
pub const EXAMPLE_B: ChipDescriptor = ChipDescriptor {
    id: "example-b",
    vendor: VENDOR,
    display_name: "Example B (planned)",
    status: chips::example::STATUS_B,
    wire_backend: chips::example::WIRE_BACKEND_B,
};

/// 本二进制编入的芯片（feature 决定编入哪些，不是"选唯一芯片"）。
pub const CHIPS: &[ChipDescriptor] = &[EXAMPLE_A, EXAMPLE_B];

/// 按 id 找已编入的芯片（装配校验与单测用）。
pub fn descriptor(chip: &str) -> Option<&'static ChipDescriptor> {
    CHIPS.iter().find(|descriptor| descriptor.id == chip)
}

/// 打开配置选中的芯片。
pub fn open(config: &ExampleConfig) -> Result<Box<dyn Metal>> {
    open_with(CHIPS, &config.board)
}

/// 同 [`open`]，但芯片清单可注入（单测用它证明 `WireBackendMissing` 也会显式失败）。
pub fn open_with(
    chips: &'static [ChipDescriptor],
    board: &ExampleBoardConfig,
) -> Result<Box<dyn Metal>> {
    let Some(chip) = board.chip_id() else {
        return Err(anyhow::anyhow!(
            "board config has no chip: set board.chip = \"example-a\" (or legacy board.backend)"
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
    let profile = build_profile(descriptor)?;
    Ok(Box::new(ExampleMetal::new(descriptor, profile)))
}

/// 构造并校验 profile（P1–P6，启动期一次）。真实厂家按芯片 id 分派到 `chips/` 的构造函数；
/// 未知 id 显式失败，不借用别的芯片的 profile。
fn build_profile(descriptor: &'static ChipDescriptor) -> Result<BoardProfile> {
    let profile = match descriptor.id {
        "example-a" => chips::example::profile(descriptor),
        other => {
            return Err(anyhow::anyhow!(
                "chip {other} is {} but this binary has no profile constructor for it",
                descriptor.status
            ));
        }
    };
    // P1 同时确认 identity 就是配置选择的芯片。
    profile.validate(descriptor.id)?;
    Ok(profile)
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

/// 厂家入口：`worker_cli::main::<ExampleVendor>()` 注入的三项（PLAN v3 §5.4 / §7.7）。
pub struct ExampleVendor;

impl rvbench_worker_cli::Vendor for ExampleVendor {
    type Config = ExampleConfig;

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

    fn config(chip: &str) -> ExampleConfig {
        ExampleConfig {
            board: ExampleBoardConfig::new(chip),
            ..ExampleConfig::default()
        }
    }

    #[test]
    fn chips_match_the_vendor_toml_declaration() {
        let ids: Vec<&str> = CHIPS.iter().map(|descriptor| descriptor.id).collect();
        assert_eq!(ids, vec!["example-a", "example-b"]);
        for descriptor in CHIPS {
            assert_eq!(descriptor.vendor, VENDOR);
            assert!(!descriptor.display_name.is_empty());
        }
        assert_eq!(descriptor("example-a").map(|d| d.id), Some("example-a"));
        assert!(descriptor("example-c").is_none());
    }

    #[test]
    fn example_a_opens_with_a_valid_profile() {
        let metal = open(&config("example-a")).expect("example-a opens");
        assert_eq!(metal.descriptor().id, "example-a");
        assert_eq!(metal.descriptor().status, ChipStatus::Ga);
        metal
            .profile()
            .validate("example-a")
            .expect("profile must pass P1-P6");
        assert_eq!(metal.profile().execution.contexts.len(), 2);
        assert!(metal.profile().measurement.no_counter);
    }

    #[test]
    fn planned_chip_reports_chip_unsupported_and_never_a_profile() {
        let error = open(&config("example-b"))
            .err()
            .expect("example-b must fail: planned");
        let unsupported = error
            .downcast_ref::<ChipUnsupported>()
            .expect("must be ChipUnsupported");
        assert_eq!(unsupported.chip, "example-b");
        assert_eq!(unsupported.status, ChipStatus::Planned);
        let message = error.to_string();
        assert!(message.contains("example-b"), "{message}");
        assert!(message.contains("planned"), "{message}");
        assert!(message.contains("no metal implementation"), "{message}");
        assert!(error.downcast_ref::<WireBackendMissing>().is_none());
    }

    #[test]
    fn unknown_chip_reports_chip_not_compiled() {
        let error = open(&config("example-c"))
            .err()
            .expect("unknown chip must fail");
        let not_compiled = error
            .downcast_ref::<ChipNotCompiled>()
            .expect("must be ChipNotCompiled");
        assert_eq!(not_compiled.chip, "example-c");
        assert_eq!(not_compiled.compiled, vec!["example-a", "example-b"]);
    }

    #[test]
    fn missing_chip_names_the_config_key() {
        let error = open(&ExampleConfig::default())
            .err()
            .expect("missing chip must fail");
        assert!(error.to_string().contains("board.chip"), "{error}");
    }

    #[test]
    fn wire_backend_none_reports_wire_backend_missing() {
        // 用 ChipDescriptor::new 而不是结构体字面量：本文件被 tools/xtask 扫描，
        // 多一个 id 冒号字符串字面量会被当成重复的 chip id。
        const WIRELESS: [ChipDescriptor; 1] = [ChipDescriptor::new(
            "example-a",
            VENDOR,
            "Example A without a wire backend",
            ChipStatus::Ga,
            None,
        )];
        const WIRELESS_CHIPS: &[ChipDescriptor] = &WIRELESS;
        let error = open_with(WIRELESS_CHIPS, &ExampleBoardConfig::new("example-a"))
            .err()
            .expect("wire-less chip must fail");
        let missing = error
            .downcast_ref::<WireBackendMissing>()
            .expect("must be WireBackendMissing");
        assert_eq!(missing.chip, "example-a");
        assert!(error.to_string().contains("wire backend"), "{error}");
    }

    #[cfg(feature = "provider-example")]
    #[test]
    fn provider_feature_builds_the_example_provider() {
        let providers = crate::providers::providers(&config("example-a")).expect("providers");
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id(), crate::providers::RUNTIME_ID);
    }

    #[cfg(not(feature = "provider-example"))]
    #[test]
    fn provider_feature_off_is_an_empty_list() {
        let providers = crate::providers::providers(&config("example-a")).expect("providers");
        assert!(providers.is_empty());
    }

    #[test]
    fn vendor_entry_wires_the_three_symbols() {
        assert_eq!(ExampleVendor::name(), "example");
        assert_eq!(ExampleVendor::chips().len(), 2);
        let config = config("example-a");
        let metal = ExampleVendor::open(&config).expect("example-a must open");
        assert_eq!(metal.descriptor().id, "example-a");
        assert_eq!(ExampleVendor::board(&config).chip, "example-a");
        assert!(
            !ExampleVendor::providers(&config)
                .expect("providers")
                .is_empty()
                || cfg!(not(feature = "provider-example"))
        );
    }

    #[test]
    fn config_example_json_is_a_complete_vendor_config() {
        let text =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/config.example.json"))
                .expect("config.example.json must exist");
        let config: ExampleConfig =
            rvbench_worker_cli::serde_json::from_str(&text).expect("example must parse");
        assert_eq!(config.board.chip_id(), Some("example-a"));
        assert!(config.engine.data_dir.is_some());
        assert!(config.engine.manager.is_none(), "manager:null = standalone");
    }
}
