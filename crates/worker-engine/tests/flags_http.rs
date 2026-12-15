//! W51 /flags HTTP 验收（PLAN v3 §8.6–§8.8，红线 9/10）。
//!
//! - 列表 / 单条 / 审计的形状（§8.6）；
//! - F4：改 runtime flag 后 `environment` 的 canonical digest 不变；
//! - F6：每次 set / unset 追加一行审计（时间 / key / 旧值 / 新值 / 来源 / 远端地址）；
//! - 错误语义：404 FLAG_UNKNOWN / 400 FLAG_INVALID / 409 FLAG_INIT_ONLY / 403 FLAG_LOCAL_ONLY；
//! - runtime flag 原子落盘，重启（同一 data_dir 重新装配）后仍然生效；
//! - `/flags` 不在 `openapi.json`（红线 9）。
//!
//! 用 tower::oneshot 直接打 Router；写端点的 peer 地址用 `ConnectInfo` extension 注入
//! （真实监听从 `into_make_service_with_connect_info` 注入同一个 extension）。

mod support;

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rvbench_worker_contract::digest;
use rvbench_worker_engine::flags::{AUDIT_FILE, FLAG_COUNT, Flags, FlagsConfig};
use rvbench_worker_engine::http::router as http_router;
use serde_json::{Value, json};
use tower::ServiceExt;

use support::{Scratch, build_worker, build_worker_with, test_config};

fn peer(octets: [u8; 4], port: u16) -> SocketAddr {
    SocketAddr::from((octets, port))
}

fn loopback() -> SocketAddr {
    loopback_at(40000)
}

fn loopback_at(port: u16) -> SocketAddr {
    peer([127, 0, 0, 1], port)
}

async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    peer: Option<SocketAddr>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(peer) = peer {
        builder = builder.extension(ConnectInfo(peer));
    }
    let request_body = match body {
        Some(value) => Body::from(value.to_string()),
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
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON response")
    };
    (status, value)
}

fn audit_lines(data: &Scratch) -> Vec<Value> {
    let text = std::fs::read_to_string(data.path().join(AUDIT_FILE)).unwrap_or_default();
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("audit lines are JSON"))
        .collect()
}

#[tokio::test]
async fn flags_list_and_single_flag_match_plan_8_6() {
    let data = Scratch::new("flags-list");
    let worker = build_worker(&data);
    let router = http_router(worker.executor());

    let (status, body) = call(&router, "GET", "/flags", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["worker_id"], support::WORKER_ID);
    assert!(
        body["instance_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "{body}"
    );
    let flags = body["flags"].as_array().expect("flags array");
    assert_eq!(flags.len(), FLAG_COUNT, "GET /flags 必须列全闭集注册表");

    let accept_direct = flags
        .iter()
        .find(|flag| flag["key"] == "executor.accept_direct")
        .expect("executor.accept_direct 必须在注册表里");
    assert_eq!(accept_direct["kind"], "toggle");
    assert_eq!(accept_direct["class"], "ops");
    assert_eq!(accept_direct["status"], "beta");
    assert_eq!(accept_direct["value"], true);
    assert_eq!(accept_direct["default"], true);
    assert_eq!(accept_direct["source"], "default");
    assert_eq!(accept_direct["affects"], "none");
    assert_eq!(accept_direct["settable"], "runtime");
    assert_eq!(accept_direct["expiry"], "never");
    assert_eq!(accept_direct["since"], "0.2.0");
    assert!(accept_direct["owner"].as_str().is_some());

    // 单条与列表条目一致；未知 key 是 404 FLAG_UNKNOWN。
    let (status, single) = call(&router, "GET", "/flags/executor.accept_direct", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(single, accept_direct.clone());

    let (status, body) = call(&router, "GET", "/flags/not.a.flag", None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "FLAG_UNKNOWN");
    assert!(
        body["message"].as_str().unwrap().contains("not.a.flag"),
        "{body}"
    );
}

#[tokio::test]
async fn error_semantics_are_400_404_409_and_403() {
    let data = Scratch::new("flags-errors");
    let worker = build_worker(&data);
    let router = http_router(worker.executor());
    let local = Some(loopback());

    // 404：未知 key（GET / POST 都是 FLAG_UNKNOWN）。
    for (method, body) in [("GET", None), ("POST", Some(json!({"value": true})))] {
        let (status, body) = call(&router, method, "/flags/nope", local, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method}");
        assert_eq!(body["error"], "FLAG_UNKNOWN", "{method}");
    }

    // 400 FLAG_INVALID：类型错 / 越界 / 缺 value，都带允许值。
    let (status, body) = call(
        &router,
        "POST",
        "/flags/log.stderr_tail_chars",
        local,
        Some(json!({"value": "many"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "FLAG_INVALID");
    let allowed = body["allowed"].as_str().expect("400 要带允许值");
    assert!(allowed.contains("[0, 1000000]"), "{allowed}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("log.stderr_tail_chars")
    );

    let (status, body) = call(
        &router,
        "POST",
        "/flags/executor.accept_direct",
        local,
        Some(json!({"value": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "FLAG_INVALID");

    let (status, body) = call(
        &router,
        "POST",
        "/flags/executor.accept_direct",
        local,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "FLAG_INVALID");

    // 409 FLAG_INIT_ONLY：restart 类不能热改（POST / DELETE 都一样），并指出 config_path。
    for method in ["POST", "DELETE"] {
        let body = (method == "POST").then(|| json!({"value": 2}));
        let (status, response) = call(&router, method, "/flags/worker.capacity", local, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method}");
        assert_eq!(response["error"], "FLAG_INIT_ONLY", "{method}");
        assert_eq!(
            response["config_path"], "EngineConfig.flags.worker.capacity",
            "{method}"
        );
    }

    // flags.allow_remote 自己也只能 restart：写它必然 409，不能远程把自己打开（§8.7）。
    let (status, body) = call(
        &router,
        "POST",
        "/flags/flags.allow_remote",
        local,
        Some(json!({"value": true})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "FLAG_INIT_ONLY");

    // 失败路径不落盘、不写审计。
    assert!(!data.path().join("flags.json").exists());
    assert!(!data.path().join(AUDIT_FILE).exists());
}

#[tokio::test]
async fn non_loopback_writes_need_allow_remote() {
    let data = Scratch::new("flags-local-only");
    let worker = build_worker(&data);
    let router = http_router(worker.executor());
    let remote = Some(peer([10, 0, 0, 7], 50000));
    let local = Some(loopback());
    let body = Some(json!({"value": false}));

    // 非 loopback + allow_remote=false → 403 FLAG_LOCAL_ONLY（POST / DELETE 都一样）。
    let (status, response) = call(
        &router,
        "POST",
        "/flags/executor.accept_direct",
        remote,
        body.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(response["error"], "FLAG_LOCAL_ONLY");
    assert!(response["message"].as_str().unwrap().contains("10.0.0.7"));

    let (status, response) = call(
        &router,
        "DELETE",
        "/flags/executor.accept_direct",
        remote,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(response["error"], "FLAG_LOCAL_ONLY");

    // 取不到 peer 地址按失败关闭处理，不能默认放行。
    let (status, response) = call(
        &router,
        "POST",
        "/flags/executor.accept_direct",
        None,
        body.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(response["error"], "FLAG_LOCAL_ONLY");
    assert!(!data.path().join("flags.json").exists());

    // loopback 可以写。
    let (status, response) = call(
        &router,
        "POST",
        "/flags/executor.accept_direct",
        local,
        body.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");

    // allow_remote=true 是 restart 类：配置层打开后远程写才被允许。
    let admin_data = Scratch::new("flags-allow-remote");
    let mut config = test_config(&admin_data);
    config
        .flags
        .entries
        .insert("flags.allow_remote".to_string(), serde_json::json!(true));
    let admin_worker = build_worker_with(config).expect("allow_remote config assembles");
    let admin_router = http_router(admin_worker.executor());

    let (status, response) = call(
        &admin_router,
        "POST",
        "/flags/executor.accept_direct",
        remote,
        body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["source"], "runtime");

    // 配置层来源在 HTTP 视图里必须是 config，而不是 default（W51 的共享 Flags 实例）。
    let (status, response) = call(
        &admin_router,
        "GET",
        "/flags/flags.allow_remote",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["value"], true);
    assert_eq!(response["source"], "config");
}

#[tokio::test]
async fn runtime_flags_keep_environment_digest_audit_and_survive_restart() {
    let data = Scratch::new("flags-write");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let router = http_router(executor.clone());

    // F4：改 runtime flag 前后 environment 的 canonical digest 必须不变。
    let before = digest(&executor.registration().await.unwrap().environment);
    let (status, body) = call(
        &router,
        "POST",
        "/flags/executor.accept_direct",
        Some(loopback_at(40001)),
        Some(json!({"value": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["key"], "executor.accept_direct");
    assert_eq!(body["value"], false);
    assert_eq!(body["source"], "runtime");
    assert_eq!(body["applies"], "immediate");
    assert!(
        !executor.accept_direct(),
        "P0-3: accept_direct 必须即时热生效"
    );
    let (reject_status, reject_body) = call(
        &router,
        "POST",
        "/jobs",
        None,
        Some(json!({"request": support::sample_request(rvbench_worker_contract::JobKind::Func)})),
    )
    .await;
    assert_eq!(
        reject_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "P0-3: POST /flags/executor.accept_direct=false 后直连 /jobs 应立即返回 503: {reject_body}"
    );
    let after = digest(&executor.registration().await.unwrap().environment);
    assert_eq!(before, after, "F4: runtime flag 不得进入 environment 摘要");

    // GET 立即反映 runtime 覆盖。
    let (status, body) = call(&router, "GET", "/flags/executor.accept_direct", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["value"], false);
    assert_eq!(body["source"], "runtime");

    // F6：一次 set 一行审计，含时间 / key / 旧值 / 新值 / 来源 / 远端地址。
    let lines = audit_lines(&data);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0]["at"].as_str().is_some_and(|at| at.contains('T')),
        "{lines:?}"
    );
    assert_eq!(lines[0]["key"], "executor.accept_direct");
    assert_eq!(lines[0]["action"], "set");
    assert_eq!(lines[0]["old"], true);
    assert_eq!(lines[0]["new"], false);
    assert_eq!(lines[0]["source"], "runtime");
    assert_eq!(lines[0]["remote"], "127.0.0.1:40001");

    // DELETE 删除 runtime 覆盖，回落到默认值，同样审计。
    let (status, body) = call(
        &router,
        "DELETE",
        "/flags/executor.accept_direct",
        Some(loopback_at(40002)),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["value"], true);
    assert_eq!(body["source"], "default");
    assert_eq!(body["removed"], true);
    assert_eq!(body["applies"], "immediate");
    assert!(
        executor.accept_direct(),
        "P0-3: DELETE 后 accept_direct 应立即恢复 true"
    );
    let (accept_status, accept_body) = call(
        &router,
        "POST",
        "/jobs",
        None,
        Some(json!({"request": support::sample_request(rvbench_worker_contract::JobKind::Func)})),
    )
    .await;
    assert_eq!(
        accept_status,
        StatusCode::ACCEPTED,
        "P0-3: DELETE /flags/executor.accept_direct 后直连 /jobs 应立即恢复 202: {accept_body}"
    );
    let lines = audit_lines(&data);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[1]["action"], "unset");
    assert_eq!(lines[1]["old"], false);
    assert_eq!(lines[1]["new"], true);
    assert_eq!(lines[1]["remote"], "127.0.0.1:40002");

    // 落盘：写一条 runtime 覆盖 → 两个独立 Flags 实例读同一 data_dir 都能看到（重启口径）。
    let (status, _) = call(
        &router,
        "POST",
        "/flags/log.stderr_tail_chars",
        Some(loopback()),
        Some(json!({"value": 1234})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        executor.stderr_tail_chars(),
        1234,
        "P0-3: log.stderr_tail_chars 热更新必须即时反映在 Executor"
    );
    assert_eq!(executor.limits().stderr_tail_chars, 1234);
    for instance in [
        Flags::parse(&FlagsConfig::default(), Some(data.path())).unwrap(),
        Flags::parse(&FlagsConfig::default(), Some(data.path())).unwrap(),
    ] {
        let flag = instance.get_by_key("log.stderr_tail_chars").unwrap();
        assert_eq!(flag.value(), &json!(1234));
        assert_eq!(flag.source().as_str(), "runtime");
    }

    // 真正的"重启"：drop 掉 worker 与 router（释放 data_dir 锁），用同一 data_dir 重新装配。
    drop(router);
    drop(worker);
    let restarted = build_worker(&data);
    let restarted_router = http_router(restarted.executor());
    let (status, body) = call(
        &restarted_router,
        "GET",
        "/flags/log.stderr_tail_chars",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["value"], 1234, "runtime flag 必须重启后仍生效");
    assert_eq!(body["source"], "runtime");
    assert_eq!(audit_lines(&data).len(), 3);
}

#[tokio::test]
async fn audit_endpoint_returns_recent_lines() {
    let data = Scratch::new("flags-audit");
    let worker = build_worker(&data);
    let router = http_router(worker.executor());
    let local = Some(loopback());

    // 审计文件不存在时是空列表。
    let (status, body) = call(&router, "GET", "/flags/audit", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 0);
    assert_eq!(body["limit"], 50);

    for value in [1000, 1001, 1002] {
        let (status, _) = call(
            &router,
            "POST",
            "/flags/log.stderr_tail_chars",
            local,
            Some(json!({"value": value})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    let (status, body) = call(&router, "GET", "/flags/audit?limit=2", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 2);
    assert_eq!(body["limit"], 2);
    let entries = body["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["new"], 1001);
    assert_eq!(entries[1]["new"], 1002);

    // 默认最近 50 行；limit 会夹在 [1, 1000]。
    let (status, body) = call(&router, "GET", "/flags/audit", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 3);
    let (status, body) = call(&router, "GET", "/flags/audit?limit=0", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 1);
}

#[test]
fn flags_routes_are_not_in_the_openapi_spec() {
    let spec = rvbench_worker_contract::SPEC;
    let parsed: Value = serde_json::from_str(spec).expect("openapi.json is JSON");
    let paths = parsed["paths"].as_object().expect("openapi paths");
    assert!(
        paths.keys().all(|path| !path.contains("flags")),
        "/flags 是本地运维端点，不得进 OpenAPI（红线 9）：{paths:?}"
    );
    assert!(
        !spec.contains("/flags"),
        "/flags 不得出现在 openapi.json 原文里（红线 9）"
    );
}
