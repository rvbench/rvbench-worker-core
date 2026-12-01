# E2E smoke：新 worker 在 K3 板端跑通（W95）

PLAN v3 §18.3 的 Phase 3 收工门：**K3 板内原生构建 → 18802 起临时实例 → /healthz + /capabilities
→ 一次 native-c add 作业跑通**。本文件记录可复现的命令、配置与响应摘要。

- 执行时间：2026-12-01 13:05–13:12（CST）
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

1. `git archive HEAD` 打成 ~1.8 MB 源码包；
   本环境（Tailscale）ssh 单次 stdin 超过 ~400KB 会卡死，所以按 256 KB 分块用独立 ssh 会话 append 到板端；
2. 板内解包后 `export PATH=$HOME/.cargo/bin:$PATH && cd <tmp> && cargo build -p rvbench-worker-spacemit`
   —— **板内原生构建，不是交叉编译**（板端 rust 1.100.1 与 `rust-toolchain.toml` 一致）；
3. 写新格式配置（见 §2），在 **18802** 起临时实例，独立 `data_dir`；
4. 轮询 `GET /healthz`；`GET /capabilities`；
5. `POST /jobs`（contract 的 `WorkerSubmission`：`{"request": <JobRequest>}`）提交 native-c `add` performance 作业，
   `GET /jobs/{id}?wait=5` 轮询到终态；
6. 停止实例，拉回 `out/`（healthz / capabilities / job record / worker.log），清理板端 `/tmp/dsh-e2e-*`。

## 2. 配置（新格式，`board.chip`）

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
- `board.chip = "spacemit-k3"` 是新格式；旧格式 `backend: {"backend": "k3", ...}` 只做 `board.backend` 低成本归一（PLAN §18 R-1 不再要求逐字兼容）。
- `ai_thread: true` 打开 K3 的 `/proc/set_ai_thread` + `taskset` 绑核（host 单测/CI 用 `false` 强制关闭）。

## 3. 实测结果（2026-12-01 13:05–13:12）

| 步骤 | 结果 |
| --- | --- |
| 板内原生构建 `cargo build -p rvbench-worker-spacemit` | ✅ 成功（依赖全部 riscv64 本机编译） |
| 18802 起临时实例（`manager: null`） | ✅ 启动成功，绑定 data_dir 独占锁 |
| `GET /healthz` | ✅ `{"ok":true,"protocol_version":"1.0.0","service":"rvbench-worker"}` |
| `GET /capabilities` | ✅ `backend="k3"`、`board_id="K3-1-32G"`、`runtimes=["spacemit-ep"]`（ready=true, version 0.2.0）、`slots=[{runtime:spacemit-ep,context:x100},{…,context:a100}]` |
| `POST /jobs` native-c `add` performance（shape=[4096]） | ✅ `state=done`、`evaluation.details.correct=true` |
| `samples_ms` | `[0.001791, 0.001334, 0.001375, 0.001375, 0.001333, 0.001333, 0.001334, 0.001375, 0.001333, 0.001334]` |
| median | **0.001334 ms**（10 次，spread ~3%） |
| `hardware` | ❌ 未采集：`hardware not collected: perf exited 1: taskset: 设置 pid … 的亲和力失败: 无效的参数` —— **与 K3 基线快照记录的已知现状一致**（`baseline/2026-12-01-k3-phase1-before/`，perf/taskset EINVAL），PLAN §18 下不阻塞 |
| 停止实例 / 清理 | ✅ `SIGTERM` 停止；板端 `/tmp/dsh-e2e-*` 已删；`/opt/rvbench-v2` 未触碰 |

## 4. 参考对照（不作门，PLAN §18.5 红线 2）

同一板、同一 `adapters/native.c`（sha256 `2755996c…1fef4`，W11 迁入时逐字节核对）下，
用基线快照相同的作业形状（`shape=[1024,1024]`）复跑，与旧 worker 基线对照：

| 来源 | shape | median_ms |
| --- | --- | --- |
| 旧 worker 基线（2026-12-01，`baseline/…/jobs/*-ep-*.json`） | [1024,1024] | 0.7502 / 0.7589 / 0.7578 |
| 新 worker（本次 E2E，`E2E_JOB_BODY` 覆盖为 [1024,1024]） | [1024,1024] | 见 §4.1 |

> 红线 2 已降级为**参考观察**：只记录"没有意外回退"，不作为验收门。
> 不同 shape 的 median 不可直接比较（[4096] 的 0.0013 ms 与 [1024,1024] 的 0.75 ms 属不同作业量）。

### 4.1 参考对照实测（2026-12-01 13:13–13:20）

```sh
E2E_SOURCE=head E2E_JOB_BODY='{"backend":"k3","implementation":"native-c","kind":"performance","op":"add","shape":[1024,1024],"dtype":"float32","seed":42,"warmup":3,"repetitions":10,"timeout_secs":180}' \
  sh tools/e2e-smoke.sh board
```

| 项 | 新 worker |
| --- | --- |
| `state` / `correct` | `done` / `true` |
| `samples_ms`（10 次） | `[0.7553, 0.7528, 0.7985, 0.7532, 0.7505, 0.7473, 0.7463, 0.7856, 0.7546, 0.7500]` |
| median | **0.7530 ms** |
| 与旧 worker 基线（median 0.7578 / 0.7589 / 0.7502）偏差 | **−0.6%**（对基线中位 0.7578） |
| `hardware` | 未采集，reason 与基线完全相同（`perf exited 1: taskset … EINVAL`） |

结论：**参考观察无意外回退**（红线 2 口径：不作门，仅记录）。旧 worker 的 ±2% 参考阈值为 0.743–0.773 ms，
本次 0.7530 落在区间内。

## 5. 本地 host 预跑（同一脚本 `local` 模式）

在开发机（aarch64 host）上先跑一遍同构 smoke，用于在板端之前 catching 装配/协议问题：

- `cargo build -p rvbench-worker-spacemit` → ✅
- `/healthz` / `/capabilities`（backend=k3、runtimes=[spacemit-ep]）→ ✅
- native-c add performance（shape=[4096]）→ `state=done` / `correct=true` / median 0.0011 ms；
  `hardware_reason = "hardware not collected: perf not found"`（host 无 perf，属预期）
- 产物：`target/e2e-smoke-local-<stamp>/`（healthz/capabilities/job/worker.log）

## 6. 已知现状与后续

| 项 | 说明 |
| --- | --- |
| 硬件计数器采不到 | `perf stat` 在 K3 上因 `taskset` 亲和力 EINVAL 失败，与基线一致；PLAN §18 明确"新 worker 只要不 panic / 不阻塞"，修复 perf/AI-thread 属独立变更 |
| runtime id 仍是 `spacemit-ep` | Q9 口径：Phase 1 只改代码内命名（模块 `providers/llvm.rs`），wire runtime id 留到 Track C（W71）一次切换为 `llvm` |
| 旧 worker | 已 stop+disable；本文件所有步骤都没有触碰 `/opt/rvbench-v2` |
| 板端工具链 | 板端 rust 1.100.1 与 `rust-toolchain.toml` 一致；crates 走 aliyun 镜像（`~/.cargo/config.toml`） |

## 7. 复跑记录

| 时间 | 源码 | 目的 | 结果 |
| --- | --- | --- | --- |
| 2026-12-01 13:05–13:12 | HEAD（W40 前） | W95 首次收工门 | ✅ median 0.001334 ms（shape=[4096]） |
| 2026-12-01 13:13–13:20 | HEAD | 参考对照（shape=[1024,1024]） | ✅ median 0.7530 ms vs 基线 0.7578（−0.6%） |
| 2026-12-01 14:06–14:20 | HEAD（**W70 wire 侧 `BackendId` 开放字符串之后**） | 确认 wire 变更后新 worker 仍跑通 | ✅ `backend=k3`、`runtimes=["spacemit-ep"]`、`state=done`、`correct=true`、median 0.0014 ms；`hardware_reason` 与基线一致 |

最后一次复跑证明：**W70 把 `BackendId` 从闭集枚举改成开放字符串之后，K3 板内原生构建与端到端作业仍然跑通**
（`backend="k3"` 的序列化逐字节不变，见 `crates/worker-contract/tests/backend_id_axis.rs`）。
