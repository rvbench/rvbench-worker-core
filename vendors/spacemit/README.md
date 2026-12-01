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

## 目录与模块

```text
Cargo.toml        # [[bin]] rvbench-worker-spacemit + [lib] + BSP features（chip-* / provider-* / hw-perf）
build.rs          # feature 静态断言：至少一个 chip-*；host 上 provider-triton 给警告
vendor.toml       # name/package/bin/chips/providers/...（xtask check 校验与 cargo metadata 一致）
config.example.json
src/main.rs       # ≤ 40 行：worker_cli::main::<SpacemitVendor>()
src/lib.rs
src/vendor.rs     # CHIPS + open() + providers() + SpacemitVendor（worker_cli::Vendor）
src/config.rs     # SpacemitConfig = flatten(EngineConfig) + board + llvm/triton/ruyi
src/metal.rs      # SpacemitMetal：CommandHost + Metal + Affinity + 通用 perf 采集
src/chips/{mod,k1,k3,k5}.rs   # 每芯片一份 BoardProfile（五段 profile set）+ 采集计划
src/providers/{mod,llvm}.rs   # 厂家 provider（wire runtime id = llvm，旧 spacemit-ep 已按 D4 改名）
adapters/native.c # llvm provider 的 C harness（从旧仓逐字节拷入，sha256 一致）
```

## 当前状态（Phase 1–3 完成）

- **三芯片 profile**：K3 五段 `BoardProfile`（X100 0-7 / A100 8-15，`hw/1`，14 个 perf 事件 + 5 个派生值，
  旧 `hw/perf.rs` 的事件表/派生公式原样迁入）；K1 单 context、`cpus` 由配置、空 counters + `no_counter`（P6）；
  K5 只有 descriptor，不构造 profile、`open()` 直接 `ChipUnsupported`。
- **Metal**：`CommandHost`（旧 command/child 语义：env 合并、cwd、timeout、last-stdout/stderr.log）+
  `Metal`（capture）+ `Affinity`（AI-thread `bash -c` 脚本原样迁入）。三态 `board.ai_thread`：
  未配置跟随 profile 声明，显式 `false` 强制关闭（host/CI 没有 `/proc/set_ai_thread`）。
- **显式失败**：`ChipUnsupported` / `ChipNotCompiled` / `WireBackendMissing`，禁止回退 K3。
- **provider**：`llvm`（wire runtime id 即 `llvm`；旧 `spacemit-ep` 已在 Track C 一次切换删除）已实现，含旧 `EpConfig` 的 op 收窄校验与 3 个单测；
  `triton` / `ruyi` 块配置了即显式报错（**不静默忽略**）。
- **装配**：`main.rs` 是薄入口 `worker_cli::main::<SpacemitVendor>()`；配置走 `SpacemitConfig`
  （`#[serde(flatten)] EngineConfig` + `board` + provider 块），新格式 `board.chip`，旧 `board.backend` 归一。

## W40 · provider 边界（本轮结论）

| 项 | 结论 |
| --- | --- |
| `WorkerBuilder` 只接 `Box<dyn RuntimeProvider>` | ✅ engine 通过 `Vec<Box<dyn RuntimeProvider>>` 注入，无任何具体 provider 类型（`cargo tree -p rvbench-worker-engine` 不含 provider 具体 crate，红线 3/12） |
| 共享 provider 的 id 由 vendor 配置注入 | ✅ `llvm.id`（缺省 = `DEFAULT_RUNTIME_ID` = `llvm`，Track C 的一次切换落点）；`Llvm::id()` 返回注入值 |
| `triton` 外置到 `rvbench-triton-runtime` | ⏸ **条件不满足**：该仓仍是空仓（无任何 commit），按 PLAN §10.2 处理为"**暂留厂家 + 记录**"，本轮不搬。配置写 `triton` 块 → 启动显式失败（见 `providers()`） |
| `ruyi` 外置 | ⏸ 已外置到 `rvbench-ruyi-runtime`（私有仓）；本轮不接线，配置写 `ruyi` 块 → 启动显式失败 |
| `llvm` 与 `adapters/native.c` 留厂家 | ✅ harness、编译参数与派发表都是厂家的；`adapters/native.c` sha256 与旧仓一致 |
| 参考项 | 红线 2 的 `native.c` sha256 / `median_ms` 偏差按 PLAN §18 R-3 仅作参考观察（W95 实测 median 0.7530 ms vs 基线 0.7578 ms，−0.6%） |

**为什么 triton 暂留厂家**：PLAN §10.2 把 "triton 外置" 的条件写成"有空仓首 commit 才做"；
本轮 `git log` 该仓报 `your current branch 'main' does not have any commits yet`，条件不满足。
把它搬到一个空仓会制造一个无法验证的依赖，比留在厂家更糟。

## W71 · Track C（D4 runtime id 一次切换 + C4 删除 implementation 轴）

| 项 | 落地状态 |
| --- | --- |
| C1 contract | `RUNTIME_EP`/`RUNTIME_TRITON` → **`RUNTIME_LLVM="llvm"` / `RUNTIME_TRITON="triton"`**；`default_runtime(backend)` 直接返回 runtime id（k3→triton，其余→llvm）；`runtime_ref` 缺省值改由它决定 |
| C2 vendor | 配置块 `ep` → `llvm`（Phase 1 已完成）；`EpConfig` → `LlvmConfig`（已完成）；模块 `providers/ep.rs` → `providers/llvm.rs`（已完成）；wire id 缺省 **`llvm`**（Track C 落点）；旧 `ep` / 顶层 `backend` 配置块**启动失败并提示**（`SpacemitConfig::reject_removed_blocks`） |
| C4 | `KernelImplementation` 轴从 wire 删除：`JobRequest.implementation`、`ResultEntry.implementation`、`RankingGroup.implementation`、`default_implementation`、`runtime_of_implementation` 全部移除；`RuntimeProvider::implementation()` 移除、改由 provider 声明 `entry_abi()`；console 投影的分组轴改为 `runtime`（`RuntimeStamp`） |
| 无别名 | 不保留 `spacemit-ep` / `spacemit-triton` / `native-c` / `tilelang` 任何别名或双读；旧配置直接报错 |

**注意**：`environment` 里不再有 `default_implementation` / `implementations`；能力只从 `runtimes[]` 读。

## 改动边界

- 允许：本目录内任意改动。
- 不允许：`crates/**`、`tools/**`、`ci/**`、根清单、`CODEOWNERS`、`rust-toolchain.toml`。
  需要改 interface 或 engine，提上游 PR（PLAN v3 §2.2 R2）。
- 提交前跑 `tools/check-vendor-scope.sh`；fork CI 会硬失败。
