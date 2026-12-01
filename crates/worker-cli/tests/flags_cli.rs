//! W52 `flags` CLI 验收（PLAN v3 §8.9 / §8.11）。
//!
//! - `flags docs --check` 对仓库台账逐字节比对（不一致退出码 1）；
//! - 未知 key / 非法值 / restart 类都被拒绝，且不产生 `flags.json`；
//! - `flags set` 落盘后 `flags list` 显示 `source=runtime`，同时写一行审计；
//! - CLAP 参数解析走真实的 [`rvbench_worker_cli::main_with_args`]（不需要厂家二进制）。
//!
//! 用一个测试 Vendor（非厂家、只用 engine 的注册表）证明三个厂家共用同一套 CLI 行为。

use std::collections::BTreeMap;
use std::path::PathBuf;

use rvbench_worker_cli::anyhow::{self, Result};
use rvbench_worker_cli::engine::EngineConfig;
use rvbench_worker_cli::engine::flags::Flags;
use rvbench_worker_cli::metal::Metal;
use rvbench_worker_cli::runtime::RuntimeProvider;
use rvbench_worker_cli::serde_json::{self, Value, json};
use rvbench_worker_cli::{BoardSelection, FlagsCommand, Vendor, flags_command, main_with_args};

/// 测试厂家的配置：engine 段 flatten + 一个不参与 flags 命令的板级段。
#[derive(Clone, Debug, rvbench_worker_cli::serde::Deserialize)]
#[serde(crate = "rvbench_worker_cli::serde")]
struct TestConfig {
    #[serde(flatten)]
    engine: EngineConfig,
    #[serde(default)]
    board: Value,
}

struct TestVendor;

impl Vendor for TestVendor {
    type Config = TestConfig;

    fn name() -> &'static str {
        "test"
    }

    fn chips() -> &'static [rvbench_worker_cli::metal::ChipDescriptor] {
        &[]
    }

    fn engine(config: &Self::Config) -> &EngineConfig {
        &config.engine
    }

    fn board(config: &Self::Config) -> BoardSelection<'_> {
        static EMPTY: std::sync::OnceLock<BTreeMap<String, String>> = std::sync::OnceLock::new();
        BoardSelection {
            chip: config
                .board
                .get("chip")
                .and_then(Value::as_str)
                .unwrap_or("test-chip"),
            cpus: None,
            ai_thread: None,
            environment: EMPTY.get_or_init(BTreeMap::new),
        }
    }

    fn open(_config: &Self::Config) -> Result<Box<dyn Metal>> {
        anyhow::bail!("test vendor does not open a metal")
    }

    fn providers(_config: &Self::Config) -> Result<Vec<Box<dyn RuntimeProvider>>> {
        anyhow::bail!("test vendor has no providers")
    }
}

/// 临时 data_dir + 一份能解析成 TestConfig 的配置文件。
struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    data_dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        let data_dir = root.join("data");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let config = root.join("worker.json");
        let payload = json!({
            "data_dir": data_dir,
            "listen": "127.0.0.1:0",
            "url": "http://127.0.0.1:0",
            "worker_id": "cli-test",
            "board_id": "cli-board",
            "kinds": ["func"],
            "delivery": "pull",
            "board": {"chip": "test-chip"},
        });
        std::fs::write(
            &config,
            serde_json::to_string_pretty(&payload).expect("config json"),
        )
        .expect("write config");
        Self {
            dir,
            config,
            data_dir,
        }
    }

    fn root(&self) -> &std::path::Path {
        self.dir.path()
    }

    fn run(&self, command: FlagsCommand) -> Result<String> {
        flags_command::<TestVendor>(&self.config, &command)
    }

    fn flags_json(&self) -> Option<Value> {
        let text = std::fs::read_to_string(self.data_dir.join("flags.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn audit(&self) -> Value {
        let text =
            std::fs::read_to_string(self.data_dir.join("flags-audit.jsonl")).unwrap_or_default();
        let entries: Vec<Value> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("audit line json"))
            .collect();
        json!({ "count": entries.len(), "entries": entries })
    }
}

#[test]
fn docs_check_is_green_through_the_clap_entry_point() {
    // 验收命令：`rvbench-worker-spacemit flags docs --check`（厂家 main 只转调到这条路径）。
    main_with_args::<TestVendor, _, _>(["rvbench-worker", "flags", "docs", "--check"])
        .expect("仓库 docs/flags.md 必须与注册表渲染结果逐字节一致");
}

#[test]
fn docs_check_compares_bytes_and_fails_on_drift() {
    let fixture = Fixture::new();
    let good = fixture.root().join("flags.md");
    std::fs::write(&good, Flags::render_markdown()).expect("write good ledger");
    let output = fixture
        .run(FlagsCommand::Docs {
            check: true,
            path: Some(good),
        })
        .expect("完全一致的台账必须通过");
    assert!(output.contains("OK"), "{output}");

    let stale = fixture.root().join("stale.md");
    std::fs::write(&stale, format!("{}\nstale\n", Flags::render_markdown()))
        .expect("write stale ledger");
    let error = fixture
        .run(FlagsCommand::Docs {
            check: true,
            path: Some(stale.clone()),
        })
        .expect_err("漂移的台账必须失败（CI 退出码 1）");
    assert!(format!("{error:#}").contains("不一致"), "{error:#}");

    // 同一个失败也要能从 clap 入口走到（--path 覆盖 + 退出码由 main 的 Err 决定）。
    let error = main_with_args::<TestVendor, _, _>([
        "rvbench-worker",
        "flags",
        "docs",
        "--check",
        "--path",
        stale.to_str().unwrap(),
    ])
    .expect_err("clap 入口同样必须失败");
    assert!(format!("{error:#}").contains("不一致"), "{error:#}");
}

#[test]
fn unknown_keys_are_rejected_by_every_command() {
    let fixture = Fixture::new();
    for command in [
        FlagsCommand::Get {
            key: "not.a.flag".to_string(),
            json: false,
        },
        FlagsCommand::Set {
            key: "not.a.flag".to_string(),
            value: "1".to_string(),
        },
        FlagsCommand::Unset {
            key: "not.a.flag".to_string(),
        },
    ] {
        let error = fixture.run(command).expect_err("未知 key 必须失败");
        assert!(format!("{error:#}").contains("not.a.flag"), "{error:#}");
    }
    let error = main_with_args::<TestVendor, _, _>([
        "rvbench-worker",
        "--config",
        fixture.config.to_str().unwrap(),
        "flags",
        "get",
        "not.a.flag",
    ])
    .expect_err("clap 入口的未知 key 也必须失败");
    assert!(format!("{error:#}").contains("not.a.flag"), "{error:#}");
    assert!(fixture.flags_json().is_none(), "失败不得写 flags.json");
}

#[test]
fn set_then_list_shows_runtime_source_and_audits() {
    let fixture = Fixture::new();

    let output = fixture
        .run(FlagsCommand::Set {
            key: "executor.accept_direct".to_string(),
            value: "false".to_string(),
        })
        .expect("set runtime flag");
    assert!(output.contains("source=runtime"), "{output}");
    assert_eq!(
        fixture.flags_json().expect("flags.json")["executor.accept_direct"],
        json!(false)
    );

    // 列表（--json）显示 runtime 来源。
    let list = fixture
        .run(FlagsCommand::List { json: true })
        .expect("list json");
    let parsed: Value = serde_json::from_str(&list).expect("list is JSON");
    let flag = parsed["flags"]
        .as_array()
        .expect("flags array")
        .iter()
        .find(|flag| flag["key"] == "executor.accept_direct")
        .expect("executor.accept_direct 在列表里");
    assert_eq!(flag["value"], false);
    assert_eq!(flag["source"], "runtime");

    // 人类可读表格也包含这一行与 runtime 来源。
    let table = fixture
        .run(FlagsCommand::List { json: false })
        .expect("list table");
    assert!(table.contains("executor.accept_direct"), "{table}");
    assert!(table.contains("runtime"), "{table}");

    // F6：set 追加一行审计；CLI 的 remote 是 null（不是 HTTP 请求）。
    let audit = fixture.audit();
    assert_eq!(audit["count"], 1, "{audit}");
    assert_eq!(audit["entries"][0]["key"], "executor.accept_direct");
    assert_eq!(audit["entries"][0]["action"], "set");
    assert_eq!(audit["entries"][0]["old"], true);
    assert_eq!(audit["entries"][0]["new"], false);
    assert_eq!(audit["entries"][0]["source"], "runtime");
    assert_eq!(audit["entries"][0]["remote"], Value::Null);

    // unset 回落到默认值并写第二行审计。
    let output = fixture
        .run(FlagsCommand::Unset {
            key: "executor.accept_direct".to_string(),
        })
        .expect("unset runtime flag");
    assert!(output.contains("source=default"), "{output}");
    let audit = fixture.audit();
    assert_eq!(audit["count"], 2, "{audit}");
    assert_eq!(audit["entries"][1]["action"], "unset");
    assert_eq!(audit["entries"][1]["new"], true);
    assert!(fixture.flags_json().expect("flags.json")["executor.accept_direct"].is_null());

    let get = fixture
        .run(FlagsCommand::Get {
            key: "executor.accept_direct".to_string(),
            json: true,
        })
        .expect("get json");
    let parsed: Value = serde_json::from_str(&get).expect("get is JSON");
    assert_eq!(parsed["value"], true);
    assert_eq!(parsed["source"], "default");

    // audit 子命令读的是同一个文件。
    let audit = fixture
        .run(FlagsCommand::Audit {
            limit: 50,
            json: true,
        })
        .expect("audit json");
    let parsed: Value = serde_json::from_str(&audit).expect("audit is JSON");
    assert_eq!(parsed["count"], 2);
}

#[test]
fn restart_flags_are_rejected_without_touching_state() {
    let fixture = Fixture::new();
    for (key, value) in [
        ("worker.capacity", "4"),
        ("flags.allow_remote", "true"),
        ("hw.capture.samples", "2"),
    ] {
        let error = fixture
            .run(FlagsCommand::Set {
                key: key.to_string(),
                value: value.to_string(),
            })
            .expect_err("restart 类 flag 不能被 CLI 热改");
        assert!(
            format!("{error:#}").contains("不是 runtime 类"),
            "{error:#}"
        );
        fixture
            .run(FlagsCommand::Unset {
                key: key.to_string(),
            })
            .expect_err("restart 类 flag 也不能 unset");
    }
    assert!(fixture.flags_json().is_none(), "被拒绝的写入不得落盘");
    assert_eq!(fixture.audit()["count"], 0, "被拒绝的写入不得写审计");
}

#[test]
fn invalid_values_are_rejected_before_writing() {
    let fixture = Fixture::new();
    for (key, value) in [
        ("executor.accept_direct", "maybe"),
        ("log.stderr_tail_chars", "many"),
        ("log.stderr_tail_chars", "-1"),
        ("hw.capture.clusters", "cluster0"),
    ] {
        let error = fixture
            .run(FlagsCommand::Set {
                key: key.to_string(),
                value: value.to_string(),
            })
            .expect_err("非法值必须被拒绝");
        assert!(
            format!("{error:#}").contains(key) || format!("{error:#}").contains("范围"),
            "{key}={value}: {error:#}"
        );
    }
    assert!(fixture.flags_json().is_none(), "非法值不得落盘");
}

#[test]
fn list_without_overrides_reports_defaults() {
    let fixture = Fixture::new();
    let list = fixture
        .run(FlagsCommand::List { json: true })
        .expect("list json");
    let parsed: Value = serde_json::from_str(&list).expect("list is JSON");
    let flags = parsed["flags"].as_array().expect("flags array");
    assert_eq!(flags.len(), rvbench_worker_cli::engine::flags::FLAG_COUNT);
    assert!(
        flags.iter().all(|flag| flag["source"] == "default"),
        "{flags:?}"
    );
    assert_eq!(parsed["worker_id"], "cli-test");
}
