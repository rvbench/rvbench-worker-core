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
- 迁移映射见 PLAN v3 §6.3；旧仓**不构建、不测试**（PLAN §18 R-2），仅作源码参考。
- **不迁 git 历史**（PLAN v3 §15 Q2）；需要追溯时回到旧仓看 commit。

## R02 · worker-core 只保留板级事实（FINAL §1.1/§1.6）

worker-core 是**共享内核仓**，不携带任何具体 runtime 实现。本目录因此只保留：

- `chips/`：每芯片一份 `BoardProfile` + 采集计划（板级数据）；
- `metal.rs`：`CommandHost::run_captured` + `Metal`（capture）+ `Affinity`（AI-thread）；
- `vendor.rs` / `config.rs`：`CHIPS` + `open()` + `providers()` + 板级配置。

**真实 runtime（llvm / triton）由 `runtime-spine-runtime` 的 `runtime-host` 以
`Box<dyn RuntimeProvider>` 注入**，由 fork（R05）在本目录组装。因此这里的
`providers()` 恒返回空列表（与 zhihe/sophgo 的 Planned 骨架同口径）；engine 在启动期
看到空列表会显式失败（没有可注册的 runtime），不会静默降级。

本轮删除（协议 rev4 架构变更，测试覆盖迁移到 runtime-spine-runtime R06/R10 / R12 台账）：

| 删除项 | 原因 |
| --- | --- |
| `src/providers/llvm.rs` | llvm 实现属 runtime-spine-runtime（runtime-host） |
| `adapters/native.c` | llvm harness 随 runtime 实现走（FINAL §5.4 harness 由 runtime 发行） |
| config 的 `llvm` / `triton` / `ruyi` 块 | provider 配置属 runtime 实现；旧配置显式报错，不静默忽略 |
| `provider-llvm` / `provider-triton` feature | worker-core 无 provider feature；fork 在 R05 重新声明 |

**保留**：chips/metal/K3 perf 采集测试（worker-spacemit fork 与 R09 板端仍要用）。

## 目录与模块

```text
Cargo.toml        # [[bin]] rvbench-worker-spacemit + [lib] + BSP features（chip-* / hw-perf）
build.rs          # feature 静态断言：至少一个 chip-*
vendor.toml       # name/package/bin/chips/default_chip/...（xtask check 校验与 cargo metadata 一致）
config.example.json
src/main.rs       # ≤ 40 行：worker_cli::main::<SpacemitVendor>()
src/lib.rs
src/vendor.rs     # CHIPS + open() + providers()（空）+ SpacemitVendor（worker_cli::Vendor）
src/config.rs     # SpacemitConfig = flatten(EngineConfig) + board
src/metal.rs      # SpacemitMetal：CommandHost + Metal + Affinity + 通用 perf 采集
src/chips/{mod,k1,k3,k5}.rs   # 每芯片一份 BoardProfile（五段 profile set）+ 采集计划
src/providers/mod.rs          # 空 provider 骨架（真实 runtime 在 fork 注入）
```

## 当前状态

- **三芯片 profile**：K3 五段 `BoardProfile`（X100 0-7 / A100 8-15，`hw/1`，14 个 perf 事件 + 5 个派生值，
  旧 `hw/perf.rs` 的事件表/派生公式原样迁入）；K1 单 context、`cpus` 由配置、空 counters + `no_counter`（P6）；
  K5 只有 descriptor，不构造 profile、`open()` 直接 `ChipUnsupported`。
- **Metal**：`CommandHost::run_captured`（旧 command/child 语义：env 合并、cwd、timeout、有界输出、
  last-stdout/stderr.log）+ `Metal`（capture）+ `Affinity`（AI-thread `bash -c` 脚本原样迁入）。
  三态 `board.ai_thread`：未配置跟随 profile 声明，显式 `false` 强制关闭（host/CI 没有 `/proc/set_ai_thread`）。
- **显式失败**：`ChipUnsupported` / `ChipNotCompiled` / `WireBackendMissing`，禁止回退 K3。
- **装配**：`main.rs` 是薄入口 `worker_cli::main::<SpacemitVendor>()`；配置走 `SpacemitConfig`
  （`#[serde(flatten)] EngineConfig` + `board`），新格式 `board.chip`，旧 `board.backend` 归一。
  旧 `ep` / 顶层 `backend` / provider 块配置一律启动失败并提示（不静默忽略）。

## W71 · Track C（D4 runtime id 一次切换 + C4 删除 implementation 轴）

| 项 | 落地状态 |
| --- | --- |
| C1 contract | `RUNTIME_EP`/`RUNTIME_TRITON` → **`RUNTIME_LLVM="llvm"` / `RUNTIME_TRITON="triton"`**；`default_runtime(backend)` 直接返回 runtime id；`runtime_ref` 缺省值改由它决定 |
| C2 vendor | 旧 `ep` / 顶层 `backend` 配置块**启动失败并提示**（`SpacemitConfig::reject_removed_blocks`）；R02 起 `llvm` 块也从 worker-core 移除（由 fork 的 runtime-host 承载） |
| C4 | `KernelImplementation` 轴从 wire 删除：`JobRequest.implementation`、`ResultEntry.implementation`、`RankingGroup.implementation`、`default_implementation` 全部移除；`RuntimeProvider::implementation()` 移除、改由 provider 声明 `entry_abi()`；console 投影的分组轴改为 `runtime`（`RuntimeStamp`） |
| 无别名 | 不保留 `spacemit-ep` / `spacemit-triton` / `native-c` / `tilelang` 任何别名或双读；旧配置直接报错 |

**注意**：`environment` 里不再有 `default_implementation` / `implementations`；能力只从 `runtimes[]` 读。

## 改动边界

- 允许：本目录内任意改动。
- 不允许：`crates/**`、`tools/**`、`ci/**`、根清单、`CODEOWNERS`、`rust-toolchain.toml`。
  需要改 interface 或 engine，提上游 PR（PLAN v3 §2.2 R2）。
- 提交前跑 `tools/check-vendor-scope.sh`；fork CI 会硬失败。
