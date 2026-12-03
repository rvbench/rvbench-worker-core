//! W30 执行面测试：直接提交 → done、assignment → 终态事件、重启恢复、取消规则、
//! 幂等与队列上限（PLAN v3 §5.7 / §6.3 / 红线 10）。
//!
//! 全部使用 FakeMetal + 测试内 fake provider，不出现任何厂家名（红线 3）。

mod support;

use rvbench_runtime_interface::RuntimeFailure;
use rvbench_worker_contract::{JobKind, JobState, PhaseStatus, WorkerSubmission};
use serde_json::{Value, json};

use support::{
    BOARD_ID, FakeProvider, Scratch, WORKER_ID, assignment_for, build_worker,
    build_worker_provider, build_worker_with, job_dir, run_direct_job, sample_request,
    start_execution, test_config, wait_terminal,
};

#[tokio::test]
async fn direct_submission_runs_to_done_with_evidence() {
    let data = Scratch::new("direct");
    let worker = build_worker(&data);
    let executor = worker.executor();

    let request = sample_request(JobKind::Performance);
    let accepted = executor
        .admit(WorkerSubmission {
            request: request.clone(),
            assignment: None,
        })
        .await
        .expect("valid direct submission is admitted");
    assert_eq!(accepted.state, JobState::Queued);
    assert_eq!(accepted.worker_id, WORKER_ID);
    assert_eq!(accepted.board_id, BOARD_ID);
    assert_eq!(accepted.instance_id, executor.identity().instance_id);
    assert_eq!(
        executor.registration().await.unwrap().direct_active,
        1,
        "/capabilities sees the queued direct job"
    );
    let execution = start_execution(&executor);

    let done = wait_terminal(&executor, &accepted.job_id).await;
    assert_eq!(done.state, JobState::Done);
    let evaluation = done.evaluation.as_ref().expect("performance job evaluates");
    assert_eq!(
        evaluation.details.additional_properties["correct"],
        json!(true)
    );
    assert!(
        evaluation.hardware.is_some(),
        "performance job attaches hardware"
    );
    let compilation = done.compilation.as_ref().expect("prepare ran");
    assert!(
        compilation
            .details
            .additional_properties
            .contains_key("environment"),
        "compilation carries the catalogue environment"
    );
    let timings = done.phase_timings_seconds.expect("phase timings recorded");
    assert!(timings.compiler.is_some());
    assert!(timings.evaluator.is_some());
    assert!(done.finished_at.is_some());
    assert_eq!(done.logs, "", "no stderr evidence from the fake provider");
    execution.abort();
}

#[tokio::test]
async fn managed_assignment_writes_the_terminal_event() {
    let data = Scratch::new("managed");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let request = sample_request(JobKind::Correctness);
    let assignment = assignment_for(&executor, &request);
    let attempt_id = assignment.attempt_id.clone();
    let assignment_id = assignment.assignment_id.clone();

    let queued = executor
        .admit(WorkerSubmission {
            request: request.clone(),
            assignment: Some(assignment),
        })
        .await
        .expect("manager assignment is admitted");
    assert_eq!(queued.state, JobState::Queued);
    assert_eq!(
        queued.assignment_id.as_deref(),
        Some(assignment_id.as_str())
    );
    assert!(
        executor.outbox_events().await.unwrap().is_empty(),
        "a queued assignment has no terminal event yet"
    );

    let execution = start_execution(&executor);
    executor.acknowledge(&queued.job_id).await.unwrap();
    let done = wait_terminal(&executor, &queued.job_id).await;
    assert_eq!(done.state, JobState::Done);

    let events = executor.outbox_events().await.unwrap();
    assert_eq!(events.len(), 1, "exactly one terminal event per attempt");
    assert_eq!(events[0].event_id, format!("{attempt_id}:terminal"));
    assert_eq!(events[0].event_seq, 1);
    assert_eq!(events[0].assignment.attempt_id, attempt_id);
    assert_eq!(events[0].record.state, JobState::Done);
    execution.abort();
}

#[tokio::test]
async fn restart_marks_interrupted_jobs_failed_and_keeps_the_outbox() {
    let data = Scratch::new("restart");
    // First boot: leave one direct and one managed job queued, then "crash".
    // 显式 drop：data_dir 的独占锁跟着 Worker 句柄释放（测试内重启语义）。
    let (direct_id, managed_id, attempt_id) = {
        let worker = build_worker_with(test_config(&data)).expect("first boot assembles");
        let executor = worker.executor();
        let direct = executor
            .admit(WorkerSubmission {
                request: sample_request(JobKind::Func),
                assignment: None,
            })
            .await
            .unwrap();
        let request = sample_request(JobKind::Correctness);
        let assignment = assignment_for(&executor, &request);
        let managed = executor
            .admit(WorkerSubmission {
                request,
                assignment: Some(assignment),
            })
            .await
            .unwrap();
        let ids = (
            direct.job_id,
            managed.job_id,
            managed.attempt_id.expect("assignment carries an attempt"),
        );
        drop(executor);
        drop(worker);
        ids
    };

    // Second boot: no silent re-execution; every non-terminal job becomes Failed.
    let worker = build_worker_with(test_config(&data)).expect("second boot assembles");
    let executor = worker.executor();
    executor.restore_after_restart().await.unwrap();

    let direct = executor.record(&direct_id).await.unwrap();
    assert_eq!(direct.state, JobState::Failed);
    assert!(
        direct
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("restarted")
    );
    assert!(direct.started_at.is_none(), "the job never started");
    let managed = executor.record(&managed_id).await.unwrap();
    assert_eq!(managed.state, JobState::Failed);

    let events = executor.outbox_events().await.unwrap();
    assert_eq!(
        events.len(),
        1,
        "only the managed job has a manager-facing terminal report"
    );
    assert_eq!(events[0].event_id, format!("{attempt_id}:terminal"));

    // Idempotent: a second recovery does not duplicate events or revive jobs.
    executor.restore_after_restart().await.unwrap();
    assert_eq!(executor.outbox_events().await.unwrap().len(), 1);
    assert!(executor.active_jobs().await.unwrap().is_empty());
}

#[tokio::test]
async fn cancel_only_allows_queued_direct_jobs() {
    let data = Scratch::new("cancel");
    let worker = build_worker(&data);
    let executor = worker.executor();

    let queued = executor
        .admit(WorkerSubmission {
            request: sample_request(JobKind::Func),
            assignment: None,
        })
        .await
        .unwrap();
    let canceled = executor.cancel(&queued.job_id).await.unwrap();
    assert_eq!(canceled.state, JobState::Canceled);
    assert!(canceled.finished_at.is_some());

    // Managed work is owned by the manager lease, not the local cancel endpoint.
    let request = sample_request(JobKind::Func);
    let assignment = assignment_for(&executor, &request);
    let managed = executor
        .admit(WorkerSubmission {
            request,
            assignment: Some(assignment),
        })
        .await
        .unwrap();
    assert_eq!(
        executor
            .cancel(&managed.job_id)
            .await
            .unwrap_err()
            .0
            .as_u16(),
        409
    );
    assert_eq!(
        executor.cancel("missing-job").await.unwrap_err().0.as_u16(),
        404
    );

    // A finished direct job cannot be canceled either.
    let execution = start_execution(&executor);
    let done_job = executor
        .admit(WorkerSubmission {
            request: sample_request(JobKind::Func),
            assignment: None,
        })
        .await
        .unwrap();
    let done = wait_terminal(&executor, &done_job.job_id).await;
    assert_eq!(done.state, JobState::Done);
    assert_eq!(
        executor.cancel(&done.job_id).await.unwrap_err().0.as_u16(),
        409
    );
    execution.abort();
}

#[tokio::test]
async fn client_request_id_is_idempotent_and_digest_checked() {
    let data = Scratch::new("idempotent");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let mut request = sample_request(JobKind::Func);
    request.client_request_id = Some("same-key".into());

    let first = executor
        .admit(WorkerSubmission {
            request: request.clone(),
            assignment: None,
        })
        .await
        .unwrap();
    let second = executor
        .admit(WorkerSubmission {
            request: request.clone(),
            assignment: None,
        })
        .await
        .unwrap();
    assert_eq!(second.job_id, first.job_id);
    assert_eq!(executor.records().await.unwrap().len(), 1);

    // Same idempotency key + different payload is a client bug, not a second job.
    request.seed += 1;
    let conflict = executor
        .admit(WorkerSubmission {
            request,
            assignment: None,
        })
        .await
        .unwrap_err();
    assert_eq!(conflict.0.as_u16(), 409);
    assert!(conflict.1.contains("client_request_id"));
    assert_eq!(executor.records().await.unwrap().len(), 1);
}

#[tokio::test]
async fn direct_queue_limit_and_accept_direct_are_enforced() {
    let data = Scratch::new("queue");
    let mut config = test_config(&data);
    config
        .flags
        .entries
        .insert("executor.max_direct_queue".into(), json!(1));
    let worker = build_worker_with(config).unwrap();
    let executor = worker.executor();

    executor
        .admit(WorkerSubmission {
            request: sample_request(JobKind::Func),
            assignment: None,
        })
        .await
        .unwrap();
    let mut second = sample_request(JobKind::Func);
    second.seed += 1;
    let full = executor
        .admit(WorkerSubmission {
            request: second,
            assignment: None,
        })
        .await
        .unwrap_err();
    assert_eq!(full.0.as_u16(), 429);
    assert!(full.1.contains("queue full"));

    // A direct queue limit is not a manager capacity decision: an assignment still
    // lands (and would be refused only by the "worker occupied" rule).
    let occupied = {
        let request = sample_request(JobKind::Func);
        let assignment = assignment_for(&executor, &request);
        executor
            .admit(WorkerSubmission {
                request,
                assignment: Some(assignment),
            })
            .await
            .unwrap()
    };
    assert_eq!(occupied.state, JobState::Queued);

    // accept_direct=false rejects direct submissions but keeps the push/pull path.
    let offline_data = Scratch::new("queue-offline");
    let mut offline = test_config(&offline_data);
    offline
        .flags
        .entries
        .insert("executor.accept_direct".into(), json!(false));
    let worker = build_worker_with(offline).unwrap();
    let executor = worker.executor();
    let disabled = executor
        .admit(WorkerSubmission {
            request: sample_request(JobKind::Func),
            assignment: None,
        })
        .await
        .unwrap_err();
    assert_eq!(disabled.0.as_u16(), 503);
    assert!(disabled.1.contains("accept_direct"));
    let request = sample_request(JobKind::Func);
    let assignment = assignment_for(&executor, &request);
    let managed = executor
        .admit(WorkerSubmission {
            request,
            assignment: Some(assignment),
        })
        .await
        .unwrap();
    assert_eq!(managed.state, JobState::Queued);
}

#[tokio::test]
async fn invalid_claimed_job_is_terminal_and_reported() {
    let data = Scratch::new("invalid-claimed");
    let worker = build_worker(&data);
    let executor = worker.executor();

    let mut invalid = sample_request(JobKind::Performance);
    invalid.op = "conv2d".into();
    invalid.shape = vec![128]; // rank 4 required

    // The same invalid request stays a client error for direct submission.
    let direct = executor
        .admit(WorkerSubmission {
            request: invalid.clone(),
            assignment: None,
        })
        .await
        .unwrap_err();
    assert_eq!(direct.0.as_u16(), 400);

    let assignment = assignment_for(&executor, &invalid);
    let attempt_id = assignment.attempt_id.clone();
    let rejected = executor
        .admit_claimed(WorkerSubmission {
            request: invalid.clone(),
            assignment: Some(assignment.clone()),
        })
        .await
        .expect("a claimed grant must reach a durable terminal state");
    assert_eq!(rejected.state, JobState::Failed);
    assert!(rejected.started_at.is_none());
    assert!(
        rejected
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("NCHW")
    );
    let events = executor.outbox_events().await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_id, format!("{attempt_id}:terminal"));

    // Redelivery reports the same persisted attempt instead of executing it twice.
    let first_job = rejected.job_id.clone();
    let replay = executor
        .admit_claimed(WorkerSubmission {
            request: invalid,
            assignment: Some(assignment),
        })
        .await
        .unwrap();
    assert_eq!(replay.job_id, first_job);
    assert_eq!(executor.outbox_events().await.unwrap().len(), 1);
    assert_eq!(executor.records().await.unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// R04 失败映射 / evaluation.json evidence（FINAL §7.2 / §6.5 / §5.7）
// ---------------------------------------------------------------------------

fn read_json(path: &std::path::Path) -> Value {
    let bytes =
        std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

#[tokio::test]
async fn func_job_writes_smoke_and_evaluation_json() {
    let data = Scratch::new("func-evidence");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let record = run_direct_job(&executor, sample_request(JobKind::Func)).await;
    assert_eq!(record.state, JobState::Done);

    let evaluation = record
        .evaluation
        .as_ref()
        .expect("func job has an evaluation phase");
    assert_eq!(evaluation.status, PhaseStatus::Passed);
    assert_eq!(evaluation.details.additional_properties["smoke"], true);

    let dir = job_dir(&data, &record.job_id);
    assert_eq!(
        read_json(&dir.join("evaluation.json")),
        json!({"smoke": true})
    );
    assert!(dir.join("smoke.json").is_file());
    assert!(dir.join("replay.sh").is_file());
    let replay = std::fs::read_to_string(dir.join("replay.sh")).expect("replay.sh");
    assert!(replay.contains("RVBENCH_THREADS=1"), "{replay}");
    assert!(replay.contains("RVBENCH_BACKEND='k3'"), "{replay}");
}

#[tokio::test]
async fn performance_evaluation_json_carries_the_flat_manager_fields() {
    let data = Scratch::new("perf-evaluation");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let request = sample_request(JobKind::Performance);
    let repetitions = request.repetitions;
    let record = run_direct_job(&executor, request).await;
    assert_eq!(record.state, JobState::Done);

    let evaluation = read_json(&job_dir(&data, &record.job_id).join("evaluation.json"));
    // manager 依赖顶层 runtime / runtime_version / status 分桶（FINAL §5.7）。
    assert_eq!(evaluation["runtime"], "fake-runtime");
    assert_eq!(evaluation["runtime_version"], "0.1.0");
    assert_eq!(evaluation["status"], "stable");
    assert_eq!(evaluation["kind"], "performance");
    assert_eq!(evaluation["compilation_excluded"], true);
    assert_eq!(
        evaluation["samples_ms"].as_array().map(Vec::len),
        Some(repetitions as usize)
    );
    assert!(evaluation["hardware"].is_object(), "{evaluation}");
    assert!(evaluation["environment"].is_object(), "{evaluation}");
}

#[tokio::test]
async fn measure_failure_fails_evaluation_and_keeps_compilation_passed() {
    let data = Scratch::new("measure-fail");
    let provider = FakeProvider {
        fail_measure: true,
        ..FakeProvider::new()
    };
    let worker = build_worker_provider(&data, Box::new(provider));
    let executor = worker.executor();
    let record = run_direct_job(&executor, sample_request(JobKind::Performance)).await;
    assert_eq!(record.state, JobState::Failed);

    let compilation = record.compilation.as_ref().expect("compilation phase");
    assert_eq!(compilation.status, PhaseStatus::Passed);
    let evaluation = record.evaluation.as_ref().expect("evaluation phase");
    assert_eq!(evaluation.status, PhaseStatus::Failed);
    assert_eq!(
        evaluation.details.additional_properties["failure"]["kind"],
        "run-failed"
    );
    assert!(
        !evaluation
            .details
            .additional_properties
            .contains_key("samples_ms"),
        "a failed measure must not keep partial samples"
    );
    assert!(
        evaluation.hardware.is_none(),
        "perf must not run after a failed measure"
    );

    let written = read_json(&job_dir(&data, &record.job_id).join("evaluation.json"));
    assert_eq!(written["failure"]["kind"], "run-failed");
}

#[tokio::test]
async fn wrong_result_echo_is_a_measurement_invalid_run_failure() {
    let data = Scratch::new("measure-invalid");
    let provider = FakeProvider {
        wrong_echo: true,
        ..FakeProvider::new()
    };
    let worker = build_worker_provider(&data, Box::new(provider));
    let executor = worker.executor();
    let record = run_direct_job(&executor, sample_request(JobKind::Performance)).await;
    assert_eq!(record.state, JobState::Failed);
    assert_eq!(
        record.compilation.as_ref().expect("compilation").status,
        PhaseStatus::Passed
    );
    let failure = &record
        .evaluation
        .as_ref()
        .expect("evaluation")
        .details
        .additional_properties["failure"];
    assert_eq!(failure["kind"], "measurement-invalid");
    assert_eq!(failure["validator_kind"], "measurement-invalid");
    assert_eq!(failure["check"], "echo-kind");
}

#[tokio::test]
async fn result_protocol_mismatch_is_still_a_run_stage_measurement_invalid() {
    let data = Scratch::new("measure-protocol");
    let provider = FakeProvider {
        wrong_protocol_result: true,
        ..FakeProvider::new()
    };
    let worker = build_worker_provider(&data, Box::new(provider));
    let executor = worker.executor();
    let record = run_direct_job(&executor, sample_request(JobKind::Performance)).await;
    assert_eq!(record.state, JobState::Failed);
    let evaluation = record.evaluation.as_ref().expect("evaluation");
    assert_eq!(evaluation.status, PhaseStatus::Failed);
    let failure = &evaluation.details.additional_properties["failure"];
    // FINAL §5.7：result 校验失败一律 measurement-invalid；细分 check 保留供审计。
    assert_eq!(failure["kind"], "measurement-invalid");
    assert_eq!(failure["validator_kind"], "protocol-mismatch");
    assert_eq!(failure["check"], "protocol");
    assert_eq!(
        record.compilation.as_ref().expect("compilation").status,
        PhaseStatus::Passed
    );
}

#[tokio::test]
async fn build_failure_fails_compilation_and_skips_evaluation() {
    let data = Scratch::new("build-fail");
    let provider = FakeProvider::new().with_build_failure(RuntimeFailure::build_failed(
        "compile",
        json!({"argv": ["cc", "candidate.c"], "stderr_tail": "boom"}),
    ));
    let worker = build_worker_provider(&data, Box::new(provider));
    let executor = worker.executor();
    let record = run_direct_job(&executor, sample_request(JobKind::Performance)).await;
    assert_eq!(record.state, JobState::Failed);

    let compilation = record.compilation.as_ref().expect("compilation phase");
    assert_eq!(compilation.status, PhaseStatus::Failed);
    assert_eq!(
        compilation.details.additional_properties["failure"]["kind"],
        "build-failed"
    );
    assert_eq!(
        compilation.details.additional_properties["failure"]["check"],
        "compile"
    );
    assert!(
        record.evaluation.is_none(),
        "build failure must not evaluate"
    );
    assert!(
        !job_dir(&data, &record.job_id)
            .join("evaluation.json")
            .exists()
    );
    assert!(
        record
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("build failed"),
        "{}",
        record.error.unwrap_or_default()
    );
}

#[tokio::test]
async fn build_timeout_maps_to_the_timeout_state() {
    let data = Scratch::new("build-timeout");
    let provider =
        FakeProvider::new().with_build_failure(RuntimeFailure::timeout("compile", 300_000));
    let worker = build_worker_provider(&data, Box::new(provider));
    let executor = worker.executor();
    let record = run_direct_job(&executor, sample_request(JobKind::Performance)).await;
    assert_eq!(record.state, JobState::Timeout);
    let compilation = record.compilation.as_ref().expect("compilation phase");
    assert_eq!(
        compilation.details.additional_properties["failure"]["kind"],
        "build-timeout"
    );
}
