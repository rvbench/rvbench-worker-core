# 新增厂家指南（6 个文件 · 3 个函数 · 1 个 BoardProfile）

> 口径：PLAN v3 §4.4 / §5.4 / §5.7 / §10 Phase 6；执行版骨架在
> [`vendors/_template/`](../vendors/_template/README.md)。
>
> **一句话**：加一个厂家 = 只新增 `vendors/<vendor>/` 一个目录。根清单用
> `members = ["vendors/*"]` glob，CI 矩阵由 `vendor.toml` 生成，共享文件零改动
> （红线 18）。不要改根 `Cargo.toml`、`crates/**`、`tools/**`、`ci/**`、既有 workflow。

已存在的两个形态：

| 形态 | 例子 | 内容 |
| --- | --- | --- |
| 完整厂家 | `vendors/spacemit`、`vendors/_template` | descriptor + **BoardProfile** + Metal + Provider，能真正跑作业 |
| Planned 骨架（Q5） | `vendors/zhihe`、`vendors/sophgo` | 只有 descriptor + `ChipUnsupported` + `vendor.toml` + 空 provider；没有 BoardProfile，启动即显式失败 |

---

## 1. 6 个文件

复制 `vendors/_template` 为 `vendors/<vendor>/` 后，**要改的**就是这 6 个文件：

| # | 文件 | 改什么 | 一致性检查 |
| --- | --- | --- | --- |
| 1 | `Cargo.toml` | `[package].name` = `rvbench-worker-<vendor>`；唯一 `[[bin]]` 同名；`[lib].name` = `rvbench_worker_<vendor>`；`[features]` 至少一个 `chip-*`，Provider 用 `provider-*` | 红线 5：`[dependencies]` 只写 `rvbench-worker-cli`（build.rs 只用 std） |
| 2 | `build.rs` | `CHIPS` / `RUNNABLE_CHIPS` / `PROVIDERS` / `FEATURES` 四张表（feature 名同步）；至少一个 `chip-*` 否则**构建失败**；`cargo::rustc-check-cfg` 声明全部 feature | PLAN §3.3 |
| 3 | `vendor.toml` | `name`（= 目录名）、`display_name`、`package`、`bin`、`chips`、`default_chip`、`providers`、`target`、`unit`、`artifacts` | 红线 20：`cargo run -p xtask -- check` 比对 `Cargo.toml` / `CHIPS` |
| 4 | `src/main.rs` | 一行：`rvbench_worker_cli::main::<YourVendor>()` | PLAN §7.7 薄 main（≤ 40 行）；clap 只在 worker-cli（红线 17） |
| 5 | `src/vendor.rs` | `VENDOR`、每个芯片的 descriptor、`CHIPS`、`open()`、`providers()` 的 re-export、`YourVendor` 改名 | "3 个函数"的所在地（见 §2） |
| 6 | `src/chips/<chip>.rs` | 每颗芯片的 `STATUS` / `WIRE_BACKEND`；**每颗可运行（Ga/Legacy）芯片 1 个 `BoardProfile`** | "1 个 BoardProfile"（见 §3）；Planned 芯片没有 profile |

其余文件是**通用胶水**，通常只改类型名、不改结构：

| 文件 | 作用 |
| --- | --- |
| `src/lib.rs` | 模块声明 + 对外 re-export（`CHIPS` / `open` / `providers` / `XxxVendor`） |
| `src/config.rs` | `XxxConfig` = `#[serde(flatten)] EngineConfig` + `board` 段（+ 自己的 provider 块） |
| `src/metal.rs` | 通用 `Metal` / `CommandHost` 实现：跑命令（`metal::process::run_bounded`，有界输出）+ 采集 |
| `src/providers/mod.rs` | 一个最小 `RuntimeProvider`（probe / prepare / evaluate） |
| `src/chips/mod.rs` | 芯片模块声明 |
| `config.example.json` | 新格式最小配置（`board.chip`；`manager: null` = 独立运行） |
| `README.md` | 本厂家的部署/运维说明（可选） |

> 注意：`tools/xtask` 的 TOML 解析是**逐行子集**，数组必须写在一行内
> （`chips = ["a", "b"]`，不能换行）；`providers = []` 可以写空数组。

---

## 2. 3 个函数（厂家最小契约）

厂家在编译期链接，**没有运行期插件**；契约是三个符号（来自 `src/vendor.rs`）：

```rust
/// 本二进制编入的芯片（feature 展开后的顺序，id 全局唯一）。
pub const CHIPS: &[ChipDescriptor];

/// 打开配置选中的芯片。失败必须显式，禁止回退到别的芯片。
pub fn open(config: &XxxConfig) -> anyhow::Result<Box<dyn Metal>>;

/// 本部署声明的 provider 列表（按配置/feature 裁剪，不静默降级）。
pub fn providers(config: &XxxConfig) -> anyhow::Result<Vec<Box<dyn RuntimeProvider>>>;
```

`main.rs` 只需要把它们注入共同 CLI（`crates/worker-cli`）：

```rust
fn main() -> rvbench_worker_cli::anyhow::Result<()> {
    rvbench_worker_cli::main::<rvbench_worker_<vendor>::vendor::XxxVendor>()
}
```

`open()` 的三条显式失败路径（PLAN §5.6，**禁止回退 K3**）：

| 错误 | 触发 | 信息必须包含 |
| --- | --- | --- |
| `ChipUnsupported { chip, status }` | 配置选了 `Planned` 芯片 | chip、status、"descriptor only, no metal implementation" |
| `WireBackendMissing { chip }` | `Ga`/`Legacy` 但 `wire_backend = None` | chip、"wire backend" |
| `ChipNotCompiled { chip, compiled }` | 配置选了本二进制未编入的芯片 | chip、已编入芯片列表 |

判定顺序：**编译集 → Planned → wire**。Planned 优先于 wire：`ChipUnsupported` 比
`WireBackendMissing` 更接近事实。成功路径必须返回 `Box<dyn Metal>`，其
`descriptor().id == profile().chip`，且 profile 过 P1–P6（engine 装配期再校验一次）。

`providers()` 返回空列表是合法的（没有软件栈/Planned 骨架）；"编了没配 / 配了没编"
必须表现成启动期显式错误，不能静默忽略（PLAN §3.2）。

---

## 3. 1 个 BoardProfile

`BoardProfile` 是**数据**（PLAN §5.2，五个 set），不是代码分支。规则：

- **每颗可运行芯片恰好 1 个 `BoardProfile`**，放在 `src/chips/<chip>.rs`，由
  `open()` 在启动期构造并 `profile.validate(chip_id)`（P1–P6）。
- `Planned` 芯片 **0 个 profile**（Q5）：只有 descriptor，`open()` 直接失败。
- 板级差异（簇、核数、context、计数器、工具链）只写在这里；`metal.rs` 只放通用机制。
- 不要给 Planned 芯片抄别的芯片的 profile —— 那是伪造能力（红线 6 / PLAN §12）。

五个 set 与最小改动面：

| set | 内容 | 变更轴 |
| --- | --- | --- |
| `identity` | 直接引用 `CHIPS` 里的 `ChipDescriptor` | 芯片身份 |
| `execution` | `contexts`（manager 调度单位）+ `affinity` + `isolation` | 部署配置 |
| `topology` | `clusters` / `cpus_total` / `CpuFacts` | 硬件后端 |
| `measurement` | `spec = "hw/N"`、`counters`、`derived`、`capture`、`no_counter` | 硬件后端 + 测量语义版本 |
| `toolchain` | `collector` / `compiler` / `fingerprint` | 工具链 |

P4–P6 三个常见错误：`spec` 不是 `hw/N`；counter 没有 event/selector；计数器为空却没有
`no_counter = true`。

---

## 4. wire 身份（当前闭集）

`ChipDescriptor.wire_backend` 是 metal-interface 里唯一与 wire 有关的字段（字符串）。
当前 wire 的 `BackendId` 还是闭集 `{ "k1", "k3" }`（ADR
[`docs/adr/0001-backend-id.md`](adr/0001-backend-id.md)，Track B 未落地），所以：

- 新芯片在 Track B 落地前只能先用 `"k3"` 占位（`vendors/_template` 就是这样），
  engine 装配期会把它解析成 wire `BackendId`；
- `Planned` 芯片一律 `wire_backend = None`：它连 wire 身份都还没有；
- Track B 落地后改成 `<vendor>-<chip>`，并同步 contract / manager（ADR 0001）。

---

## 5. 新增厂家演练（红线 18 / 19 / 20）

在仓库根执行。演练会真实新增 `vendors/foo/`，验证后删除：

```sh
# 0) 起点：当前有 3 个正式厂家
cargo run -p xtask -- check            # ok: 3 vendor(s)

# 1) 复制骨架并改名（演练用 sed 批量改名；真实厂家按 §1 的 6 张表手改）
cp -r vendors/_template vendors/foo
sed -i 's/rvbench-worker-template/rvbench-worker-foo/g; s/rvbench_worker_template/rvbench_worker_foo/g; s/^name = "_template"/name = "foo"/; s/^display_name = "Example Vendor"/display_name = "Foo"/; s/^name = "example"/name = "foo"/' \
    vendors/foo/Cargo.toml vendors/foo/vendor.toml vendors/foo/src/main.rs vendors/foo/src/vendor.rs

# 2) cargo metadata 自动纳入（红线 20：不改根清单）
cargo metadata --no-deps --format-version 1 \
  | grep -o '"name":"rvbench-worker-foo"'          # 应命中

# 3) git status 只出现新增目录（红线 18）
git status --porcelain                             # 只应出现 "?? vendors/foo/"

# 4) vendor.toml ↔ Cargo.toml ↔ CHIPS 一致（红线 20）
cargo run -p xtask -- check                        # ok: 4 vendor(s)

# 5) 清理
rm -rf vendors/foo
cargo run -p xtask -- check                        # ok: 3 vendor(s)
git status --porcelain                             # 空
```

**红线 19（厂家目录自包含）**：临时移走任一正式厂家后全仓仍可构建，例如：

```sh
mv vendors/zhihe /tmp/zhihe.bak
cargo build --workspace        # 仍通过：engine 不依赖任何厂家
mv /tmp/zhihe.bak vendors/zhihe
cargo run -p xtask -- check    # ok: 3 vendor(s)
```

>`vendors/_template` 是唯一的例外：它在根清单 `exclude` 里，不是 workspace member，
>单独用 `cargo check --manifest-path vendors/_template/Cargo.toml` 验证。

---

## 6. 验收清单（新厂家 PR 自检）

```sh
cargo fmt --all --check
cargo clippy -p rvbench-worker-<vendor> --all-targets -- -D warnings
cargo test -p rvbench-worker-<vendor>
cargo build -p rvbench-worker-<vendor>
cargo run -p xtask -- check                  # 红线 20
sh tools/check-boundaries.sh all             # 红线 3/4/5/12/15/16/17
sh tools/check-vendor-scope.sh <vendor>      # 红线 21（fork CI）
git status --porcelain                       # 只应出现 vendors/<vendor>/（红线 18）
test -x target/debug/rvbench-worker-<vendor> # vendor.toml.bin == 产物名
```

启动验收：

| 形态 | 命令 | 期望 |
| --- | --- | --- |
| Planned 骨架 | `cargo run -p rvbench-worker-zhihe -- --config vendors/zhihe/config.example.json` | 退出码 1，stderr：`chip zhihe-a210 is planned: descriptor only, no metal implementation ...` |
| 完整厂家 | `rvbench-worker-<vendor> --config config.example.json` | `GET /healthz` → `{"ok":true,...}`；`GET /capabilities` 含 `backend` / `board_id` / `runtimes[]` |

---

## 7. 常见坑

1. **feature 数组换行**：`tools/xtask` 的 TOML 子集逐行解析，多行数组会让 `xtask check` 失败。
2. **`vendor.toml.chips` 与 `CHIPS` 不一致**：`xtask` 在 `src/vendor.rs` 里找
   "id 键 + 冒号 + 字符串字面量"；别把 CHIPS 挪到别的文件，也别在 `src/vendor.rs` 的测试里
   再写一个 `id: "..."` 字面量（用 `ChipDescriptor::new(...)` 代替）。
3. **`Cargo.toml` 只写 worker-cli**：需要 anyhow / serde_json / tokio 都从
   `rvbench_worker_cli` re-export 取（红线 5）。`build.rs` 只用 std。
4. **`[lib].name` 用下划线**：`rvbench_worker_<vendor>`；package/bin 用连字符。
5. **Planned 骨架不要写 profile / 空 Metal**：直接 `Err(ChipUnsupported)`，
   不构造 profile、不伪造能力（Q5）。
6. **`_template` 的 Cargo.toml 不要加 `[workspace]`**：它靠根清单 `exclude` 独立；
   复制成 `vendors/<vendor>/` 后由 glob 自动成为成员。
7. **manifest 不要写死版本**：workspace 成员用 `version.workspace = true` /
   `edition.workspace = true`；`_template` 例外（不在 workspace 内，写显式值）。