//! Worker 侧 runtime provider 合同与文档契约的**独立镜像**。
//!
//! 依赖方向（PLAN v3 §2.4）：`runtime-interface` → `metal-interface` + `worker-contract`。
//! provider 只拿 `CommandHost`（跑命令 + 有界输出）与 `Deadline`（剩余预算），看不到
//! `BoardProfile` / engine，因此可以跨厂家复用。
//!
//! R03（INTERFACES §4.2 / FINAL §5.3/§5.4/§5.5/§5.7）：
//! - `provider`：`RuntimeProvider`（probe/build）+ `Install` + `RuntimeFailure`；
//! - `program`：program.json 的独立镜像与 worker 校验表 + `argv_for` + `replay_script`；
//! - `result`：result 对象（§5.7 全表）校验 + `InvocationKey`；
//! - `env`：env.json 装载 + `discover_installs` + digest 算法；
//! - `manifest`：compile-manifest.json 校验（R04 build 阶段使用）；
//! - `registry`：按 runtime id 选 provider；
//! - `evidence`：artifact / phase / failure phase 小工具。
//!
//! **禁止 import `rvbench-runtime-core`**（INTERFACES §0 用户拍板：worker 自带独立校验，
//! 用 runtime-core/protocol/conformance 的 fixtures 对齐）。

pub mod env;
pub mod evidence;
pub mod manifest;
pub mod program;
pub mod provider;
pub mod registry;
pub mod result;

pub use env::{
    DIGEST_ALGORITHM, ENV_SCHEMA, EnvError, EnvManifest, EnvSource, digest_env_files,
    discover_installs, env_id, env_json_sha256, env_manifest_from_value, env_root_available,
    install_from_env, load_env, parse_env_json, validate_env_digest, validate_env_manifest,
};
pub use evidence::{artifact, failure_phase, phase, sha256_hex, sha256_prefixed, validate_shape};
pub use manifest::{
    ARTIFACT_MAX_BYTES, ARTIFACTS_MAX_TOTAL_BYTES, PROFILE_PHASES, parse_manifest,
    validate_manifest, validate_profile, verify_artifacts,
};
pub use program::{
    ARGV_ORDER, CLOCK_MONOTONIC, ExitContract, FORBIDDEN_ENV_KEYS, InstallMirror,
    MAX_ARGV_PREFIX_ITEM_BYTES, MAX_ARGV_PREFIX_TOTAL_BYTES, MAX_ENTRY_LEN, MAX_ENV_ITEMS,
    MAX_ENV_VALUE_BYTES, MAX_STDERR, MAX_STDOUT, MAX_THREADS, MIN_THREADS, OutputLimits, PROTOCOL,
    ProgramJson, ProgramViolation, RESERVED_ENV_PREFIX, RESULT_SCHEMA, ResultContract, RuntimeRef,
    WorkerProgramContext, argv_for, canonical_or_lexical, contains, is_entry_ident, is_env_key,
    is_lower_hex, is_runtime_id, is_safe_relative_path, is_sha256_hex, is_sha256_prefixed,
    is_version_triplet, normalize_lexical, parse_program_json, parse_program_json_bytes,
    replay_script, same_path, shape_csv, validate_argv_prefix, validate_backend,
    validate_program_env, validate_program_json,
};
pub use provider::{
    Build, FailureKind, Install, InstallKind, Probe, RuntimeFailure, RuntimeProvider,
};
pub use registry::Registry;
pub use result::{
    InvocationKey, ValidatedResult, parse_result_json, parse_result_line, validate_result,
};
