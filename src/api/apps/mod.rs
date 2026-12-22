// SPDX-License-Identifier: GPL-3.0-only
//! Installed apps (the app parts of SystemRepository.kt): the list, start/stop/redeploy/upgrade,
//! uninstalling, live container logs (LogBuffer.kt) and "Update all apps" (AppUpdates.kt). The app
//! catalog and installing are in [catalog], the install form in [form].

pub mod catalog;
pub mod form;
pub mod regex;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};

use super::jobs::{self, JobInfo};
use super::{Connection, J, TnError};

/// A container of an app, for its logs.
#[derive(Clone, Debug, PartialEq)]
pub struct AppContainer {
    pub id: String,
    pub service: String,
    pub state: String,
    pub image: String,
}

/// An installed app with what the Apps screen needs.
#[derive(Clone, Debug, PartialEq)]
pub struct AppDetail {
    pub name: String,
    /// RUNNING, DEPLOYING, STOPPED, STOPPING, CRASHED.
    pub state: String,
    pub version: String,
    pub upgrade_available: bool,
    pub latest_version: Option<String>,
    pub image_updates: bool,
    pub custom_app: bool,
    /// Web UI links: name → URL.
    pub portals: BTreeMap<String, String>,
    pub containers: Vec<AppContainer>,
}

/// Kotlin's lenient `str()`: the content of any non-null primitive.
pub(crate) fn kstr(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

impl AppDetail {
    pub fn from(j: &Value) -> Option<AppDetail> {
        j.as_object()?;
        let name = kstr(j.g("name")).or_else(|| kstr(j.g("id")))?;
        Some(AppDetail {
            name,
            state: kstr(j.g("state")).unwrap_or_default(),
            version: kstr(j.g("human_version")).or_else(|| kstr(j.g("version"))).unwrap_or_default(),
            upgrade_available: j.g("upgrade_available").b().unwrap_or(false),
            latest_version: kstr(j.g("latest_version")),
            image_updates: j.g("image_updates_available").b().unwrap_or(false),
            custom_app: j.g("custom_app").b().unwrap_or(false),
            portals: j.g("portals").as_object().map(|o| o.iter().filter_map(|(k, v)| kstr(v).map(|u| (k.clone(), u))).collect()).unwrap_or_default(),
            containers: j
                .at("active_workloads.container_details")
                .arr()
                .iter()
                .filter_map(|c| {
                    let id = kstr(c.g("id"))?;
                    Some(AppContainer {
                        id,
                        service: kstr(c.g("service_name")).unwrap_or_default(),
                        state: kstr(c.g("state")).unwrap_or_default(),
                        image: kstr(c.g("image")).unwrap_or_default(),
                    })
                })
                .collect(),
        })
    }
}

/// What can be done to an app (app.start, app.stop, app.redeploy, app.upgrade).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppVerb {
    Start,
    Stop,
    Redeploy,
    Upgrade,
}

impl AppVerb {
    pub fn method(self) -> &'static str {
        match self {
            AppVerb::Start => "app.start",
            AppVerb::Stop => "app.stop",
            AppVerb::Redeploy => "app.redeploy",
            AppVerb::Upgrade => "app.upgrade",
        }
    }
}

/// The installed apps, by name.
pub async fn apps(c: &Connection) -> Result<Vec<AppDetail>, TnError> {
    let v = c.call("app.query", json!([])).await?;
    Ok(parse_apps(&v))
}

pub fn parse_apps(v: &Value) -> Vec<AppDetail> {
    let mut list: Vec<AppDetail> = v.arr().iter().filter_map(AppDetail::from).collect();
    list.sort_by_key(|a| a.name.to_lowercase());
    list
}

fn upgrade_params(name: &str) -> Value {
    json!([name, {"app_version": "latest"}])
}

/// Starts, stops, redeploys or upgrades an app and waits for the job (up to 10 minutes).
pub async fn app(c: &Connection, name: &str, verb: AppVerb) -> Result<(), TnError> {
    let params = if verb == AppVerb::Upgrade { upgrade_params(name) } else { json!([name]) };
    let r = c.call(verb.method(), params).await?;
    jobs::await_result(c, &r, Duration::from_secs(600)).await.map(|_| ())
}

/// app.upgrade to the latest version, following the job's progress (30 minutes per app before giving
/// up on following it: pulling large images can take a while).
pub async fn upgrade_following(c: &Connection, name: &str, on_progress: impl FnMut(JobInfo) + Send) -> Result<(), TnError> {
    let r = c.call("app.upgrade", upgrade_params(name)).await?;
    jobs::follow(c, &r, Duration::from_secs(1800), on_progress).await.map(|_| ())
}

/// Whether this user may update apps on this server (and the method exists).
pub fn can_upgrade_apps() -> bool {
    crate::data::session::has("app.upgrade") && crate::data::session::can_write(&["APPS_WRITE"])
}

/// Uninstalls `name` (app.delete, a job) and waits for it, up to 10 minutes. Its images are removed;
/// its ix-volumes (data TrueNAS created for it) only with `remove_ix_volumes`.
pub async fn uninstall(c: &Connection, name: &str, remove_ix_volumes: bool) -> Result<(), TnError> {
    let r = c.call("app.delete", json!([name, {"remove_images": true, "remove_ix_volumes": remove_ix_volumes}])).await?;
    jobs::await_result(c, &r, Duration::from_secs(600)).await.map(|_| ())
}

/// An app's settings: what it uses now, and the form for them.
#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    pub schema: Value,
    pub config: Value,
}

/// None when TrueNAS gives no form (a custom app) or keeps the settings to itself (this user may not
/// see the passwords in them).
pub fn parse_settings(v: &Value) -> Option<AppSettings> {
    let a = v.arr().first()?;
    let schema = a.at("version_details.schema");
    if !schema.is_object() || !a.g("config").is_object() {
        return None;
    }
    let mut schema = schema.clone();
    form::lock_immutable(&mut schema);
    Some(AppSettings { schema, config: a.g("config").clone() })
}

pub async fn settings(c: &Connection, name: &str) -> Result<Option<AppSettings>, TnError> {
    let v = c.call_timeout("app.query", json!([[["id", "=", name]], {"extra": {"include_app_schema": true, "retrieve_config": true}}]), Duration::from_secs(120)).await?;
    Ok(parse_settings(&v))
}

/// Changes an app's settings (app.update, a job): TrueNAS keeps what `values` doesn't name. Returns
/// once it has accepted them.
pub async fn update(c: &Connection, name: &str, values: Value) -> Result<(), TnError> {
    let r = c.call("app.update", json!([name, {"values": values}])).await?;
    jobs::await_start(c, &r, Duration::from_secs(5)).await.map(|_| ())
}

/// The versions before the current one that TrueNAS kept, newest first.
pub async fn rollback_versions(c: &Connection, name: &str) -> Result<Vec<String>, TnError> {
    let v = c.call("app.rollback_versions", json!([name])).await?;
    let mut l: Vec<String> = v.arr().iter().filter_map(kstr).collect();
    l.sort_by(|a, b| catalog::compare_versions(b, a));
    Ok(l)
}

/// Puts an app back to `version` and waits for the job. `data`: its ix-volumes too, to the snapshot
/// taken before the upgrade (what was saved since is lost).
pub async fn roll_back(c: &Connection, name: &str, version: &str, data: bool) -> Result<(), TnError> {
    let r = c.call("app.rollback", json!([name, {"app_version": version, "rollback_snapshot": data}])).await?;
    jobs::await_result(c, &r, Duration::from_secs(600)).await.map(|_| ())
}

/// The event name that follows one container's log, starting with the last `tail` lines.
pub fn log_event(app: &str, container: &str, tail: u32) -> String {
    let args = json!({"app_name": app, "container_id": container, "tail_lines": tail});
    format!("app.container_log_follow:{args}")
}

/// Live log lines of one container: each item is one event's text (it may hold several lines).
/// Call from a Tokio context; the subscription ends when the stream is dropped.
pub fn container_logs(c: &Connection, app: &str, container: &str, tail: u32) -> impl Stream<Item = String> + Send + 'static + use<> {
    c.subscribe(&log_event(app, container, tail)).filter_map(|e| {
        let out = if e.msg == "unsubscribed" { None } else { e.fields.g("data").s().map(|d| d.trim_end_matches(['\n', '\r']).to_string()) };
        futures_util::future::ready(out)
    })
}

/// Only http and https addresses with a host (webUri): the server decides what's in a portal list.
pub fn web_url(url: &str) -> Option<String> {
    let u = url::Url::parse(url.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    u.host_str().filter(|h| !h.is_empty())?;
    Some(url.trim().to_string())
}

// ---------------------------------------------------------------- logs

pub const LOG_CAPACITY: usize = 5_000;
pub const LOG_MAX_LINE: usize = 4_000;

/// The lines of a followed container log, at most `capacity` of them: when more arrive, the oldest
/// are dropped, so a chatty container can't use up the phone's memory. Very long lines are cut.
pub struct LogBuffer {
    pub capacity: usize,
    max_line: usize,
    lines: VecDeque<String>,
    /// Lines dropped from the start because the buffer was full.
    pub dropped: u64,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::new(LOG_CAPACITY, LOG_MAX_LINE)
    }
}

impl LogBuffer {
    pub fn new(capacity: usize, max_line: usize) -> Self {
        Self { capacity, max_line, lines: VecDeque::new(), dropped: 0 }
    }
    pub fn len(&self) -> usize {
        self.lines.len()
    }
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
    #[cfg(test)]
    pub fn get(&self, i: usize) -> &str {
        self.lines.get(i).map(|s| s.as_str()).unwrap_or("")
    }
    /// Every line ever added (the absolute number after the last one).
    pub fn total(&self) -> u64 {
        self.dropped + self.lines.len() as u64
    }
    /// The line with absolute number `abs` (counting dropped ones), if still kept.
    pub fn abs(&self, abs: u64) -> Option<&str> {
        abs.checked_sub(self.dropped).and_then(|i| self.lines.get(i as usize)).map(|s| s.as_str())
    }

    /// Adds one log event: its text may hold several lines (and `\r\n` endings), each kept as a line.
    pub fn add(&mut self, data: &str) {
        for raw in split(data) {
            let line = if raw.chars().count() > self.max_line { format!("{}…", raw.chars().take(self.max_line).collect::<String>()) } else { raw };
            self.lines.push_back(line);
            if self.lines.len() > self.capacity {
                self.lines.pop_front();
                self.dropped += 1;
            }
        }
    }
    pub fn clear(&mut self) {
        self.lines.clear();
        self.dropped = 0;
    }
    #[cfg(test)]
    pub fn snapshot(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }
    /// Indices of the lines containing `query` (ignoring case); every index for a blank query.
    pub fn matching(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        (0..self.lines.len()).filter(|&i| q.is_empty() || self.lines[i].to_lowercase().contains(&q)).collect()
    }
    /// The lines at `indices` as one text, for copying.
    pub fn text(&self, indices: &[usize]) -> String {
        indices.iter().filter_map(|&i| self.lines.get(i)).cloned().collect::<Vec<_>>().join("\n")
    }
}

/// One event's text as lines: split on line breaks, without the trailing empty line.
pub fn split(data: &str) -> Vec<String> {
    let norm = data.replace("\r\n", "\n").replace('\r', "\n");
    let mut parts: Vec<String> = norm.split('\n').map(str::to_string).collect();
    if parts.len() > 1 && parts.last().is_some_and(|l| l.is_empty()) {
        parts.pop();
    }
    parts
}

/// Where `query` appears in `line` (ignoring case), as byte ranges of `line`, for highlighting.
pub fn ranges(line: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let q: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if q.is_empty() {
        return vec![];
    }
    // Compare char by char (lowercased), keeping byte offsets of the original line.
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let low: Vec<Vec<char>> = chars.iter().map(|(_, c)| c.to_lowercase().collect()).collect();
    let mut out = vec![];
    let mut i = 0;
    while i < chars.len() {
        // Try to match q starting at char i.
        let (mut j, mut k) = (i, 0);
        let mut ok = true;
        while k < q.len() {
            if j >= chars.len() {
                ok = false;
                break;
            }
            for c in &low[j] {
                if k < q.len() && *c == q[k] {
                    k += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            j += 1;
        }
        if ok {
            let end = chars.get(j).map(|(b, _)| *b).unwrap_or(line.len());
            out.push(chars[i].0..end);
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------- Update all apps

/// Where one app stands in an "Update all apps" run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeState {
    Queued,
    Running,
    Done,
    Failed,
    Skipped,
}

#[derive(Clone, Debug)]
pub struct AppUpgrade {
    pub name: String,
    /// The version installed when the run started.
    #[allow(dead_code)]
    pub from: String,
    /// The version TrueNAS offers ("latest"), when it says.
    pub to: Option<String>,
    pub state: UpgradeState,
    /// The upgrade job's progress, 0–100, while it runs.
    pub percent: Option<f64>,
    /// The upgrade job's own progress text ("Pulling images", …).
    pub progress_text: Option<String>,
    pub error: Option<TnError>,
}

impl AppUpgrade {
    pub fn new(name: &str, from: &str, to: Option<&str>) -> Self {
        Self { name: name.into(), from: from.into(), to: to.map(str::to_string), state: UpgradeState::Queued, percent: None, progress_text: None, error: None }
    }
}

/// One "Update all apps" run on one server.
#[derive(Clone, Debug)]
pub struct AppUpgradeRun {
    pub server_id: String,
    pub items: Vec<AppUpgrade>,
    pub running: bool,
    /// Stop was asked for: the app being updated finishes, the rest are skipped.
    pub stopping: bool,
}

impl AppUpgradeRun {
    pub fn new(server_id: &str, items: Vec<AppUpgrade>) -> Self {
        Self { server_id: server_id.into(), items, running: true, stopping: false }
    }
    fn count(&self, s: UpgradeState) -> usize {
        self.items.iter().filter(|a| a.state == s).count()
    }
    pub fn done(&self) -> usize {
        self.count(UpgradeState::Done)
    }
    pub fn failed(&self) -> usize {
        self.count(UpgradeState::Failed)
    }
    pub fn skipped(&self) -> usize {
        self.count(UpgradeState::Skipped)
    }
    pub fn finished(&self) -> usize {
        self.items.iter().filter(|a| !matches!(a.state, UpgradeState::Queued | UpgradeState::Running)).count()
    }
    /// 0–1 over the whole run: finished apps count fully, the running one by its job's percent.
    pub fn progress(&self) -> f64 {
        if self.items.is_empty() {
            return 1.0;
        }
        let running = self.items.iter().find(|a| a.state == UpgradeState::Running).and_then(|a| a.percent).map(|p| p.clamp(0.0, 100.0) / 100.0).unwrap_or(0.0);
        ((self.finished() as f64 + running) / self.items.len() as f64).clamp(0.0, 1.0)
    }
}

/// Installed apps with an update available, by name.
pub fn upgradable(apps: &[AppDetail]) -> Vec<AppDetail> {
    let mut l: Vec<AppDetail> = apps.iter().filter(|a| a.upgrade_available).cloned().collect();
    l.sort_by_key(|a| a.name.to_lowercase());
    l
}

/// The apps to update, in list order: `selected` names that still have an update.
pub fn plan(apps: &[AppDetail], selected: &[String]) -> Vec<AppUpgrade> {
    upgradable(apps).iter().filter(|a| selected.contains(&a.name)).map(|a| AppUpgrade::new(&a.name, &a.version, a.latest_version.as_deref())).collect()
}

/// The shared state of a run, changed only on the thread that runs it; `changed` is called after
/// every change.
pub struct RunCell {
    pub run: RefCell<Option<AppUpgradeRun>>,
    pub changed: Box<dyn Fn()>,
}

impl RunCell {
    pub fn new(changed: impl Fn() + 'static) -> Rc<Self> {
        Rc::new(Self { run: RefCell::new(None), changed: Box::new(changed) })
    }
    pub fn busy(&self) -> bool {
        self.run.borrow().as_ref().is_some_and(|r| r.running)
    }
    fn update(&self, f: impl FnOnce(&mut AppUpgradeRun)) {
        if let Some(r) = self.run.borrow_mut().as_mut() {
            f(r);
        }
        (self.changed)();
    }
    fn set(&self, index: usize, f: impl FnOnce(&mut AppUpgrade)) {
        self.update(|r| {
            if let Some(a) = r.items.get_mut(index) {
                f(a);
            }
        });
    }
    /// Sets up a run; false when one is already running or the plan is empty.
    pub fn prepare(&self, server_id: &str, plan: Vec<AppUpgrade>) -> bool {
        if self.busy() || plan.is_empty() {
            return false;
        }
        self.run.replace(Some(AppUpgradeRun::new(server_id, plan)));
        (self.changed)();
        true
    }
    /// The app being updated finishes on TrueNAS; the ones after it are skipped.
    pub fn stop(&self) {
        self.update(|r| r.stopping = true);
    }
    /// Forgets a finished run (Done).
    pub fn clear(&self) {
        if !self.busy() {
            self.run.replace(None);
            (self.changed)();
        }
    }
}

/// Runs the prepared plan: one app after another (TrueNAS pulls images and redeploys each one, so
/// doing them in parallel only makes every one slower), going on after a failure. `upgrade` updates
/// one app, reporting its job's progress, and fails when the update fails.
pub async fn execute<U, Fut>(cell: Rc<RunCell>, upgrade: U)
where
    U: Fn(String, Rc<dyn Fn(JobInfo)>) -> Fut,
    Fut: Future<Output = Result<(), TnError>>,
{
    let n = cell.run.borrow().as_ref().map(|r| r.items.len()).unwrap_or(0);
    for index in 0..n {
        if cell.run.borrow().as_ref().is_some_and(|r| r.stopping) {
            cell.set(index, |a| a.state = UpgradeState::Skipped);
            continue;
        }
        cell.set(index, |a| a.state = UpgradeState::Running);
        let Some(name) = cell.run.borrow().as_ref().and_then(|r| r.items.get(index)).map(|a| a.name.clone()) else { continue };
        let c2 = cell.clone();
        let progress: Rc<dyn Fn(JobInfo)> = Rc::new(move |p: JobInfo| {
            c2.set(index, |a| {
                a.percent = p.percent;
                a.progress_text = p.progress_text.clone();
            })
        });
        match upgrade(name, progress).await {
            Ok(()) => cell.set(index, |a| {
                a.state = UpgradeState::Done;
                a.percent = Some(100.0);
            }),
            Err(e) => cell.set(index, |a| {
                a.state = UpgradeState::Failed;
                a.error = Some(e);
            }),
        }
    }
    cell.update(|r| {
        r.running = false;
        for a in r.items.iter_mut() {
            if matches!(a.state, UpgradeState::Queued | UpgradeState::Running) {
                a.state = UpgradeState::Skipped;
            }
        }
    });
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn apps_fixture() -> Vec<AppDetail> {
        let v: Value = serde_json::from_str(
            r#"[
              {"name": "jellyfin", "id": "jellyfin", "state": "RUNNING", "version": "1.2.3", "human_version": "10.10.7_1.2.3",
               "upgrade_available": true, "latest_version": "1.2.4", "image_updates_available": false, "custom_app": false,
               "portals": {"Web UI": "http://truenas:30013/", "bad": 5},
               "active_workloads": {"container_details": [{"id": "abc123", "service_name": "jellyfin", "state": "running", "image": "jellyfin/jellyfin"}]}},
              {"name": "Immich", "id": "immich", "state": "RUNNING", "human_version": "v1.135.0_1.4.1",
               "upgrade_available": true, "latest_version": "1.4.2"},
              {"name": "paperless", "id": "paperless", "state": "STOPPED", "human_version": "2.17.1_1.0.0",
               "upgrade_available": false, "latest_version": null},
              {"state": "RUNNING"}
            ]"#,
        )
        .unwrap();
        parse_apps(&v)
    }

    #[test]
    fn parses_apps() {
        let a = apps_fixture();
        assert_eq!(a.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Immich", "jellyfin", "paperless"]);
        let j = &a[1];
        assert_eq!(j.version, "10.10.7_1.2.3");
        assert_eq!(j.portals.get("Web UI").map(|s| s.as_str()), Some("http://truenas:30013/"));
        assert_eq!(j.portals.get("bad").map(|s| s.as_str()), Some("5"));
        assert_eq!(j.containers[0].service, "jellyfin");
    }

    #[test]
    fn only_apps_with_an_update_sorted_by_name() {
        assert_eq!(upgradable(&apps_fixture()).iter().map(|a| a.name.clone()).collect::<Vec<_>>(), ["Immich", "jellyfin"]);
    }

    #[test]
    fn plan_keeps_selected_apps_that_still_have_an_update() {
        let p = plan(&apps_fixture(), &["jellyfin".into(), "paperless".into(), "gone".into()]);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].from, "10.10.7_1.2.3");
        assert_eq!(p[0].to.as_deref(), Some("1.2.4"));
    }

    #[test]
    fn job_progress_is_read() {
        let j: Value = serde_json::from_str(r#"{"id": 812, "method": "app.upgrade", "state": "RUNNING", "progress": {"percent": 40, "description": "Pulling images"}, "abortable": false}"#).unwrap();
        let info = JobInfo::from(&j).unwrap();
        assert_eq!(info.percent, Some(40.0));
        assert_eq!(info.progress_text.as_deref(), Some("Pulling images"));
        assert!(info.active());
    }

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    fn job(p: f64) -> JobInfo {
        JobInfo::from(&json!({"id": 1, "method": "app.upgrade", "state": "RUNNING", "progress": {"percent": p, "description": "Pulling"}})).unwrap()
    }

    #[test]
    fn runs_one_after_another_and_goes_on_after_a_failure() {
        let cell = RunCell::new(|| {});
        assert!(cell.prepare("srv", vec![AppUpgrade::new("a", "1", Some("2")), AppUpgrade::new("b", "1", Some("2")), AppUpgrade::new("c", "1", Some("2"))]));
        let order = Rc::new(RefCell::new(vec![]));
        let (o2, c2) = (order.clone(), cell.clone());
        block(execute(cell.clone(), move |name, progress| {
            let (o2, c2) = (o2.clone(), c2.clone());
            async move {
                o2.borrow_mut().push(name.clone());
                assert_eq!(c2.run.borrow().as_ref().unwrap().items.iter().filter(|a| a.state == UpgradeState::Running).count(), 1);
                progress(job(50.0));
                assert_eq!(c2.run.borrow().as_ref().unwrap().items.iter().find(|a| a.name == name).unwrap().percent, Some(50.0));
                if name == "b" { Err(TnError::call("image pull failed")) } else { Ok(()) }
            }
        }));
        let r = cell.run.borrow().clone().unwrap();
        assert_eq!(*order.borrow(), ["a", "b", "c"]);
        assert_eq!(r.items.iter().map(|a| a.state).collect::<Vec<_>>(), [UpgradeState::Done, UpgradeState::Failed, UpgradeState::Done]);
        assert!(!r.running);
        assert_eq!((r.done(), r.failed()), (2, 1));
        assert_eq!(r.progress(), 1.0);
        assert!(matches!(r.items[1].error, Some(TnError::Call { .. })));
    }

    #[test]
    fn stop_skips_the_rest() {
        let cell = RunCell::new(|| {});
        cell.prepare("srv", vec![AppUpgrade::new("a", "1", None), AppUpgrade::new("b", "1", None), AppUpgrade::new("c", "1", None)]);
        let c2 = cell.clone();
        block(execute(cell.clone(), move |name, _| {
            let c2 = c2.clone();
            async move {
                if name == "a" {
                    c2.stop();
                }
                Ok(())
            }
        }));
        let r = cell.run.borrow().clone().unwrap();
        assert_eq!(r.items.iter().map(|a| a.state).collect::<Vec<_>>(), [UpgradeState::Done, UpgradeState::Skipped, UpgradeState::Skipped]);
        assert_eq!(r.skipped(), 2);
    }

    #[test]
    fn only_one_run_at_a_time_and_clear_afterwards() {
        let cell = RunCell::new(|| {});
        assert!(cell.prepare("srv", vec![AppUpgrade::new("a", "1", None)]));
        assert!(!cell.prepare("srv", vec![AppUpgrade::new("b", "1", None)]));
        cell.clear();
        assert!(cell.busy());
        block(execute(cell.clone(), |_, _| async { Ok(()) }));
        assert!(!cell.busy());
        cell.clear();
        assert!(cell.run.borrow().is_none());
        assert!(!cell.prepare("srv", vec![]));
    }

    #[test]
    fn progress_counts_the_running_app() {
        let mut a = AppUpgrade::new("a", "1", None);
        a.state = UpgradeState::Done;
        let mut b = AppUpgrade::new("b", "1", None);
        b.state = UpgradeState::Running;
        b.percent = Some(50.0);
        let r = AppUpgradeRun::new("srv", vec![a, b]);
        assert!((r.progress() - 0.75).abs() < 0.001);
    }

    #[test]
    fn log_buffer_keeps_only_the_newest_lines() {
        let mut b = LogBuffer::new(3, LOG_MAX_LINE);
        for i in 1..=5 {
            b.add(&format!("line {i}"));
        }
        assert_eq!(b.snapshot(), ["line 3", "line 4", "line 5"]);
        assert_eq!(b.dropped, 2);
        assert_eq!(b.abs(2), Some("line 3"));
        assert_eq!(b.abs(1), None);
        assert_eq!(b.total(), 5);
    }

    #[test]
    fn one_event_can_hold_several_lines() {
        let mut b = LogBuffer::new(10, LOG_MAX_LINE);
        b.add("first\r\nsecond\nthird\n");
        b.add("fourth\rfifth");
        assert_eq!(b.snapshot(), ["first", "second", "third", "fourth", "fifth"]);
        b.add("");
        assert_eq!(b.get(b.len() - 1), "");
    }

    #[test]
    fn cuts_very_long_lines() {
        let mut b = LogBuffer::new(2, 5);
        b.add("abcdefghij");
        assert_eq!(b.get(0), "abcde…");
    }

    #[test]
    fn search_ignores_case_and_blank_shows_all() {
        let mut b = LogBuffer::default();
        for l in ["INFO starting", "error: disk full", "info ready", "Error again"] {
            b.add(l);
        }
        assert_eq!(b.matching("ERROR"), [1, 3]);
        assert_eq!(b.matching("  "), [0, 1, 2, 3]);
        assert!(b.matching("nothing").is_empty());
        assert_eq!(b.text(&b.matching("error")), "error: disk full\nError again");
    }

    #[test]
    fn highlight_ranges() {
        assert_eq!(ranges("ERR and err", "err"), vec![0..3, 8..11]);
        assert!(ranges("anything", "").is_empty());
        assert_eq!(ranges("Ünïcode ünï", "ÜNÏ"), vec![0..5, 10..15]);
    }

    #[test]
    fn clear_resets() {
        let mut b = LogBuffer::new(1, 10);
        b.add("a");
        b.add("b");
        b.clear();
        assert_eq!((b.len(), b.dropped), (0, 0));
    }

    #[test]
    fn log_event_and_web_urls() {
        assert_eq!(log_event("plex", "c1", 500), r#"app.container_log_follow:{"app_name":"plex","container_id":"c1","tail_lines":500}"#);
        assert!(web_url("https://truenas:30013/web").is_some());
        assert!(web_url("intent://x").is_none());
        assert!(web_url("file:///etc/passwd").is_none());
        assert!(web_url("http://").is_none());
    }
}
