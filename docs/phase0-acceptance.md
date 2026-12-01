# Phase 0 验收清单

对照 PLAN v3 §10「Phase 0 · workspace 三拆 + vendors 骨架 + 边界工具」与 §18.2「新的 Phase 验收口径」。

- **状态：✅ 已收口（2026-12-01）**。8 条 gate 全部实测通过，改动已提交为 Phase 0 commit。
- 工具链：`rust-toolchain.toml` 钉 **1.100.1**（本地与 K3 板端一致，见 W02）。
- 执行口径：PLAN §18（新 worker 优先）——**不再要求旧仓 `rvbench-spacemit-worker` 编译/测试**，
  不再要求与旧 worker 逐字节对照；K3 基线快照仅作参考观察（`docs/baseline.md` §8）。

## 1. 已落地（仓库文件可直接检查）

| 项 | 结果 | 检查方式 |
| --- | --- | --- |
| 根清单是 virtual manifest，无 `[package]`、无 `src/` | ✅ | `grep '^\[package\]' Cargo.toml` 为空；根目录无 `src/` |
| members = `crates/*` + `vendors/*` + `tools/xtask`，`exclude = ["vendors/_template"]` | ✅ | `Cargo.toml` |
| 六个 crate 就位：contract / cli / webui / metal / runtime / engine | ✅ | `crates/*/Cargo.toml` |
| wire 资产随 contract 迁移：`generated/types.rs`、`openapi.json`、`examples/`、`tests/`、`codegen.toml` | ✅ | `crates/worker-contract/` |
| UI 资产迁到 webui：`webui/console.html`、`assets/rvbench-logo.svg`；`CONSOLE_HTML` 从 contract 移除 | ✅ | `crates/worker-webui/` |
| `include_str!` / `#[path]` 共 16 处相对路径全部命中 | ✅ | §3 的脚本 |
| `vendors/spacemit`：`vendor.toml` + 唯一 `[[bin]]` = `rvbench-worker-spacemit` | ✅ | `cargo run -p xtask -- vendors` |
| `vendors/_template`：独立可编译的最小厂家（exclude 之外） | ✅ | `cargo check --manifest-path vendors/_template/Cargo.toml` |
| `tools/check-boundaries.sh` + `tools/check-vendor-scope.sh` | ✅ | `sh tools/check-boundaries.sh all` 12 项全绿 |
| `tools/xtask`：`vendors` / `check` 两个子命令，零外部依赖 | ✅ | `cargo run -p xtask -- check` |
| `docs/adr/0001-backend-id.md`（Proposed，未落地） | ✅ | 文件存在 |
| `docs/baseline.md` + `tools/capture-baseline.sh` | ✅ | `sh -n` 通过 |
| CI：`ci.yml`（fmt / check / clippy / test / xtask / boundaries） | ✅ | `.github/workflows/ci.yml` |
| fork CI 模板 + `CODEOWNERS`（handle 为占位，上线前替换） | ✅ | `ci/workflow-template.yml`、`CODEOWNERS` |
| `rust-toolchain.toml` 钉 1.100.1 | ✅ | 本文件同目录 |

## 2. Phase 0 的 8 条 gate（2026-12-01 11:56–12:04 实测，全绿）

| # | 检查 | 命令 | 结果 |
| --- | --- | --- | --- |
| 1 | 成员数 = 8（6 crates + xtask + spacemit） | `cargo metadata --no-deps` | ✅ 8 |
| 2 | 全仓编译 | `cargo check --workspace --all-targets` | ✅ |
| 3 | 测试：**26 通过**（contract 18 + contract/observability 1 + webui 2 + xtask 5） | `cargo test --workspace` | ✅ 26 |
| 4 | 格式 | `cargo fmt --all --check` | ✅（修掉 xtask 25 处） |
| 5 | lint | `cargo clippy --workspace --all-targets -- -D warnings` | ✅（修掉 3 处 `collapsible_if`：xtask 2 + contract 1） |
| 6 | 命名一致性（红线 20） | `cargo run -p xtask -- check` | ✅ `ok: 1 vendor(s)`（spacemit CHIPS 未实现 = Phase 1 范围，warn） |
| 7 | 依赖方向（红线 3/4/5/12/15/16/17） | `sh tools/check-boundaries.sh all` | ✅ 12 项全绿 |
| 8 | 模板独立编译 | `cargo check --manifest-path vendors/_template/Cargo.toml` | ✅ |

`cargo clippy` 仍会打印未使用依赖提示（`metal-interface` 的 anyhow、`engine` 的 runtime-interface / webui）——
它们分别是 Phase 1/2/3 才引用的**预留依赖**，属 `cargo::unused_dependencies = warn`，不影响 `-D warnings` 退出码。

## 3. 本机已跑的静态校验

- `sh -n tools/check-boundaries.sh`、`sh -n tools/check-vendor-scope.sh`、`sh -n tools/capture-baseline.sh` 全部通过。
- `sh tools/check-boundaries.sh grep` 与 `vendor` 两个模式全绿（不依赖 cargo）。
- `python3 -c tomllib` 解析全部 8 个 `Cargo.toml`：无重复包名，`version.workspace` / `edition.workspace` 均可解析。
- 相对路径扫描：`include_str!` / `#[path]` 16 处目标全部存在。

## 4. 已解决 / 剩余事项

| 项 | 状态 |
| --- | --- |
| fmt 25 处、clippy 3 处 | ✅ 已修（W02），见 §2 |
| `rust-toolchain.toml` | ✅ 已创建并钉 `1.100.1`（板端同为 1.100.1） |
| Phase 0 commit | ✅ 三拆 + vendors 骨架 + 工具 + CI + docs + `Cargo.lock` 一并提交 |
| 旧仓 `rvbench-spacemit-worker` 升 rev / 编译验证 | 🚫 **取消**（PLAN §18 R-2：旧仓只作源码参考，不构建/不测试） |
| K3 基线 | ✅ 2026-12-01 已采集，**降级为参考观察**：`baseline/2026-12-01-k3-phase1-before/` |
| `CODEOWNERS` 的 `@rvbench/core` / `@spacemit-team` 是占位 | ⏳ 上线前替换（PLAN 附录 B） |
| `release.yml`（交叉编译 + 产物 + unit 渲染） | 🚫 本轮移出（TICKETS §4.1 D2/W80） |
| `vendors/spacemit` 的 `CHIPS` / `BoardProfile` / `Metal` | Phase 1 范围（W10/W11），当前 `xtask check` 只给 warn |

## 5. 三处刻意的偏离

1. **`members` 增加了 `tools/xtask`。** 计划写的是 `["crates/*", "vendors/*"]`，但 §4.1 又要求
   `cargo run -p xtask -- check`；`-p` 要求它是成员。加一个固定路径不违反红线 18（加厂家仍只新增目录）。
2. **`vendors/spacemit` 在 Phase 0 只有三个文件。** 计划 §2.1 的树里还有 `chips/`、`providers/`、`adapters/`、
   `config.example.json`；这些属于 Phase 1–3（W11/W30）。Phase 1 起按 W11 落 `vendor.rs` / `metal.rs` / `chips/`。
3. **`WorkerBuilder` / `VendorEntry` 未在 Phase 0 定义。** §15 Q6 明确其形状 Phase 3 定稿；
   Phase 0 只保留 `worker_cli::skeleton_main()` 占位，W30 换成 `worker_cli::main::<V>()`。
