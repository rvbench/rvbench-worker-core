# 红线验收矩阵（W90）

对照 PLAN v3 §11 + §18.5 的执行口径。

- **硬约束**：3/4/5/6/8/9/10/11/12/13/14/15/16/17/18/19/20 —— 必须全绿，作为交付门。
- **参考观察**：1/2/7/21 —— 只记录观察结果，不作门（PLAN §18.5）。
- 本文件由 W90 收尾时填写实测输出；命令都在 `code_repo/rvbench-worker-core` 下执行。
- 版本锚：PLAN sha256 `9b140affa2c9ad2bbb39fa67aaf87b8dca1b3b077848e2620078ec501133a8ed`（90,466 B / 1,341 行）。

## 0. 环境

| 项 | 值 |
| --- | --- |
| Rust | `rust-toolchain.toml` 钉 1.100.1（本地与 K3 板端一致） |
| 主机 | aarch64-unknown-linux-gnu，gcc 12.3.1，7 核 |
| K3 板 | `rvbench-c4y-worker-k3-32g`（riscv64，gcc 15.2，rust 1.100.1） |
| 验收口径 | PLAN §18：新 worker 跑通即通过；不做旧 worker 对照 |

## 1. 硬约束（逐条命令 + 结果）

| # | 红线 | 检查命令 | 结果 | 证据 |
| --- | --- | --- | --- | --- |
| 3 | engine 不依赖厂家 | `cargo tree -p rvbench-worker-engine --prefix none --no-dedupe \| grep -E "spacemit\|zhihe\|sophgo"`（须为空）+ `grep -rnE "spacemit\|zhihe\|sophgo" crates/worker-engine/src`（须为空） | 待填 | |
| 4 | metal 不依赖 wire | `cargo tree -p rvbench-metal-interface --depth 1 --prefix none --no-dedupe` 只有 anyhow/libc + 自身 | 待填 | |
| 5 | 厂家只依赖 cli | `sh tools/check-boundaries.sh deps` 的 "vendors/<v> dependency edge is cli-only" | 待填 | |
| 6 | 未实现芯片显式失败 | `cargo test -p rvbench-worker-spacemit` 的 ChipUnsupported / ChipNotCompiled / WireBackendMissing 用例 | 待填 | |
| 8 | 测试数不减 | `cargo test --workspace -- --list 2>/dev/null \| grep ': test$' \| wc -l` ≥ Phase 0 基线 26，且旧 core 19 个测试名仍是子集 | 待填 | |
| 9 | flag 行为 | F1–F6 单测（`cargo test -p rvbench-worker-engine flags` / W51 的 http 测试）；`/flags` 不在 openapi.json | 待填 | |
| 10 | 独立运行 | `manager: null` 直连 E2E（W95）：`tools/e2e-smoke.sh local` | 待填 | |
| 11 | 无新 unsafe | `grep -rn "unsafe" crates/ vendors/ --include=*.rs` 只允许 `crates/metal-interface/src/process.rs` | 待填 | |
| 12 | 厂家不反向依赖 engine 内部 | `sh tools/check-boundaries.sh vendor` + `grep -rnE "engine::(executor\|control\|http\|pipeline)" vendors/*/src`（须为空） | 待填 | |
| 13 | workspace 无根包 | `cargo metadata --no-deps --format-version 1 \| python3 -c '...'`：无根 `[package]`、无根 `src/`、members = 6 crates + xtask + 每厂家一个 | 待填 | |
| 14 | 格式 | `cargo fmt --all --check` + `cargo clippy --workspace --all-targets -- -D warnings` | 待填 | |
| 15 | contract 不反向依赖 | `sh tools/check-boundaries.sh deps` 的 "worker-contract direct deps exclude engine/cli/webui/interfaces/clap" | 待填 | |
| 16 | webui 不碰数据 | `sh tools/check-boundaries.sh grep` 的 "webui serves static assets only" | 待填 | |
| 17 | CLI 单入口 | `grep -rlE '^clap *=' crates/*/Cargo.toml vendors/*/Cargo.toml` 只有 `crates/worker-cli/Cargo.toml` | 待填 | |
| 18 | 新增厂家不改共享文件 | 演练：`cp -r vendors/_template vendors/foo` → `git status --porcelain` 只出现 `vendors/foo/`；`cargo metadata` 自动纳入；回滚 | 待填 | |
| 19 | vendor 目录自包含 | 临时 `mv vendors/spacemit /tmp/` → `cargo build --workspace` 通过 → 移回 | 待填 | |
| 20 | 命名一致 | `cargo run -p xtask -- check` → `ok: N vendor(s)` | 待填 | |

## 2. 参考观察（不作门）

| # | 红线 | 观察口径 | 结果 |
| --- | --- | --- | --- |
| 1 | K3 身份不变 | 对比 `baseline/2026-12-01-k3-phase1-before/identity.txt` 与新 worker `/capabilities`；**允许差异**，只记录 | 待填 |
| 2 | K3 测量不变 | 新 worker 同一 add case 的 `samples_ms` median；基线 native-c 为 0.7502/0.7589/0.7578 ms（median 0.7578） | 待填 |
| 7 | wire 对 K3 不变 | `git diff <phase0>..HEAD -- crates/worker-contract/openapi.json crates/worker-contract/generated/types.rs` 若为空则记"未变"；Track C 属预期变更 | 待填 |
| 21 | fork 不夹带核心改动 | `sh tools/check-vendor-scope.sh` 静态可跑（本轮无 fork 演练） | 待填 |

## 3. E2E 汇总（W95）

| 步骤 | 结果 |
| --- | --- |
| K3 板内原生构建 `cargo build -p rvbench-worker-spacemit` | 待填 |
| 18802 起临时实例（`manager: null`，新格式 `board.chip`） | 待填 |
| `GET /healthz` = ok | 待填 |
| `GET /capabilities`：`backend="k3"` / `board_id` / `runtimes[]` | 待填 |
| `POST /jobs` native-c add performance → `state=done` / `correct=true` | 待填 |
| `samples_ms` / median / `hardware_reason` | 待填 |

## 4. 文档交付

| 文档 | 状态 |
| --- | --- |
| `docs/phase0-acceptance.md` | 待填 |
| `docs/flags.md` | 待填 |
| `docs/vendor-template.md` | 待填 |
| `docs/e2e-smoke.md` | 待填 |
| `docs/adr/0001-backend-id.md` | 待填 |
| 本文件 | 待填 |
