English | [简体中文](README_ZH.md)

<p align="center">
  <img src="crates/worker-webui/assets/rvbench-logo.svg" alt="rvbench" width="720">
</p>

# rvbench-worker-core

rvbench worker 的**单上游仓库**：一个 virtual workspace，同时承载跨服务共享的 wire 合同与存储、
厂家无关的 worker 引擎、两个接口 crate、CLI 与静态控制台，以及各厂家 fork 扩展的厂家骨架。

## alpha 运行时架构（wire 协议 `v0.1.0-alpha.0`）

runtime 侧已从 worker 中拆出：本仓是**通用 RISC-V worker** 内核，**不携带任何具体 runtime 实现**
（没有 llvm/triton/spine driver）。runtime 实现位于兄弟仓 `runtime-spine-runtime`（如
`rvbench-runtime-host`），由厂家 fork（如 `rvbench-worker-spacemit`）通过 RuntimeProvider 契约注入。

版本锚点（按代码中的定义）：

- **wire 合同 `v0.1.0-alpha.0`** —— `crates/worker-contract/openapi.json`（`info.version`，纯 `components/schemas`、`paths: {}`）与 `crates/worker-contract/worker-openapi.yaml`（14 条 Worker HTTP 路由）；`WorkerRegistration.protocol_version` 仅接受 `v0.1.0-alpha.0`。
- **runtime 协议标识 `rvbench-runtime/0.1.0-alpha`** —— `crates/runtime-interface/src/program.rs`
  的 `PROTOCOL`；result schema 为 `rvbench-run-result/0.1.0-alpha`（`RESULT_SCHEMA`）。
- 文档内部仍把这个 alpha 里程碑叫 **rev4**（见 `docs/CHANGELOG-alpha.md`、
  `docs/acceptance/red-lines.md` 第 7 节）：那是 rev4 alpha 交付的叫法，而 wire 合同此后已升到
  1.5.0。

合同 1.5.0（commit `98c0904`）改了 wire 面：

- `JobRequest.runtime` **必填** —— 不再有隐式默认 runtime
  （`crates/worker-contract/src/lib.rs` 的 `runtime_ref` / `admit`）。
- `RuntimeDecl.default` **已删除** —— 没有任何 runtime 被标为默认
  （`crates/runtime-interface/src/provider.rs` 的 `unavailable`）。
- `mm` 允许 shape rank 2 `[M,K]` 或 rank 3 `[M,K,N]`；`mv` 仍是 rank 2
  （`crates/worker-contract/src/lib.rs` 的 rank 约束）。

拆分后 worker 侧职责：

- **metal-interface**：CommandHost::run_captured + 有界输出读取（1 GiB 输出不得 OOM；截断提示
  只写 stderr），并保留 run() 兼容门面。
- **runtime-interface**：RuntimeProvider 契约只有 accepts / probe / build（已删除 Prepared、
  Bench、evaluate）；构建期失败用 RuntimeFailure{kind, details}。program.json / result /
  env.json / compile-manifest 的 worker 侧校验镜像也在本 crate，与 runtime-core 的
  conformance fixture 逐字节对齐，但**不依赖** runtime-core。
- **worker-engine**：Runner 拥有执行语义：build -> validate -> smoke（kind=func，剩余预算 25%）
  -> measure（job kind）-> perf（独立 capture 预算，与 measure 同一 argv）。worker 写
  request.json / evaluation.json / smoke.json / replay.sh；由 worker 完成计时（runtime 禁止）；
  注入 RVBENCH_THREADS / RVBENCH_BACKEND；从 envs_root 发现 install（缺 env = not-ready，
  不崩溃）；失败按协议 failure kind 映射（禁止字符串匹配）。
- **vendors/<vendor>/**：只放板级事实（芯片描述、板级 profile、metal、perf 采集）。上游不再有
  具体 runtime 实现；fork 增加依赖接线，并从 runtime 仓注入 RuntimeProvider 实现。

## 目录

    crates/
      worker-contract/     rvbench-worker-contract      wire 类型 / OpenAPI / validate / Store / canonical JSON / console 投影
      worker-cli/          rvbench-worker-cli           全仓唯一带 clap 的 crate；暴露 main::<Vendor>()（[[bin]] 归厂家 crate）
      worker-webui/        rvbench-worker-webui         console.html / logo / /ui 路由（只有 axum）
      metal-interface/     rvbench-metal-interface      机器事实：Metal / BoardProfile / ChipDescriptor / CommandHost（wire-free）
      runtime-interface/   rvbench-runtime-interface    RuntimeProvider / Probe / Build / RuntimeFailure + worker 侧校验镜像
      worker-engine/       rvbench-worker-engine        配置 / 流水线 / 执行器 / 控制面 / HTTP / flags
    vendors/
      _template/           rvbench-worker-template      新增厂家的骨架（不在 workspace 内）
      spacemit/            rvbench-worker-spacemit      进迭 K1 / K3 / K5 板级事实（chips + metal；无 runtime 实现）
      zhihe/ sophgo/       rvbench-worker-zhihe/-sophgo 规划中的厂家骨架（只有 descriptor）
    tools/
      check-boundaries.sh       依赖方向与源码边界
      check-vendor-scope.sh     fork 改动白名单
      capture-baseline.sh       K3 基线快照采集（HTTP 侧）
      xtask/                    crate `xtask`：vendor.toml <-> Cargo.toml <-> CHIPS 一致性
      e2e-smoke.sh              旧冒烟（R02 后 SKIP；新链路是 runtime-spine L2 / spacemit L3）

根清单：virtual workspace，`members = ["crates/*", "vendors/*", "tools/xtask"]`，
`exclude = ["vendors/_template"]`，workspace `version = "0.1.0"`、`edition = "2024"`。

依赖方向是单向的：

    vendors/<v> -> worker-cli -> worker-engine -> worker-contract
                                     |-> metal-interface
                                     |-> runtime-interface -> worker-contract
                                                        |-> metal-interface
                                     |-> worker-webui

worker-engine 不依赖任何厂家 crate；metal-interface 不依赖 wire。

## 常用命令

    cargo fmt --all --check
    cargo check --workspace --all-targets
    cargo test --workspace                  # workspace 内 265 个单元/集成测试函数
    cargo clippy --workspace --all-targets -- -D warnings

    cargo run -p xtask -- check             # 命名一致性
    cargo run -p xtask -- vendors           # 厂家表
    sh tools/check-boundaries.sh all        # 依赖与源码边界
    sh tools/check-vendor-scope.sh <vendor> # fork 改动白名单（上游 CI 无 upstream remote 时跳过）
    cargo check --manifest-path vendors/_template/Cargo.toml

注意：模板检查可能改写 vendors/_template/Cargo.lock；保持干净工作树时请还原
（git checkout -- vendors/_template/Cargo.lock）。

## fork 模型

厂家 fork 本仓得到 rvbench-worker-<vendor>，只允许改：

- vendors/<vendor>/：板级事实、配置、RuntimeProvider 构造/注入、文档；
- 依赖接线文件：根 Cargo.toml / Cargo.lock（用于链接 runtime 实现）、
  check-vendor-scope.sh 自举例外、顶层 README 文件。

其余（wire 语义、engine、接口、tools）必须走上游 PR 再向下 merge。fork 允许依赖 runtime 实现
crate（如 `runtime-spine-runtime` 的 `rvbench-runtime-host`），因此厂家依赖 = CLI +
runtime 实现；见 tools/check-boundaries.sh（`rvbench-runtime-<id>` 白名单）与
docs/acceptance/red-lines.md 的红线 5。

## 文档与状态

- invariants.md —— 跨仓一致性与不变量。
- observability.md / metrics.json —— 观测合同。
- crates/worker-contract/ —— wire 合同、生成类型、正反例。
- docs/CHANGELOG-alpha.md —— alpha 变更/删除清单（rev4 alpha 里程碑）。
- docs/acceptance/red-lines.md —— 红线矩阵 + 第 7 节（alpha 复验）。
- docs/adr/0001-backend-id.md —— backend id 轴。
- docs/adr/0002-r02-metal-run-captured.md —— metal run_captured + 有界输出。
- docs/adr/0003-r03-runtime-interface-contract.md —— runtime-interface 契约（probe/build）。
- docs/adr/0004-r04-worker-pipeline.md —— engine Runner / 流水线。
- docs/e2e-smoke.md —— 旧冒烟（现在 SKIP；新链路：runtime-spine L2、worker-spacemit L3）。
- docs/baseline.md —— K3 基线快照方案与实测记录。
- docs/dev-env.md —— 工具链与环境事实。
- docs/flags.md —— worker flag 台账。
- docs/phase0-acceptance.md —— Phase 0 验收清单。
- docs/vendor-template.md —— 新增厂家指南。

本仓记录的 alpha 状态（实测于 2026-12-01 / rev4 复验 2026-12-03，即合同 1.5.0 落地之前）：
fmt/clippy 干净、check-boundaries all PASS、xtask check ok，当时 workspace 内为 264 个测试
函数。当前工作树是 265 个测试函数（265 = workspace 各 crate 内 `#[test]` + `#[tokio::test]`
属性总数；vendors/_template 不是 workspace 成员，故不计入）。K3 端到端链路（build -> smoke ->
measure -> perf、11/12 counters）由 rvbench-worker-spacemit + runtime-spine-runtime 交付；其证据
位于交付工作区，不在本仓内。
