//! 控制面：只做经理侧 I/O，不碰 `Store`。
//!
//! 从旧 worker 的 `lib.rs`（`cluster_tick` / `recover_claim` / `cluster_loop`）、
//! `claim.rs`（首次认领）与 `token.rs`（凭据解析）迁入。所有持久化写回都通过
//! [`Executor`] 的方法完成，Control 自己不开事务。
//!
//! 红线 3：不出现厂家名。
//! 红线 11：只用安全 Rust（PLAN §11）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rvbench_worker_contract::{
    Ack, ApiError, Assignment, DeliveryMode, WorkerRegistration, WorkerSubmission, digest, seconds,
    validate,
};
use serde_json::{Value, json};

use crate::executor::Executor;

/// manager 凭据的默认落盘位置（HOME 下的 `.config/rvbench/worker-token`）。
pub fn token_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".config").join("rvbench").join("worker-token")
}

/// 凭据优先级（PLAN §5.4）：`RVBENCH_WORKER_TOKEN` → token 文件 → `EngineConfig.manager_token`。
pub fn resolve_token(config_token: Option<&str>) -> Option<String> {
    resolve_token_at(config_token, &token_path())
}

/// 同 [`resolve_token`]，但把 token 文件路径显式传入（测试与自定义部署用）。
pub fn resolve_token_at(config_token: Option<&str>, path: &Path) -> Option<String> {
    let env = std::env::var("RVBENCH_WORKER_TOKEN").ok();
    let file = std::fs::read_to_string(path).ok();
    token_priority(env.as_deref(), file.as_deref(), config_token)
}

/// 纯函数形式的分层解析：空白值等于没有这一层。
pub fn token_priority(
    env: Option<&str>,
    file: Option<&str>,
    config: Option<&str>,
) -> Option<String> {
    [env, file, config]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|token| !token.is_empty())
        .map(str::to_string)
}

/// 原子写 token（临时文件 + 0600 + rename）；认领成功后调用。
pub fn store_token(token: &str) -> Result<()> {
    store_token_at(&token_path(), token)
}

/// 同 [`store_token`]，路径显式传入。
pub fn store_token_at(path: &Path, token: &str) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
        .with_context(|| format!("store worker token to {}", path.display()))?;
    Ok(())
}

/// manager 调用失败时给人看的提示：401 = token 无效；403 = token 绑定了别的 worker_id。
pub fn auth_hint(error: &reqwest::Error) -> anyhow::Error {
    match error.status() {
        Some(reqwest::StatusCode::UNAUTHORIZED) => anyhow!(
            "manager 拒绝凭据（401）：token 无效或已被撤销；请轮换后更新 RVBENCH_WORKER_TOKEN / worker-token 文件"
        ),
        Some(reqwest::StatusCode::FORBIDDEN) => anyhow!(
            "manager 拒绝注册（403）：worker_id 与 token 绑定的 id 不一致；检查配置中的 worker_id"
        ),
        _ => anyhow!(error.to_string()),
    }
}

fn api_error(error: ApiError) -> anyhow::Error {
    anyhow!(error.1)
}

/// 控制面。一个 worker 最多一个；`manager: null` 时不构造（独立运行，红线 10）。
pub struct Control {
    client: reqwest::Client,
    manager: String,
    /// 已解析的凭据；首次认领成功后才被填上。
    token: RwLock<Option<String>>,
    executor: Arc<Executor>,
    poll_interval: Duration,
    allow_claim: bool,
}

impl Control {
    pub fn new(
        client: reqwest::Client,
        executor: Arc<Executor>,
        manager: impl Into<String>,
        token: Option<String>,
        poll_interval: Duration,
        allow_claim: bool,
    ) -> Self {
        Self {
            client,
            manager: manager.into(),
            token: RwLock::new(token),
            executor,
            poll_interval,
            allow_claim,
        }
    }

    pub fn manager(&self) -> &str {
        &self.manager
    }

    pub fn poll_interval(&self) -> Duration {
        self.poll_interval
    }

    pub fn has_token(&self) -> bool {
        self.token
            .read()
            .map(|token| token.is_some())
            .unwrap_or(true)
    }

    fn current_token(&self) -> Option<String> {
        self.token.read().ok().and_then(|token| token.clone())
    }

    /// 没有任何凭据时走首次认领（旧 `claim.rs`）：人工在浏览器确认后拿 token 落盘。
    ///
    /// 装配期已经确认过「无 token 且 `allow_claim=false`」是启动错误，所以这里只处理
    /// 允许认领的分支。
    pub async fn ensure_token(&self) -> Result<()> {
        if self.has_token() {
            return Ok(());
        }
        if !self.allow_claim {
            bail!(
                "manager 需要凭据：设置环境变量 RVBENCH_WORKER_TOKEN、把 token 写入 {}，或在配置中填 manager_token / allow_claim",
                token_path().display()
            );
        }
        let info = self.executor.registration().await.map_err(api_error)?;
        let outcome = first_claim(&self.client, &self.manager, &info).await?;
        store_token(&outcome.token)?;
        if let Ok(mut token) = self.token.write() {
            *token = Some(outcome.token.clone());
        }
        println!(
            "token 已写入 {}（0600），后续启动自动使用",
            token_path().display()
        );
        Ok(())
    }

    /// 一次完整的控制拍：**严格顺序** register → recover_claim → ack/renew →
    /// flush outbox →（pull 且无活跃作业时）claim。
    ///
    /// 任何一步网络失败都让本次 tick 返回 `Err`（由 [`Control::cluster_loop`] 记日志后
    /// 重试下一拍）；进程不因 manager 不可用而退出。
    pub async fn cluster_tick(&self) -> Result<()> {
        self.register().await?;
        self.recover_claim().await?;
        let active = self.ack_or_renew().await?;
        self.flush_outbox().await?;
        if self.executor.identity().delivery == DeliveryMode::Pull && active.is_empty() {
            self.claim().await?;
        }
        Ok(())
    }

    /// 周期循环：错误只记日志，绝不 panic / 退出。
    pub async fn cluster_loop(self: Arc<Self>) {
        loop {
            if let Err(error) = self.cluster_tick().await {
                eprintln!("cluster: {error:#}");
            }
            tokio::time::sleep(self.poll_interval).await;
        }
    }

    fn manager_post(&self, url: String, body: impl serde::Serialize) -> reqwest::RequestBuilder {
        let mut request = self.client.post(url);
        if let Some(token) = self.current_token() {
            request = request.bearer_auth(token);
        }
        request.json(&body)
    }

    async fn register(&self) -> Result<()> {
        let info = self.executor.registration().await.map_err(api_error)?;
        self.manager_post(format!("{}/cluster/workers/register", self.manager), &info)
            .send()
            .await?
            .error_for_status()
            .map_err(|error| auth_hint(&error))?;
        Ok(())
    }

    /// 重启后重放上一 instance 留下的 claim 回执。
    ///
    /// 注册已经替换掉旧 instance，所以这次重放不可能再给旧 instance 派活：
    /// manager 对缺失回执返回 409/404，都按"没有 assignment"处理。
    pub async fn recover_claim(&self) -> Result<()> {
        let Some(claim) = self.executor.pending_claim().await.map_err(api_error)? else {
            return Ok(());
        };
        let response = self
            .manager_post(
                format!("{}/cluster/assignments/claim", self.manager),
                &claim,
            )
            .send()
            .await?;
        let status = response.status();
        let assignment = if status == reqwest::StatusCode::NO_CONTENT
            || status == reqwest::StatusCode::CONFLICT
            || status == reqwest::StatusCode::NOT_FOUND
        {
            None
        } else {
            Some(response.error_for_status()?.json::<Assignment>().await?)
        };
        if let Some(assignment) = &assignment {
            validate("Assignment", &serde_json::to_value(assignment)?)?;
            anyhow::ensure!(
                assignment.worker_id == claim.worker_id
                    && assignment.instance_id == claim.instance_id
                    && assignment.request_sha256 == digest(&assignment.request),
                "recovered claim identity mismatch"
            );
        }
        self.executor
            .apply_recovered_claim(assignment)
            .await
            .map_err(api_error)?;
        Ok(())
    }

    /// ack 未确认的 assignment、renew 已确认的 lease；返回本次拍开始时的活跃作业。
    async fn ack_or_renew(&self) -> Result<Vec<crate::executor::LocalJob>> {
        let active = self.executor.active_jobs().await.map_err(api_error)?;
        for job in &active {
            let Some(assignment) = &job.assignment else {
                continue;
            };
            let ack = Ack {
                worker_id: assignment.worker_id.clone(),
                instance_id: assignment.instance_id.clone(),
                lease_id: assignment.lease_id.clone(),
                worker_job_id: job.record.job_id.clone(),
            };
            let endpoint = if job.acknowledged {
                format!(
                    "{}/cluster/leases/{}/renew",
                    self.manager, assignment.lease_id
                )
            } else {
                format!(
                    "{}/cluster/assignments/{}/ack",
                    self.manager, assignment.assignment_id
                )
            };
            let status = self.manager_post(endpoint, &ack).send().await?.status();
            if !status.is_success() {
                eprintln!(
                    "cluster: {} for job {} returned HTTP {status}",
                    if job.acknowledged { "renew" } else { "ack" },
                    job.record.job_id
                );
            } else if !job.acknowledged {
                self.executor
                    .acknowledge(&job.record.job_id)
                    .await
                    .map_err(api_error)?;
            }
        }
        Ok(active)
    }

    /// 上报 outbox；成功一条就删一条（终态已先落盘，重复上报是幂等的）。
    async fn flush_outbox(&self) -> Result<()> {
        for event in self.executor.outbox_events().await.map_err(api_error)? {
            let response = self
                .manager_post(
                    format!(
                        "{}/cluster/assignments/{}/events",
                        self.manager, event.assignment.assignment_id
                    ),
                    &event,
                )
                .send()
                .await?;
            let status = response.status();
            if status.is_success() {
                self.executor
                    .drop_event(&event.event_id)
                    .await
                    .map_err(api_error)?;
            } else {
                eprintln!(
                    "cluster: outbox event {} rejected by manager: HTTP {status}",
                    event.event_id
                );
            }
        }
        Ok(())
    }

    /// pull 模式取一个 assignment；回执保留到本地 admission 成功（失败时重放同一回执）。
    async fn claim(&self) -> Result<()> {
        let claim = self.executor.claim_receipt().await.map_err(api_error)?;
        let response = self
            .manager_post(
                format!("{}/cluster/assignments/claim", self.manager),
                &claim,
            )
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NO_CONTENT {
            self.executor.clear_claim().await.map_err(api_error)?;
            return Ok(());
        }
        let assignment: Assignment = response.error_for_status()?.json().await?;
        // 过期回执必须清掉：Manager 对同一 request_id 缓存了 assignment 快照，
        // 快照里的 expires_at 是首次派发时写的。回执不清就会一直重放同一份死快照，
        // worker 永远进不去、Manager 那个 grant 也永远不回收——整个槽位卡死。
        // 清掉后下一拍用新 request_id，Manager 会回收旧 grant 并重新派发。
        if assignment.expires_at < seconds() {
            self.executor.clear_claim().await.map_err(api_error)?;
            return Ok(());
        }
        // 网络 / admission 失败都保留回执，下一次 tick 重试同一份。
        self.executor
            .admit_claimed(WorkerSubmission {
                request: assignment.request.clone(),
                assignment: Some(assignment),
            })
            .await
            .map_err(api_error)?;
        Ok(())
    }
}

struct ClaimOutcome {
    token: String,
}

/// 首次认领：无 token 的 worker 向 manager 要一个短码，人在浏览器确认后 worker 取回 token。
async fn first_claim(
    client: &reqwest::Client,
    manager: &str,
    info: &WorkerRegistration,
) -> Result<ClaimOutcome> {
    let begin: Value = client
        .post(format!("{manager}/cluster/workers/claim"))
        .json(&json!({
            "worker_id": info.worker_id,
            "board_id": info.board_id,
            "backend": info.backend,
            "kinds": info.kinds,
            "environment": info.environment,
        }))
        .send()
        .await?
        .error_for_status()
        .context("claim request rejected")?
        .json()
        .await?;
    let code = begin["code"]
        .as_str()
        .context("claim response missing code")?
        .to_string();
    let device = begin["device_code"]
        .as_str()
        .context("claim response missing device_code")?
        .to_string();
    let url = begin["verification_url"]
        .as_str()
        .unwrap_or("/claim")
        .to_string();
    let mut interval = begin["interval"].as_u64().unwrap_or(5).max(1);
    println!(
        "== worker 认领 ==\n打开 {url} 并输入短码：{code}\n（10 分钟内在浏览器中确认；本进程会等待确认。）"
    );
    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        let response = client
            .get(format!("{manager}/cluster/workers/claim/{device}"))
            .send()
            .await?;
        match response.status().as_u16() {
            202 => continue, // pending
            200 => {
                let value: Value = response.json().await?;
                let token = value["token"]
                    .as_str()
                    .filter(|token| token.starts_with("rvbw_"))
                    .context("approved claim returned no token")?
                    .to_string();
                return Ok(ClaimOutcome { token });
            }
            410 => {
                let value: Value = response.json().await.unwrap_or(json!({}));
                match value["status"].as_str() {
                    Some("denied") => bail!("认领被拒绝；如需重试请重启本服务"),
                    _ => bail!("认领已过期；请重启本服务重新发起"),
                }
            }
            429 => {
                interval = (interval + 5).min(30);
                println!("轮询过快，放慢到 {interval}s");
                continue;
            }
            status => bail!("claim 轮询异常 HTTP {status}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_priority_is_env_then_file_then_config() {
        assert_eq!(
            token_priority(Some("rvbw_env"), Some("rvbw_file"), Some("rvbw_cfg")).as_deref(),
            Some("rvbw_env")
        );
        assert_eq!(
            token_priority(None, Some("rvbw_file"), Some("rvbw_cfg")).as_deref(),
            Some("rvbw_file")
        );
        assert_eq!(
            token_priority(None, None, Some("  rvbw_cfg ")).as_deref(),
            Some("rvbw_cfg")
        );
        // Blank layers are absent, not an empty credential.
        assert_eq!(
            token_priority(Some("   "), None, Some("rvbw_cfg")).as_deref(),
            Some("rvbw_cfg")
        );
        assert_eq!(token_priority(Some(""), Some(" "), Some("")), None);
        assert_eq!(token_priority(None, None, None), None);
    }

    #[tokio::test]
    async fn auth_hint_names_401_and_403() {
        use axum::{Router, http::StatusCode, routing::post};
        let app = Router::new()
            .route("/unauthorized", post(|| async { StatusCode::UNAUTHORIZED }))
            .route("/forbidden", post(|| async { StatusCode::FORBIDDEN }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        let client = reqwest::Client::new();
        for (path, needle) in [("/unauthorized", "401"), ("/forbidden", "403")] {
            let error = client
                .post(format!("{base}{path}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap_err();
            let message = auth_hint(&error).to_string();
            assert!(message.contains(needle), "{message}");
        }
        server.abort();
    }
}
