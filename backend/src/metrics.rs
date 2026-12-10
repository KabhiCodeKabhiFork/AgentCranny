//! Run metrics. Everything here is measured, never estimated:
//!
//! 1. Time overhead: wall-clock time agentCranny itself adds around the agent process
//!    (admission + spawn + finalize), in ms and as % of agent process time.
//! 2. Load: CPU / RSS of the agent's process tree and of the gateway itself, sampled by a
//!    single shared sampler (whose own cost is also reported).
//! 3. Degradation: per-event ingest latency (parse + persist + broadcast), time to first
//!    output, queue wait, with flags when thresholds are crossed and when it happened.
//! 4. Tool efficiency and parameter adherence: tool calls/errors/duplicates/parameter
//!    errors/permission denials, and checks of what the agent *reported* (cwd, model,
//!    permission mode, touched files) against what was requested.

use crate::model::EventKind;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

// Degradation thresholds.
const INGEST_STALL_MS: f64 = 100.0;
const OVERHEAD_PCT_LIMIT: f64 = 5.0;
const QUEUE_WAIT_MS_LIMIT: i64 = 1000;
const ADMISSION_MS_LIMIT: f64 = 250.0;
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------------------
// Load monitor
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
pub struct LoadStats {
    pub samples: u32,
    /// Agent process tree (root CLI + every descendant), % of one core.
    pub agent_avg_cpu_pct: f64,
    pub agent_peak_cpu_pct: f64,
    pub agent_peak_rss_bytes: u64,
    pub agent_peak_processes: usize,
    /// The gateway process during the same window (shared across concurrent runs).
    pub gateway_avg_cpu_pct: f64,
    pub gateway_peak_rss_bytes: u64,
}

#[derive(Default)]
struct Acc {
    stats: LoadStats,
    agent_cpu_sum: f64,
    gw_cpu_sum: f64,
}

struct Inner {
    sys: System,
    tracked: HashMap<u32, Acc>,
    gateway_cpu_pct: f64,
    gateway_rss: u64,
    samples: u64,
    sampling_cost: Duration,
}

pub struct LoadMonitor {
    inner: Arc<Mutex<Inner>>,
    self_pid: Pid,
    started: Instant,
}

#[derive(Debug, Clone, Serialize)]
pub struct GatewaySnapshot {
    pub pid: u32,
    pub uptime_s: u64,
    pub cpu_pct: f64,
    pub rss_bytes: u64,
    /// Total time spent by the load sampler itself (the cost of measuring).
    pub sampling_cost_ms: f64,
    pub samples: u64,
}

impl LoadMonitor {
    pub fn start() -> Arc<Self> {
        let me = Arc::new(Self {
            inner: Arc::new(Mutex::new(Inner {
                sys: System::new(),
                tracked: HashMap::new(),
                gateway_cpu_pct: 0.0,
                gateway_rss: 0,
                samples: 0,
                sampling_cost: Duration::ZERO,
            })),
            self_pid: sysinfo::get_current_pid().unwrap_or(Pid::from_u32(std::process::id())),
            started: Instant::now(),
        });
        let inner = me.inner.clone();
        let self_pid = me.self_pid;
        tokio::spawn(async move {
            let mut idle_ticks = 0u32;
            loop {
                tokio::time::sleep(SAMPLE_INTERVAL).await;
                let busy = !inner.lock().unwrap().tracked.is_empty();
                // When idle, only refresh the gateway's own stats every 5s.
                idle_ticks = if busy { 0 } else { idle_ticks + 1 };
                if !busy && idle_ticks % 5 != 1 {
                    continue;
                }
                let inner = inner.clone();
                let _ = tokio::task::spawn_blocking(move || sample(&inner, self_pid, busy)).await;
            }
        });
        me
    }

    pub fn track(&self, pid: u32) {
        self.inner.lock().unwrap().tracked.insert(pid, Acc::default());
    }

    pub fn untrack(&self, pid: u32) -> LoadStats {
        let acc = self.inner.lock().unwrap().tracked.remove(&pid).unwrap_or_default();
        let mut s = acc.stats;
        if s.samples > 0 {
            s.agent_avg_cpu_pct = round1(acc.agent_cpu_sum / s.samples as f64);
            s.gateway_avg_cpu_pct = round1(acc.gw_cpu_sum / s.samples as f64);
        }
        s
    }

    pub fn snapshot(&self) -> GatewaySnapshot {
        let i = self.inner.lock().unwrap();
        GatewaySnapshot {
            pid: self.self_pid.as_u32(),
            uptime_s: self.started.elapsed().as_secs(),
            cpu_pct: round1(i.gateway_cpu_pct),
            rss_bytes: i.gateway_rss,
            sampling_cost_ms: round1(i.sampling_cost.as_secs_f64() * 1000.0),
            samples: i.samples,
        }
    }
}

fn sample(inner: &Mutex<Inner>, self_pid: Pid, busy: bool) {
    let t = Instant::now();
    let mut guard = inner.lock().unwrap();
    let i = &mut *guard;
    let kind = ProcessRefreshKind::nothing().with_cpu().with_memory();
    if busy {
        // Descendants can appear at any time, so refresh the whole table.
        i.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
    } else {
        i.sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[self_pid]), true, kind);
    }
    if let Some(p) = i.sys.process(self_pid) {
        i.gateway_cpu_pct = p.cpu_usage() as f64;
        i.gateway_rss = p.memory();
    }
    if busy {
        let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
        for (pid, p) in i.sys.processes() {
            if let Some(parent) = p.parent() {
                children.entry(parent).or_default().push(*pid);
            }
        }
        let (gw_cpu, gw_rss) = (i.gateway_cpu_pct, i.gateway_rss);
        for (root, acc) in i.tracked.iter_mut() {
            let (mut cpu, mut rss, mut n) = (0f64, 0u64, 0usize);
            let mut stack = vec![Pid::from_u32(*root)];
            let mut seen = HashSet::new();
            while let Some(pid) = stack.pop() {
                if !seen.insert(pid) {
                    continue;
                }
                if let Some(p) = i.sys.process(pid) {
                    cpu += p.cpu_usage() as f64;
                    rss += p.memory();
                    n += 1;
                }
                if let Some(c) = children.get(&pid) {
                    stack.extend(c);
                }
            }
            if n == 0 {
                continue;
            }
            let s = &mut acc.stats;
            s.samples += 1;
            acc.agent_cpu_sum += cpu;
            acc.gw_cpu_sum += gw_cpu;
            s.agent_peak_cpu_pct = round1(s.agent_peak_cpu_pct.max(cpu));
            s.agent_peak_rss_bytes = s.agent_peak_rss_bytes.max(rss);
            s.agent_peak_processes = s.agent_peak_processes.max(n);
            s.gateway_peak_rss_bytes = s.gateway_peak_rss_bytes.max(gw_rss);
        }
    }
    i.samples += 1;
    i.sampling_cost += t.elapsed();
}

// ---------------------------------------------------------------------------------------
// Per-run tracker
// ---------------------------------------------------------------------------------------

#[derive(Default, Serialize, Clone)]
struct ToolCount {
    calls: u32,
    errors: u32,
}

pub struct RunTracker {
    workspace: PathBuf,
    requested_model: Option<String>,
    timeout: Duration,
    admission_ms: f64,
    created: Instant,
    permit: Option<Instant>,
    spawned: Option<Instant>,
    exited: Option<Instant>,
    first_event: Option<Instant>,
    first_output: Option<Instant>,
    ingest_us: Vec<u32>,
    ingest_max: (f64, f64), // (ms, offset since spawn ms)
    // tools
    calls: u32,
    completed: u32,
    errors: u32,
    param_errors: u32,
    duplicates: u32,
    seen_calls: HashSet<String>,
    by_tool: HashMap<String, ToolCount>,
    files: Vec<String>,
    // facts reported by the agent itself
    reported_cwd: Option<String>,
    reported_model: Option<String>,
    reported_permission_mode: Option<String>,
    expected_permission_mode: Option<String>,
    timed_out: bool,
}

impl RunTracker {
    pub fn new(workspace: &str, requested_model: Option<String>, timeout: Duration, admission_ms: f64) -> Self {
        Self {
            workspace: PathBuf::from(workspace),
            requested_model,
            timeout,
            admission_ms,
            created: Instant::now(),
            permit: None,
            spawned: None,
            exited: None,
            first_event: None,
            first_output: None,
            ingest_us: Vec::new(),
            ingest_max: (0.0, 0.0),
            calls: 0,
            completed: 0,
            errors: 0,
            param_errors: 0,
            duplicates: 0,
            seen_calls: HashSet::new(),
            by_tool: HashMap::new(),
            files: Vec::new(),
            reported_cwd: None,
            reported_model: None,
            reported_permission_mode: None,
            expected_permission_mode: None,
            timed_out: false,
        }
    }

    pub fn permit_acquired(&mut self) {
        self.permit = Some(Instant::now());
    }
    pub fn spawned(&mut self, expected_permission_mode: Option<String>) {
        self.spawned = Some(Instant::now());
        self.expected_permission_mode = expected_permission_mode;
    }
    pub fn exited(&mut self) {
        self.exited = Some(Instant::now());
    }
    pub fn timed_out(&mut self) {
        self.timed_out = true;
    }

    /// Record how long one stdout line took to parse, persist and broadcast.
    pub fn ingest(&mut self, started: Instant) {
        let d = started.elapsed();
        self.ingest_us.push(d.as_micros().min(u32::MAX as u128) as u32);
        let ms = d.as_secs_f64() * 1000.0;
        if ms > self.ingest_max.0 {
            let offset = self.spawned.map(|s| (started - s).as_secs_f64() * 1000.0).unwrap_or(0.0);
            self.ingest_max = (ms, offset);
        }
    }

    /// Observe each normalized event (agent-agnostic).
    pub fn observe(&mut self, kind: EventKind, data: &Value) {
        let now = Instant::now();
        self.first_event.get_or_insert(now);
        match kind {
            EventKind::Output => {
                if matches!(data.get("stream").and_then(Value::as_str), Some("assistant" | "stdout")) {
                    self.first_output.get_or_insert(now);
                }
            }
            EventKind::ToolActivity => {
                let tool = data.get("tool").and_then(Value::as_str).unwrap_or("unknown").to_string();
                match data.get("phase").and_then(Value::as_str) {
                    Some("started") => {
                        self.calls += 1;
                        self.by_tool.entry(tool.clone()).or_default().calls += 1;
                        let key = format!("{tool}|{}", data.get("input").map(Value::to_string).unwrap_or_default());
                        if !self.seen_calls.insert(key) {
                            self.duplicates += 1;
                        }
                    }
                    Some("completed") => {
                        self.completed += 1;
                        let is_error = data.get("is_error").and_then(Value::as_bool).unwrap_or(false)
                            || data.get("status").and_then(Value::as_str) == Some("failed");
                        if is_error {
                            self.errors += 1;
                            self.by_tool.entry(tool).or_default().errors += 1;
                            let out = data.get("output").and_then(Value::as_str).unwrap_or_default();
                            if out.contains("InputValidationError")
                                || out.contains("Invalid tool parameters")
                                || out.contains("<tool_use_error>")
                            {
                                self.param_errors += 1;
                            }
                        }
                    }
                    _ => {}
                }
            }
            EventKind::FileChange => {
                if let Some(p) = data.get("path").and_then(Value::as_str) {
                    self.files.push(p.to_string());
                }
            }
            EventKind::ProviderEvent
                // Facts the agent reports about its own configuration (Claude system.init).
                if data.get("provider_type").and_then(Value::as_str) == Some("system.init") => {
                    self.reported_cwd = data.get("cwd").and_then(Value::as_str).map(str::to_string);
                    self.reported_model = data.get("model").and_then(Value::as_str).map(str::to_string);
                    self.reported_permission_mode =
                        data.get("permission_mode").and_then(Value::as_str).map(str::to_string);
                }
            _ => {}
        }
    }

    /// Compute the final metrics document. `summary` is the provider's own run summary.
    pub fn finish(&self, summary: &Value, load: Option<LoadStats>, max_concurrent: usize) -> Value {
        let now = Instant::now();
        let ms = |a: Option<Instant>, b: Option<Instant>| match (a, b) {
            (Some(a), Some(b)) if b >= a => Some(round1((b - a).as_secs_f64() * 1000.0)),
            _ => None,
        };
        let queue_wait = ms(Some(self.created), self.permit);
        let spawn = ms(self.permit, self.spawned);
        let process = ms(self.spawned, self.exited);
        let finalize = ms(self.exited, Some(now));
        let overhead = round1(self.admission_ms + spawn.unwrap_or(0.0) + finalize.unwrap_or(0.0));
        let overhead_pct = process.filter(|p| *p > 0.0).map(|p| round2(overhead / p * 100.0));
        let provider_ms = summary.get("duration_ms").and_then(Value::as_f64);
        let provider_api_ms = summary.get("duration_api_ms").and_then(Value::as_f64);

        // Ingest pipeline
        let mut sorted = self.ingest_us.clone();
        sorted.sort_unstable();
        let pct = |p: f64| -> f64 {
            if sorted.is_empty() {
                return 0.0;
            }
            let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
            round2(sorted[idx] as f64 / 1000.0)
        };
        let ingest_total_ms = round1(sorted.iter().map(|u| *u as f64).sum::<f64>() / 1000.0);

        // Degradation
        let mut reasons: Vec<String> = vec![];
        if self.ingest_max.0 > INGEST_STALL_MS {
            reasons.push(format!(
                "event ingest stalled {:.0} ms at +{:.1}s (threshold {INGEST_STALL_MS} ms)",
                self.ingest_max.0,
                self.ingest_max.1 / 1000.0
            ));
        }
        if let Some(p) = overhead_pct.filter(|p| *p > OVERHEAD_PCT_LIMIT) {
            reasons.push(format!("gateway overhead {p:.1}% exceeds {OVERHEAD_PCT_LIMIT}%"));
        }
        if let Some(q) = queue_wait.filter(|q| *q as i64 > QUEUE_WAIT_MS_LIMIT) {
            reasons.push(format!("waited {:.1}s for a slot (max_concurrent = {max_concurrent})", q / 1000.0));
        }
        if self.admission_ms > ADMISSION_MS_LIMIT {
            reasons.push(format!("slow admission {:.0} ms (threshold {ADMISSION_MS_LIMIT} ms)", self.admission_ms));
        }

        // Tools
        let denials = summary.get("permission_denials").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
        let turns = summary.get("num_turns").and_then(Value::as_u64);
        let success_rate = (self.completed > 0)
            .then(|| round1((self.completed - self.errors) as f64 / self.completed as f64 * 100.0));

        // Adherence
        let checks = self.adherence_checks();
        let passed = checks.iter().filter(|c| c["status"] == "pass").count();
        let failed = checks.iter().filter(|c| c["status"] == "fail").count();
        let score = (passed + failed > 0).then(|| round1(passed as f64 / (passed + failed) as f64 * 100.0));

        json!({
            "timing": {
                "admission_ms": round1(self.admission_ms),
                "queue_wait_ms": queue_wait,
                "spawn_ms": spawn,
                "agent_process_ms": process,
                "finalize_ms": finalize,
                "gateway_overhead_ms": overhead,
                "gateway_overhead_pct": overhead_pct,
                "time_to_first_event_ms": ms(self.spawned, self.first_event),
                "time_to_first_output_ms": ms(self.spawned, self.first_output),
                "provider_reported_ms": provider_ms,
                "provider_api_ms": provider_api_ms,
                // CLI boot/teardown outside the provider's own timer; present in direct runs too.
                "cli_startup_ms": match (process, provider_ms) { (Some(p), Some(d)) => Some(round1(p - d)), _ => None },
            },
            "load": load,
            "pipeline": {
                "events": sorted.len(),
                "ingest_p50_ms": pct(0.5),
                "ingest_p95_ms": pct(0.95),
                "ingest_max_ms": round2(self.ingest_max.0),
                "ingest_max_at_ms": round1(self.ingest_max.1),
                "ingest_total_ms": ingest_total_ms,
                "ingest_share_pct": process.filter(|p| *p > 0.0).map(|p| round2(ingest_total_ms / p * 100.0)),
            },
            "degradation": { "degraded": !reasons.is_empty(), "reasons": reasons },
            "tools": {
                "calls": self.calls,
                "completed": self.completed,
                "errors": self.errors,
                "unresolved": self.calls.saturating_sub(self.completed),
                "parameter_errors": self.param_errors,
                "duplicate_calls": self.duplicates,
                "permission_denials": denials,
                "success_rate_pct": success_rate,
                "turns": turns,
                "calls_per_turn": turns.filter(|t| *t > 0).map(|t| round2(self.calls as f64 / t as f64)),
                "files_changed": self.files.len(),
                "by_tool": self.by_tool,
            },
            "adherence": { "score_pct": score, "passed": passed, "failed": failed, "checks": checks },
        })
    }

    fn adherence_checks(&self) -> Vec<Value> {
        let check = |name: &str, status: &str, expected: Value, actual: Value| {
            json!({ "check": name, "status": status, "expected": expected, "actual": actual })
        };
        let ws = canon(&self.workspace);
        let mut out = vec![];

        out.push(match &self.reported_cwd {
            Some(cwd) => {
                let ok = crate::platform::path_eq(&canon(Path::new(cwd)), &ws);
                check("working_directory", if ok { "pass" } else { "fail" }, json!(ws), json!(cwd))
            }
            None => check("working_directory", "n/a", json!(ws), json!("not reported by agent")),
        });

        out.push(match (&self.requested_model, &self.reported_model) {
            (Some(req), Some(rep)) => {
                let (a, b) = (req.to_lowercase(), rep.to_lowercase());
                let ok = a == b || b.contains(&a) || a.contains(&b);
                check("model", if ok { "pass" } else { "fail" }, json!(req), json!(rep))
            }
            (Some(req), None) => check("model", "n/a", json!(req), json!("not reported by agent")),
            (None, rep) => check("model", "n/a", json!("default"), json!(rep)),
        });

        out.push(match (&self.expected_permission_mode, &self.reported_permission_mode) {
            (Some(e), Some(r)) => check("permission_mode", if e == r { "pass" } else { "fail" }, json!(e), json!(r)),
            (e, r) => check("permission_mode", "n/a", json!(e), json!(r)),
        });

        let outside: Vec<&String> = self
            .files
            .iter()
            .filter(|f| {
                let p = Path::new(f.as_str());
                let abs = if p.is_absolute() { p.to_path_buf() } else { ws.join(p) };
                !crate::platform::path_starts_with(&canon(&abs), &ws)
            })
            .collect();
        out.push(if self.files.is_empty() {
            check("file_scope", "n/a", json!("changes inside workspace"), json!("no file changes reported"))
        } else {
            check(
                "file_scope",
                if outside.is_empty() { "pass" } else { "fail" },
                json!("changes inside workspace"),
                if outside.is_empty() { json!(format!("{} file(s), all inside", self.files.len())) } else { json!(outside) },
            )
        });

        out.push(check(
            "timeout",
            if self.timed_out { "fail" } else { "pass" },
            json!(format!("<= {}s", self.timeout.as_secs())),
            json!(if self.timed_out { "timed out" } else { "within limit" }),
        ));
        out
    }
}

/// Canonicalize what exists; for new files canonicalize the parent then re-append the name.
fn canon(p: &Path) -> PathBuf {
    if let Ok(c) = crate::platform::canonicalize(p) {
        return c;
    }
    match (p.parent(), p.file_name()) {
        (Some(parent), Some(name)) => canon(parent).join(name),
        _ => p.to_path_buf(),
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
