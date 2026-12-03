# ADR 0002：R02 metal-interface 有界输出与 run_captured

- **状态**：Accepted（2026-12-03，runtime alpha 落地 R02；INTERFACES §4.1）
- **日期**：2026-12-03
- **相关**：FINAL §5.3（limits）/§5.8（stdout 契约）/§6.5（失败分类）/§7.2/§9.2；
  INTERFACES §4.1；红线 11（unsafe 只在 process.rs）

## 背景

旧 `CommandHost` 只有一个 `run(&Invocation) -> Result<String>`：

- 非零退出 / 超时 / signal 全部折叠成 anyhow 错误，engine 无法在不解析错误字符串的前提下
  区分 `timeout` 与 `run-failed`（FINAL §7.2 明确禁止字符串 includes 分类）；
- 输出读取是 `read_to_end`（无界）。协议要求 stdout/stderr 各 ≤256 KiB（FINAL §5.8），
  一个失控的候选程序打印 1 GiB 就会把 worker 打爆；stdout 的最后一行又是 result JSON 契约，
  不能简单截断到一半就完事。

## 决策

1. **`ProcessOutput` 复用现状**：`{ stdout, stderr, code, timed_out }` 原样作为有界捕获的
   返回类型（`metal-interface` 顶层 re-export，见 `process.rs`）。
2. **`OutputLimits`**：`{ stdout: usize, stderr: usize }`，默认 256 KiB / 256 KiB；
   `OutputLimits::UNLIMITED` 只留给内部诊断（作业路径禁止）。
3. **`CommandHost::run_captured(&Invocation, OutputLimits) -> Result<ProcessOutput>` 是唯一
   必需方法**；`run()` 退化为 trait provided method（兼容门面）：超时/非零退出/signal 转
   anyhow 错误并返回 stdout，旧 provider 的调用点无需改动。
4. **有界读取**：每个流一个读线程，保留头部 `limit` 字节、**丢弃尾部**、但持续 drain 到
   EOF。截断提示固定为一行 `[rvbench] output truncated at N bytes`，**只追加到 stderr 尾部**
   （stdout 的"最后一行 JSON"契约不被污染；两个流都截断时两行各按自己的 limit 记录）。
5. **超时仍杀进程组**：`isolate()` / `kill_tree()` 原样保留；判定顺序不变（先 reap，
   读线程 EOF 后再返回）。
6. **门面失败文本**：`<program> exited with <code>: <stderr>` / `<program> timed out after
   <timeout>`，与旧实现逐字一致，避免旧 provider 的行为漂移。

## 实现取舍

| 取舍 | 选择 | 理由 |
| --- | --- | --- |
| 截断提示写哪 | stderr 尾部 | FINAL §5.8：stdout 最后一行必须是 JSON；提示写 stdout 会直接破坏契约 |
| 保留头部还是尾部 | 头部 | FINAL §5.1 的 build.log 也规定"超限留头尾各 128 KiB"；result JSON 在 stdout **最后一行**，但程序被要求把日志放前面，保留头部能保留启动诊断；尾部丢弃由提示行告知 |
| 读取线程何时结束 | 子进程退出且两个读线程 EOF | 旧实现已有此判定（防止读线程还有数据没消费完就返回截断的 stdout） |
| `FakeMetal` 行为 | 记录命令行后**真实执行** | 有界读取/超时/失败分类都需要真实进程；engine 集成测试因此能用一段 shell "候选程序"跑通 argv→JSON→校验整条链路，不必再伪造固定 stdout |
| `process::run` | 保留，等价于 UNLIMITED 读取 | 旧 vendor 的 `perf --version` 等小命令不关心上限；作业路径统一走 `run_captured` |

## 影响

- `metal-interface` 公开 API：新增 `OutputLimits` / `ProcessOutput`（顶层）、
  `CommandHost::run_captured`（必需）、`Deadline::new` / `Deadline::expired`
  （engine 用 `expired()` 区分 `build-timeout`；`remaining()` 有 1 秒下限不能判超时）。
- 所有 `CommandHost` 实现已迁移：`FakeMetal`、`vendors/_template`、`vendors/spacemit`、
  `WithAffinity` 包装、engine 测试里的包装 Metal；`vendors/zhihe`/`sophgo` 是 Planned
  骨架（无 Metal/CommandHost 实现），无需改动。
- 单测：`process.rs` 覆盖 code 保留 / stderr 捕获 / 超时杀进程组 / 头部+EOF drain /
  截断双流 / **1 GiB 输出不 OOM**；`machine.rs` 覆盖 Deadline 与 `run` 门面失败映射。

## 不做

- 不引入异步 IO / tokio：metal-interface 只允许 std/anyhow/libc（红线 4）。
- 不把截断提示塞进 stdout，也不改变退出码（截断不是失败）。
- 不在 `CommandHost` 上增加第二套 "带 stderr 的结果" 类型；`ProcessOutput` 已够用。
