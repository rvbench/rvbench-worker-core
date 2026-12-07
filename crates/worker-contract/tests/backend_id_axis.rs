//! W70 · Track B（identity v2 前半）：BackendId 从闭集枚举改成受约束的开放字符串。
//!
//! PLAN v3 §9.1 方案 B 的验收：
//! - `k1` / `k3` 序列化逐字节不变（历史榜与旧 manager 不受影响）；
//! - 新芯片值（`zhihe-a210` / `sophgo-sg2044` / `spacemit-k5`）直接通过新 schema，加芯片零 wire 改动；
//! - 非法值（空串 / 大写 / 空格 / 前导连字符 / 超长）由 schema `pattern` 拒绝。

use rvbench_worker_contract::{BackendId, HISTORICAL_K1, HISTORICAL_K3, JobRequest, validate};
use serde_json::{Value, json};

fn request_with_backend(backend: &str) -> Value {
    let mut value: Value = serde_json::from_str(include_str!("../examples/job.json")).unwrap();
    value["backend"] = json!(backend);
    value
}

#[test]
fn historical_backends_keep_their_byte_identity() {
    for historical in [HISTORICAL_K1, HISTORICAL_K3] {
        let value = request_with_backend(historical);
        validate("JobRequest", &value).expect("historical backend must stay valid");
        let request: JobRequest = serde_json::from_value(value).unwrap();
        assert_eq!(request.backend.as_str(), historical);
        // 逐字节：JSON 里仍是 "k1" / "k3"，没有包装对象。
        assert_eq!(
            serde_json::to_string(&request.backend).unwrap(),
            format!("\"{historical}\"")
        );
        // Display / as_str 仍可用，旧调用点不需要改。
        assert_eq!(BackendId::from(historical).to_string(), historical);
    }
}

#[test]
fn requests_must_name_their_runtime_on_every_backend() {
    // 契约 1.5.0（D-T15）：backend 不再决定默认 runtime——历史值 k1/k3 与新芯片一样，
    // 省缺 runtime 的请求一律被 schema 拒绝；显式声明后照常通过。
    for backend in [HISTORICAL_K1, HISTORICAL_K3, "zhihe-a210", "sophgo-sg2044"] {
        let mut value = request_with_backend(backend);
        value.as_object_mut().unwrap().remove("runtime");
        assert!(
            validate("JobRequest", &value).is_err(),
            "{backend} must require an explicit runtime"
        );
        value["runtime"] = json!("llvm");
        validate("JobRequest", &value)
            .unwrap_or_else(|error| panic!("{backend} with runtime must pass: {error}"));
    }
}

#[test]
fn new_vendor_backends_pass_the_open_schema() {
    for backend in ["zhihe-a210", "sophgo-sg2044", "spacemit-k5"] {
        let value = request_with_backend(backend);
        validate("JobRequest", &value)
            .unwrap_or_else(|error| panic!("backend {backend} must pass the open schema: {error}"));
        let request: JobRequest = serde_json::from_value(value).unwrap();
        assert_eq!(request.backend.as_str(), backend);
    }
}

#[test]
fn invalid_backend_values_are_rejected_by_the_schema() {
    // 开放不变量被 schema pattern 兜住：空串 / 大写 / 空格 / 前导连字符 / 下划线 / 点 / 超长。
    let too_long = "a".repeat(65);
    let cases: [&str; 8] = [
        "",
        "K3",
        "k3 ",
        " k3",
        "-k1",
        "k3_",
        "k3.x",
        too_long.as_str(),
    ];
    for backend in cases {
        let value = request_with_backend(backend);
        assert!(
            validate("JobRequest", &value).is_err(),
            "backend {backend:?} must be rejected by the open schema"
        );
    }
}

#[test]
fn worker_registration_accepts_an_open_backend_too() {
    // registration 与 request 共用 BackendId：新厂家 worker 能注册（红线 6 的前置）。
    let mut worker: Value = serde_json::from_str(include_str!("../examples/worker.json")).unwrap();
    worker["backend"] = json!("zhihe-a210");
    validate("WorkerRegistration", &worker).expect("new vendor backend must register");
}
