//! R03 worker 侧校验器的边界矩阵：每个失败 kind / 检查点至少一条。
//!
//! conformance.rs 消费 runtime-core 的共享 fixtures（接受/拒绝对齐）；本文件补 worker
//! 独立校验器的规则边界（FINAL §5.3 worker 校验表、§5.4 profile、§5.5 env、§5.7 result），
//! 防止「fixture 没覆盖到的规则」腐化。不 import runtime-core。

use std::path::{Path, PathBuf};

use rvbench_runtime_interface::*;
use rvbench_worker_contract::JobKind;
use serde_json::{Value, json};

const PROTOCOL: &str = "rvbench-runtime/0.1.0-alpha";
const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rvbench-runtime-interface-validation-{}-{}-{label}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn toolchain_install() -> Install {
    Install {
        id: "fake-env#00000000".to_string(),
        kind: InstallKind::Toolchain,
        root: PathBuf::from("/opt/fake-toolchain"),
        program_path: "bin/cc".to_string(),
        digest: format!("sha256:{HASH_A}"),
        env_json_sha256: HASH_B.to_string(),
        sdk_abi: None,
    }
}

fn python_install() -> Install {
    Install {
        id: "triton-env#11111111".to_string(),
        kind: InstallKind::Python,
        root: PathBuf::from("/opt/triton"),
        program_path: "bin/python3".to_string(),
        digest: format!("sha256:{HASH_A}"),
        env_json_sha256: HASH_B.to_string(),
        sdk_abi: None,
    }
}

fn sdk_install() -> Install {
    Install {
        id: "spine-env#22222222".to_string(),
        kind: InstallKind::Sdk,
        root: PathBuf::from("/opt/spine"),
        program_path: "bin/rvbench-spine-launch".to_string(),
        digest: format!("sha256:{HASH_A}"),
        env_json_sha256: HASH_B.to_string(),
        sdk_abi: Some(1),
    }
}

fn install_mirror(install: &Install) -> Value {
    json!({
        "id": install.id,
        "kind": install.kind.as_str(),
        "root": install.root.display().to_string(),
        "program_path": install.program_path,
        "digest": install.digest,
        "env_json_sha256": install.env_json_sha256,
        "sdk_abi": install.sdk_abi,
    })
}

fn program_value(workspace: &Path, install: &Install) -> Value {
    json!({
        "protocol": PROTOCOL,
        "runtime": {"id": "llvm", "version": "0.2.0"},
        "install": install_mirror(install),
        "workspace": workspace.display().to_string(),
        "program": workspace.join("candidate").display().to_string(),
        "argv_prefix": [],
        "cwd": workspace.display().to_string(),
        "env": {},
        "entry": "candidate",
        "backend": "spacemit-k3",
        "threads": 1,
        "requested_threads": 2,
        "deferred_compilation": false,
        "kinds": ["func", "correctness", "performance"],
        "result": {"last_line_json": true, "schema": RESULT_SCHEMA},
        "exit": {"success": 0},
        "limits": {"stdout_bytes": 262144, "stderr_bytes": 262144},
    })
}

fn context_for(workspace: &Path, install: &Install) -> WorkerProgramContext {
    WorkerProgramContext {
        workspace: workspace.to_path_buf(),
        install: install.clone(),
        runtime_id: "llvm".to_string(),
        runtime_version: "0.2.0".to_string(),
        provider_backend: "spacemit-k3".to_string(),
        provider_backends: vec!["spacemit-k3".to_string()],
        provider_kinds: vec![JobKind::Func, JobKind::Correctness, JobKind::Performance],
        provider_status: "stable".to_string(),
        requested_threads: 2,
        max_threads: 8,
        deferred_compilation: false,
    }
}

fn validate_program(value: &Value, context: &WorkerProgramContext) -> Result<(), ProgramViolation> {
    let bytes = serde_json::to_vec(value).expect("program json");
    let program = parse_program_json_bytes(&bytes)?;
    validate_program_json(&program, context)
}

fn expect_program_violation(
    value: &Value,
    context: &WorkerProgramContext,
    failure_kind: &str,
    check: &str,
) {
    let violation = validate_program(value, context).expect_err("program.json must be rejected");
    assert_eq!(violation.failure_kind, failure_kind, "{violation}");
    assert_eq!(violation.check, check, "{violation}");
}

fn shape_key() -> Vec<i64> {
    vec![64, 64]
}

fn invocation_key() -> InvocationKey {
    InvocationKey {
        op: "add".to_string(),
        kind: JobKind::Performance,
        warmup: 2,
        repetitions: 3,
        seed: 20261017,
        shape: shape_key(),
        dtype: "float32".to_string(),
        requested_threads: 2,
        runtime_id: "llvm".to_string(),
        runtime_version: "0.2.0".to_string(),
        status: "stable".to_string(),
        backend: "spacemit-k3".to_string(),
        install_kind: InstallKind::Toolchain,
        threads_min: 1,
        threads_max: 2,
    }
}

// ---------------------------------------------------------------------------
// program.json（FINAL §5.3 worker 校验表）
// ---------------------------------------------------------------------------

#[test]
fn program_ok_validates_and_derives_argv_and_replay() {
    let data = TempDir::new("program-ok");
    let install = toolchain_install();
    let context = context_for(data.path(), &install);
    let value = program_value(data.path(), &install);
    let program = parse_program_json_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
    validate_program_json(&program, &context).expect("ok program.json validates");

    let key = invocation_key();
    let argv = argv_for(&program, &key).expect("argv");
    let mut expected = vec![data.path().join("candidate").display().to_string()];
    expected.extend([
        "add".to_string(),
        "performance".to_string(),
        "2".to_string(),
        "3".to_string(),
        "20261017".to_string(),
        "64,64".to_string(),
        "float32".to_string(),
    ]);
    assert_eq!(argv, expected);

    let script = replay_script(&program, &argv);
    assert!(script.starts_with("#!/bin/sh\n"), "{script}");
    assert!(script.contains("RVBENCH_THREADS=2"), "{script}");
    assert!(script.contains("RVBENCH_BACKEND='spacemit-k3'"), "{script}");
    assert_eq!(
        script,
        replay_script(&program, &argv),
        "replay must be deterministic"
    );
    assert_eq!(shape_csv(&[2, 3, 4]), "2,3,4");
}

#[test]
fn replay_script_shell_quotes_paths_with_spaces_and_quotes() {
    let data = TempDir::new("replay-quote");
    let install = toolchain_install();
    let weird = data.path().join("it's a dir");
    std::fs::create_dir_all(&weird).unwrap();
    let mut value = program_value(data.path(), &install);
    value["program"] = json!(weird.join("candidate").display().to_string());
    let program = parse_program_json_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
    let argv = argv_for(&program, &invocation_key()).unwrap();
    let script = replay_script(&program, &argv);
    assert!(script.contains("it'\\''s a dir"), "{script}");
    assert!(script.contains("exec "), "{script}");
}

#[test]
fn program_protocol_and_identity_mismatches_are_protocol_mismatch() {
    let data = TempDir::new("program-protocol");
    let install = toolchain_install();
    let context = context_for(data.path(), &install);

    let mut value = program_value(data.path(), &install);
    value["protocol"] = json!("rvbench-runtime/9.9.9");
    expect_program_violation(&value, &context, "protocol-mismatch", "protocol");

    let mut value = program_value(data.path(), &install);
    value["runtime"]["id"] = json!("triton");
    expect_program_violation(&value, &context, "protocol-mismatch", "runtime-id");

    let mut value = program_value(data.path(), &install);
    value["runtime"]["version"] = json!("0.3.1");
    expect_program_violation(&value, &context, "protocol-mismatch", "runtime-version");

    let mut value = program_value(data.path(), &install);
    value["install"]["digest"] = json!(format!("sha256:{}", "c".repeat(64)));
    expect_program_violation(&value, &context, "protocol-mismatch", "install");

    let mut value = program_value(data.path(), &install);
    value["install"]["kind"] = json!("python");
    expect_program_violation(&value, &context, "protocol-mismatch", "install");

    let mut value = program_value(data.path(), &install);
    value["deferred_compilation"] = json!(true);
    expect_program_violation(
        &value,
        &context,
        "protocol-mismatch",
        "deferred-compilation",
    );

    let mut value = program_value(data.path(), &install);
    value["exit"]["success"] = json!(1);
    expect_program_violation(&value, &context, "protocol-mismatch", "exit");

    let mut value = program_value(data.path(), &install);
    value["result"]["last_line_json"] = json!(false);
    expect_program_violation(
        &value,
        &context,
        "protocol-mismatch",
        "result-last-line-json",
    );

    let mut value = program_value(data.path(), &install);
    value["result"]["schema"] = json!("other-schema");
    expect_program_violation(&value, &context, "protocol-mismatch", "result-schema");
}

#[test]
fn program_workspace_and_cwd_are_contained_in_the_job_dir() {
    let data = TempDir::new("program-workspace");
    let install = toolchain_install();
    let context = context_for(data.path(), &install);

    let mut value = program_value(data.path(), &install);
    value["workspace"] = json!("relative/ws");
    expect_program_violation(&value, &context, "static-check-failed", "workspace");

    let mut value = program_value(data.path(), &install);
    value["workspace"] = json!("/tmp/another-job");
    expect_program_violation(&value, &context, "static-check-failed", "workspace");

    let mut value = program_value(data.path(), &install);
    value["cwd"] = json!("relative");
    expect_program_violation(&value, &context, "static-check-failed", "cwd");

    let mut value = program_value(data.path(), &install);
    value["cwd"] = json!("/tmp/another-job");
    expect_program_violation(&value, &context, "static-check-failed", "cwd-workspace");
}

#[test]
fn program_containment_depends_on_the_install_kind() {
    let data = TempDir::new("program-containment");
    let context = context_for(data.path(), &toolchain_install());

    let mut toolchain = program_value(data.path(), &toolchain_install());
    toolchain["program"] = json!("/opt/fake-toolchain/bin/cc");
    expect_program_violation(
        &toolchain,
        &context,
        "static-check-failed",
        "program-containment",
    );

    let python = python_install();
    let python_context = context_for(data.path(), &python);
    let mut value = program_value(data.path(), &python);
    value["program"] = json!("/usr/bin/python3");
    expect_program_violation(
        &value,
        &python_context,
        "static-check-failed",
        "program-containment",
    );
    let mut value = program_value(data.path(), &python);
    value["program"] = json!("/opt/triton/bin/python3");
    validate_program(&value, &python_context).expect("python interpreter under install.root");

    let sdk = sdk_install();
    let sdk_context = context_for(data.path(), &sdk);
    let mut value = program_value(data.path(), &sdk);
    value["program"] = json!("/opt/spine/launcher");
    expect_program_violation(
        &value,
        &sdk_context,
        "static-check-failed",
        "program-containment",
    );
    let mut value = program_value(data.path(), &sdk);
    value["program"] = json!("/opt/spine/bin/launcher");
    validate_program(&value, &sdk_context).expect("sdk launcher under install.root/bin");

    let mut value = program_value(data.path(), &sdk);
    value["program"] = json!("relative/launcher");
    expect_program_violation(
        &value,
        &sdk_context,
        "static-check-failed",
        "program-absolute",
    );
}

#[test]
fn program_argv_prefix_and_env_are_sanitized() {
    let data = TempDir::new("program-argv-env");
    let install = toolchain_install();
    let context = context_for(data.path(), &install);

    let total_too_long = json!(vec!["x".repeat(4096); 9]);
    for (prefix, rule) in [
        (json!(["a\u{0}b"]), "NUL"),
        (json!([".."]), "parent-dir"),
        (json!(["dir/../file"]), "parent-dir"),
        (json!(["x".repeat(4097)]), "item-too-long"),
        (total_too_long, "total-too-long"),
    ] {
        let mut value = program_value(data.path(), &install);
        value["argv_prefix"] = prefix;
        let violation = validate_program(&value, &context).expect_err("bad argv_prefix");
        assert_eq!(violation.failure_kind, "static-check-failed", "{violation}");
        assert_eq!(violation.check, "argv-prefix", "{violation}");
        assert_eq!(violation.detail["rule"], rule, "{violation}");
    }

    for (env, check) in [
        (json!({"PATH": "/usr/bin"}), "env-path"),
        (json!({"LD_PRELOAD": "x"}), "env-path"),
        (json!({"RVBENCH_THREADS": "1"}), "env-reserved"),
        (json!({"lower": "x"}), "env-key"),
        (json!({"API_KEY": "x"}), "env-credentials"),
        (json!({"BIG": "x".repeat(4097)}), "env-value"),
    ] {
        let mut value = program_value(data.path(), &install);
        value["env"] = env;
        expect_program_violation(&value, &context, "static-check-failed", check);
    }

    let mut too_many = serde_json::Map::new();
    for index in 0..33 {
        too_many.insert(format!("K{index}"), json!("v"));
    }
    let mut value = program_value(data.path(), &install);
    value["env"] = Value::Object(too_many);
    expect_program_violation(&value, &context, "static-check-failed", "env-items");
}

#[test]
fn program_threads_backend_kinds_and_limits_are_enforced() {
    let data = TempDir::new("program-threads");
    let install = toolchain_install();
    let mut context = context_for(data.path(), &install);

    let mut value = program_value(data.path(), &install);
    value["threads"] = json!(0);
    expect_program_violation(&value, &context, "static-check-failed", "threads");

    let mut value = program_value(data.path(), &install);
    value["requested_threads"] = json!(9);
    expect_program_violation(&value, &context, "static-check-failed", "requested-threads");

    let mut value = program_value(data.path(), &install);
    value["requested_threads"] = json!(3);
    expect_program_violation(
        &value,
        &context,
        "static-check-failed",
        "requested-threads-override",
    );

    context.max_threads = 1;
    let mut value = program_value(data.path(), &install);
    value["threads"] = json!(2);
    expect_program_violation(
        &value,
        &context,
        "static-check-failed",
        "threads-declared-max",
    );
    context.max_threads = 8;

    let mut value = program_value(data.path(), &install);
    value["backend"] = json!("spacemit-k1");
    expect_program_violation(&value, &context, "reject", "backend");

    let mut qemu = context.clone();
    qemu.provider_backends.push("generic-qemu".to_string());
    let mut value = program_value(data.path(), &install);
    value["backend"] = json!("generic-qemu");
    expect_program_violation(&value, &qemu, "reject", "backend-qemu-dev");
    qemu.provider_status = "dev".to_string();
    validate_program(&value, &qemu).expect("qemu is allowed for a dev runtime");

    let mut value = program_value(data.path(), &install);
    value["kinds"] = json!([]);
    expect_program_violation(&value, &context, "reject", "kinds");

    let mut narrow = context.clone();
    narrow.provider_kinds = vec![JobKind::Func];
    let value = program_value(data.path(), &install);
    expect_program_violation(&value, &narrow, "reject", "kinds");

    let mut value = program_value(data.path(), &install);
    value["limits"]["stdout_bytes"] = json!(0);
    expect_program_violation(&value, &context, "static-check-failed", "limits");

    let mut value = program_value(data.path(), &install);
    value["limits"]["stdout_bytes"] = json!(262145);
    expect_program_violation(&value, &context, "static-check-failed", "limits");

    let mut value = program_value(data.path(), &install);
    value["limits"]["stderr_bytes"] = json!(0);
    expect_program_violation(&value, &context, "static-check-failed", "limits");
}

#[test]
fn program_parse_rejects_missing_and_unknown_fields() {
    let violation = parse_program_json_bytes(b"{}").expect_err("missing fields");
    assert_eq!(violation.failure_kind, "protocol-mismatch");
    assert_eq!(violation.check, "program-json-parse");

    let data = TempDir::new("program-extra");
    let install = toolchain_install();
    let mut value = program_value(data.path(), &install);
    value["args"] = json!(["--extra"]);
    let violation = parse_program_json_bytes(&serde_json::to_vec(&value).unwrap())
        .expect_err("extra argv field must not deserialize");
    assert_eq!(violation.failure_kind, "protocol-mismatch");
    assert_eq!(violation.check, "program-json-parse");
}

#[test]
fn argv_for_rejects_out_of_range_invocations() {
    let data = TempDir::new("argv-bounds");
    let install = toolchain_install();
    let value = program_value(data.path(), &install);
    let program = parse_program_json_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();

    let mut key = invocation_key();
    key.op = String::new();
    assert_eq!(argv_for(&program, &key).unwrap_err().check, "invocation-op");

    let mut key = invocation_key();
    key.shape = Vec::new();
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-shape"
    );

    let mut key = invocation_key();
    key.shape = vec![1, 1, 1, 1, 1, 1, 1];
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-shape"
    );

    let mut key = invocation_key();
    key.shape = vec![0, 2];
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-shape"
    );

    let mut key = invocation_key();
    key.warmup = 1001;
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-counts"
    );

    let mut key = invocation_key();
    key.repetitions = 0;
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-counts"
    );

    let mut key = invocation_key();
    key.repetitions = 1001;
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-counts"
    );

    let mut key = invocation_key();
    key.dtype = "float64".to_string();
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-dtype"
    );

    let mut key = invocation_key();
    key.requested_threads = 0;
    assert_eq!(
        argv_for(&program, &key).unwrap_err().check,
        "invocation-requested-threads"
    );
}

// ---------------------------------------------------------------------------
// result 对象（FINAL §5.7 全表）
// ---------------------------------------------------------------------------

fn result_key(kind: JobKind, install_kind: InstallKind) -> InvocationKey {
    InvocationKey {
        op: "add".to_string(),
        kind,
        warmup: 2,
        repetitions: 3,
        seed: 20261017,
        shape: shape_key(),
        dtype: "float32".to_string(),
        requested_threads: 4,
        runtime_id: "llvm".to_string(),
        runtime_version: "0.2.0".to_string(),
        status: "stable".to_string(),
        backend: "spacemit-k3".to_string(),
        install_kind,
        threads_min: 1,
        threads_max: 4,
    }
}

fn result_value(key: &InvocationKey) -> Value {
    json!({
        "protocol": PROTOCOL,
        "runtime": "llvm",
        "runtime_version": "0.2.0",
        "status": "stable",
        "backend": "spacemit-k3",
        "kind": key.kind.as_str(),
        "op": key.op,
        "shape": key.shape,
        "dtype": key.dtype,
        "seed": key.seed,
        "threads": key.requested_threads,
        "requested_threads": key.requested_threads,
        "granted_threads": key.requested_threads,
        "correct": true,
        "reference": "native-c-scalar",
        "atol": 1e-6,
        "rtol": 1e-5,
        "scope": "submitted-case",
        "samples_ms": [1.0, 1.1, 1.2],
        "reference_samples_ms": [2.0, 2.1, 2.2],
        "warmup": key.warmup,
        "repetitions": key.repetitions,
        "compilation_excluded": true,
        "clock": "CLOCK_MONOTONIC",
        "checksum": 1.5,
    })
}

fn expect_result_violation(value: &Value, key: &InvocationKey, failure_kind: &str, check: &str) {
    let violation = validate_result(value, key).expect_err("result must be rejected");
    assert_eq!(violation.failure_kind, failure_kind, "{violation}");
    assert_eq!(violation.check, check, "{violation}");
}

#[test]
fn result_ok_performance_and_correctness_validate() {
    let performance = result_key(JobKind::Performance, InstallKind::Toolchain);
    let value = result_value(&performance);
    let validated = validate_result(&value, &performance).expect("performance result validates");
    assert!(validated.correct);
    assert_eq!(validated.samples_ms.as_ref().map(Vec::len), Some(3));
    assert_eq!(
        validated.reference_samples_ms.as_ref().map(Vec::len),
        Some(3)
    );

    let correctness = result_key(JobKind::Correctness, InstallKind::Toolchain);
    let mut value = result_value(&correctness);
    value.as_object_mut().unwrap().remove("samples_ms");
    value
        .as_object_mut()
        .unwrap()
        .remove("reference_samples_ms");
    let validated = validate_result(&value, &correctness).expect("correctness result validates");
    assert!(validated.samples_ms.is_none());
}

#[test]
fn result_protocol_runtime_and_status_are_checked() {
    let key = result_key(JobKind::Performance, InstallKind::Toolchain);

    let mut value = result_value(&key);
    value["protocol"] = json!("rvbench-runtime/9.9.9");
    expect_result_violation(&value, &key, "protocol-mismatch", "protocol");

    let mut value = result_value(&key);
    value["runtime"] = json!("triton");
    expect_result_violation(&value, &key, "protocol-mismatch", "runtime");

    let mut value = result_value(&key);
    value["runtime_version"] = json!("0.3.1");
    expect_result_violation(&value, &key, "protocol-mismatch", "runtime-version");

    let mut value = result_value(&key);
    value["status"] = json!("not-ready");
    expect_result_violation(&value, &key, "measurement-invalid", "status");

    let mut value = result_value(&key);
    value["status"] = json!("dev");
    expect_result_violation(&value, &key, "measurement-invalid", "status");
}

#[test]
fn result_echo_fields_must_match_the_invocation() {
    let key = result_key(JobKind::Performance, InstallKind::Toolchain);
    for (field, wrong, check) in [
        ("backend", json!("generic-qemu"), "echo-backend"),
        ("kind", json!("correctness"), "echo-kind"),
        ("op", json!("mm"), "echo-op"),
        ("shape", json!([128, 128]), "echo-shape"),
        ("dtype", json!("float16"), "echo-dtype"),
        ("seed", json!(1), "echo-seed"),
        ("warmup", json!(0), "echo-warmup"),
        ("repetitions", json!(1), "echo-repetitions"),
    ] {
        let mut value = result_value(&key);
        value[field] = wrong;
        expect_result_violation(&value, &key, "measurement-invalid", check);
    }
}

#[test]
fn result_threads_are_validated_for_toolchain_runtimes() {
    let key = result_key(JobKind::Performance, InstallKind::Toolchain);

    let mut value = result_value(&key);
    value["threads"] = json!(0);
    expect_result_violation(&value, &key, "measurement-invalid", "threads");

    let mut value = result_value(&key);
    value["threads"] = json!(9);
    expect_result_violation(&value, &key, "measurement-invalid", "threads");

    let mut value = result_value(&key);
    value["threads"] = json!(2);
    value["granted_threads"] = json!(2);
    expect_result_violation(&value, &key, "measurement-invalid", "threads-effective");

    let mut value = result_value(&key);
    value["requested_threads"] = json!(3);
    expect_result_violation(&value, &key, "measurement-invalid", "requested-threads");

    let mut value = result_value(&key);
    value["granted_threads"] = json!(5);
    expect_result_violation(&value, &key, "measurement-invalid", "granted-threads");
}

#[test]
fn result_threads_follow_the_sdk_granted_rules() {
    let key = result_key(JobKind::Performance, InstallKind::Sdk);

    let mut value = result_value(&key);
    value["threads"] = json!(3);
    value["granted_threads"] = json!(3);
    validate_result(&value, &key).expect("granted < requested is legal for sdk");

    let mut value = result_value(&key);
    value.as_object_mut().unwrap().remove("requested_threads");
    expect_result_violation(
        &value,
        &key,
        "measurement-invalid",
        "requested-threads-required",
    );

    let mut value = result_value(&key);
    value.as_object_mut().unwrap().remove("granted_threads");
    expect_result_violation(
        &value,
        &key,
        "measurement-invalid",
        "granted-threads-required",
    );

    let mut value = result_value(&key);
    value["granted_threads"] = json!(5);
    value["threads"] = json!(3);
    expect_result_violation(&value, &key, "measurement-invalid", "granted-threads");

    let mut value = result_value(&key);
    value["granted_threads"] = json!(2);
    expect_result_violation(&value, &key, "measurement-invalid", "threads-granted");
}

#[test]
fn result_references_tolerances_and_measurement_contract_are_checked() {
    let key = result_key(JobKind::Performance, InstallKind::Toolchain);

    let mut value = result_value(&key);
    value["reference"] = json!("");
    expect_result_violation(&value, &key, "measurement-invalid", "reference");

    let mut value = result_value(&key);
    value["atol"] = json!(-1.0);
    expect_result_violation(&value, &key, "measurement-invalid", "atol");

    let mut value = result_value(&key);
    value["rtol"] = json!(-1.0);
    expect_result_violation(&value, &key, "measurement-invalid", "rtol");

    let mut value = result_value(&key);
    value["compilation_excluded"] = json!(false);
    expect_result_violation(&value, &key, "measurement-invalid", "compilation-excluded");

    let mut value = result_value(&key);
    value["clock"] = json!("CLOCK_REALTIME");
    expect_result_violation(&value, &key, "measurement-invalid", "clock");
}

#[test]
fn result_samples_are_validated_for_performance() {
    let key = result_key(JobKind::Performance, InstallKind::Toolchain);

    let mut value = result_value(&key);
    value.as_object_mut().unwrap().remove("samples_ms");
    expect_result_violation(&value, &key, "measurement-invalid", "samples-required");

    let mut value = result_value(&key);
    value["samples_ms"] = json!([1.0, 2.0]);
    expect_result_violation(&value, &key, "measurement-invalid", "samples-length");

    let mut value = result_value(&key);
    value["samples_ms"] = json!([1.0, 0.0, 3.0]);
    expect_result_violation(&value, &key, "measurement-invalid", "samples-finite");

    let mut value = result_value(&key);
    value["samples_ms"] = json!([1.0, -2.0, 3.0]);
    expect_result_violation(&value, &key, "measurement-invalid", "samples-finite");

    let mut value = result_value(&key);
    value
        .as_object_mut()
        .unwrap()
        .remove("reference_samples_ms");
    expect_result_violation(
        &value,
        &key,
        "measurement-invalid",
        "reference-samples-required",
    );
}

#[test]
fn result_checksum_and_qemu_rules_are_checked() {
    let key = result_key(JobKind::Performance, InstallKind::Toolchain);

    // JSON 无法表达 NaN：用 1e400 走「解析拒绝 或 samples/checksum 有限性」两条等价路径。
    let raw = serde_json::to_string(&result_value(&key))
        .unwrap()
        .replace("\"checksum\":1.5", "\"checksum\":1e400");
    if let Ok(value) = parse_result_json(raw.as_bytes()) {
        expect_result_violation(&value, &key, "measurement-invalid", "checksum");
    }

    let mut qemu_key = result_key(JobKind::Performance, InstallKind::Toolchain);
    qemu_key.status = "dev".to_string();
    qemu_key.backend = "generic-qemu".to_string();
    let mut value = result_value(&qemu_key);
    value["status"] = json!("dev");
    value["backend"] = json!("generic-qemu");
    validate_result(&value, &qemu_key).expect("qemu dev result is legal");

    value["status"] = json!("stable");
    expect_result_violation(&value, &qemu_key, "measurement-invalid", "status");
}

#[test]
fn result_parse_line_uses_the_last_non_empty_line() {
    let key = result_key(JobKind::Correctness, InstallKind::Toolchain);
    let mut value = result_value(&key);
    value.as_object_mut().unwrap().remove("samples_ms");
    value
        .as_object_mut()
        .unwrap()
        .remove("reference_samples_ms");
    let line = serde_json::to_string(&value).unwrap();
    let stdout = format!("candidate chatter\n{line}\n\n");
    let parsed = parse_result_line(&stdout).expect("last non-empty line");
    validate_result(&parsed, &key).expect("parsed result validates");

    assert_eq!(
        parse_result_line("  \n \n").unwrap_err().check,
        "result-line-missing"
    );
    assert_eq!(
        parse_result_json(b"[1,2,3]").unwrap_err().check,
        "result-parse"
    );
    assert_eq!(
        parse_result_line("not json").unwrap_err().check,
        "result-parse"
    );
    let value = parse_result_json(b"{\"protocol\":\"x\"}").expect("object parses");
    let violation = validate_result(&value, &key).expect_err("missing required fields");
    assert_eq!(violation.failure_kind, "measurement-invalid");
    assert_eq!(violation.check, "result-parse");
}

// ---------------------------------------------------------------------------
// env.json（FINAL §5.5）
// ---------------------------------------------------------------------------

fn env_value(runtime: &str, name: &str, default: bool) -> Value {
    json!({
        "schema": ENV_SCHEMA,
        "name": name,
        "runtime": runtime,
        "kind": "toolchain",
        "default": default,
        "root": "/opt/fake-toolchain",
        "program_path": "bin/cc",
        "version_output": "fake cc 1.0.0",
        "target_triple": "riscv64-linux-gnu",
        "builtin_march": "rv64gcv",
        "sdk_abi": null,
        "backend": null,
        "digest_algorithm": DIGEST_ALGORITHM,
        "digest_files": ["bin/cc", "bin/as"],
        "digest": format!("sha256:{HASH_A}"),
        "dependencies": {"glibc": "2.39"},
        "source": {"type": "distro", "package": "fake-cc-1.0"},
        "registered_at": "2026-12-03T00:00:00Z",
    })
}

fn write_env_json(dir: &Path, value: &Value) {
    std::fs::create_dir_all(dir).expect("create env dir");
    std::fs::write(
        dir.join("env.json"),
        serde_json::to_vec_pretty(value).unwrap(),
    )
    .expect("write env.json");
}

/// env 反例：就地改写 env.json 的闭包 + 期望的检查点（闭包统一成 fn 指针便于列表化）。
type EnvCase = (fn(&mut Value), &'static str);

fn expect_env_error(value: &Value, check: &str) {
    let error = env_manifest_from_value(value).expect_err("env.json must be rejected");
    assert_eq!(error.check, check, "{error}");
}

#[test]
fn env_load_env_id_and_digest_bytes_are_exact() {
    let data = TempDir::new("env-load");
    let value = env_value("llvm", "gcc-15.2.0-bianbu", true);
    write_env_json(data.path(), &value);
    let bytes = std::fs::read(data.path().join("env.json")).unwrap();

    let (loaded, install, env_id_from_load) = load_env(data.path()).expect("load_env");
    assert_eq!(loaded["runtime"], "llvm");
    assert_eq!(install.id, "gcc-15.2.0-bianbu#aaaaaaaa");
    assert_eq!(env_id_from_load, install.id);
    assert_eq!(install.env_json_sha256, env_json_sha256(&bytes));
    assert_eq!(env_json_sha256(&bytes).len(), 64);
    assert_eq!(install.kind, InstallKind::Toolchain);
    assert_eq!(install.root, PathBuf::from("/opt/fake-toolchain"));
    assert_eq!(install.program_path, "bin/cc");
    assert_eq!(install.sdk_abi, None);

    let manifest = env_manifest_from_value(&value).unwrap();
    assert_eq!(env_id(&manifest), install.id);
    assert_eq!(DIGEST_ALGORITHM, "sha256-path-nul");
    assert_eq!(ENV_SCHEMA, "rvbench-env/0.1");
}

#[test]
fn discover_installs_reports_runtime_level_problems() {
    // 两个 runtime 各一份 default：各自被发现。
    let root = TempDir::new("envs-ok");
    write_env_json(&root.path().join("llvm"), &env_value("llvm", "gcc-a", true));
    write_env_json(
        &root.path().join("python"),
        &env_value("triton", "py-a", true),
    );
    let installs = discover_installs(root.path()).expect("discover");
    assert_eq!(installs.len(), 2);
    assert_eq!(installs["llvm"].id, "gcc-a#aaaaaaaa");
    assert_eq!(installs["triton"].id, "py-a#aaaaaaaa");

    // 缺 default = 跳过该 runtime（alpha not-ready，不报错）。
    let no_default = TempDir::new("envs-no-default");
    write_env_json(
        &no_default.path().join("gcc"),
        &env_value("llvm", "gcc-a", false),
    );
    assert!(
        discover_installs(no_default.path())
            .expect("discover")
            .is_empty()
    );

    // 同一 runtime 多个 default / name 重复 -> 安装器错误。
    let two_defaults = TempDir::new("envs-two-default");
    write_env_json(
        &two_defaults.path().join("a"),
        &env_value("llvm", "gcc-a", true),
    );
    write_env_json(
        &two_defaults.path().join("b"),
        &env_value("llvm", "gcc-b", true),
    );
    assert_eq!(
        discover_installs(two_defaults.path()).unwrap_err().check,
        "env-default"
    );

    let duplicate_name = TempDir::new("envs-duplicate-name");
    write_env_json(
        &duplicate_name.path().join("a"),
        &env_value("llvm", "gcc-a", true),
    );
    write_env_json(
        &duplicate_name.path().join("b"),
        &env_value("llvm", "gcc-a", false),
    );
    assert_eq!(
        discover_installs(duplicate_name.path()).unwrap_err().check,
        "env-name-unique"
    );

    // 损坏的 env.json -> 发现错误（engine 在 alpha 期降级为全部 not-ready）。
    let broken = TempDir::new("envs-broken");
    std::fs::create_dir_all(broken.path().join("gcc")).unwrap();
    std::fs::write(broken.path().join("gcc/env.json"), b"{not json").unwrap();
    assert_eq!(
        discover_installs(broken.path()).unwrap_err().check,
        "env-json-parse"
    );

    // 目录不存在 / 没有 env.json -> 空映射（not-ready，不崩溃）。
    assert!(
        discover_installs(&root.path().join("missing"))
            .expect("missing envs_root is not an error")
            .is_empty()
    );
}

#[test]
fn env_root_available_requires_the_program_to_exist() {
    let data = TempDir::new("env-root");
    std::fs::create_dir_all(data.path().join("bin")).unwrap();
    std::fs::write(data.path().join("bin/cc"), b"#!/bin/sh\n").unwrap();
    let mut install = toolchain_install();
    install.root = data.path().to_path_buf();
    assert!(env_root_available(&install));
    install.program_path = "bin/missing".to_string();
    assert!(!env_root_available(&install));
    install.root = data.path().join("missing-root");
    assert!(!env_root_available(&install));
}

#[test]
fn env_manifest_validation_rejects_each_documented_violation() {
    let ok = env_value("llvm", "gcc-a", true);
    env_manifest_from_value(&ok).expect("baseline env.json is valid");
    assert!(
        digest_env_files(&PathBuf::from("/nonexistent-root"), &["bin/cc".to_string()]).is_err()
    );

    let cases: Vec<EnvCase> = vec![
        (
            (|v: &mut Value| v["schema"] = json!("rvbench-env/9.9")),
            "schema",
        ),
        ((|v: &mut Value| v["name"] = json!("with#hash")), "name"),
        ((|v: &mut Value| v["name"] = json!("with space")), "name"),
        ((|v: &mut Value| v["runtime"] = json!("LLVM")), "runtime"),
        ((|v: &mut Value| v["root"] = json!("relative/root")), "root"),
        (
            (|v: &mut Value| v["program_path"] = json!("../bin/cc")),
            "program-path",
        ),
        (
            (|v: &mut Value| v["digest_algorithm"] = json!("sha256-other")),
            "digest-algorithm",
        ),
        (
            (|v: &mut Value| v["digest_files"] = json!([])),
            "digest-files",
        ),
        (
            (|v: &mut Value| v["digest_files"] = json!(["../bin/cc"])),
            "digest-files",
        ),
        (
            (|v: &mut Value| v["digest_files"] = json!(["bin/cc", "bin/cc"])),
            "digest-files",
        ),
        (
            (|v: &mut Value| v["digest"] = json!("sha256:xyz")),
            "digest",
        ),
        ((|v: &mut Value| v["kind"] = json!("sdk")), "sdk-abi"),
        (
            (|v: &mut Value| {
                v["sdk_abi"] = json!(1);
            }),
            "sdk-abi",
        ),
        (
            (|v: &mut Value| v["registered_at"] = json!("2026-12-03T00:00:00+08:00")),
            "registered-at",
        ),
        (
            (|v: &mut Value| {
                v["source"] =
                    json!({"type": "git", "url": "https://example.com/r.git", "commit": "abc"})
            }),
            "source-commit",
        ),
        (
            (|v: &mut Value| {
                v["source"] =
                    json!({"type": "tarball", "url": "https://example.com/r.tar", "sha256": "abc"})
            }),
            "source-sha256",
        ),
        (
            (|v: &mut Value| v["source"] = json!({"type": "tarball", "url": "https://user:pass@example.com/r.tar", "sha256": HASH_A})),
            "source-credentials",
        ),
        (
            (|v: &mut Value| v["source"] = json!({"type": "distro", "package": " "})),
            "source-package",
        ),
    ];
    for (mutate, check) in cases {
        let mut value = ok.clone();
        mutate(&mut value);
        expect_env_error(&value, check);
    }
}

// ---------------------------------------------------------------------------
// compile-manifest.json（FINAL §5.4）
// ---------------------------------------------------------------------------

struct ManifestFixture {
    dir: TempDir,
    program: ProgramJson,
    program_json: PathBuf,
    request: Vec<u8>,
    manifest: Value,
}

fn manifest_fixture(label: &str) -> ManifestFixture {
    let dir = TempDir::new(label);
    let install = toolchain_install();
    let mut program_value = program_value(dir.path(), &install);
    program_value["deferred_compilation"] = json!(false);
    let request = br#"{"op":"add","kind":"performance"}"#.to_vec();
    let candidate = b"#!/bin/sh\nexit 0\n";
    let candidate_c = b"int candidate(void) { return 0; }\n";
    let build_log = b"[rvbench] fake build ok\n";
    std::fs::write(dir.path().join("request.json"), &request).unwrap();
    std::fs::write(dir.path().join("candidate"), candidate).unwrap();
    std::fs::write(dir.path().join("candidate.c"), candidate_c).unwrap();
    std::fs::write(dir.path().join("build.log"), build_log).unwrap();
    let program_bytes = serde_json::to_vec_pretty(&program_value).unwrap();
    let program_json = dir.path().join("program.json");
    std::fs::write(&program_json, &program_bytes).unwrap();
    let program = parse_program_json_bytes(&program_bytes).expect("fixture program.json");
    let program_install = program_value["install"].clone();
    let manifest = json!({
        "protocol": PROTOCOL,
        "runtime": {"id": "llvm", "version": "0.2.0"},
        "install": program_install,
        "request_sha256": sha256_hex(&request),
        "sources": [
            {"path": "candidate.c", "sha256": sha256_hex(candidate_c)},
        ],
        "harness": {"name": "native.c", "version": "1", "sha256": sha256_hex(candidate_c)},
        "toolchain": {"program": "gcc", "version": "15.2.0", "flags": ["-O3"]},
        "program_json_sha256": sha256_hex(&program_bytes),
        "artifacts": [
            {"path": "request.json", "sha256": sha256_hex(&request), "size_bytes": request.len()},
            {"path": "candidate", "sha256": sha256_hex(candidate), "size_bytes": candidate.len()},
            {"path": "build.log", "sha256": sha256_hex(build_log), "size_bytes": build_log.len()},
        ],
        "backend": "spacemit-k3",
        "sdk_abi": null,
        "deferred_compilation": false,
        "profile": {
            "clock": CLOCK_MONOTONIC,
            "total_ms": 3.0,
            "phases": [{"name": "compile", "ms": 2.0}, {"name": "static-check", "ms": 0.5}],
        },
    });
    ManifestFixture {
        dir,
        program,
        program_json,
        request,
        manifest,
    }
}

impl ManifestFixture {
    fn validate(&self, manifest: &Value) -> Result<(), ProgramViolation> {
        validate_manifest(
            self.dir.path(),
            manifest,
            &self.request,
            &self.program_json,
            &self.program,
        )
    }
}

#[test]
fn manifest_ok_validates_and_keeps_artifact_hashes() {
    let fixture = manifest_fixture("manifest-ok");
    fixture
        .validate(&fixture.manifest)
        .expect("baseline compile-manifest.json validates");
}

#[test]
fn manifest_hashes_identity_and_contract_fields_are_checked() {
    let fixture = manifest_fixture("manifest-fields");
    for (field, wrong, check) in [
        (
            "protocol",
            json!("rvbench-runtime/9.9.9"),
            "manifest-protocol",
        ),
        (
            "runtime",
            json!({"id": "llvm", "version": "9.9.9"}),
            "manifest-runtime",
        ),
        ("request_sha256", json!(HASH_B), "request_sha256"),
        ("program_json_sha256", json!(HASH_B), "program_json_sha256"),
        ("backend", json!("spacemit-k1"), "manifest-backend"),
        ("deferred_compilation", json!(true), "manifest-deferred"),
        ("sdk_abi", json!(1), "sdk-abi"),
    ] {
        let mut manifest = fixture.manifest.clone();
        manifest[field] = wrong;
        let violation = fixture.validate(&manifest).expect_err(field);
        assert_eq!(
            violation.failure_kind, "protocol-mismatch",
            "{field}: {violation}"
        );
        assert_eq!(violation.check, check, "{field}: {violation}");
    }

    let mut manifest = fixture.manifest.clone();
    manifest["install"]["digest"] = json!(format!("sha256:{}", "c".repeat(64)));
    let violation = fixture.validate(&manifest).expect_err("install mismatch");
    assert_eq!(violation.failure_kind, "protocol-mismatch");
    assert_eq!(violation.check, "manifest-install");
}

#[test]
fn manifest_profile_clock_and_total_are_checked() {
    let fixture = manifest_fixture("manifest-profile");

    let mut manifest = fixture.manifest.clone();
    manifest["profile"]["clock"] = json!("CLOCK_REALTIME");
    let violation = fixture.validate(&manifest).expect_err("wall clock profile");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "profile-clock");

    let mut manifest = fixture.manifest.clone();
    manifest["profile"]["total_ms"] = json!(1.0);
    let violation = fixture.validate(&manifest).expect_err("total < sum");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "profile-total");

    let mut manifest = fixture.manifest.clone();
    manifest["profile"]["phases"][0]["name"] = json!("custom-phase");
    let violation = fixture.validate(&manifest).expect_err("unknown phase name");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "profile-phase");

    let mut manifest = fixture.manifest.clone();
    manifest["profile"]["phases"][0]["name"] = json!("x-custom-phase");
    fixture
        .validate(&manifest)
        .expect("x- prefixed custom phases are legal");

    let mut manifest = fixture.manifest.clone();
    manifest.as_object_mut().unwrap().remove("profile");
    let violation = fixture.validate(&manifest).expect_err("missing profile");
    assert_eq!(violation.failure_kind, "protocol-mismatch");
    assert_eq!(violation.check, "profile-missing");
}

#[test]
fn manifest_artifacts_are_contained_hashed_and_bounded() {
    let fixture = manifest_fixture("manifest-artifacts");

    let mut manifest = fixture.manifest.clone();
    manifest["artifacts"] = json!([
        {"path": "request.json", "sha256": sha256_hex(&fixture.request), "size_bytes": fixture.request.len()},
        {"path": "candidate", "sha256": sha256_hex(b"#!/bin/sh\nexit 0\n"), "size_bytes": 17},
    ]);
    let violation = fixture
        .validate(&manifest)
        .expect_err("build.log must be in artifacts");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "manifest-artifacts");

    let mut manifest = fixture.manifest.clone();
    manifest["artifacts"][0]["path"] = json!("../escape");
    let violation = fixture
        .validate(&manifest)
        .expect_err("parent dir artifact");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "artifact-path");

    let mut manifest = fixture.manifest.clone();
    manifest["artifacts"][0]["path"] = json!("missing.bin");
    let violation = fixture
        .validate(&manifest)
        .expect_err("missing artifact file");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "artifact-missing");

    let mut manifest = fixture.manifest.clone();
    manifest["artifacts"][1]["size_bytes"] = json!(2);
    let violation = fixture.validate(&manifest).expect_err("size lie");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "artifact-size");

    let mut manifest = fixture.manifest.clone();
    manifest["artifacts"][1]["sha256"] = json!(HASH_A);
    let violation = fixture.validate(&manifest).expect_err("hash lie");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "artifact-sha256");

    let mut manifest = fixture.manifest.clone();
    manifest["sources"] = json!([]);
    let violation = fixture.validate(&manifest).expect_err("empty sources");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "manifest-sources");
}

#[cfg(unix)]
#[test]
fn manifest_rejects_artifact_symlink_escape() {
    let fixture = manifest_fixture("manifest-symlink");
    let outside = TempDir::new("manifest-outside");
    let secret = b"outside workspace";
    std::fs::write(outside.path().join("secret"), secret).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret"),
        fixture.dir.path().join("link"),
    )
    .unwrap();
    let mut manifest = fixture.manifest.clone();
    manifest["artifacts"].as_array_mut().unwrap().push(json!({
        "path": "link",
        "sha256": sha256_hex(secret),
        "size_bytes": secret.len(),
    }));
    let violation = fixture.validate(&manifest).expect_err("symlink escape");
    assert_eq!(violation.failure_kind, "static-check-failed");
    assert_eq!(violation.check, "artifact-containment");
}

#[test]
fn manifest_rejects_reserved_timing_keys() {
    let fixture = manifest_fixture("manifest-reserved");
    // 顶层保留键：samples / samples_ms / timing / elapsed（FINAL §5.4）。
    for key in ["samples", "samples_ms", "timing", "elapsed"] {
        let mut manifest = fixture.manifest.clone();
        manifest[key] = json!([]);
        let violation = fixture.validate(&manifest).expect_err(key);
        assert_eq!(
            violation.failure_kind, "static-check-failed",
            "{key}: {violation}"
        );
        assert_eq!(
            violation.check, "manifest-reserved-key",
            "{key}: {violation}"
        );
        assert_eq!(violation.detail["where"], "manifest", "{key}: {violation}");
        assert_eq!(violation.detail["key"], key, "{key}: {violation}");
    }
    // profile 内的保留键（runtime-core 同口径的 profile 检查）。
    for key in ["samples", "samples_ms", "timing", "elapsed"] {
        let mut manifest = fixture.manifest.clone();
        manifest["profile"][key] = json!(1.0);
        let violation = fixture.validate(&manifest).expect_err(key);
        assert_eq!(
            violation.failure_kind, "static-check-failed",
            "{key}: {violation}"
        );
        assert_eq!(
            violation.check, "manifest-reserved-key",
            "{key}: {violation}"
        );
        assert_eq!(violation.detail["where"], "profile", "{key}: {violation}");
    }
    // parse_manifest 的解析路径也必须拒绝（对齐 runtime-core parse_manifest）。
    let mut manifest = fixture.manifest.clone();
    manifest["profile"]["samples_ms"] = json!([1.0]);
    let violation = parse_manifest(&serde_json::to_vec(&manifest).unwrap())
        .expect_err("parse path rejects reserved keys");
    assert_eq!(violation.check, "manifest-reserved-key");
}
