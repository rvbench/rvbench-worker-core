//! 厂家骨架的编译期静态断言（PLAN v3 §3.3）。复制到 vendors/<vendor>/ 后改三张表。
//!
//! 只做断言、不生成代码；本文件不依赖任何 crate（厂家依赖面只有 worker-cli）。
//!
//! 检查项：
//! 1. 至少启用一个 `chip-*`，否则构建失败——"编出来一个什么芯片都不支持的 worker"
//!    不是合法状态；
//! 2. 可运行芯片（Ga）编入但没有 provider-* → 警告（注册出来会没有 runtime）；
//! 3. 用 `cargo::rustc-check-cfg` 声明本厂家的 feature cfg，避免 `unexpected_cfgs`。

use std::{env, process};

/// 本厂家编入的芯片（feature 名；与 Cargo.toml [features] 同步）。
const CHIPS: &[&str] = &["chip-example-a", "chip-example-b"];
/// 可运行（Ga）的芯片：编入它却没有 provider 只会注册出空能力面。
const RUNNABLE_CHIPS: &[&str] = &["chip-example-a"];
/// 本厂家的 Provider 编译开关。
const PROVIDERS: &[&str] = &["provider-example"];
/// 全部 feature：check-cfg 必须一次声明全，未声明的 cfg 会触发 unexpected_cfgs。
const FEATURES: &[&str] = &["chip-example-a", "chip-example-b", "provider-example"];

/// Cargo 把启用的 feature 暴露成 `CARGO_FEATURE_<UPPER_SNAKE>`。
fn enabled(feature: &str) -> bool {
    let key = format!("CARGO_FEATURE_{}", feature.to_uppercase().replace('-', "_"));
    env::var_os(key).is_some()
}

fn main() {
    // 只有本文件会影响断言结果；feature 变化由 Cargo 自己追踪。
    println!("cargo::rerun-if-changed=build.rs");

    // 先声明 check-cfg，后面任何 cfg 使用都不会触发 unexpected_cfgs。
    let declared = FEATURES
        .iter()
        .map(|feature| format!("\"{feature}\""))
        .collect::<Vec<_>>()
        .join(", ");
    println!("cargo::rustc-check-cfg=cfg(feature, values({declared}))");

    // 1. 至少一个芯片。
    let chips: Vec<&str> = CHIPS
        .iter()
        .copied()
        .filter(|feature| enabled(feature))
        .collect();
    if chips.is_empty() {
        eprintln!(
            "error: no chip-* feature enabled: rvbench-worker-template would support no chip.\n\
             enable at least one of {CHIPS:?}, e.g. --no-default-features --features chip-example-a."
        );
        process::exit(1);
    }

    // 2. Ga 芯片 + 零 Provider：不是错误（可以只做 probe/占位），但注册出来的 runtime 为空。
    if RUNNABLE_CHIPS.iter().any(|chip| enabled(chip))
        && !PROVIDERS.iter().any(|provider| enabled(provider))
    {
        println!(
            "cargo::warning=runnable chip is enabled but no provider-* feature is: \
             this binary would register zero runtimes"
        );
    }
}
