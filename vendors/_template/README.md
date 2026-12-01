# vendors/_template

新增一个厂家要动的全部内容。**本目录不在 workspace 内**（根清单 `exclude`），
所以它坏掉不会让上游 CI 变红；CI 另有一条 `cargo check --manifest-path vendors/_template/Cargo.toml`
单独验证它可编译。

## 六个文件

| 文件                    | 作用                                                        |
| --------------------- | --------------------------------------------------------- |
| `Cargo.toml`          | `[package]` + **唯一** `[[bin]]`；依赖只有 `rvbench-worker-cli` |
| `vendor.toml`         | 命名与 CI/unit 的元数据（`package` / `bin` / `chips` / `default_chip`） |
| `src/main.rs`         | ≤ 40 行，只做装配                                                |
| `src/vendor.rs`       | `CHIPS` 常量 + `open()` + `providers()`                        |
| `src/config.rs`       | `VendorConfig`：`#[serde(flatten)] engine` + `board` + provider 段 |
| `src/chips/<chip>.rs` | 每芯片一份 `BoardProfile`（数据，不是代码分支）                             |

可选：`build.rs`（feature 静态断言）、`adapters/`（厂家 harness）、`src/providers/`（厂家专属 runtime）。

## 三个函数

```rust
pub const CHIPS: &[ChipDescriptor];
pub fn open(config: &VendorBoardConfig) -> anyhow::Result<Box<dyn Metal>>;
pub fn providers(config: &VendorConfig) -> anyhow::Result<Vec<Box<dyn RuntimeProvider>>>;
```

## 一条铁律

**不要在 `vendors/<vendor>/` 之外改任何文件。** 需要新扩展点或新机器事实 → 提上游 PR
（PLAN v3 §5.5 的四个扩展点：`Affinity` 策略化、`HostFacts.extra`、`MetalExt`、`CommandHost` 包装）。

## 复制步骤

```sh
cp -r vendors/_template vendors/acme
# 改三处名字：Cargo.toml 的 package/bin、vendor.toml 的 name/package/bin、src/main.rs 的 vendor 字面量
cargo run -p xtask -- check
```

> `vendors/_template` 的 `Cargo.toml` **不要**加 `[workspace]` 段：它靠根清单的 `exclude` 独立，
> 复制成 `vendors/<vendor>/` 后由 `vendors/*` glob 自动成为成员。
