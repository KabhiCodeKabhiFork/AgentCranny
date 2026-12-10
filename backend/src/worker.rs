//! Execution layer.
//!
//! The API talks to a `dyn Worker`. Today that is `LocalWorker`, which runs agent CLIs as
//! child processes on this machine. A future `RemoteWorker` can forward jobs over an
//! authenticated outbound connection from a Mac to a Linux server without API changes:
//! it only needs to emit the same events through the `Hub`.

use crate::agents::{AgentRegistry, Invocation, OutputParser, Parsed, RunSpec};
use crate::hub::{truncate_str, Hub};
use crate::metrics::{LoadMonitor, RunTracker};
use crate::model::{EventKind, RequestRecord, RequestStatus};
use crate::store::Finish;
use crate::usage::UsageGuard;
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

pub struct Job {
    pub record: RequestRecord,
    pub timeout: Duration,
    /// Next event sequence number (the API already wrote `request.created`).
    pub next_seq: i64,
    /// Time the API spent validating/persisting before handing the job over.
    pub admission_ms: f64,
    pub system_prompt: Option<String>,
    pub output_schema: Option<Value>,
    pub resume_session: Option<String>,
    /// Stop the run once more than this many tokens were processed.
    pub token_budget: Option<u64>,
    pub effort: Option<String>,
}

#[async_trait]
pub trait Worker: Send + Sync {
    async fn submit(&self, job: Job);
    /// Returns false when the request is not known to this worker.
    async fn cancel(&self, request_id: &str) -> bool;
    fn running(&self) -> usize;
    /// Cancel everything and wait (bounded) for processes to exit.
    async fn shutdown(&self);
}

pub struct LocalWorker {
    registry: Arc<AgentRegistry>,
    hub: Arc<Hub>,
    semaphore: Arc<Semaphore>,
    max_concurrent: usize,
    active: Arc<Mutex<HashMap<String, CancellationToken>>>,
    load: Arc<LoadMonitor>,
    shutting_down: Arc<AtomicBool>,
    usage: Arc<UsageGuard>,
}

impl LocalWorker {
    pub fn new(
        registry: Arc<AgentRegistry>,
        hub: Arc<Hub>,
        max_concurrent: usize,
        load: Arc<LoadMonitor>,
        usage: Arc<UsageGuard>,
    ) -> Arc<Self> {
        Arc::new(Self {
            registry,
            hub,
            load,
            usage,
            shutting_down: Arc::new(AtomicBool::new(false)),
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            max_concurrent,
            active: Arc::new(Mutex::new(HashMap::new())),
        })
    }
}

#[async_trait]
impl Worker for LocalWorker {
    async fn submit(&self, job: Job) {
        let token = CancellationToken::new();
        self.active.lock().await.insert(job.record.id.clone(), token.clone());
        let ctx = RunCtx {
            hub: self.hub.clone(),
            registry: self.registry.clone(),
            semaphore: self.semaphore.clone(),
            active: self.active.clone(),
            load: self.load.clone(),
            max_concurrent: self.max_concurrent,
            shutting_down: self.shutting_down.clone(),
            usage: self.usage.clone(),
        };
        tokio::spawn(async move { ctx.run(job, token).await });
    }

    async fn cancel(&self, request_id: &str) -> bool {
        match self.active.lock().await.get(request_id) {
            Some(t) => {
                t.cancel();
                true
            }
            None => false,
        }
    }

    fn running(&self) -> usize {
        self.max_concurrent - self.semaphore.available_permits()
    }

    async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        for t in self.active.lock().await.values() {
            t.cancel();
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.active.lock().await.is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

struct RunCtx {
    hub: Arc<Hub>,
    registry: Arc<AgentRegistry>,
    semaphore: Arc<Semaphore>,
    active: Arc<Mutex<HashMap<String, CancellationToken>>>,
    load: Arc<LoadMonitor>,
    max_concurrent: usize,
    shutting_down: Arc<AtomicBool>,
    usage: Arc<UsageGuard>,
}

/// Per-run event emitter that owns the sequence counter.
struct Emitter {
    hub: Arc<Hub>,
    id: String,
    seq: i64,
}

impl Emitter {
    async fn emit(&mut self, kind: EventKind, data: Value, raw: Option<Value>) {
        self.hub.emit(&self.id, self.seq, kind, data, raw).await;
        self.seq += 1;
    }
}

enum End {
    Exited(std::process::ExitStatus),
    Cancelled,
    Timeout,
    Budget(u64, u64),
    WaitError(String),
}

impl RunCtx {
    async fn run(self, job: Job, token: CancellationToken) {
        let id = job.record.id.clone();
        let mut em = Emitter { hub: self.hub.clone(), id: id.clone(), seq: job.next_seq };
        let mut tr = RunTracker::new(&job.record.workspace, job.record.model.clone(), job.timeout, job.admission_ms);

        // Wait for a machine slot (queued until one of `max_concurrent` frees up).
        let permit = tokio::select! {
            p = self.semaphore.clone().acquire_owned() => p.ok(),
            _ = token.cancelled() => None,
        };
        match permit {
            Some(_permit) => {
                tr.permit_acquired();
                self.execute(&job, &token, &mut em, &mut tr).await;
            }
            None => {
                em.emit(EventKind::RequestCancelled, json!({ "while": "queued" }), None).await;
                let m = tr.finish(&Value::Null, None, self.max_concurrent);
                let f = self.done(RequestStatus::Cancelled, None, Some(self.cancel_reason("Cancelled before start")), None, None, m);
                self.finish(&id, f).await;
            }
        }
        self.active.lock().await.remove(&id);
    }

    async fn execute(&self, job: &Job, token: &CancellationToken, em: &mut Emitter, tr: &mut RunTracker) {
        let r = &job.record;
        let Some(runner) = self.registry.get(&r.agent) else {
            self.fail(em, tr, None, format!("Unknown agent '{}'", r.agent), None).await;
            return;
        };
        let spec = RunSpec {
            prompt: r.prompt.clone(),
            workspace: PathBuf::from(&r.workspace),
            model: r.model.clone(),
            profile: r.profile.clone(),
            system_prompt: job.system_prompt.clone(),
            output_schema: job.output_schema.clone(),
            resume_session: job.resume_session.clone(),
            effort: job.effort.clone(),
        };
        let inv = match runner.build_invocation(&spec) {
            Ok(i) => i,
            Err(e) => {
                self.registry.invalidate(&r.agent).await;
                self.fail(em, tr, None, e.to_string(), None).await;
                return;
            }
        };

        let started = Instant::now();
        let mut child = match spawn(&inv) {
            Ok(c) => c,
            Err(e) => {
                self.registry.invalidate(&r.agent).await;
                self.fail(em, tr, None, format!("Failed to start {}: {e}", inv.program.display()), None).await;
                return;
            }
        };
        let pid = child.id();
        // Owns the agent's process tree (process group / job object) until the run is over.
        let tree = crate::platform::attach(&child);
        tr.spawned(inv.expected_permission_mode.clone());
        if let Some(p) = pid {
            self.load.track(p);
        }
        if let Err(e) = self.hub.store().mark_running(&r.id, Utc::now()).await {
            tracing::error!(error = %e, "mark_running failed");
        }
        self.hub.publish_request(&r.id).await;
        em.emit(
            EventKind::AgentStarted,
            json!({
                "agent": r.agent,
                "pid": pid,
                "program": inv.program.display().to_string(),
                "args": inv.args,   // the prompt is sent on stdin and is not part of argv
                "cwd": inv.cwd.display().to_string(),
                "timeout_seconds": job.timeout.as_secs(),
            }),
            None,
        )
        .await;
        tracing::info!(request_id = %r.id, agent = %r.agent, ?pid, "agent started");

        // Deliver the prompt on stdin from a separate task so a large prompt can't deadlock
        // against a child that writes before reading.
        if let Some(mut stdin) = child.stdin.take() {
            let prompt = inv.stdin.clone();
            tokio::spawn(async move {
                let _ = stdin.write_all(prompt.as_bytes()).await;
                let _ = stdin.shutdown().await;
            });
        }

        let mut parser: Box<dyn OutputParser> = runner.new_parser();
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
        let (etx, mut erx) = mpsc::channel::<String>(256);
        let stderr = child.stderr.take().expect("piped stderr");
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                if etx.send(l).await.is_err() {
                    break;
                }
            }
        });

        let mut stderr_tail: VecDeque<String> = VecDeque::new();
        let mut tokens_seen: u64 = 0;
        let mut rate_limited = false;
        let (mut out_done, mut err_done) = (false, false);
        let deadline = tokio::time::sleep(job.timeout);
        tokio::pin!(deadline);

        let end = loop {
            if out_done && err_done {
                break tokio::select! {
                    s = child.wait() => match s { Ok(s) => End::Exited(s), Err(e) => End::WaitError(e.to_string()) },
                    _ = token.cancelled() => End::Cancelled,
                    _ = &mut deadline => End::Timeout,
                };
            }
            tokio::select! {
                biased;
                _ = token.cancelled() => break End::Cancelled,
                _ = &mut deadline => break End::Timeout,
                line = stdout.next_line(), if !out_done => match line {
                    Ok(Some(l)) if l.trim().is_empty() => {}
                    Ok(Some(l)) => {
                        let t = Instant::now();
                        for item in parser.on_line(&l) {
                            match item {
                                Parsed::SessionId(sid) => {
                                    let _ = self.hub.store().set_session_id(&r.id, &sid).await;
                                    self.hub.publish_request(&r.id).await;
                                }
                                Parsed::Event { kind, data, raw } => {
                                    tr.observe(kind, &data);
                                    em.emit(kind, data, raw).await;
                                }
                                Parsed::Usage(n) => tokens_seen = n,
                                Parsed::RateLimit { status, resets_at, window } => {
                                    rate_limited |= status == "rejected";
                                    self.usage.observe_limit(&r.agent, &status, resets_at, window);
                                }
                            }
                        }
                        tr.ingest(t);
                        if let Some(b) = job.token_budget.filter(|b| tokens_seen > *b) {
                            break End::Budget(tokens_seen, b);
                        }
                    }
                    Ok(None) | Err(_) => out_done = true,
                },
                line = erx.recv(), if !err_done => match line {
                    Some(l) if l.trim().is_empty() => {}
                    Some(l) => {
                        let t = Instant::now();
                        if stderr_tail.len() == 20 { stderr_tail.pop_front(); }
                        stderr_tail.push_back(l.clone());
                        let data = json!({ "stream": "stderr", "text": l });
                        tr.observe(EventKind::Output, &data);
                        em.emit(EventKind::Output, data, None).await;
                        tr.ingest(t);
                    }
                    None => err_done = true,
                },
            }
        };

        let exit = match &end {
            End::Exited(s) => Some(s),
            _ => {
                crate::platform::terminate(&mut child, &tree).await;
                None
            }
        };
        tr.exited();
        let load = pid.map(|p| self.load.untrack(p));
        let exit_code = exit.and_then(|s| s.code());
        let duration_ms = started.elapsed().as_millis() as i64;
        let outcome = parser.finish();
        let max = self.max_concurrent;
        let tokens = outcome.tokens.or((tokens_seen > 0).then_some(tokens_seen as i64));
        let usage = json!({
            "profile": r.profile,
            "tokens": tokens,
            "token_budget": job.token_budget,
            "budget_exceeded": matches!(end, End::Budget(..)),
            "cost_usd_reported": outcome.summary.get("total_cost_usd"),
            "usage": outcome.summary.get("usage"),
        });
        let metrics = |tr: &RunTracker, load| with(tr.finish(&outcome.summary, load, max), "usage", usage.clone());

        match end {
            End::Cancelled => {
                em.emit(EventKind::RequestCancelled, json!({ "while": "running", "duration_ms": duration_ms }), None).await;
                let mut f = self.done(RequestStatus::Cancelled, None, Some(self.cancel_reason("Cancelled by client")), outcome.result_text.clone(), Some(duration_ms), metrics(tr, load));
                f.tokens = tokens;
                self.finish(&r.id, f).await;
            }
            End::Timeout => {
                tr.timed_out();
                let msg = format!("Timed out after {}s", job.timeout.as_secs());
                self.fail_with(em, None, msg, Some(duration_ms), metrics(tr, load), tokens).await;
            }
            End::Budget(used, budget) => {
                let msg = format!("Token budget exceeded: processed {used} tokens, max_tokens is {budget}. The agent was stopped.");
                self.fail_with(em, None, msg, Some(duration_ms), metrics(tr, load), tokens).await;
            }
            End::WaitError(e) => {
                self.fail_with(em, None, format!("Failed waiting for process: {e}"), Some(duration_ms), metrics(tr, load), tokens).await
            }
            End::Exited(status) => {
                let success = status.success() && !outcome.is_error;
                if success {
                    em.emit(
                        EventKind::AgentCompleted,
                        json!({
                            "exit_code": exit_code,
                            "duration_ms": duration_ms,
                            "result": outcome.result_text,
                            "structured_output": outcome.structured,
                            "tokens": tokens,
                            "summary": outcome.summary,
                        }),
                        None,
                    )
                    .await;
                    let mut f = self.done(RequestStatus::Completed, exit_code, None, outcome.result_text.clone(), Some(duration_ms), metrics(tr, load));
                    f.structured_output = outcome.structured.clone();
                    f.tokens = tokens;
                    self.finish(&r.id, f).await;
                } else {
                    let error = outcome
                        .error
                        .clone()
                        .or_else(|| (!stderr_tail.is_empty()).then(|| stderr_tail.iter().cloned().collect::<Vec<_>>().join("\n")))
                        .unwrap_or_else(|| crate::platform::describe_exit(status));
                    let error = truncate_str(&error, 8000);
                    if !rate_limited && is_rate_limit_error(&error) {
                        self.usage.mark_rate_limited(&r.agent, "run failed with a usage/rate limit error");
                    }
                    em.emit(
                        EventKind::AgentFailed,
                        json!({
                            "exit_code": exit_code,
                            "duration_ms": duration_ms,
                            "error": error,
                            "summary": outcome.summary,
                        }),
                        None,
                    )
                    .await;
                    // A failed run may indicate an expired login; force a fresh probe next time.
                    self.registry.invalidate(&r.agent).await;
                    let mut f = self.done(RequestStatus::Failed, exit_code, Some(error), outcome.result_text.clone(), Some(duration_ms), metrics(tr, load));
                    f.tokens = tokens;
                    self.finish(&r.id, f).await;
                }
            }
        }
        tracing::info!(request_id = %r.id, ?exit_code, duration_ms, "agent finished");
    }

    fn cancel_reason(&self, client: &str) -> String {
        if self.shutting_down.load(Ordering::SeqCst) {
            "Cancelled: agentCranny was shutting down".into()
        } else {
            client.into()
        }
    }

    async fn fail(&self, em: &mut Emitter, tr: &RunTracker, exit_code: Option<i32>, error: String, duration_ms: Option<i64>) {
        let m = tr.finish(&Value::Null, None, self.max_concurrent);
        self.fail_with(em, exit_code, error, duration_ms, m, None).await
    }

    async fn fail_with(
        &self,
        em: &mut Emitter,
        exit_code: Option<i32>,
        error: String,
        duration_ms: Option<i64>,
        metrics: Value,
        tokens: Option<i64>,
    ) {
        em.emit(
            EventKind::AgentFailed,
            json!({ "exit_code": exit_code, "error": error, "duration_ms": duration_ms, "tokens": tokens }),
            None,
        )
        .await;
        let mut f = self.done(RequestStatus::Failed, exit_code, Some(error), None, duration_ms, metrics);
        f.tokens = tokens;
        self.finish(&em.id, f).await;
    }

    fn done(
        &self,
        status: RequestStatus,
        exit_code: Option<i32>,
        error: Option<String>,
        result: Option<String>,
        duration_ms: Option<i64>,
        metrics: Value,
    ) -> Finish {
        Finish {
            status,
            exit_code,
            error,
            result,
            finished_at: Utc::now(),
            duration_ms,
            metrics: Some(metrics),
            structured_output: None,
            tokens: None,
        }
    }

    async fn finish(&self, id: &str, f: Finish) {
        if let Err(e) = self.hub.store().finish_request(id, &f).await {
            tracing::error!(request_id = id, error = %e, "finish_request failed");
        }
        self.hub.publish_request(id).await;
        self.active.lock().await.remove(id);
    }
}

fn with(mut m: Value, key: &str, v: Value) -> Value {
    if let Some(o) = m.as_object_mut() {
        o.insert(key.into(), v);
    }
    m
}

/// True when a failed run's error text says the provider rate limited us. Used when the CLI
/// exits with an error instead of (or in addition to) emitting a structured rate-limit event.
fn is_rate_limit_error(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    // Phrases only: bare status codes also appear in unrelated output.
    const LIMIT: &[&str] = &["usage limit", "rate limit", "rate_limit", "exceeded your current quota", "too many requests", "limit reached"];
    LIMIT.iter().any(|k| t.contains(k))
}

fn spawn(inv: &Invocation) -> std::io::Result<tokio::process::Child> {
    let mut cmd = tokio::process::Command::new(&inv.program);
    cmd.args(&inv.args)
        .current_dir(&inv.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::platform::configure(&mut cmd);
    for k in &inv.env_remove {
        cmd.env_remove(k);
    }
    cmd.spawn()
}
