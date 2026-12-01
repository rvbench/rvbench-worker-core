//! Evidence helpers: artifact digests, phase results, evaluation JSON.
//!
//! A provider writes files under `Prepared.dir` and reports them as
//! [`Artifact`]s; the digest here is the only place that turns a file into an
//! auditable claim, so every runtime gets the same format.
//!
//! `validate_shape` is the rank contract from the op schema. It moved into
//! `worker-contract::validate_request` (rank checks are shared by every stack);
//! it stays here while the last provider-side call sites are migrated.

use anyhow::Result;
use rvbench_worker_contract::{Artifact, JobRequest, PhaseResult, PhaseStatus};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;

/// Rank constraints from the op contract, kept for providers still migrating to
/// `worker-contract::validate_request` (which now enforces the same rules).
pub fn validate_shape(request: &JobRequest) -> Result<()> {
    match request.op.as_str() {
        "mm" | "mv" => anyhow::ensure!(request.shape.len() == 2, "mm/mv require rank 2"),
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
        sha256: format!("{:x}", Sha256::digest(&data)),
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

/// Every runtime prints one JSON object on its last stdout line.
pub fn evaluation(dir: &Path, out: &str) -> Result<PhaseResult> {
    let details: Value = serde_json::from_str(out.lines().last().unwrap_or(""))?;
    std::fs::write(
        dir.join("evaluation.json"),
        serde_json::to_vec_pretty(&details)?,
    )?;
    let mut result = phase(details.clone(), vec![artifact(dir, "evaluation.json")?])?;
    if details["correct"].as_bool() == Some(false) {
        result.status = PhaseStatus::Failed;
    }
    Ok(result)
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
    fn evaluation_reads_the_last_stdout_line_and_writes_evidence() {
        let scratch = Scratch::new("evaluation");
        let out = "chatter on stderr is not parsed\n{\"correct\":true,\"samples_ms\":[1.0,2.0]}\n";
        let result = evaluation(scratch.path(), out).unwrap();
        assert_eq!(result.status, PhaseStatus::Passed);
        assert_eq!(result.details.additional_properties["correct"], true);
        assert_eq!(result.artifacts.len(), 1);
        assert_eq!(result.artifacts[0].path, "evaluation.json");
        assert!(scratch.path().join("evaluation.json").is_file());

        let failed = evaluation(scratch.path(), "{\"correct\":false}").unwrap();
        assert_eq!(failed.status, PhaseStatus::Failed);
        assert!(evaluation(scratch.path(), "not json").is_err());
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
        assert!(validate_shape(&request("mm", vec![17])).is_err());
        assert!(validate_shape(&request("mv", vec![17])).is_err());
        assert!(validate_shape(&request("conv2d", vec![1, 2, 4, 4])).is_ok());
        assert!(validate_shape(&request("conv2d", vec![1, 2, 4])).is_err());
    }
}
