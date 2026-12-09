//! R03 conformance：worker 侧 program/result/env/manifest 校验器消费
//! `runtime-core/protocol/conformance/` 的逐字节副本（FINAL §10.2）。
//!
//! 对齐口径（protocol/conformance/README.md）：
//! - `.ok.` 必须通过；`.bad.` 必须在文档化的检查点失败；
//! - worker 侧失败分类按 FINAL §5.7 末段：**protocol 不匹配 -> protocol-mismatch；
//!   其余 result 违约 -> measurement-invalid**；program/manifest 沿用
//!   protocol-mismatch / static-check-failed / reject。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rvbench_runtime_interface::*;
use rvbench_worker_contract::RuntimeDecl;
use rvbench_worker_contract::{JobKind, SourceKind};
use serde_json::Value;

/// 可自清理临时目录（crate 没有 tempfile 依赖）。
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "rvbench-runtime-interface-conformance-{}-{}-{label}",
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

fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conformance")
}

fn read_fixture(name: &str) -> Vec<u8> {
    let path = conformance_dir().join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn json_fixture(name: &str) -> Value {
    serde_json::from_slice(&read_fixture(name))
        .unwrap_or_else(|error| panic!("{name} is not valid JSON: {error}"))
}

/// 用 env fixture 的字节派生 install（写进临时 env_dir 后 load_env，与 worker 启动期同路径）。
fn env_install(env_name: &str) -> Install {
    let dir = TempDir::new("env");
    std::fs::write(dir.path().join("env.json"), read_fixture(env_name)).expect("write env.json");
    let (_value, install, _id) = load_env(dir.path()).expect("fixture env.json must load");
    install
}

fn program_context(program: &ProgramJson) -> WorkerProgramContext {
    let runtime_id = program.runtime.id.clone();
    let env_name = match runtime_id.as_str() {
        "llvm" => "env.ok.llvm.json",
        "triton" => "env.ok.triton.json",
        "spine" => "env.ok.sdk.json",
        other => panic!("no env fixture for runtime {other}"),
    };
    WorkerProgramContext {
        workspace: program.workspace.clone(),
        install: env_install(env_name),
        runtime_id: program.runtime.id.clone(),
        runtime_version: program.runtime.version.clone(),
        provider_backend: "spacemit-k3".to_string(),
        provider_backends: vec!["spacemit-k3".to_string()],
        provider_kinds: vec![JobKind::Func, JobKind::Correctness, JobKind::Performance],
        provider_status: "stable".to_string(),
        requested_threads: program.requested_threads,
        max_threads: 8,
        deferred_compilation: program.deferred_compilation,
    }
}

fn parse_program(name: &str) -> ProgramJson {
    parse_program_json_bytes(&read_fixture(name))
        .unwrap_or_else(|violation| panic!("{name}: {violation}"))
}

fn validated_program(name: &str) -> ProgramJson {
    let program = parse_program(name);
    validate_program_json(&program, &program_context(&program))
        .unwrap_or_else(|violation| panic!("{name}: {violation}"));
    program
}

fn result_key(kind: JobKind) -> InvocationKey {
    InvocationKey {
        op: "add".to_string(),
        kind,
        warmup: 2,
        repetitions: 3,
        seed: 20261017,
        shape: vec![64, 64],
        dtype: "float32".to_string(),
        requested_threads: 4,
        runtime_id: "llvm".to_string(),
        runtime_version: "0.2.0".to_string(),
        status: "stable".to_string(),
        backend: "spacemit-k3".to_string(),
        install_kind: InstallKind::Toolchain,
        threads_min: 4,
        threads_max: 4,
    }
}

fn assert_violation(violation: ProgramViolation, failure_kind: &str, check: &str) {
    assert_eq!(
        violation.failure_kind, failure_kind,
        "unexpected failure kind for checkpoint {check}: {violation}"
    );
    assert_eq!(
        violation.check, check,
        "unexpected checkpoint for violation: {violation}"
    );
}

// ---------------------------------------------------------------------------
// fixture 清单
// ---------------------------------------------------------------------------

#[test]
fn conformance_fixtures_are_copied_byte_for_byte() {
    let dir = conformance_dir();
    let mut json_count = 0;
    let mut total = 0;
    for entry in std::fs::read_dir(&dir).expect("conformance dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            collect_files(&path, &mut json_count, &mut total);
        } else {
            total += 1;
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                json_count += 1;
            }
        }
    }
    // FINAL §10.2 的 40 个 fixture + T12 mm rank3 + Pass1 skip-reference + files/request.json = 43。
    assert_eq!(
        json_count, 43,
        "42 个 conformance fixtures + files/request.json"
    );
    assert!(
        total >= 57,
        "bytes fixtures 必须一起复制（files/ + envfiles/）"
    );
    for name in [
        "files/request.json",
        "envfiles/llvm/bin/gcc",
        "envfiles/triton/lib/python3.11/site-packages/triton/_C/libtriton.so",
        "envfiles/sdk/lib/libspert.so",
    ] {
        assert!(dir.join(name).is_file(), "missing byte fixture {name}");
    }
}

fn collect_files(dir: &Path, json_count: &mut usize, total: &mut usize) {
    for entry in std::fs::read_dir(dir).expect("read dir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, json_count, total);
        } else {
            *total += 1;
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                *json_count += 1;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// program.json
// ---------------------------------------------------------------------------

#[test]
fn program_ok_fixtures_validate_against_env_derived_install() {
    for name in [
        "program.ok.llvm.json",
        "program.ok.triton.json",
        "program.ok.sdk.json",
    ] {
        let program = validated_program(name);
        assert_eq!(
            program.install.to_install(),
            program_context(&program).install,
            "{name}"
        );
    }
}

#[test]
fn program_bad_fixtures_fail_at_documented_checkpoints() {
    let cases = [
        (
            "program.bad.no-program.json",
            "protocol-mismatch",
            "program-json-parse",
        ),
        ("program.bad.no-kind.json", "reject", "kinds"),
        (
            "program.bad.program-outside-root.json",
            "static-check-failed",
            "program-containment",
        ),
        (
            "program.bad.cwd-outside.json",
            "static-check-failed",
            "cwd-workspace",
        ),
        (
            "program.bad.threads.json",
            "static-check-failed",
            "requested-threads",
        ),
        ("program.bad.backend.json", "reject", "backend"),
        (
            "program.bad.env-path.json",
            "static-check-failed",
            "env-path",
        ),
    ];
    for (name, failure_kind, check) in cases {
        let violation = match parse_program_json_bytes(&read_fixture(name)) {
            Ok(program) => {
                validate_program_json(&program, &program_context(&program)).expect_err(name)
            }
            Err(violation) => violation,
        };
        assert_violation(violation, failure_kind, check);
    }
}

#[test]
fn argv_for_and_replay_script_derive_the_frozen_contract() {
    let program = validated_program("program.ok.llvm.json");
    let mut key = result_key(JobKind::Performance);
    key.shape = vec![64, 64];
    let argv = argv_for(&program, &key).expect("argv");
    assert_eq!(
        argv,
        vec![
            "/tmp/rvbench-jobs/job-add-0001/candidate",
            "add",
            "performance",
            "2",
            "3",
            "20261017",
            "64,64",
            "float32",
        ]
    );
    let script = replay_script(&program, &argv);
    assert!(script.starts_with("#!/bin/sh\n"), "{script}");
    assert!(script.contains("RVBENCH_THREADS=1"), "{script}");
    assert!(script.contains("RVBENCH_BACKEND='spacemit-k3'"), "{script}");
    assert!(
        script.contains("exec '/tmp/rvbench-jobs/job-add-0001/candidate'"),
        "{script}"
    );
    assert_eq!(
        script,
        replay_script(&program, &argv),
        "replay must be deterministic"
    );

    // 越界 invocation 必须拒绝（shape 维度 / dtype / repetitions）。
    let mut bad = result_key(JobKind::Performance);
    bad.shape = vec![];
    assert_eq!(
        argv_for(&program, &bad).unwrap_err().check,
        "invocation-shape"
    );
    let mut bad = result_key(JobKind::Performance);
    bad.dtype = "float64".to_string();
    assert_eq!(
        argv_for(&program, &bad).unwrap_err().check,
        "invocation-dtype"
    );
    let mut bad = result_key(JobKind::Performance);
    bad.repetitions = 0;
    assert_eq!(
        argv_for(&program, &bad).unwrap_err().check,
        "invocation-counts"
    );
}

#[test]
fn program_parse_rejects_missing_and_unknown_fields() {
    // 缺字段 -> protocol-mismatch（contract 字段缺失）。
    let violation = parse_program_json_bytes(b"{}").expect_err("empty object");
    assert_violation(violation, "protocol-mismatch", "program-json-parse");
    // 额外字段（例如偷偷追加 argv）必须拒绝：额外 argv 禁止。
    let mut value = json_fixture("program.ok.llvm.json");
    value["args"] = serde_json::json!(["--extra"]);
    let violation = parse_program_json_bytes(&serde_json::to_vec(&value).unwrap())
        .expect_err("extra args field");
    assert_violation(violation, "protocol-mismatch", "program-json-parse");
}

// ---------------------------------------------------------------------------
// result
// ---------------------------------------------------------------------------

#[test]
fn result_ok_fixtures_validate() {
    let value = parse_result_json(&read_fixture("result.ok.performance.json"))
        .expect("performance result parses");
    let validated = validate_result(&value, &result_key(JobKind::Performance))
        .expect("performance result validates");
    assert!(validated.correct);
    assert_eq!(validated.samples_ms.as_ref().map(Vec::len), Some(3));
    assert_eq!(
        validated.reference_samples_ms.as_ref().map(Vec::len),
        Some(3)
    );

    let correctness = parse_result_json(&read_fixture("result.ok.correctness.json"))
        .expect("correctness result parses");
    let validated = validate_result(&correctness, &result_key(JobKind::Correctness))
        .expect("correctness result validates");
    assert!(validated.samples_ms.is_none());
}

#[test]
fn result_bad_fixtures_fail_with_the_worker_kind_mapping() {
    let expectation = result_key(JobKind::Performance);
    let cases = [
        (
            "result.bad.echo-mismatch.json",
            "measurement-invalid",
            "echo-shape",
        ),
        (
            "result.bad.kind-echo.json",
            "measurement-invalid",
            "echo-kind",
        ),
        (
            "result.bad.missing-reference-samples.json",
            "measurement-invalid",
            "reference-samples-required",
        ),
        (
            "result.bad.samples-too-long.json",
            "measurement-invalid",
            "samples-length",
        ),
        (
            "result.bad.granted-threads.json",
            "measurement-invalid",
            "granted-threads",
        ),
        (
            "result.bad.wrong-protocol.json",
            "protocol-mismatch",
            "protocol",
        ),
    ];
    for (name, failure_kind, check) in cases {
        let value = match parse_result_json(&read_fixture(name)) {
            Ok(value) => value,
            Err(violation) => {
                assert_violation(violation, failure_kind, check);
                continue;
            }
        };
        let violation = validate_result(&value, &expectation).expect_err(name);
        assert_violation(violation, failure_kind, check);
    }

    // 缺 required 字段在 validate 层失败（对象可解析，但镜像反序列化拒绝）。
    let value = parse_result_json(b"{\"protocol\":\"rvbench-runtime/0.1.0-alpha\"}")
        .expect("an object with missing fields still parses as JSON");
    let violation = validate_result(&value, &expectation).expect_err("missing fields");
    assert_violation(violation, "measurement-invalid", "result-parse");

    // NaN（JSON 里写 1e400）两条路径都必须拒绝。
    let text = read_fixture("result.bad.nan.json");
    match parse_result_json(&text) {
        Err(violation) => {
            assert_eq!(violation.failure_kind, "measurement-invalid");
            assert_eq!(violation.check, "result-parse");
        }
        Ok(value) => {
            let violation = validate_result(&value, &expectation).expect_err("nan");
            assert_eq!(violation.failure_kind, "measurement-invalid");
            assert_eq!(violation.check, "samples-finite");
        }
    }
}

#[test]
fn result_parse_line_uses_the_last_non_empty_line() {
    let line = serde_json::to_string(&json_fixture("result.ok.correctness.json")).unwrap();
    let stdout = format!("candidate chatter\n{line}\n\n");
    let value = parse_result_line(&stdout).expect("last line");
    assert_eq!(value["op"], "add");
    let violation = parse_result_line("   \n").expect_err("no line");
    assert_eq!(violation.check, "result-line-missing");
}

// ---------------------------------------------------------------------------
// env
// ---------------------------------------------------------------------------

#[test]
fn env_ok_fixtures_load_and_match_the_frozen_digest_vectors() {
    let cases = [
        ("env.ok.llvm.json", "envfiles/llvm", "llvm"),
        ("env.ok.triton.json", "envfiles/triton", "triton"),
        ("env.ok.sdk.json", "envfiles/sdk", "spine"),
    ];
    for (name, envfiles, runtime) in cases {
        let dir = TempDir::new("env-load");
        let bytes = read_fixture(name);
        std::fs::write(dir.path().join("env.json"), &bytes).expect("write env.json");
        let (value, install, env_id) = load_env(dir.path()).expect(name);
        assert_eq!(value["runtime"], runtime);
        assert_eq!(install.env_json_sha256, env_json_sha256(&bytes));
        assert_eq!(env_id, install.id);
        let manifest = env_manifest_from_value(&value).expect("env manifest");
        let root = conformance_dir().join(envfiles);
        assert_eq!(
            digest_env_files(&root, &manifest.digest_files).expect("digest"),
            manifest.digest,
            "{name}: digest vector 漂移"
        );
        validate_env_digest(&root, &manifest).expect("digest validates");
    }
}

#[test]
fn env_bad_digest_and_symlink_fail_at_documented_checkpoints() {
    // digest 不匹配：root 指向 envfiles/llvm。
    let bad = env_manifest_from_value(&json_fixture("env.bad.digest-mismatch.json"))
        .expect("fixture env.json is structurally valid");
    let violation = validate_env_digest(&conformance_dir().join("envfiles/llvm"), &bad)
        .expect_err("digest must mismatch");
    assert_eq!(violation.check, "env-digest");

    // symlink 逃逸：临时目录里放一个指向 env root 之外的 symlink。
    #[cfg(unix)]
    {
        let outside = TempDir::new("outside");
        std::fs::write(outside.path().join("secret"), b"outside").unwrap();
        let root = TempDir::new("env-symlink");
        std::fs::create_dir_all(root.path().join("bin")).unwrap();
        std::fs::write(root.path().join("bin/gcc"), b"#!/bin/sh\n").unwrap();
        std::fs::create_dir_all(root.path().join("lib")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret"),
            root.path().join("lib/escape-link"),
        )
        .unwrap();
        let mut escaped = env_manifest_from_value(&json_fixture("env.bad.symlink-escape.json"))
            .expect("structurally valid");
        escaped.root = root.path().to_path_buf();
        let violation = validate_env_digest(root.path(), &escaped).expect_err("escape");
        assert_eq!(violation.check, "env-digest-containment");
    }
}

#[test]
fn discover_installs_requires_exactly_one_default_per_runtime() {
    // 两个 runtime 各一个 default：都能发现。
    let root = TempDir::new("envs-root");
    for (dir, fixture) in [("llvm", "env.ok.llvm.json"), ("sdk", "env.ok.sdk.json")] {
        let env_dir = root.path().join(dir);
        std::fs::create_dir_all(&env_dir).unwrap();
        std::fs::write(env_dir.join("env.json"), read_fixture(fixture)).unwrap();
    }
    let installs = discover_installs(root.path()).expect("discover");
    let by_runtime: BTreeMap<&str, &Install> = installs
        .iter()
        .map(|(runtime, install)| (runtime.as_str(), install))
        .collect();
    assert_eq!(by_runtime.len(), 2);
    assert_eq!(by_runtime["llvm"].id, "gcc-15.2.0-bianbu#7df7e9f1");
    assert_eq!(by_runtime["spine"].kind, InstallKind::Sdk);

    // 只有 no-default -> 该 runtime 被跳过（alpha：not-ready，不崩溃；FINAL §5.5）。
    let no_default_root = TempDir::new("envs-nodefault");
    std::fs::create_dir_all(no_default_root.path().join("gcc")).unwrap();
    std::fs::write(
        no_default_root.path().join("gcc/env.json"),
        read_fixture("env.bad.no-default.json"),
    )
    .unwrap();
    assert!(
        discover_installs(no_default_root.path())
            .expect("no default is not a discovery error")
            .is_empty()
    );

    // 同一 runtime 多个 default -> 安装器 bug，仍是发现错误。
    let two_defaults_root = TempDir::new("envs-twodefaults");
    for (dir, name) in [("gcc-a", "gcc-15.2.0-bianbu"), ("gcc-b", "other-env")] {
        let env_dir = two_defaults_root.path().join(dir);
        std::fs::create_dir_all(&env_dir).unwrap();
        let mut env = json_fixture("env.ok.llvm.json");
        env["name"] = serde_json::json!(name);
        env["default"] = serde_json::json!(true);
        std::fs::write(env_dir.join("env.json"), serde_json::to_vec(&env).unwrap()).unwrap();
    }
    let violation = discover_installs(two_defaults_root.path()).expect_err("two defaults");
    assert_eq!(violation.check, "env-default");

    // 目录不存在 = 空映射（alpha：not-ready，不崩溃）。
    let missing = TempDir::new("envs-missing");
    assert!(
        discover_installs(&missing.path().join("does-not-exist"))
            .expect("missing envs_root is not an error")
            .is_empty()
    );
}

// ---------------------------------------------------------------------------
// compile-manifest.json
// ---------------------------------------------------------------------------

fn validated_llvm_program() -> ProgramJson {
    validated_program("program.ok.llvm.json")
}

#[test]
fn manifest_ok_fixtures_validate_and_verify_their_artifacts() {
    let program = validated_llvm_program();
    let manifest_bytes = read_fixture("manifest.ok.llvm.json");
    let manifest = parse_manifest(&manifest_bytes).expect("manifest parses");
    validate_manifest(
        &conformance_dir().join("files"),
        &manifest,
        &read_fixture("files/request.json"),
        &conformance_dir().join("program.ok.llvm.json"),
        &program,
    )
    .expect("manifest.ok.llvm validates");

    // triton 的 manifest 也要过（program/env 是 triton 的镜像）。
    let triton_program = validated_program("program.ok.triton.json");
    let triton_manifest =
        parse_manifest(&read_fixture("manifest.ok.triton.json")).expect("triton manifest parses");
    validate_manifest(
        &conformance_dir().join("files"),
        &triton_manifest,
        &read_fixture("files/request.json"),
        &conformance_dir().join("program.ok.triton.json"),
        &triton_program,
    )
    .expect("manifest.ok.triton validates");
}

#[test]
fn manifest_bad_fixtures_fail_at_documented_checkpoints() {
    let program = validated_llvm_program();
    let files = conformance_dir().join("files");
    let request = read_fixture("files/request.json");
    let program_json = conformance_dir().join("program.ok.llvm.json");
    for (name, check) in [
        ("manifest.bad.profile-clock.json", "profile-clock"),
        ("manifest.bad.total-less-than-sum.json", "profile-total"),
    ] {
        let manifest = parse_manifest(&read_fixture(name)).expect(name);
        let violation = validate_manifest(&files, &manifest, &request, &program_json, &program)
            .expect_err(name);
        assert_violation(violation, "static-check-failed", check);
    }

    // sdk_abi 与 program.json 不一致 -> protocol-mismatch / sdk-abi。
    let sdk_program = validated_program("program.ok.sdk.json");
    let manifest =
        parse_manifest(&read_fixture("manifest.bad.sdk-abi.json")).expect("sdk manifest");
    let violation = validate_manifest(
        &files,
        &manifest,
        &request,
        &conformance_dir().join("program.ok.sdk.json"),
        &sdk_program,
    )
    .expect_err("sdk abi mismatch");
    assert_violation(violation, "protocol-mismatch", "sdk-abi");
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

#[test]
fn provider_failure_json_matches_the_worker_details_shape() {
    let failure = RuntimeFailure::from(ProgramViolation::new(
        "static-check-failed",
        "requested-threads",
        serde_json::json!({"expected": 1, "got": 9}),
    ));
    assert_eq!(failure.kind, FailureKind::StaticCheckFailed);
    assert_eq!(failure.kind.as_str(), "static-check-failed");
    assert_eq!(failure.check(), Some("requested-threads"));
    let json = failure.failure_json();
    assert_eq!(json["kind"], "static-check-failed");
    assert_eq!(json["check"], "requested-threads");
    assert_eq!(json["got"], 9);

    // reject 的 details 形状：{field, value, supported}。
    let reject = RuntimeFailure::reject("op", serde_json::json!("sub"), serde_json::json!(["add"]));
    assert_eq!(reject.kind, FailureKind::Reject);
    assert_eq!(reject.failure_json()["field"], "op");
    assert_eq!(reject.failure_json()["supported"][0], "add");

    // probe/build 可预期失败的分类必须齐全（FINAL §6.5 全 7 类）。
    assert_eq!(FailureKind::ALL.len(), 7);
    assert!(FailureKind::BuildTimeout.retryable());
    assert!(!FailureKind::BuildFailed.retryable());
    let _: &[SourceKind] = &[SourceKind::C];
    let _ = RuntimeDecl {
        dtypes: Vec::new(),
        entry: rvbench_worker_contract::RuntimeDeclEntry {
            abi: "c".into(),
            symbol: "candidate".into(),
        },
        evidence: None,
        id: "llvm".into(),
        isolation: None,
        kinds: None,
        limits: None,
        ops: Vec::new(),
        ready: false,
        source_kinds: vec![SourceKind::C],
        timing_profile: None,
        toolchain: None,
        version: "0.2.0".into(),
    };
}
