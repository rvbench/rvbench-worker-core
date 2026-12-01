# vendors/_template

新增一个厂家要动的**全部**内容。本目录不在 workspace 内（根清单 `exclude`），
所以它坏掉不会让上游 CI 变红；CI 另有一条 `cargo check --manifest-path vendors/_template/Cargo.toml`
单独验证它可编译。

## 6 个文件

| 文件                    | 首改内容                                                                 |
| --------------------- | -------------------------------------------------------------------- |
| `Cargo.toml`          | `[package]` / `[[bin]]` / `[lib]` 名字、`description`、`[features]`         |
| `build.rs`            | `CHIPS` / `RUNNABLE_CHIPS` / `PROVIDERS` / `FEATURES` 四张表                  |
| `vendor.toml`         | `name` / `display_name` / `package` / `bin` / `chips` / `default_chip` / `providers` |
| `src/main.rs`         | `main::<ExampleVendor>()` 的泛型参数                                      |
| `src/vendor.rs`       | `VENDOR`、`CHIPS` 的 descriptor、`open()`、`providers()`、`ExampleVendor` 改名 |
| `src/chips/example.rs` | 每颗芯片的 `STATUS` / `WIRE_BACKEND`；每颗可运行芯片的 **1 个 `BoardProfile`**     |

其余文件是通用胶水（通常只改类型名）：`src/lib.rs`（模块声明 + re-export）、
`src/config.rs`（engine flatten + board 段）、`src/metal.rs`（跑命令 + 采集）、
`src/providers/mod.rs`（一个最小 provider）、`src/chips/mod.rs`、
`config.example.json`。

## 3 个函数

厂家最小契约是三个符号（PLAN v3 §5.4，从 `src/vendor.rs` re-export）：

```rust
pub const CHIPS: &[ChipDescriptor];
pub fn open(config: &ExampleConfig) -> anyhow::Result<Box<dyn Metal>>;
pub fn providers(config: &ExampleConfig) -> anyhow::Result<Vec<Box<dyn RuntimeProvider>>>;
```

`open()` 的失败必须显式（`ChipUnsupported` / `ChipNotCompiled` / `WireBackendMissing`），
**禁止回退到别的芯片**。

## 1 个 BoardProfile

一颗**可运行**（Ga/Legacy）的芯片恰好一份 `BoardProfile`（五个 profile set：
identity / execution / topology / measurement / toolchain），放在 `src/chips/<chip>.rs`。
Planned 芯片只有 descriptor、没有 profile（Q5，参考 `vendors/zhihe` / `vendors/sophgo`）。

## 复制步骤

```sh
cp -r vendors/_template vendors/acme
# 按上面 6 张表改名（品牌名、package/bin/lib、芯片 id、feature 名）
cargo run -p xtask -- check        # 检查 vendor.toml ↔ Cargo.toml ↔ CHIPS 一致（红线 20）
git status --porcelain             # 只应出现 vendors/acme/（红线 18）
cargo check -p rvbench-worker-acme
```

> `vendors/_template` 的 `Cargo.toml` **不要**加 `[workspace]` 段：它靠根清单的 `exclude` 独立，
> 复制成 `vendors/<vendor>/` 后由 `vendors/*` glob 自动成为成员（红线 19/20）。
>
> 只动 `vendors/<vendor>/`：需要新扩展点或新机器事实 → 提上游 PR
> （PLAN v3 §5.5：`Affinity` 策略化、`HostFacts.extra`、`MetalExt`、`CommandHost` 包装）。
