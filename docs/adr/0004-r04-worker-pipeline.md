# ADR 0004：R04 worker-engine 的 build/smoke/measure/perf 流水线

- **状态**：Accepted（2026-12-03，runtime alpha R04；INTERFACES §4.3）
- **日期**：2026-12-03
- **相关**：FINAL §6.4/§6.5/§7.1/§7.2/§7.3/§5.1/§5.7；INTERFACES §4.3/§7.2；ADR 0003

## 背景

旧 engine 的作业路径是 prepare -> bench -> perf（runtime 主导 argv 与测量）。R03 删除
Prepared/Bench 之后，engine 必须自己成为执行语义的唯一实现者：写 request.json、调
provider.build、校验 program.json/manifest、派生 replay.sh、跑 smoke/measure/perf、写
evaluation.json，并把失败映射到 JobRecord 的 compilation/evaluation/state。

## 决策

1. **流水线阶段**（FINAL §7.1）：
   `build -> validate -> smoke(kind=func) -> measure(job.kind) -> perf`；
   build 预算 `min(job.timeout, 300s)`；smoke 用剩余预算 25%；measure 用剩余；perf 用
   `HwConfig` 的独立 capture 预算（不吃 job timeout）。
2. **两段预算共用一个 job 时钟**：`BuiltJob.started` 在 provider.build 之前取，`remaining()`
   按 `job_budget - elapsed` 计算，保证 smoke/measure 不会把 build 耗时重复计入。
3. **threads / backend 注入**（FINAL §5.3/§7.3）：effective requested_threads 来自
   `EngineConfig.worker.threads`，经 `RVBENCH_THREADS` 注入；backend 取
   `program.json.backend`，经 `RVBENCH_BACKEND` 注入。runtime env 不能覆盖这两个键
   （program.env 校验禁用 RVBENCH_ 前缀）。
4. **失败映射**（FINAL §7.2，禁字符串 includes 分类）：
   - build 失败 -> compilation Failed + runtime 的 `details.failure`；build-timeout -> Timeout；
   - smoke/measure 失败 -> compilation Passed、evaluation Failed、不 measure；
   - perf 失败 -> 只降级 `details.hardware_reason`，作业仍 Done；
   - 运行阶段由 worker 产生分类：run-failed / measurement-invalid / timeout / internal
     （cancel 预留在 RunFailureKind，当前 cancel 端点仅覆盖 queued direct job）。
   result 解析/校验失败统一 `details.failure.kind = measurement-invalid`（FINAL §5.7），
   校验器的细分 kind 保留在 `validator_kind`。
5. **evaluation.json 由 worker 写**：measure 的 result 原样落盘 + engine 追加
   environment/hardware；func 作业写 `{"smoke": true}`；build 失败不产生 evaluation.json。
   写盘发生在 evaluation phase 定稿之后（failure 也落盘，作为证据）。
6. **replay.sh 派生不执行**：worker 写、不读它执行；argv 与 measure 同源（program.json +
   7 位参数），绝对路径 + shell quoting + RVBENCH_* env。perf 也复用同一份 argv/env/cwd。
7. **envs_root 发现与 not-ready**：启动期 `discover_installs(envs_root)`；无 env.json 的
   runtime 声明 not-ready（alpha 不崩溃）；发现失败（损坏/多 default）由 engine 降级为
   全部 not-ready 并把原因写进 catalogue environment，而不是启动 panic（R09 负向验收口径）。
8. **manifest 校验**：clock 必须 CLOCK_MONOTONIC、total_ms >= Σphases、artifacts 必须含
   request.json/build.log、artifact 路径相对且 canonicalize 后仍在 workspace 内、单文件
   <=8 MiB/总量 <=64 MiB（读文件前按真实长度检查）。失败 -> static-check-failed。
9. **program.json 校验通过才执行**：provider 给的 program/manifest 一律不信；worker 自己
   解析/校验后再拼 argv。

## 实现取舍

| 取舍 | 选择 | 理由 |
| --- | --- | --- |
| RuntimeDecl.max_threads/deferred_compilation 从哪读 | toolchain.additional_properties 的字符串键；缺失时 fallback 8/false 并记 catalogue compatibility_warnings | wire RuntimeDecl 无这两个字段；lead 已追加 INTERFACES §7.5 并让 runtime-host 写入，旧的 registration 按 backward-compat 不误拒 |
| func 作业是否 measure | 否：smoke 即结果；evaluation.json = {"smoke":true} | FINAL §7.1/§7.2 |
| correct=false | evaluation Failed + failure.kind=run-failed | FINAL §5.7/§7.2；不进入 perf |
| cancel | 保持旧语义（只对 queued direct job） | 0.1.0 未要求执行中取消；RunFailureKind::Cancel 已预留 |
| max_threads fallback | 8（wire 上限） | 旧 registration 没有该键时不误拒；声明的 runtime 仍以实际 max_threads 校验 program.threads |

## 影响

- `worker-engine`：pipeline.rs 重写为 build/smoke/measure/perf + catalogue；
  executor.rs 的 execute_one 按新阶段编排并写 evaluation.json；config.rs 增
  `envs_root` 与 `worker.{threads,backend}`（deny_unknown_fields + 装配期校验）。
- 测试：headless.rs 覆盖 pipeline 各阶段与失败分类；executor.rs 新增 8 项端到端
  （func evaluation、perf evaluation 平铺字段、run-failed/measurement-invalid/protocol
  映射、build-failed/build-timeout、replay.sh）。
- 旧 prepare/bench 测试语义迁移/合并到上述测试；测试数变化在完成说明登记。
