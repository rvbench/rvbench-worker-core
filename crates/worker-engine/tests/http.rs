//! W30/W51 HTTP 路由测试：/healthz /capabilities /jobs /metrics /observability /ui /flags。
//!
//! 用 tower::oneshot 直接打 Router，不占端口；执行仍走 FakeMetal + fake provider。

mod support;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rvbench_worker_contract::JobKind;
use rvbench_worker_engine::http::router;
use serde_json::{Value, json};
use tower::ServiceExt;

use support::{BOARD_ID, RUNTIME_ID, Scratch, build_worker, sample_request, start_execution};

async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    let request_body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = router
        .clone()
        .oneshot(builder.body(request_body).expect("valid request"))
        .await
        .expect("router serves the request");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("response body")
        .to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

fn parse(body: &str) -> Value {
    serde_json::from_str(body).expect("JSON response")
}

#[tokio::test]
async fn health_capabilities_and_flags() {
    let data = Scratch::new("http-health");
    let worker = build_worker(&data);
    let executor = worker.executor();
    // One queued direct job: only admit, no execute loop, so direct_active is stable.
    executor
        .admit(rvbench_worker_contract::WorkerSubmission {
            request: sample_request(JobKind::Func),
            assignment: None,
        })
        .await
        .unwrap();
    let router = router(executor);

    let (status, body) = call(&router, "GET", "/healthz", None).await;
    assert_eq!(status, StatusCode::OK);
    let health = parse(&body);
    assert_eq!(health["ok"], true);
    assert_eq!(health["service"], "rvbench-worker");
    assert_eq!(
        health["protocol_version"],
        rvbench_worker_contract::protocol_version()
    );
    assert_eq!(health["protocol_version"], "v0.1.0-alpha.0");
    assert_eq!(health["worker_id"], support::WORKER_ID);

    let (status, body) = call(&router, "GET", "/capabilities", None).await;
    assert_eq!(status, StatusCode::OK);
    let capabilities = parse(&body);
    assert_eq!(capabilities["backend"], "k3");
    assert_eq!(capabilities["protocol_version"], health["protocol_version"]);
    assert_eq!(
        capabilities["protocol_version"],
        rvbench_worker_contract::protocol_version()
    );
    assert_eq!(capabilities["board_id"], BOARD_ID);
    assert_eq!(capabilities["worker_id"], support::WORKER_ID);
    assert_eq!(capabilities["delivery"], "pull");
    assert_eq!(capabilities["direct_active"], 1);
    assert_eq!(capabilities["runtimes"][0]["id"], RUNTIME_ID);
    assert_eq!(capabilities["runtimes"][0]["ready"], true);
    assert_eq!(capabilities["slots"].as_array().unwrap().len(), 2);
    assert_eq!(capabilities["environment"]["components"]["compiler"], true);
    assert_eq!(
        capabilities["environment"]["config_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64,
        "config_sha256 is a stable digest, not a random value"
    );

    // /flags 是本地运维端点（W51）：PLAN §8.6 的列表形状，不是占位。
    let (status, body) = call(&router, "GET", "/flags", None).await;
    assert_eq!(status, StatusCode::OK);
    let flags = parse(&body);
    assert_eq!(flags["worker_id"], support::WORKER_ID);
    assert!(
        flags["instance_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
    assert_eq!(
        flags["flags"].as_array().unwrap().len(),
        rvbench_worker_engine::flags::FLAG_COUNT
    );
}

#[tokio::test]
async fn jobs_roundtrip_from_submit_to_done() {
    let data = Scratch::new("http-jobs");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let execution = start_execution(&executor);
    let router = router(executor);

    let submission = json!({"request": sample_request(JobKind::Correctness)});
    let (status, body) = call(&router, "POST", "/jobs", Some(submission)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let accepted = parse(&body);
    let job_id = accepted["job_id"].as_str().unwrap().to_string();
    assert_eq!(accepted["state"], "queued");

    let (status, body) = call(&router, "GET", &format!("/jobs/{job_id}?wait=5"), None).await;
    assert_eq!(status, StatusCode::OK);
    let done = parse(&body);
    assert_eq!(done["state"], "done");
    assert_eq!(done["evaluation"]["details"]["correct"], true);
    assert_eq!(done["worker_id"], support::WORKER_ID);
    // 评测阶段必须声明证据文件：Manager 的终态门要求 non-func 作业的 evaluator 阶段
    // 带 artifacts，否则终态事件被 400 拒收，作业永远停在 queued 并被反复重派。
    let evaluation_artifacts = done["evaluation"]["artifacts"].as_array().unwrap();
    assert!(
        evaluation_artifacts
            .iter()
            .any(|artifact| artifact["path"] == "evaluation.json"),
        "evaluation phase must declare its evidence artifacts: {evaluation_artifacts:?}"
    );

    let (status, body) = call(&router, "GET", "/jobs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&body).as_array().unwrap().len(), 1);

    // Terminal jobs cannot be canceled; unknown jobs are 404.
    let (status, _) = call(&router, "DELETE", &format!("/jobs/{job_id}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call(&router, "GET", "/jobs/missing", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&router, "GET", "/attempts/missing", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Invalid direct submissions are client errors, not 500s.
    let (status, body) = call(&router, "POST", "/jobs", Some(json!({"request": {}}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(parse(&body)["error"].as_str().is_some());
    execution.abort();
}

#[tokio::test]
async fn metrics_summary_results_leaderboard_and_ui_are_served() {
    let data = Scratch::new("http-observability");
    let worker = build_worker(&data);
    let router = router(worker.executor());

    let (status, body) = call(&router, "GET", "/metrics", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("rvbench_worker_up"), "{body}");
    assert!(body.contains("worker_id=\"test-worker\""), "{body}");

    let (status, body) = call(&router, "GET", "/observability/summary", None).await;
    assert_eq!(status, StatusCode::OK);
    let summary = parse(&body);
    assert_eq!(summary["service"], "worker");
    assert_eq!(summary["schema_version"], "1.0.0");

    let (status, body) = call(&router, "GET", "/results", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&body)["total"], 0);

    let (status, body) = call(&router, "GET", "/leaderboard", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(parse(&body)["policy"].as_str().is_some());

    let (status, body) = call(&router, "GET", "/ui", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.to_lowercase().contains("<!doctype html"));
}

/// 隐藏用例（`attributes.hidden_case=true`）的端到端脱敏边界。
///
/// 三条一起钉死，因为任何一条单独通过都可能被绕过：
/// 1. L1 不带 shape / seed / case（能反推测试集）；
/// 2. L2 不带 worst_samples / total_elements / 日志入口，但保留能判断"失败"的事实；
/// 3. L3 原始日志**任何 stage/stream 组合都拿不到**——日志里可能直接打印 shape。
#[tokio::test]
async fn hidden_case_withholds_shape_seed_and_logs_but_keeps_the_verdict() {
    let data = Scratch::new("http-hidden");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let execution = start_execution(&executor);
    let router = router(executor);

    let mut request = sample_request(JobKind::Correctness);
    request.attributes =
        Some(serde_json::from_value(json!({"hidden_case": true})).expect("attributes parse"));
    let (status, body) = call(&router, "POST", "/jobs", Some(json!({"request": request}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let job_id = parse(&body)["job_id"].as_str().unwrap().to_string();

    let (status, body) = call(&router, "GET", &format!("/jobs/{job_id}?wait=5"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&body)["state"], "done");

    // 1) L1
    let (status, body) = call(&router, "GET", &format!("/jobs/{job_id}/result"), None).await;
    assert_eq!(status, StatusCode::OK);
    let result = parse(&body);
    let workload = &result["replay_spec"]["workload"];
    assert_eq!(workload["redacted"], true);
    assert_eq!(
        workload["shape"],
        json!([]),
        "隐藏用例的 shape 必须清空，否则能反推测试集"
    );
    assert_eq!(workload["seed"], json!(0));
    assert_eq!(workload["case"], Value::Null);
    // 公开轴必须保留，否则结果无法归类。
    assert_eq!(workload["op"], "add");
    assert_eq!(workload["dtype"], "float32");

    // 2) L2
    let (status, body) = call(&router, "GET", &format!("/jobs/{job_id}/report"), None).await;
    assert_eq!(status, StatusCode::OK);
    let report = parse(&body);
    assert_eq!(report["redacted"], true);
    assert_eq!(report["available_logs"], json!([]));
    if let Some(correctness) = report.get("correctness").filter(|c| !c.is_null()) {
        assert_eq!(
            correctness["worst_samples"],
            json!([]),
            "worst_samples 的 index 直接指出测试集坐标"
        );
        assert_eq!(correctness["total_elements"], Value::Null);
        // 能判断"是否失败"的事实必须保留，否则脱敏把诊断一起抹掉。
        assert!(correctness["passed"].is_boolean());
    }

    // 3) L3：任何阶段、任何流都拿不到。
    for stage in ["build", "smoke", "measure", "observe"] {
        for stream in ["stdout", "stderr", "combined"] {
            let (status, body) = call(
                &router,
                "GET",
                &format!("/jobs/{job_id}/logs?stage={stage}&stream={stream}"),
                None,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "隐藏用例的 {stage}/{stream} 日志必须被拒（实际 {status}: {body}）"
            );
        }
    }
    // 不带 query 的默认路径同样被拒。
    let (status, _) = call(&router, "GET", &format!("/jobs/{job_id}/logs"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    execution.abort();
}

/// 对照组：不声明 `hidden_case` 的作业必须保留完整可复现信息与日志。
/// 没有这条，脱敏判据写反了（比如把公开作业也清空）也会"测试全绿"。
#[tokio::test]
async fn public_case_keeps_shape_seed_and_logs() {
    let data = Scratch::new("http-public");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let execution = start_execution(&executor);
    let router = router(executor);

    let request = sample_request(JobKind::Correctness);
    let (status, body) = call(&router, "POST", "/jobs", Some(json!({"request": request}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let job_id = parse(&body)["job_id"].as_str().unwrap().to_string();
    let (status, _) = call(&router, "GET", &format!("/jobs/{job_id}?wait=5"), None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = call(&router, "GET", &format!("/jobs/{job_id}/result"), None).await;
    assert_eq!(status, StatusCode::OK);
    let result = parse(&body);
    let workload = &result["replay_spec"]["workload"];
    assert_eq!(workload["redacted"], false);
    assert_eq!(workload["shape"], json!([128]), "公开作业的 shape 必须保留");
    assert!(workload["seed"].is_i64());

    // 公开作业的 build 日志必须读得到（404 只说明这个测试没造出该阶段，不允许 403）。
    let (status, _) = call(
        &router,
        "GET",
        &format!("/jobs/{job_id}/logs?stage=build&stream=combined"),
        None,
    )
    .await;
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "公开作业绝不能被脱敏判据误伤"
    );

    execution.abort();
}

/// Q3 契约校验：`worker-openapi.yaml` 声明的 14 条路由必须与 `http.rs` 实现逐条一致，
/// 且每条路由都在真实 axum Router 中可达（非 405 METHOD_NOT_ALLOWED / 路由 404）；
/// 同时确认 L4 `/jobs/{id}/trace` 在真实 Router 中返回 404（未注册）。
#[tokio::test]
async fn worker_openapi_matches_http_router_implementation() {
    use std::collections::BTreeSet;

    let spec: Value = serde_json::from_str(rvbench_worker_contract::WORKER_HTTP_SPEC)
        .expect("worker-openapi.yaml must parse");
    let mut spec_ops = BTreeSet::<(String, String)>::new();
    for (path, item) in spec["paths"].as_object().expect("paths object") {
        for (method, _) in item.as_object().expect("path item object") {
            if matches!(
                method.as_str(),
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options"
            ) {
                spec_ops.insert((method.to_ascii_uppercase(), path.clone()));
            }
        }
    }

    // 1. 直接解析 crates/worker-engine/src/http.rs 的 router() 注册调用，防源码新增/删改路由后漏更新契约。
    let http_src = include_str!("../src/http.rs");
    let router_start = http_src
        .find("pub fn router(")
        .expect("router() must exist in http.rs");
    let router_end = http_src[router_start..]
        .find(".with_state(worker)")
        .expect("router() must end with .with_state(worker)");
    let router_body = &http_src[router_start..router_start + router_end];
    let mut source_ops = BTreeSet::<(String, String)>::new();
    let mut rest = router_body;
    while let Some(idx) = rest.find(".route(") {
        rest = &rest[idx + 7..];
        let close = rest.find(")\n").unwrap_or(rest.len());
        let stmt = &rest[..close];
        let first_q = stmt.find('"').expect("route path start quote");
        let after_q = &stmt[first_q + 1..];
        let second_q = after_q.find('"').expect("route path end quote");
        let path = &after_q[..second_q];
        if path.starts_with("/flags") {
            continue;
        }
        let handlers = &after_q[second_q + 1..];
        for (fn_name, method) in [
            ("get(", "GET"),
            ("post(", "POST"),
            ("put(", "PUT"),
            ("patch(", "PATCH"),
            ("delete(", "DELETE"),
        ] {
            if handlers.contains(fn_name) {
                source_ops.insert((method.to_string(), path.to_string()));
            }
        }
    }

    let const_ops: BTreeSet<(String, String)> = rvbench_worker_engine::http::CONTRACT_OPERATIONS
        .iter()
        .map(|(m, p)| ((*m).to_string(), (*p).to_string()))
        .collect();
    assert_eq!(
        spec_ops.len(),
        14,
        "worker-openapi.yaml must cover 14 operations"
    );
    assert_eq!(
        spec_ops, source_ops,
        "worker-openapi.yaml paths must match non-flags routes registered in http.rs::router()"
    );
    assert_eq!(
        spec_ops, const_ops,
        "CONTRACT_OPERATIONS must match worker-openapi.yaml"
    );

    // 2. 在真实 Router 上逐条探测 14 条操作均已注册（方法合法，无 405 Method Not Allowed），
    //    并确认未注册的 /jobs/{id}/trace 返回 404。
    let data = Scratch::new("http-openapi-routes");
    let worker = build_worker(&data);
    let router = router(worker.executor());
    for (method, path) in &spec_ops {
        let concrete = path.replace("{id}", "nonexistent-job-id");
        let body = if method == "POST" {
            Some(json!({}))
        } else {
            None
        };
        let (status, _) = call(&router, method, &concrete, body).await;
        assert_ne!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "route {method} {path} returned 405"
        );
        if !path.contains("{id}") {
            assert_ne!(
                status,
                StatusCode::NOT_FOUND,
                "static route {method} {path} returned 404"
            );
        }
    }
    let (trace_status, _) = call(&router, "GET", "/jobs/nonexistent-job-id/trace", None).await;
    assert_eq!(
        trace_status,
        StatusCode::NOT_FOUND,
        "L4 /trace must not be routed"
    );
}
