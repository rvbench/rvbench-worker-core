> **R02 起已失效（协议 rev4，2026-12-03）**：worker-core 不再携带 llvm provider
> （FINAL §1.1/§1.6）。本文记录的是 R02 之前的旧链路；新链路见 runtime-spine-runtime 的
> L2 验证与 worker-spacemit R09（K3 板端）。`tools/e2e-smoke.sh local|board` 现在 SKIP。

# E2E smoke：新 worker 在 K3 板端跑通（W95）

PLAN v3 §18.3 的 Phase 3 收工门：**K3 板内原生构建 → 18802 起临时实例 → /healthz + /capabilities
→ 一次 native-c add 作业跑通**。本文件记录可复现的命令、配置与响应摘要。

- 首次执行：2026-12-01 13:05–13:12（CST）；**W71 Track C 后复跑：15:00–15:20**（runtime id 已切到 `llvm`）
- 被测源码：**git HEAD（`E2E_SOURCE=head` / `git archive HEAD`）**，不是工作区（避免并行开发中的在飞改动混入）
- 执行脚本：`tools/e2e-smoke.sh board`（`E2E_SOURCE=head`）
- 板：`rvbench-c4y-worker-k3-32g`（SpacemiT K3-1-32G，Bianbu 4.0.8，kernel 6.18.3，16 CPU：X100 0-7 / A100 8-15，gcc 15.2，rust 1.100.1）
- **不动生产**：`/opt/rvbench-v2` 与旧 worker 服务未触碰；旧 worker 已于 2026-12-01 11:32 `stop`+`disable`，18801 空闲，本次用 **18802**

## 1. 复现命令

```sh
# 在开发机（repo 根）：
cd code_repo/rvbench-worker-core
E2E_SOURCE=head sh tools/e2e-smoke.sh board
```

脚本做的事（全部可手工重放）：

1. `git archive HEAD` 打成 ~1.9 MB 源码包；
   本环境（Tailscale）ssh 单次 stdin 超过 ~400KB 会卡死，所以按 256 KB 分块用独立 ssh 会话 append 到板端；
2. 板内解包后 `export PATH=$HOME/.cargo/bin:$PATH && cd <tmp> && cargo build -p rvbench-worker-spacemit`
   —— **板内原生构建，不是交叉编译**（板端 rust 1.100.1 与 `rust-toolchain.toml` 一致）；
3. 写新格式配置（见 §2），在 **18802** 起临时实例，独立 `data_dir`；
4. 轮询 `GET /healthz`；`GET /capabilities`；
5. `POST /jobs`（contract 的 `WorkerSubmission`：`{"request": <JobRequest>}`）提交 native-c（runtime `llvm`）`add` performance 作业，
   `GET /jobs/{id}?wait=5` 轮询到终态；
6. 停止实例，拉回 `out/`（healthz / capabilities / job record / worker.log），清理板端 `/tmp/dsh-e2e-*`。

## 2. 配置（新格式，`board.chip`；Track C 后没有 `ep` 块）

```json
{
  "listen": "0.0.0.0:18802",
  "url": "http://rvbench-worker-k3-1-32g:18802",
  "worker_id": "rvbench-worker-k3-1-e2e",
  "board_id": "K3-1-32G",
  "data_dir": "/tmp/dsh-e2e-<stamp>/worker-data",
  "kinds": ["func", "correctness", "performance"],
  "delivery": "pull",
  "manager": null,
  "board": { "chip": "spacemit-k3", "ai_thread": true },
  "hw": { "enabled": true, "samples": 3, "repeat_above_ms": 5000, "budget_ms": 120000, "timeout_secs": 300 },
  "llvm": { "cc": "gcc" }
}
```

- `manager: null` → 独立运行（红线 10）：不建 Control、不连 manager。
- `board.chip = "spacemit-k3"` 是新格式；**旧 `ep` 块与旧顶层 `backend` 块会启动失败并提示**（Track C / D4，不静默忽略）。
- `ai_thread: true` 打开 K3 的 `/proc/set_ai_thread` + `taskset` 绑核（host 单测/CI 用 `false` 强制关闭）。
- 作业请求用 **`"runtime": "llvm"`**（wire runtime id，Track C 的一次切换落点）；`implementation` 字段已在 wire 1.4.0 删除。

## 3. 实测结果（2026-12-01 13:05–13:12 首次；15:00–15:20 W71 后复跑）

| 步骤 | 结果 |
| --- | --- |
| 板内原生构建 `cargo build -p rvbench-worker-spacemit` | ✅ 成功（依赖全部 riscv64 本机编译） |
| 18802 起临时实例（`manager: null`） | ✅ 启动成功，绑定 data_dir 独占锁 |
| `GET /healthz` | ✅ `{"ok":true,"protocol_version":"v0.1.0-alpha.0","service":"rvbench-worker"}` |
| `GET /capabilities` | ✅ `backend="k3"`、`board_id="K3-1-32G"`、**`runtimes=["llvm"]`**（ready=true, version 0.2.0）、`slots=[{runtime:llvm,context:x100},{…,context:a100}]`；`environment` 无 `default_implementation`/`implementations`（C4） |
| `POST /jobs` native-c `add` performance（runtime=llvm，shape=[4096]） | ✅ `state=done`、`evaluation.details.correct=true` |
| `samples_ms`（W71 后） | `[0.0018, 0.0013, 0.0014, 0.0014, 0.0013, 0.0013, 0.0013, 0.0014, 0.0013, 0.0013]` 量级 |
| median（W71 后，shape=[4096]） | **0.0015 ms** |
| `hardware` | ❌ 未采集：`hardware not collected: perf exited 1: taskset: 设置 pid … 的亲和力失败: 无效的参数` —— **与 K3 基线快照记录的已知现状一致**（`baseline/2026-12-01-k3-phase1-before/`），PLAN §18 下不阻塞 |
| 停止实例 / 清理 | ✅ `SIGTERM` 停止；板端 `/tmp/dsh-e2e-*` 已删；`/opt/rvbench-v2` 未触碰 |

## 4. 参考对照（不作门，PLAN §18.5 红线 2）

同一板、同一 `adapters/native.c`（sha256 `2755996c…1fef4`）下，用基线快照相同的作业形状
（`shape=[1024,1024]`）复跑，与旧 worker 基线对照：

| 来源 | shape | median_ms |
| --- | --- | --- |
| 旧 worker 基线（2026-12-01，`baseline/…/jobs/*-ep-*.json`） | [1024,1024] | 0.7502 / 0.7589 / 0.7578（中位 0.7578） |
| 新 worker · W70 后 | [1024,1024] | **0.7530**（−0.6%） |
| 新 worker · **W71 Track C 后** | [1024,1024] | **0.7553**（−0.3%） |

W71 后一次完整输出：

```sh
E2E_SOURCE=head E2E_JOB_BODY='{"backend":"k3","runtime":"llvm","kind":"performance","op":"add","shape":[1024,1024],"dtype":"float32","seed":42,"warmup":3,"repetitions":10,"timeout_secs":180}' \
  sh tools/e2e-smoke.sh board
```

- `state=done` / `correct=true`
- `samples_ms = [0.7566, 0.7542, 0.7550, 0.7932, 0.7551, 0.7554, 0.7557, 0.7535, 0.7546, 0.7830]`
- **median 0.7553 ms**；对基线中位 0.7578 为 **−0.3%**，落在旧 ±2% 参考区间（0.743–0.773）内
- `hardware` 未采集，reason 与基线完全相同

> 红线 2 已降级为**参考观察**：只记录"没有意外回退"，不作为验收门。
> 不同 shape 的 median 不可直接比较（[4096] 的 0.0015 ms 与 [1024,1024] 的 0.755 ms 属不同作业量）。

## 5. 本地 host 预跑（同一脚本 `local` 模式）

在开发机（aarch64 host）上先跑一遍同构 smoke，用于在板端之前 catching 装配/协议问题：

- `cargo build -p rvbench-worker-spacemit` → ✅
- `/healthz` / `/capabilities`（backend=k3、**runtimes=[llvm]**）→ ✅
- native-c add performance（runtime=llvm，shape=[4096]）→ `state=done` / `correct=true` / median 0.0009–0.0011 ms；
  `hardware_reason = "hardware not collected: perf not found"`（host 无 perf，属预期）
- 产物：`target/e2e-smoke-local-<stamp>/`（healthz/capabilities/job/worker.log）

## 6. 复跑记录

| 时间 | 源码 | 目的 | 结果 |
| --- | --- | --- | --- |
| 2026-12-01 13:05–13:12 | HEAD（W40 前） | W95 首次收工门 | ✅ median 0.001334 ms（shape=[4096]，runtime `spacemit-ep`） |
| 2026-12-01 13:13–13:20 | HEAD | 参考对照（shape=[1024,1024]） | ✅ median 0.7530 ms vs 基线 0.7578（−0.6%） |
| 2026-12-01 14:06–14:20 | HEAD（**W70 wire 侧 `BackendId` 开放字符串之后**） | 确认 wire 变更后新 worker 仍跑通 | ✅ `backend=k3`、`runtimes=["spacemit-ep"]`、`state=done`、`correct=true` |
| 2026-12-01 14:49–14:55 | HEAD（**W71 Track C 之后**） | 确认 runtime id 切换后本地跑通 | ✅ `runtimes=["llvm"]`、`state=done`、`correct=true` |
| 2026-12-01 15:00–15:20 | HEAD（**W71 Track C 之后**） | W95 板端复跑 + 参考对照 | ✅ 板内构建成功、`runtimes=["llvm"]`、`state=done`/`correct=true`；参考对照 median **0.7553 ms**（−0.3%） |

## 7. 已知现状与后续

| 项 | 说明 |
| --- | --- |
| 硬件计数器采不到 | `perf stat` 在 K3 上因 `taskset` 亲和力 EINVAL 失败，与基线一致；PLAN §18 明确"新 worker 只要不 panic / 不阻塞"，修复 perf/AI-thread 属独立变更 |
| runtime id | **已是 `llvm`**（Track C/W71 完成；`spacemit-ep` 一次切换删除，无别名/无双读） |
| `implementation` 轴 | 已在 wire 1.4.0 删除（C4）：作业用 `runtime`，能力只看 `runtimes[]` |
| 旧 worker | 已 stop+disable；本文件所有步骤都没有触碰 `/opt/rvbench-v2` |
| 板端工具链 | 板端 rust 1.100.1 与 `rust-toolchain.toml` 一致；crates 走 aliyun 镜像（`~/.cargo/config.toml`） |
| 板端产物清理 | 每次跑完删 `/tmp/dsh-e2e-*`；`target/` 与 `tmpfs` 不占用长期空间 |