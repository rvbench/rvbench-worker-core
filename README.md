<p align="center">
  <img src="crates/worker-webui/assets/rvbench-logo.svg" alt="rvbench" width="720">
</p>

# rvbench-worker-core

rvbench worker 的**单上游仓库**：一个 virtual workspace，同时承载

- 跨服务共享的 wire 合同与存储（`crates/worker-contract`）；
- 厂家无关的 worker 引擎（`crates/worker-engine`）；
- 两个接口 crate（`crates/metal-interface`、`crates/runtime-interface`）；
- CLI 与静态控制台（`crates/worker-cli`、`crates/worker-webui`）；
- 各厂家的板级实现（`vendors/<vendor>/`）。

厂家通过 fork 本仓得到 `rvbench-worker-<vendor>`，只在 `vendors/<vendor>/` 内改动，
以上游 PR 回流、定期 merge 上游 tag（类 Linux 的双向 merge）。完整设计见
[`PLAN-2026-11-30-worker组件拆分与跨厂家metal-v3.md`](../../PLAN-2026-11-30-worker组件拆分与跨厂家metal-v3.md)。

## 目录

```
crates/
  worker-contract/     wire / openapi / validate / Store / json / console 投影
  worker-cli/          唯一 CLI 入口（唯一依赖 clap 的 crate）
  worker-webui/        console.html / logo / /ui 路由（只有 axum）
  metal-interface/     机器事实：Metal / BoardProfile / ChipDescriptor（wire-free）
  runtime-interface/   RuntimeProvider / Probe / Bench / Registry
  worker-engine/       配置 / 流水线 / 执行器 / 控制面 / HTTP / flags
vendors/
  _template/           新增厂家的骨架（不在 workspace 内）
  spacemit/            进迭 K1 / K3 / K5
tools/
  check-boundaries.sh      依赖方向与源码边界（红线 3/4/5/12/15/16/17）
  check-vendor-scope.sh    fork 改动白名单（红线 21）
  xtask/                   vendor.toml ↔ Cargo.toml ↔ CHIPS 一致性（红线 20）
```

依赖方向是单向的：

```
vendors/<v> → worker-cli → worker-engine → worker-contract
                                  ├──────→ metal-interface
                                  ├──────→ runtime-interface
                                  └──────→ worker-webui
```

`worker-engine` 不依赖任何厂家 crate；`metal-interface` 不依赖 wire。

## 常用命令

```sh
cargo check --workspace --all-targets
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

cargo run -p xtask -- check        # 命名一致性
sh tools/check-boundaries.sh all   # 依赖与源码边界
cargo check --manifest-path vendors/_template/Cargo.toml

# 厂家发布（Phase 3 起）
cargo zigbuild -p rvbench-worker-spacemit --release \
  --target riscv64gc-unknown-linux-gnu.2.38
```

## 仓库级文档

- `invariants.md` —— 一致性与不变量（跨仓共享）。
- `observability.md` / `metrics.json` —— 观测合同。
- `crates/worker-contract/` —— wire 合同、生成类型、正反例与生成配置。

## 当前状态

Phase 0 已落地：workspace 三拆、六个 crate 骨架、`vendors/spacemit` 与 `vendors/_template`、
边界脚本与 CI。`metal-interface` / `runtime-interface` / `worker-engine` 仍是空壳，
`vendors/spacemit` 的二进制运行即退出 2。Phase 1–6 见计划 §10。
