//! W11 验收：三芯片 metal 的显式失败、K3/K1 profile，以及新格式 config.example.json。
//!
//! 这些测试不依赖真实板子：不 spawn perf、不写 /proc/set_ai_thread、不 taskset。

#[cfg(feature = "chip-k1")]
use std::path::Path;
#[cfg(feature = "chip-k1")]
use std::time::Duration;

#[cfg(any(feature = "chip-k1", feature = "chip-k3"))]
use rvbench_worker_cli::metal::CaptureBudget;
#[cfg(feature = "chip-k1")]
use rvbench_worker_cli::metal::Invocation;
use rvbench_worker_cli::metal::{ChipDescriptor, ChipStatus};
#[cfg(feature = "chip-k3")]
use rvbench_worker_spacemit::chips;
use rvbench_worker_spacemit::config::{SpacemitBoardConfig, SpacemitConfig};
#[cfg(all(feature = "chip-k1", feature = "chip-k3", feature = "chip-k5"))]
use rvbench_worker_spacemit::vendor::ChipNotCompiled;
#[cfg(feature = "chip-k5")]
use rvbench_worker_spacemit::vendor::ChipUnsupported;
use rvbench_worker_spacemit::vendor::{self, WireBackendMissing};

#[cfg(feature = "chip-k1")]
fn invocation<'a>(program: &'a str, args: &'a [&'a str], dir: &'a Path) -> Invocation<'a> {
    Invocation {
        program,
        args,
        dir,
        timeout: Duration::from_secs(5),
        env: &[],
    }
}

#[cfg(feature = "chip-k3")]
#[test]
fn k3_profile_is_complete_and_passes_validate() {
    let metal = vendor::open(&SpacemitBoardConfig::new("spacemit-k3")).expect("K3 opens");
    assert_eq!(metal.descriptor().id, "spacemit-k3");
    assert_eq!(metal.descriptor().status, ChipStatus::Ga);
    assert_eq!(metal.descriptor().wire_backend, Some("k3"));
    metal
        .profile()
        .validate("spacemit-k3")
        .expect("K3 profile must pass P1-P6");

    let profile = metal.profile();
    // execution：x100(0-7) + a100(8-15, ai_thread)
    assert_eq!(profile.execution.contexts.len(), 2);
    assert_eq!(profile.execution.contexts[0].id, "x100");
    assert_eq!(profile.execution.contexts[0].cpus.as_deref(), Some("0-7"));
    assert_eq!(profile.execution.contexts[1].id, "a100");
    assert_eq!(profile.execution.contexts[1].cpus.as_deref(), Some("8-15"));
    assert_eq!(profile.execution.contexts[1].ai_thread, Some(true));
    // topology：X100(0-7, Performance) + A100(8-15, Efficiency)，cpus_total = 16，arch = riscv64
    assert_eq!(profile.topology.cpus_total, 16);
    assert_eq!(profile.topology.cpu.arch, "riscv64");
    assert_eq!(profile.topology.clusters.len(), 2);
    assert_eq!(profile.topology.clusters[0].id, "X100");
    assert_eq!(
        profile.topology.clusters[0].cpus,
        (0_i64..8).collect::<Vec<_>>()
    );
    assert_eq!(profile.topology.clusters[1].id, "A100");
    assert_eq!(
        profile.topology.clusters[1].cpus,
        (8_i64..16).collect::<Vec<_>>()
    );
    // measurement：spec hw/1 + 14 个事件 + 5 个派生值 + 旧默认采集预算
    assert_eq!(profile.measurement.spec, "hw/1");
    assert_eq!(profile.measurement.counters.len(), 14);
    assert_eq!(profile.measurement.derived.len(), 5);
    assert!(!profile.measurement.no_counter);
    assert_eq!(profile.measurement.capture, CaptureBudget::default());
    assert_eq!(profile.measurement.capture, chips::k3::CAPTURE_BUDGET);
    // toolchain：perf + compiler 指纹条目
    assert_eq!(profile.toolchain.collector.as_deref(), Some("perf"));
    assert!(profile.toolchain.compiler.is_some());
    assert!(profile.toolchain.fingerprint.is_some());
}

#[cfg(feature = "chip-k5")]
#[test]
fn k5_open_reports_chip_unsupported() {
    let error = vendor::open(&SpacemitBoardConfig::new("spacemit-k5"))
        .err()
        .expect("K5 is Planned and must fail");
    let unsupported = error
        .downcast_ref::<ChipUnsupported>()
        .expect("must be ChipUnsupported");
    assert_eq!(unsupported.chip, "spacemit-k5");
    assert_eq!(unsupported.status, ChipStatus::Planned);
    let message = error.to_string();
    assert!(message.contains("spacemit-k5"), "{message}");
    assert!(message.contains("planned"), "{message}");
    assert!(message.contains("no metal implementation"), "{message}");
}

#[cfg(all(feature = "chip-k1", feature = "chip-k3", feature = "chip-k5"))]
#[test]
fn unknown_chip_reports_chip_not_compiled() {
    let error = vendor::open(&SpacemitBoardConfig::new("spacemit-k9"))
        .err()
        .expect("unknown chip must fail");
    let not_compiled = error
        .downcast_ref::<ChipNotCompiled>()
        .expect("must be ChipNotCompiled");
    assert_eq!(not_compiled.chip, "spacemit-k9");
    assert!(not_compiled.compiled.contains(&"spacemit-k3"));
    assert!(error.to_string().contains("spacemit-k3"), "{error}");
}

#[test]
fn wire_backend_none_reports_wire_backend_missing() {
    const WIRELESS: [ChipDescriptor; 1] = [ChipDescriptor::new(
        "spacemit-k3",
        "spacemit",
        "K3 without a wire backend",
        ChipStatus::Ga,
        None,
    )];
    const WIRELESS_CHIPS: &[ChipDescriptor] = &WIRELESS;
    let error = vendor::open_with(WIRELESS_CHIPS, &SpacemitBoardConfig::new("spacemit-k3"))
        .err()
        .expect("wire-less chip must fail");
    let missing = error
        .downcast_ref::<WireBackendMissing>()
        .expect("must be WireBackendMissing");
    assert_eq!(missing.chip, "spacemit-k3");
    assert!(error.to_string().contains("wire backend"), "{error}");
}

#[cfg(all(feature = "chip-k1", feature = "chip-k3", feature = "chip-k5"))]
#[test]
fn chips_constant_lists_k1_k3_k5_in_order() {
    let ids: Vec<&str> = vendor::CHIPS.iter().map(|chip| chip.id).collect();
    assert_eq!(ids, vec!["spacemit-k1", "spacemit-k3", "spacemit-k5"]);
}

#[cfg(feature = "chip-k3")]
#[test]
fn legacy_board_backend_key_still_opens_k3() {
    let config: SpacemitBoardConfig =
        rvbench_worker_cli::serde_json::from_str(r#"{"backend": "k3"}"#).expect("old format");
    let metal = vendor::open(&config).expect("legacy backend opens K3");
    assert_eq!(metal.descriptor().id, "spacemit-k3");
}

#[cfg(all(feature = "chip-k3", feature = "provider-llvm"))]
#[test]
fn config_example_json_parses_into_a_spacemit_config_and_yields_the_k3_profile() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/config.example.json"))
        .expect("config.example.json must exist");
    // 完整新格式：engine 通用段 flatten + board.chip = "spacemit-k3" + llvm 块。
    let config: SpacemitConfig =
        rvbench_worker_cli::serde_json::from_str(&text).expect("example must parse");
    assert_eq!(config.board.chip_id(), Some("spacemit-k3"));
    assert!(config.engine.manager.is_none(), "manager:null = standalone");
    assert_eq!(config.engine.listen.as_deref(), Some("0.0.0.0:18802"));
    assert_eq!(config.engine.hw.samples, 3);
    assert!(config.triton.is_none());
    assert!(config.ruyi.is_none());

    // 例子里的 llvm 块能构建出 provider（wire id 仍是旧 constant，Q9）。
    let providers = vendor::providers(&config).expect("example must build its providers");
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].id(), "spacemit-ep");

    let metal = vendor::open(&config.board).expect("example board opens K3");
    metal
        .profile()
        .validate("spacemit-k3")
        .expect("example board must yield a valid K3 profile");
    assert_eq!(metal.profile().topology.cpus_total, 16);
}

#[test]
fn configured_triton_is_an_explicit_startup_error() {
    // PLAN §3.2：配置写了但没实现的 provider 必须启动失败，不能静默忽略。
    let config: SpacemitConfig = rvbench_worker_cli::serde_json::from_str(
        r#"{"board": {"chip": "spacemit-k3"},
            "triton": {"python": "python3", "version": "0.3.1", "ops": ["add"]}}"#,
    )
    .expect("config parses");
    let error = vendor::providers(&config).err().expect("triton must fail");
    assert!(error.to_string().contains("triton"), "{error}");
    assert!(error.to_string().contains("W40"), "{error}");
}

#[cfg(feature = "chip-k1")]
#[test]
fn k1_legacy_profile_has_one_context_and_no_counters() {
    let config = SpacemitBoardConfig {
        chip: Some("spacemit-k1".to_string()),
        cpus: Some("0-3".to_string()),
        ..SpacemitBoardConfig::default()
    };
    let metal = vendor::open(&config).expect("K1 opens");
    assert_eq!(metal.descriptor().status, ChipStatus::Legacy);
    metal
        .profile()
        .validate("spacemit-k1")
        .expect("K1 profile must pass P1-P6");
    let profile = metal.profile();
    assert_eq!(profile.execution.contexts.len(), 1);
    assert_eq!(profile.topology.clusters.len(), 1);
    assert_eq!(profile.topology.cpus_total, 4);
    assert!(profile.measurement.counters.is_empty());
    assert!(
        profile.measurement.no_counter,
        "P6：空 counters 必须 no_counter"
    );

    // capture 不 spawn perf：no_counter 直接降级并给原因（旧 hardware 采集不得假装有数）。
    let args: &[&str] = &[];
    let capture = metal
        .capture(
            &invocation("true", args, Path::new(".")),
            CaptureBudget::default(),
        )
        .expect("no_counter capture is a degradation, not an error");
    assert_eq!(capture.reason.as_deref(), Some("no_counter"));
    assert!(capture.counters.is_empty());
}
