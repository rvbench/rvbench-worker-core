//! Worker HTTP 14 条路由独立 OpenAPI 契约（`worker-openapi.yaml`）校验：
//! - 验证 JSON/YAML 可解析、LF 换行、`info.version == protocol_version()`；
//! - 验证全部内部/外部 `$ref` 在共享 `openapi.json` 或本地 `components/schemas` 中均可离线解析、零断链；
//! - 验证红线：`/flags` 与 `/trace` 均不出现在 OpenAPI 契约中；
//! - 验证 14 条冻结操作（method + path）精确对齐。

use std::collections::BTreeSet;

use rvbench_worker_contract::{SPEC, WORKER_HTTP_SPEC, protocol_version};
use serde_json::Value;

const EXPECTED_OPERATIONS: &[(&str, &str)] = &[
    ("get", "/healthz"),
    ("get", "/capabilities"),
    ("post", "/jobs"),
    ("get", "/jobs"),
    ("get", "/jobs/{id}"),
    ("delete", "/jobs/{id}"),
    ("get", "/jobs/{id}/result"),
    ("get", "/jobs/{id}/report"),
    ("get", "/jobs/{id}/logs"),
    ("get", "/attempts/{id}"),
    ("get", "/metrics"),
    ("get", "/observability/summary"),
    ("get", "/results"),
    ("get", "/leaderboard"),
];

const SHARED_PREFIX: &str = "https://raw.githubusercontent.com/rvbench/rvbench-worker-core/main/crates/worker-contract/openapi.json#/components/schemas/";

fn verify_refs(value: &Value, local_schemas: &Value, shared_schemas: &Value, count: &mut usize) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref") {
                *count += 1;
                if let Some(name) = r.strip_prefix("#/components/schemas/") {
                    assert!(
                        local_schemas.get(name).is_some(),
                        "unresolved local $ref: {r}"
                    );
                } else if let Some(name) = r.strip_prefix(SHARED_PREFIX) {
                    assert!(
                        shared_schemas.get(name).is_some(),
                        "unresolved shared $ref: {r}"
                    );
                } else {
                    panic!(
                        "unexpected $ref target (must point to local or SSOT openapi.json): {r}"
                    );
                }
            }
            for v in map.values() {
                verify_refs(v, local_schemas, shared_schemas, count);
            }
        }
        Value::Array(items) => {
            for v in items {
                verify_refs(v, local_schemas, shared_schemas, count);
            }
        }
        _ => {}
    }
}

#[test]
fn worker_openapi_covers_14_operations_and_resolves_all_refs() {
    assert!(
        !WORKER_HTTP_SPEC.contains('\r'),
        "worker-openapi.yaml must use LF line endings"
    );
    let spec: Value = serde_json::from_str(WORKER_HTTP_SPEC)
        .expect("worker-openapi.yaml must be valid JSON/YAML");
    let shared: Value = serde_json::from_str(SPEC).expect("openapi.json must be valid JSON");

    assert_eq!(spec["openapi"], "3.1.0");
    assert_eq!(spec["info"]["version"], protocol_version());
    assert_eq!(spec["info"]["version"], "v0.1.0-alpha.0");

    // 红线 9 & L4 离线红线：/flags、/ui、/trace 均不得进入 OpenAPI paths。
    let paths = spec["paths"].as_object().expect("paths must be an object");
    let mut actual = BTreeSet::<(String, String)>::new();
    for (path, item) in paths {
        assert!(!path.starts_with("/flags"), "red-line 9 violated: {path}");
        assert!(!path.starts_with("/ui"), "red-line 16 violated: {path}");
        assert!(
            !path.contains("/trace"),
            "L4 trace must not be exposed: {path}"
        );
        let obj = item.as_object().expect("path item must be an object");
        for method in ["get", "post", "put", "patch", "delete", "head", "options"] {
            if obj.contains_key(method) {
                actual.insert((method.to_string(), path.clone()));
            }
        }
    }

    let expected: BTreeSet<(String, String)> = EXPECTED_OPERATIONS
        .iter()
        .map(|(m, p)| ((*m).to_string(), (*p).to_string()))
        .collect();
    assert_eq!(
        actual.len(),
        14,
        "must declare exactly 14 worker HTTP operations"
    );
    assert_eq!(actual, expected);

    let mut ref_count = 0usize;
    verify_refs(
        &spec,
        &spec["components"]["schemas"],
        &shared["components"]["schemas"],
        &mut ref_count,
    );
    assert!(
        ref_count > 0,
        "worker-openapi.yaml must reference shared schemas"
    );
}
