//! Sophgo 厂家的编译期静态断言（PLAN v3 §3.3）。
//!
//! 只做断言、不生成代码；本文件不依赖任何 crate（厂家依赖面只有 worker-cli）。
//!
//! 检查项：
//! 1. 至少启用一个 `chip-*`，否则构建失败——"编出来一个什么芯片都不支持的 worker"
//!    不是合法状态；
//! 2. 用 `cargo::rustc-check-cfg` 声明本厂家的 feature cfg，避免 `unexpected_cfgs`。
//!
//! Planned 骨架（Q5）没有 BoardProfile、没有 Provider，所以这里不生成任何东西；
//! 实现第一颗可运行芯片时，仍由本文件守住"至少一颗芯片"这条底线。

use std::{env, process};

/// 本厂家编入的芯片（feature 名）。
const CHIPS: &[&str] = &["chip-sg2044"];
/// 本厂家的 Provider 编译开关（当前只有预留槽位，Q5 空 provider）。
const PROVIDERS: &[&str] = &["provider-placeholder"];
/// 全部 feature：check-cfg 必须一次声明全，未声明的 cfg 会触发 unexpected_cfgs。
const FEATURES: &[&str] = &["chip-sg2044", "provider-placeholder"];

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

    // 至少一个芯片。
    let chips: Vec<&str> = CHIPS
        .iter()
        .copied()
        .filter(|feature| enabled(feature))
        .collect();
    if chips.is_empty() {
        eprintln!(
            "error: no chip-* feature enabled: rvbench-worker-sophgo would support no chip.\n\
             enable at least one of {CHIPS:?}, e.g. --no-default-features --features chip-sg2044."
        );
        process::exit(1);
    }

    // 零 Provider 不是错误（Q5：Planned 骨架就是空 provider），只在编入预留槽位时提醒。
    if PROVIDERS.iter().any(|provider| enabled(provider)) {
        println!(
            "cargo::warning=provider-placeholder is enabled: Sophgo has no runtime provider yet (Q5)"
        );
    }
}
