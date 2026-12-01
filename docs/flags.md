# Worker flag 台账

> **该文件由注册表渲染生成，勿手改。** 注册表在 `crates/worker-engine/src/flags.rs`，
> 渲染入口是 `Flags::render_markdown()`；`rvbench-worker flags docs --check` 在 CI 逐字节比对生成物。

解析顺序（PLAN §8.5）：编译期默认值 → `EngineConfig.flags` → `<data_dir>/flags.json`（仅 runtime 类）→ effective value。

未知 key 是启动错误（F5）；`flags.json` 是 worker 自己拥有的状态文件，人不要手改。

- flag 数量：14（闭集）
- 不变量：F1 `settable=runtime ⇒ affects=none`；F2 `class ∈ {release, experiment} ⇒ expiry≠never`；F3 不碰能力面与拒绝原因；F5 未知 key 启动失败。注册表自检在 `check_registry()`，F4 / F6 见 W51。

## 台账

| key | kind | class | 默认 | 影响面 | 设置 | owner | 到期 | since | status |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `worker.capacity` | value(int) | ops | 1 | none | restart | 待指派 | never | 0.2.0 | beta |
| `worker.poll_interval_secs` | value(int) | ops | 2 | none | restart | 待指派 | never | 0.2.0 | beta |
| `worker.allow_claim` | toggle | ops | true | none | restart | 待指派 | never | 0.2.0 | beta |
| `executor.max_direct_queue` | value(int) | ops | 32 | none | restart | 待指派 | never | 0.2.0 | beta |
| `executor.accept_direct` | toggle | ops | true | none | runtime | 待指派 | never | 0.2.0 | beta |
| `log.stderr_tail_chars` | value(int) | ops | 8000 | none | runtime | 待指派 | never | 0.2.0 | beta |
| `hw.capture.enabled` | toggle | ops | true | identity | restart | 待指派 | never | 0.2.0 | beta |
| `hw.capture.samples` | value(int) | ops | 3 | measurement | restart | 待指派 | never | 0.2.0 | beta |
| `hw.capture.repeat_above_ms` | value(float) | ops | 5000 | measurement | restart | 待指派 | never | 0.2.0 | beta |
| `hw.capture.budget_ms` | value(float) | ops | 120000 | measurement | restart | 待指派 | never | 0.2.0 | beta |
| `hw.capture.timeout_secs` | value(int) | ops | 300 | measurement | restart | 待指派 | never | 0.2.0 | beta |
| `hw.capture.clusters` | value(list) | ops | null | measurement | restart | 待指派 | never | 0.2.0 | beta |
| `hw.capture.events` | value(list) | ops | null | measurement | restart | 待指派 | never | 0.2.0 | beta |
| `flags.allow_remote` | toggle | ops | false | none | restart | 待指派 | never | 0.2.0 | beta |

## 允许值

| key | 允许值 |
| --- | --- |
| `worker.capacity` | 整数，闭区间 `[1, 1024]` |
| `worker.poll_interval_secs` | 整数，闭区间 `[1, 30]` |
| `worker.allow_claim` | `bool`（`true` / `false`） |
| `executor.max_direct_queue` | 整数，闭区间 `[1, 4096]` |
| `executor.accept_direct` | `bool`（`true` / `false`） |
| `log.stderr_tail_chars` | 整数，闭区间 `[0, 1000000]` |
| `hw.capture.enabled` | `bool`（`true` / `false`） |
| `hw.capture.samples` | 整数，闭区间 `[1, 100]` |
| `hw.capture.repeat_above_ms` | 有限浮点数，闭区间 `[0, 3600000]` |
| `hw.capture.budget_ms` | 有限浮点数，闭区间 `[0, 86400000]` |
| `hw.capture.timeout_secs` | 整数，闭区间 `[1, 86400]` |
| `hw.capture.clusters` | `null`（不覆盖）或字符串数组（元素非空） |
| `hw.capture.events` | `null`（不覆盖）或字符串数组（元素非空） |
| `flags.allow_remote` | `bool`（`true` / `false`） |

## 说明

- `kind`：`toggle` 是开/关；`value(int|float|list)` 是取值。
- `class`：`ops` 是运维参数（永久，`expiry=never` 合法）；`release` / `experiment` 是临时开关，必须有到期里程碑。
- `默认`：编译期默认值；`null` 表示不覆盖宿主的默认行为（list 类）。
- `影响面`：`identity` 进入环境摘要，改动会让历史榜分组变化；`measurement` 不进摘要但改变采样轮数/预算/事件，因此必须 `restart`；`none` 只影响调度、日志或本地接收行为。
- `设置`：`restart` 只读配置文件、重启生效；`runtime` 可通过本地 HTTP 热改并落盘（W51）。
- `owner`：责任人；`待指派` 是占位，Phase 5 开工前必须填人名（TICKETS §5-H）。
- `到期`：`never` 只对 `ops` 合法；`release` / `experiment` 必须写到里程碑，过期由 CI 拦截。
- `since`：该 flag 进入注册表的版本（本次注册表随 0.2.0 引入）。
- `status`：`alpha` / `beta` / `deprecated`，生命周期见 PLAN §8.9。

## HTTP 端点（`/flags`，PLAN §8.6–§8.7）

本地运维端点，**不进 OpenAPI**（红线 9）：schema 只在本文件，不触发 4 仓 wire rev 联动。

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/flags` | 列表：`worker_id` / `instance_id` / `flags[]`；每条字段为本文件台账 + `value` / `source` / `settable` |
| GET | `/flags/{key}` | 单条；未知 key → `404 FLAG_UNKNOWN` |
| GET | `/flags/audit?limit=50` | 最近 N 行审计（默认 50，上限 1000），读 `<data_dir>/flags-audit.jsonl` |
| POST | `/flags/{key}` | body `{"value": ...}`：写入 runtime 覆盖；成功 `200` + `{"key","value","source":"runtime","applies":"immediate"}` |
| DELETE | `/flags/{key}` | 删除 runtime 覆盖，回落到 config / 默认值；成功 `200` + `applies`，同样审计 |

错误语义：

| 情况 | 响应 |
| --- | --- |
| key 不存在 | `404 FLAG_UNKNOWN` |
| 值类型 / 范围不合法 | `400 FLAG_INVALID` + `allowed`（允许值见上表） |
| `settable=restart` | `409 FLAG_INIT_ONLY` + `config_path`（改配置并重启） |
| 非 loopback 且 `flags.allow_remote=false` | `403 FLAG_LOCAL_ONLY` |
| 本地 flag 状态不可用 / 读写失败 | `500 FLAG_STATE_UNAVAILABLE` / `500 FLAG_STATE_IO` / `500 FLAG_STATE_CORRUPT` |

安全边界（PLAN §8.7）：

- 写端点默认只允许 loopback；peer 地址取 `ConnectInfo<SocketAddr>`，取不到地址时按非 loopback 拒绝（fail closed）。
- `flags.allow_remote` 是 `restart` 类：远程 `POST` 它只会得到 `409`，不能通过远程请求把自己打开。
- 只读端点与 `/capabilities` 同类，不额外限制；写入一律落盘走 `Flags::set_runtime` / `clear_runtime`。

## 审计（F6）

每次 runtime 覆盖的 set / unset 追加一行 `<data_dir>/flags-audit.jsonl`（append-only JSONL），
顺序：校验 → 临时文件 → `fsync` → `rename` → 内存 → 审计（PLAN §8.6）。

```json
{"at":"2026-12-01T12:00:00+08:00","key":"executor.accept_direct","action":"set","old":true,"new":false,"source":"runtime","remote":"127.0.0.1:54321"}
```

- `at`：RFC 3339；engine 不引入时间库，由 HTTP / CLI 填。
- `source`：固定 `runtime`；`remote` 是 HTTP peer 地址，CLI 写入时为 `null`。

## CLI（PLAN §8.11）

`rvbench-worker flags list|get|set|unset|audit|docs`（参数解析在 `crates/worker-cli`，
纯逻辑在本文件；三个厂家共用同一套行为，本文件不依赖 `clap`）。

- 离线路径：读配置文件 → `Flags::parse` → 直接改 `<data_dir>/flags.json`；CLI 不假设 worker 正在运行。
- `flags set/unset` 复用 `Flags::set_runtime_audited` / `clear_runtime_audited`，因此同样落盘并写审计。
- `flags list/get/audit` 支持 `--json`；`flags docs` 打印本文件，`flags docs --check` 逐字节比对，不一致退出码 1。
