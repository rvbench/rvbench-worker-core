//! Evidence helpers: artifact digests, phase results, failure phases.
//!
//! A provider writes files under the build workspace and reports them as
//! [@@Artifact@@]s; the digest here is the only place that turns a file into an
//! auditable claim, so every runtime gets the same format.
//!
//! R03：`evaluation()` 删除（写 evaluation.json 归 engine，INTERFACES §4.2）；
//! `validate_shape` 保留（旧 provider 的 rank 约束；wire 的 `validate_request`
//! 仍是唯一准入来源）。

use anyhow::Result;
use rvbench_worker_contract::{Artifact, JobRequest, PhaseResult, PhaseStatus};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

/// 任意字节的 sha256（64 位小写 hex，不带 `sha256:` 前缀）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// 任意字节的 sha256（带 `sha256:` 前缀；env.json / install.digest 用）。
pub fn sha256_prefixed(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

/// Rank constraints from the op contract, kept for providers still migrating to
/// `worker-contract::validate_request` (which now enforces the same rules).
pub fn validate_shape(request: &JobRequest) -> Result<()> {
    match request.op.as_str() {
        // T12 / D-T20（契约 1.5.0）：mm 允许 rank 2 [M,K] 与 rank 3 [M,K,N]；mv 仍 rank 2。
        "mm" => anyhow::ensure!(
            matches!(request.shape.len(), 2 | 3),
            "mm requires rank 2 [M,K] or rank 3 [M,K,N]"
        ),
        "mv" => anyhow::ensure!(request.shape.len() == 2, "mv requires rank 2"),
        "conv2d" => anyhow::ensure!(request.shape.len() == 4, "conv2d requires NCHW"),
        _ => {}
    }
    Ok(())
}

/// A file in `dir` as an `Artifact` (path + sha256 + size).
pub fn artifact(dir: &Path, name: &str) -> Result<Artifact> {
    let data = std::fs::read(dir.join(name))?;
    Ok(Artifact {
        path: name.into(),
        sha256: sha256_hex(&data),
        size_bytes: data.len() as i64,
    })
}

/// A passed phase from free-form details + artifacts.
pub fn phase(details: Value, artifacts: Vec<Artifact>) -> Result<PhaseResult> {
    Ok(PhaseResult {
        status: PhaseStatus::Passed,
        details: serde_json::from_value(details)?,
        artifacts,
        hardware: None,
    })
}

/// A failed phase: `details.failure` 是必填证据（FINAL §7.2 / §6.5）。
///
/// `failure` 直接是 runtime 的 `RuntimeFailure.failure_json()` 或 worker 的
/// `RunFailure` 形状；本函数只做"放进去"，不重新分类。
pub fn failure_phase(failure: Value, artifacts: Vec<Artifact>) -> Result<PhaseResult> {
    let details = serde_json::json!({"failure": failure});
    Ok(PhaseResult {
        status: PhaseStatus::Failed,
        details: serde_json::from_value(details)?,
        artifacts,
        hardware: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Scratch directory that cleans itself up (std-only: this crate has no
    /// `tempfile` dependency).
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "rvbench-runtime-interface-{}-{}-{label}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create scratch dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn artifact_hashes_the_file_contents() {
        let scratch = Scratch::new("artifact");
        std::fs::write(scratch.path().join("candidate.c"), b"abc").unwrap();
        let file = artifact(scratch.path(), "candidate.c").unwrap();
        assert_eq!(file.path, "candidate.c");
        assert_eq!(file.size_bytes, 3);
        assert_eq!(
            file.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha256_hex(b"abc"), file.sha256);
        assert_eq!(sha256_prefixed(b"abc"), format!("sha256:{}", file.sha256));
        assert!(artifact(scratch.path(), "missing.c").is_err());
    }

    #[test]
    fn phase_defaults_to_passed_and_keeps_details() {
        let phase = phase(
            serde_json::json!({"correct": true, "samples_ms": [1.0]}),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(phase.status, PhaseStatus::Passed);
        assert_eq!(phase.details.additional_properties["correct"], true);
        assert!(phase.hardware.is_none());
    }

    #[test]
    fn failure_phase_carries_details_failure_and_fails() {
        let failure = serde_json::json!({
            "kind": "build-failed",
            "check": "compile",
            "argv": ["gcc"],
        });
        let phase = failure_phase(failure.clone(), Vec::new()).unwrap();
        assert_eq!(phase.status, PhaseStatus::Failed);
        assert_eq!(phase.details.additional_properties["failure"], failure);
        assert!(phase.hardware.is_none());
    }

    #[test]
    fn validate_shape_enforces_the_rank_contract() {
        let request = |op: &str, shape: Vec<i64>| {
            let mut request: JobRequest =
                serde_json::from_str(rvbench_worker_contract::EXAMPLE_JOB)
                    .expect("example job parses");
            request.op = op.to_string();
            request.shape = shape;
            request
        };
        assert!(validate_shape(&request("add", vec![2, 17])).is_ok());
        assert!(validate_shape(&request("mm", vec![2, 17])).is_ok());
        // T12 / D-T20：mm rank 3 [M,K,N] 现在合法。
        assert!(validate_shape(&request("mm", vec![15, 160, 1024])).is_ok());
        assert!(validate_shape(&request("mm", vec![17])).is_err());
        assert!(validate_shape(&request("mm", vec![2, 3, 4, 5])).is_err());
        assert!(validate_shape(&request("mv", vec![17])).is_err());
        assert!(validate_shape(&request("mv", vec![2, 3, 4])).is_err());
        assert!(validate_shape(&request("conv2d", vec![1, 2, 4, 4])).is_ok());
        assert!(validate_shape(&request("conv2d", vec![1, 2, 4])).is_err());
    }
}
