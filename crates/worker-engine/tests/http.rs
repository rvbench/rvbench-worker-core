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
    assert_eq!(health["worker_id"], support::WORKER_ID);

    let (status, body) = call(&router, "GET", "/capabilities", None).await;
    assert_eq!(status, StatusCode::OK);
    let capabilities = parse(&body);
    assert_eq!(capabilities["backend"], "k3");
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
