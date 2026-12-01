//! W30 控制面测试：token 解析 / 401-403 文案 / claim 回执持久化 / cluster_tick 顺序。
//!
//! 用本地 axum server 冒充 manager（不连任何真实服务），FakeMetal + fake provider 装配。

mod support;

use std::time::Duration;

use rvbench_worker_contract::{
    Assignment, JobKind, JobState, WorkerSubmission, digest, id, seconds,
};
use rvbench_worker_engine::Control;

use support::{FakeManager, Scratch, assignment_for, build_worker, sample_request};

fn control(executor: std::sync::Arc<rvbench_worker_engine::Executor>, manager: String) -> Control {
    Control::new(
        reqwest::Client::new(),
        executor,
        manager,
        Some("rvbw_test".into()),
        Duration::from_secs(1),
        true,
    )
}

#[tokio::test]
async fn recover_claim_persists_the_interrupted_handoff() {
    let data = Scratch::new("recover");
    // First boot: durably keep a claim receipt (process dies between claim and admission).
    let receipt = {
        let worker = build_worker(&data);
        let receipt = worker.executor().claim_receipt().await.unwrap();
        assert_eq!(
            receipt.instance_id,
            worker.executor().identity().instance_id
        );
        receipt
    };

    // Second boot: the old-instance receipt must be replayed once, never executed.
    let worker = build_worker(&data);
    let executor = worker.executor();
    let pending = executor
        .pending_claim()
        .await
        .unwrap()
        .expect("old-instance receipt survives the restart");
    assert_eq!(pending.request_id, receipt.request_id);

    let request = sample_request(JobKind::Func);
    let assignment = Assignment {
        assignment_id: id(),
        attempt_id: id(),
        expires_at: seconds() + 30.0,
        instance_id: pending.instance_id.clone(),
        job_id: id(),
        lease_id: id(),
        manager_epoch: id(),
        request: request.clone(),
        request_sha256: digest(&request),
        worker_id: pending.worker_id.clone(),
    };
    let manager = FakeManager::new(vec![assignment.clone()]);
    let base = manager.serve().await;
    let control = control(executor.clone(), base);

    control.recover_claim().await.unwrap();
    let record = executor.record(&assignment.job_id).await.unwrap();
    assert_eq!(record.state, JobState::Failed);
    assert!(
        record
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("restarted after claim")
    );
    assert_eq!(record.instance_id, pending.instance_id);
    assert!(record.started_at.is_none());
    let events = executor.outbox_events().await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].event_id,
        format!("{}:terminal", assignment.attempt_id)
    );
    assert!(executor.pending_claim().await.unwrap().is_none());

    // Replaying again finds no receipt: no duplicate job and no duplicate event.
    control.recover_claim().await.unwrap();
    assert_eq!(executor.outbox_events().await.unwrap().len(), 1);
    assert_eq!(executor.records().await.unwrap().len(), 1);
}

#[tokio::test]
async fn cluster_tick_acknowledges_flushes_then_claims() {
    let data = Scratch::new("tick");
    let worker = build_worker(&data);
    let executor = worker.executor();

    // One terminal managed job (ready for the outbox) and one queued managed job
    // (which needs an ack and blocks the pull claim).
    let mut invalid = sample_request(JobKind::Performance);
    invalid.op = "conv2d".into();
    invalid.shape = vec![128];
    let invalid_assignment = assignment_for(&executor, &invalid);
    let invalid_job = invalid_assignment.job_id.clone();
    executor
        .admit_claimed(WorkerSubmission {
            request: invalid.clone(),
            assignment: Some(invalid_assignment),
        })
        .await
        .unwrap();
    let request = sample_request(JobKind::Correctness);
    let assignment = assignment_for(&executor, &request);
    let queued_job = assignment.job_id.clone();
    executor
        .admit(WorkerSubmission {
            request,
            assignment: Some(assignment),
        })
        .await
        .unwrap();
    assert_eq!(executor.outbox_events().await.unwrap().len(), 1);

    let manager = FakeManager::new(Vec::new());
    let base = manager.serve().await;
    control(executor.clone(), base)
        .cluster_tick()
        .await
        .unwrap();

    let calls = manager.calls();
    assert_eq!(
        calls.first().map(String::as_str),
        Some("/cluster/workers/register"),
        "register is always first: {calls:?}"
    );
    let ack = calls
        .iter()
        .position(|call| call.ends_with("/ack"))
        .expect("the queued assignment is acknowledged");
    let flush = calls
        .iter()
        .position(|call| call.ends_with("/events"))
        .expect("the terminal event is flushed");
    assert!(ack < flush, "ack/renew before outbox flush: {calls:?}");
    assert!(
        !calls.iter().any(|call| call.ends_with("/claim")),
        "an active managed job blocks the pull claim: {calls:?}"
    );
    assert_eq!(manager.terminal_events(), 1);
    assert!(executor.outbox_events().await.unwrap().is_empty());
    assert_eq!(
        executor.record(&invalid_job).await.unwrap().state,
        JobState::Failed
    );
    assert_eq!(
        executor.record(&queued_job).await.unwrap().state,
        JobState::Queued
    );
}

#[tokio::test]
async fn cluster_tick_pull_claim_admits_an_assignment_and_reports_it() {
    let data = Scratch::new("pull");
    let worker = build_worker(&data);
    let executor = worker.executor();
    let request = sample_request(JobKind::Correctness);
    let assignment = assignment_for(&executor, &request);
    let job_id = assignment.job_id.clone();
    let attempt_id = assignment.attempt_id.clone();
    let manager = FakeManager::new(vec![assignment]);
    let base = manager.serve().await;
    let control = control(executor.clone(), base);

    // First tick claims the assignment and executes it through the real loop.
    let execution = support::start_execution(&executor);
    control.cluster_tick().await.unwrap();
    executor.acknowledge(&job_id).await.unwrap();
    let done = support::wait_terminal(&executor, &job_id).await;
    assert_eq!(done.state, JobState::Done);

    // Second tick flushes the terminal event; the empty claim then becomes 204.
    control.cluster_tick().await.unwrap();
    assert_eq!(manager.terminal_events(), 1);
    assert!(executor.outbox_events().await.unwrap().is_empty());
    assert!(executor.pending_claim().await.unwrap().is_none());
    assert!(executor.active_jobs().await.unwrap().is_empty());
    assert!(
        manager
            .calls()
            .iter()
            .filter(|call| call.ends_with("/claim"))
            .count()
            >= 2
    );
    assert_eq!(
        executor
            .record(&job_id)
            .await
            .unwrap()
            .attempt_id
            .as_deref(),
        Some(attempt_id.as_str())
    );
    execution.abort();
}
