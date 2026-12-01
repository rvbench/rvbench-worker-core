# vendors/spacemit

进迭（SpacemiT）厂家目录。**厂家 fork 后由厂家维护；上游只把这里当作参考实现。**

## 芯片

| Chip id        | 状态      | 说明                                        |
| -------------- | ------- | ----------------------------------------- |
| `spacemit-k1`  | Legacy  | 单 context，`cpus` 由配置钉；不作为本次验收目标            |
| `spacemit-k3`  | Ga      | 完整 profile：X100(0-7) + A100(8-15, ai_thread) |
| `spacemit-k5`  | Planned | 只有 descriptor；`open()` 必须返回 `ChipUnsupported`，禁止回退 K3 |

## 来源

本目录由旧仓 `rvbench-spacemit-worker` 迁入。旧仓基线：

- 仓库：`rvbench-spacemit-worker`，基线 commit `cfeb982`（37 个 `#[test]`）
- package / bin：`rvbench-worker`（单仓单芯片族）
- 迁移映射见 PLAN v3 §6.3；旧仓在 Phase 3 切换完成后保留一个发布周期用于回滚，然后归档。
- **不迁 git 历史**（PLAN v3 §15 Q2）；需要追溯时回到旧仓看 commit。

## 当前状态（Phase 1 · W11）

K3 完整、K1 Legacy、K5 Planned 的 metal 与 llvm provider（旧 `spacemit-ep`）已落地；
`triton` / `ruyi` 与 `main.rs` 装配尚未切换：

- `src/chips/{k1,k3,k5}.rs`：三芯片模块。K3 五段 `BoardProfile`（X100 0-7 / A100 8-15，`hw/1`，
  14 个 perf 事件 + 5 个派生值，旧 `hw/perf.rs` 的事件表/派生公式原样迁入）；K1 单 context、
  `cpus` 由配置、空 counters + `no_counter`（P6）；K5 只有 descriptor，不构造 profile。
- `src/metal.rs`：`CommandHost` + `Metal` + `Affinity`（AI-thread 的 `bash -c` 脚本）+
  通用 perf 采集机制（中位计数、CV、`budget_exhausted`、`unstable`、恒不可测单元）。
- `src/vendor.rs`：`CHIPS` + `open()` + 三种显式错误（`ChipUnsupported` / `ChipNotCompiled` /
  `WireBackendMissing`），**禁止回退 K3**。
- `src/config.rs`：`SpacemitConfig`（`#[serde(flatten)]` EngineConfig + `board` + provider 块；
  新格式 `board.chip`，旧 `board.backend` 归一）。`triton` / `ruyi` 只有类型骨架。
- `src/providers/llvm.rs` + `src/providers/mod.rs`：LLVM native-C provider（旧 `runtime/ep.rs`）。
  `HARNESS_OPS = ["add", "abs"]`；wire id 仍取 contract 的 `RUNTIME_EP`（Q9，Track C 再换）。
  `adapters/native.c` 从旧仓逐字节拷入（sha256 一致）。
- `src/vendor.rs` 的 `providers()`：按配置构建 provider；`triton` / `ruyi` 块配置了即显式报错
  （W40 才实现），不静默忽略。
- `Cargo.toml` / `build.rs`：BSP feature（`chip-*` / `provider-*` / `hw-perf`），至少一个
  `chip-*` 否则构建失败；host 上启用 `provider-triton` 给警告（`RVBENCH_ALLOW_HOST=0` 静默）。
- `config.example.json`：完整新格式（engine 段 + `board.chip = "spacemit-k3"` + `llvm` 块）。
- `src/main.rs` 仍是骨架入口：`worker_cli::main::<Vendor>()` 装配在 W30 收薄。

## 改动边界

- 允许：本目录内任意改动。
- 不允许：`crates/**`、`tools/**`、`ci/**`、根清单、`CODEOWNERS`、`rust-toolchain.toml`。
  需要改 interface 或 engine，提上游 PR（PLAN v3 §2.2 R2）。
- 提交前跑 `tools/check-vendor-scope.sh`；fork CI 会硬失败。
