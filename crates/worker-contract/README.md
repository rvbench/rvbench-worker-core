# rvbench-worker-contract

rvbench 的共享 wire 合同 crate。它是跨服务边界的唯一事实来源，负责：

- **OpenAPI 副本**：`openapi.json` 是主仓 [`rvbench/contracts/openapi.json`](https://github.com/rvbench/rvbench/blob/main/contracts/openapi.json) 的发布副本，定义全部 wire 模型，`SPEC` 常量在编译期嵌入。
- **生成类型**：`generated/types.rs` 由 `openapi-to-rust` 从 `openapi.json` 生成，禁止手改。
- **JSON Schema 校验**：`validate` / `decode` 按 schema 名称校验任意 JSON 值。
- **canonical JSON / SHA-256**：`json` 模块提供稳定序列化与摘要（`digest`、`spec_digest`）。
- **事务存储**：`Store<T>` 基于 SQLite WAL 提供单快照原子事务与提交后观测。
- **读投影**：`console` 模块是 worker 与 manager 共用的排行榜 / 计数投影。

本 crate **不**包含 UI 资源：`console.html` 与 logo 在 `crates/worker-webui`，
`CONSOLE_HTML` 常量已随之迁出（PLAN v3 红线 16）。

## 变更流程

正本在主仓 `rvbench` 的 `contracts/openapi.json`；本 crate 只消费，不发起变更。

```sh
# 主仓
$EDITOR contracts/openapi.json
python tools/sync_contract.py          # 单向同步到本 crate 的 openapi.json

# 本仓
openapi-to-rust generate -c crates/worker-contract/codegen.toml
cargo test -p rvbench-worker-contract
```

> 生成物禁止手改；`openapi.json` 同样不手改——它是副本，任何 wire 变更都必须先落到主仓正本。
> 改动 wire 后，下游（worker / manager / cli）必须同步升 rev，并重跑 `cargo test`。

## 下游

下游若仍写 `rvbench_worker_core::*`，迁移方式是改依赖 key 而不是改源码：

```toml
rvbench-protocol = { package = "rvbench-worker-contract", rev = "..." }
```

`use rvbench_protocol::` 保持不变。这是 Phase 0 为旧 `rvbench-spacemit-worker` 设计的过渡路径。
