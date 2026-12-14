// SPDX-License-Identifier: GPL-3.0-only
//! Many TrueNAS actions run as jobs: the call returns a job ID at once and the work goes on in the
//! background (Jobs.kt). These helpers look at that job through core.get_jobs.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Connection, J, TnError};

/// A TrueNAS job from core.get_jobs.
#[derive(Clone, Debug)]
pub struct JobInfo {
    pub id: i64,
    pub method: String,
    pub description: Option<String>,
    /// WAITING, RUNNING, SUCCESS, FAILED, ABORTED.
    pub state: String,
    pub percent: Option<f64>,
    pub progress_text: Option<String>,
    /// First line of the error (the rest is a traceback).
    pub error: Option<String>,
    pub abortable: bool,
    pub started_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    #[allow(dead_code)]
    pub arguments: Value,
}

impl JobInfo {
    pub fn from(j: &Value) -> Option<JobInfo> {
        let id = j.g("id").i()?;
        let nonblank = |v: &Value| v.s().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        Some(JobInfo {
            id,
            method: j.g("method").st(),
            description: nonblank(j.g("description")),
            state: j.g("state").st(),
            percent: j.at("progress.percent").f(),
            progress_text: nonblank(j.at("progress.description")),
            error: j.g("error").s().and_then(|e| e.lines().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string())),
            abortable: j.g("abortable").b().unwrap_or(false),
            started_ms: j.g("time_started").epoch_ms(),
            finished_ms: j.g("time_finished").epoch_ms(),
            arguments: j.g("arguments").clone(),
        })
    }
    pub fn active(&self) -> bool {
        self.state == "RUNNING" || self.state == "WAITING"
    }
}

async fn find(c: &Connection, id: i64) -> Option<Value> {
    c.call("core.get_jobs", json!([[["id", "=", id]]])).await.ok().and_then(|v| v.arr().first().cloned())
}

/// The job's own error text: the first line of `error`, or the last line of `exception`.
fn error_of(job: &Value) -> TnError {
    let e = job.g("error").s().and_then(|e| e.lines().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string()));
    let e = e.or_else(|| job.g("exception").s().and_then(|x| x.lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string())));
    TnError::Call { errname: job.g("state").s().map(str::to_string), detail: e }
}

/// Waits up to `grace` for the job to fail early (wrong arguments, the pool is busy, …) and returns
/// its error if it does. A job still running after that counts as started.
pub async fn await_start(c: &Connection, result: &Value, grace: Duration) -> Result<(), TnError> {
    let Some(id) = result.i() else { return Ok(()) };
    let until = Instant::now() + grace;
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(700)).await;
        let Some(job) = find(c, id).await else { return Ok(()) };
        match job.g("state").s() {
            Some("SUCCESS") => return Ok(()),
            Some("FAILED") | Some("ABORTED") => return Err(error_of(&job)),
            _ => {}
        }
    }
    Ok(())
}

/// Waits up to `timeout` for the job to finish and returns its result; its error when it fails, and
/// [TnError::Unreachable] when it doesn't finish in time. A result that isn't a job ID is returned as is.
pub async fn await_result(c: &Connection, result: &Value, timeout: Duration) -> Result<Value, TnError> {
    follow(c, result, timeout, |_| {}).await
}

/// Like [await_result], and reports the job's progress to `on_progress` each time it's read, about
/// once a second. A missed reading (a dropped call) is skipped, not fatal.
pub async fn follow(c: &Connection, result: &Value, timeout: Duration, mut on_progress: impl FnMut(JobInfo) + Send) -> Result<Value, TnError> {
    let Some(id) = result.i() else { return Ok(result.clone()) };
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(900)).await;
        let Some(job) = find(c, id).await else { continue };
        if let Some(info) = JobInfo::from(&job) {
            on_progress(info);
        }
        match job.g("state").s() {
            Some("SUCCESS") => return Ok(job.g("result").clone()),
            Some("FAILED") | Some("ABORTED") => return Err(error_of(&job)),
            _ => {}
        }
    }
    Err(TnError::Unreachable("timeout".into()))
}
