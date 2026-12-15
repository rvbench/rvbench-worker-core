# rvbench-worker-contract

rvbench 的共享 wire 合同 crate。它是跨服务边界的唯一事实来源，负责：

- **OpenAPI 正本（SSOT）**：`openapi.json` 是控制面 wire 模型的唯一正本（`v0.1.0-alpha.0`，纯 `components/schemas`、`paths: {}`；`WorkerRegistration.protocol_version` 仅接受 `v0.1.0-alpha.0`），`SPEC` 常量在编译期嵌入；`rvbench/contracts/api/openapi.json` 与 `rvbench-cli/contracts/api/openapi.json` 均为只读镜像，`rvbench-official-manager/contract/openapi.yaml` 通过 raw URL `$ref` 直接引用本文件。
- **Worker HTTP 路由契约正本**：`worker-openapi.yaml` 定义 Worker 服务端 14 条业务与可观测 HTTP 端点（不含 `/flags/*`、`/ui` 与禁止暴露的 L4 `/trace`），编译期嵌入为 `WORKER_HTTP_SPEC`，同步分发至 `rvbench/contracts/api/worker-openapi.yaml` 与 `rvbench-cli/contracts/api/worker-openapi.yaml`。
- **生成类型**：`generated/types.rs` 由 `openapi-to-rust` 从 `openapi.json` 生成，禁止手改。
- **JSON Schema 校验**：`validate` / `decode` 按 schema 名称校验任意 JSON 值。
- **canonical JSON / SHA-256**：`json` 模块提供稳定序列化与摘要（`digest`、`spec_digest`）。
- **事务存储**：`Store<T>` 基于 SQLite WAL 提供单快照原子事务与提交后观测。
- **读投影**：`console` 模块是 worker 与 manager 共用的排行榜 / 计数投影。

本 crate **不**包含 UI 资源：`console.html` 与 logo 在 `crates/worker-webui`，
`CONSOLE_HTML` 常量已随之迁出（PLAN v3 红线 16）。

## 变更流程

唯一正本在本 crate 的 `crates/worker-contract/openapi.json`（alpha 冻结拍板 U1）；任何 wire 变更必须先落在本文件，再单向同步至下游只读镜像。

```sh
# 1. 本仓改唯一正本
$EDITOR crates/worker-contract/openapi.json
openapi-to-rust generate -c crates/worker-contract/codegen.toml
cargo test -p rvbench-worker-contract

# 2. 单向同步只读镜像到主仓与 CLI
python ../rvbench/tools/sync_contract.py
```

> `generated/types.rs` 原则上由 `openapi-to-rust` 生成（当前 `JobRequest.runtime` 的 `Option<RuntimeRef>` 兼容层除外，见 alpha 冻结稿 U7）；
> 改动 wire 后，下游（worker / manager / cli）必须同步升 rev，并重跑 `cargo test`。

## 下游

下游若仍写 `rvbench_worker_core::*`，迁移方式是改依赖 key 而不是改源码：

```toml
rvbench-protocol = { package = "rvbench-worker-contract", rev = "..." }
```

`use rvbench_protocol::` 保持不变。这是 Phase 0 为旧 `rvbench-spacemit-worker` 设计的过渡路径。
