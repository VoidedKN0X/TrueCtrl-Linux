// SPDX-License-Identifier: GPL-3.0-only
//! The app catalog (Catalog.kt): browsing (app.available, app.categories), an app's details
//! (catalog.get_app_details), installing (app.create), the host ports apps already use, the datasets
//! a host path can point at, and the catalog's icons and screenshots (RemoteImage.kt).

use std::cmp::Ordering;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};

use super::kstr;
use super::form::klong;
use crate::api::{Connection, J, TnError, jobs};

/// An app in the TrueNAS catalog, from app.available.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogApp {
    pub name: String,
    pub title: String,
    pub description: String,
    pub train: String,
    pub categories: Vec<String>,
    /// The catalog version (what app.create's `version` takes).
    pub latest_version: Option<String>,
    /// The upstream app's own version, like 10.10.3.
    pub app_version: Option<String>,
    pub icon_url: Option<String>,
    pub installed: bool,
    pub recommended: bool,
    pub popularity: Option<i64>,
    pub tags: Vec<String>,
}

fn strings(v: &Value) -> Vec<String> {
    v.arr().iter().filter_map(kstr).collect()
}

impl CatalogApp {
    pub fn from(j: &Value) -> Option<CatalogApp> {
        j.as_object()?;
        let name = kstr(j.g("name"))?;
        Some(CatalogApp {
            title: kstr(j.g("title")).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| name.clone()),
            name,
            description: kstr(j.g("description")).unwrap_or_default(),
            train: kstr(j.g("train")).unwrap_or_else(|| "stable".into()),
            categories: strings(j.g("categories")),
            latest_version: kstr(j.g("latest_version")),
            app_version: kstr(j.g("latest_app_version")).or_else(|| kstr(j.g("latest_human_version"))),
            icon_url: kstr(j.g("icon_url")),
            installed: j.g("installed").b().unwrap_or(false),
            recommended: j.g("recommended").b().unwrap_or(false),
            popularity: klong(j.g("popularity_rank")),
            tags: strings(j.g("tags")),
        })
    }

    /// Whether the search text `q` (lowercase, trimmed) and the category match.
    pub fn matches(&self, q: &str, category: Option<&str>) -> bool {
        category.is_none_or(|c| self.categories.iter().any(|x| x == c))
            && (q.is_empty()
                || self.title.to_lowercase().contains(q)
                || self.name.contains(q)
                || self.description.to_lowercase().contains(q)
                || self.tags.iter().any(|t| t.to_lowercase().contains(q)))
    }
}

/// One version of a catalog app, with the questions its install form is built from.
#[derive(Clone, Debug)]
pub struct CatalogVersion {
    pub version: String,
    pub human_version: String,
    pub healthy: bool,
    /// The `schema` of the version: `groups` and `questions`.
    pub schema: Option<Value>,
    /// The version's default values, normalised by TrueNAS.
    pub values: Option<Value>,
}

/// A catalog app's page, from catalog.get_app_details.
#[derive(Clone, Debug)]
pub struct CatalogDetail {
    pub app: CatalogApp,
    /// HTML from the catalog.
    pub readme: Option<String>,
    pub home: Option<String>,
    pub sources: Vec<String>,
    pub screenshots: Vec<String>,
    pub maintainers: Vec<String>,
    pub versions: Vec<CatalogVersion>,
}

impl CatalogDetail {
    pub fn from(j: &Value, train: &str) -> Option<CatalogDetail> {
        let o = j.as_object()?;
        let mut with_train = o.clone();
        if !with_train.contains_key("train") || with_train["train"].is_null() {
            with_train.insert("train".into(), Value::String(train.into()));
        }
        let app = CatalogApp::from(&Value::Object(with_train))?;
        let mut versions: Vec<CatalogVersion> = j
            .g("versions")
            .as_object()
            .map(|vs| {
                vs.iter()
                    .filter_map(|(key, v)| {
                        v.as_object()?;
                        let version = kstr(v.g("version")).unwrap_or_else(|| key.clone());
                        Some(CatalogVersion {
                            human_version: kstr(v.g("human_version")).or_else(|| kstr(v.g("version"))).unwrap_or_else(|| key.clone()),
                            version,
                            healthy: v.g("healthy").b().unwrap_or(true),
                            schema: if v.g("schema").is_object() {
                                Some(v.g("schema").clone())
                            } else if v.as_object().is_some_and(|o| o.contains_key("questions")) {
                                Some(v.clone())
                            } else {
                                None
                            },
                            values: v.g("values").as_object().map(|m| Value::Object(m.clone())),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        versions.sort_by(|a, b| compare_versions(&b.version, &a.version));
        Some(CatalogDetail {
            app,
            readme: kstr(j.g("app_readme")).filter(|s| !s.trim().is_empty()),
            home: kstr(j.g("home")).filter(|s| !s.trim().is_empty()),
            sources: strings(j.g("sources")),
            screenshots: strings(j.g("screenshots")),
            maintainers: j.g("maintainers").arr().iter().filter_map(|m| kstr(m.g("name")).filter(|n| !n.trim().is_empty())).collect(),
            versions,
        })
    }
}

/// 1.2.10 > 1.2.9: number by number, falling back to text.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let pa: Vec<&str> = a.split(['.', '-']).collect();
    let pb: Vec<&str> = b.split(['.', '-']).collect();
    for i in 0..pa.len().max(pb.len()) {
        let (Some(x), Some(y)) = (pa.get(i), pb.get(i)) else {
            return if pa.get(i).is_none() { Ordering::Less } else { Ordering::Greater };
        };
        let d = match (x.parse::<i64>(), y.parse::<i64>()) {
            (Ok(nx), Ok(ny)) => nx.cmp(&ny),
            _ => x.cmp(y),
        };
        if d != Ordering::Equal {
            return d;
        }
    }
    Ordering::Equal
}

/// The catalog as last loaded, with the server it came from.
static CACHE: Mutex<Option<(String, Vec<CatalogApp>)>> = Mutex::new(None);

/// The catalog as last loaded for `server_id`, without asking TrueNAS again.
pub fn cached(server_id: &str) -> Option<Vec<CatalogApp>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(s, _)| s == server_id).map(|(_, l)| l.clone())
}

/// Forgets the loaded catalog (after installing or uninstalling: "installed" changed).
pub fn forget() {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).take();
}

const LIST_FIELDS: &[&str] =
    &["name", "title", "description", "train", "categories", "latest_version", "latest_app_version", "latest_human_version", "icon_url", "installed", "recommended", "popularity_rank", "tags"];

pub fn parse_available(v: &Value) -> Vec<CatalogApp> {
    let mut list: Vec<CatalogApp> = v.arr().iter().filter_map(CatalogApp::from).collect();
    list.sort_by(|a, b| a.popularity.unwrap_or(i64::MAX).cmp(&b.popularity.unwrap_or(i64::MAX)).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())));
    list
}

/// Every app in the catalog's preferred trains. Asks only for the fields the list needs (each app's
/// readme makes the full answer large), and for everything if TrueNAS refuses that. The first call
/// after a boot can take a while: TrueNAS syncs the catalog first.
pub async fn available(c: &Connection) -> Result<Vec<CatalogApp>, TnError> {
    let slow = Duration::from_secs(180);
    let r = match c.call_timeout("app.available", json!([[], {"select": LIST_FIELDS}]), slow).await {
        Ok(r) => r,
        Err(TnError::Call { .. }) => c.call_timeout("app.available", json!([]), slow).await?,
        Err(e) => return Err(e),
    };
    let list = parse_available(&r);
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((c.server().id.clone(), list.clone()));
    Ok(list)
}

/// The catalog's categories; empty when TrueNAS doesn't say.
pub async fn categories(c: &Connection) -> Vec<String> {
    c.call("app.categories", json!([])).await.map(|v| strings(&v)).unwrap_or_default()
}

pub async fn details(c: &Connection, name: &str, train: &str) -> Result<Option<CatalogDetail>, TnError> {
    let r = c.call_timeout("catalog.get_app_details", json!([name, {"train": train}]), Duration::from_secs(120)).await?;
    Ok(CatalogDetail::from(&r, train))
}

/// Host ports already used by installed apps, to warn before a clash. Empty when unknown.
pub async fn used_ports(c: &Connection) -> Vec<i64> {
    if !c.has("app.used_ports") {
        return vec![];
    }
    c.call("app.used_ports", json!([])).await.map(|v| v.arr().iter().filter_map(klong).collect()).unwrap_or_default()
}

/// Installs `catalog_app` as `app_name` with `values` (app.create, a job). Returns the job's ID as
/// soon as TrueNAS has accepted it; errors in the values come back at once.
pub async fn install(c: &Connection, catalog_app: &str, app_name: &str, train: &str, version: &str, values: Value) -> Result<Option<i64>, TnError> {
    let args = json!({
        "custom_app": false,
        "catalog_app": catalog_app,
        "app_name": app_name,
        "train": train,
        "version": version,
        "values": values,
    });
    let r = c.call("app.create", json!([args])).await?;
    jobs::await_start(c, &r, Duration::from_secs(5)).await?;
    Ok(klong(&r))
}

// ---------------------------------------------------------------- datasets for a host path

/// A dataset a host path can point at.
#[derive(Clone, Debug, PartialEq)]
pub struct PathDataset {
    pub id: String,
    pub mountpoint: Option<String>,
}

impl PathDataset {
    pub fn name(&self) -> &str {
        self.id.rsplit('/').next().unwrap_or(&self.id)
    }
    pub fn depth(&self) -> usize {
        self.id.matches('/').count()
    }
    /// Its mountpoint, or /mnt/<id> when TrueNAS didn't report one.
    pub fn path(&self) -> String {
        self.mountpoint.clone().filter(|m| m.starts_with("/mnt/")).unwrap_or_else(|| format!("/mnt/{}", self.id))
    }
}

/// Unlocked filesystems, without TrueNAS's own hidden ones (.system, ix-apps), by id.
pub fn shareable(list: &Value) -> Vec<PathDataset> {
    let mut out: Vec<PathDataset> = list
        .arr()
        .iter()
        .filter_map(|o| {
            let id = kstr(o.g("id")).or_else(|| kstr(o.g("name")))?;
            let zvol = kstr(o.g("type")).as_deref() == Some("VOLUME");
            if zvol || o.g("locked").b().unwrap_or(false) {
                return None;
            }
            if id.split('/').skip(1).any(|p| p.starts_with('.') || p == "ix-apps" || p == "ix-applications") {
                return None;
            }
            Some(PathDataset { id, mountpoint: kstr(o.g("mountpoint")) })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub async fn datasets(c: &Connection) -> Result<Vec<PathDataset>, TnError> {
    if !c.has("pool.dataset.query") {
        return Ok(vec![]);
    }
    let r = c.call("pool.dataset.query", json!([[], {"extra": {"flat": true, "retrieve_children": false}}])).await?;
    Ok(shareable(&r))
}

// ---------------------------------------------------------------- text and images

/// The catalog's HTML read me as plain text (alertText): tags removed, entities decoded, line
/// breaks kept. Links are never made tappable.
pub fn html_text(raw: &str) -> String {
    if !raw.contains('<') && !raw.contains('&') {
        return raw.trim().to_string();
    }
    let mut out = String::new();
    let mut rest = raw.replace(['\r', '\n'], " ");
    // Tags: block ends and <br> become line breaks, the rest go.
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            out.push_str(&rest[start..]);
            rest.clear();
            break;
        };
        let tag = rest[start + 1..start + end].trim().to_lowercase();
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        let closing = tag.starts_with('/');
        match name.as_str() {
            "br" => out.push('\n'),
            "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "pre" | "blockquote" | "table" => out.push_str("\n\n"),
            "li" if !closing => out.push_str("\n• "),
            "tr" => out.push('\n'),
            _ => {}
        }
        rest = rest[start + end + 1..].to_string();
    }
    out.push_str(&rest);
    let text = decode_entities(&out).replace('\u{a0}', " ");
    let lines: Vec<String> = text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let mut joined = lines.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    joined.trim().to_string()
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let end = after.find(';').filter(|&e| e <= 10);
        let decoded = end.and_then(|e| {
            let ent = &after[..e];
            let c = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            c.map(|c| (c, e))
        });
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &after[e + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;

/// Downloads one https image (at most 6 MiB). Only used after the user asked for images. The
/// catalog's image host isn't the user's TrueNAS: no pinned certificate, redirects only to https,
/// and a stalled download gives up after 30 s.
pub async fn download_image(url: &str) -> Option<Vec<u8>> {
    let client = crate::api::http_client("", Some(30));
    let mut current = url::Url::parse(url).ok()?;
    for _ in 0..5 {
        if current.scheme() != "https" {
            return None;
        }
        let r = tokio::time::timeout(Duration::from_secs(30), client.get(current.clone()).send()).await.ok()?.ok()?;
        if r.status().is_redirection() {
            let loc = r.headers().get("location")?.to_str().ok()?;
            current = current.join(loc).ok()?;
            continue;
        }
        if !r.status().is_success() || r.content_length().is_some_and(|n| n as usize > MAX_IMAGE_BYTES) {
            return None;
        }
        let mut r = r;
        let mut out = Vec::new();
        let read = async {
            while let Some(chunk) = r.chunk().await.ok()? {
                out.extend_from_slice(&chunk);
                if out.len() > MAX_IMAGE_BYTES {
                    return None;
                }
            }
            Some(())
        };
        tokio::time::timeout(Duration::from_secs(30), read).await.ok()??;
        return Some(out);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(compare_versions("1.2.10", "1.2.9"), Ordering::Greater);
        assert_eq!(compare_versions("1.2", "1.2.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0.0", "1.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0-beta", "1.0-alpha"), Ordering::Greater);
    }

    #[test]
    fn details_read_versions_newest_first() {
        let j = json!({
            "name": "jellyfin", "title": "Jellyfin", "app_readme": "<h1>Jellyfin</h1><p>Media &amp; more</p>",
            "home": "https://jellyfin.org", "sources": ["https://github.com/jellyfin/jellyfin"],
            "maintainers": [{"name": "truenas", "email": "x"}, {"name": ""}],
            "versions": {
                "1.2.9": {"version": "1.2.9", "human_version": "10.10.6_1.2.9", "healthy": true, "schema": {"questions": []}},
                "1.2.10": {"human_version": "10.10.7_1.2.10", "healthy": false, "questions": [], "values": {"a": 1}}
            }
        });
        let d = CatalogDetail::from(&j, "community").unwrap();
        assert_eq!(d.app.train, "community");
        assert_eq!(d.versions.iter().map(|v| v.version.as_str()).collect::<Vec<_>>(), ["1.2.10", "1.2.9"]);
        assert!(d.versions[0].schema.is_some());
        assert!(!d.versions[0].healthy);
        assert_eq!(d.maintainers, ["truenas"]);
        assert_eq!(html_text(d.readme.as_deref().unwrap()), "Jellyfin\n\nMedia & more");
    }

    #[test]
    fn catalog_sorted_by_popularity_then_title() {
        let v = json!([
            {"name": "b", "title": "Bravo"},
            {"name": "a", "title": "alpha"},
            {"name": "p", "title": "Popular", "popularity_rank": 1, "tags": ["Media"]},
            {"title": "no name"}
        ]);
        let l = parse_available(&v);
        assert_eq!(l.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["p", "a", "b"]);
        assert!(l[0].matches("media", None));
        assert!(!l[0].matches("", Some("media")));
        assert_eq!(l[1].train, "stable");
    }

    #[test]
    fn datasets_for_host_paths() {
        let v = json!([
            {"id": "tank", "mountpoint": "/mnt/tank"},
            {"id": "tank/media", "mountpoint": null},
            {"id": "tank/.system", "mountpoint": "/mnt/tank/.system"},
            {"id": "tank/ix-apps"},
            {"id": "tank/vm", "type": "VOLUME"},
            {"id": "tank/secret", "locked": true}
        ]);
        let l = shareable(&v);
        assert_eq!(l.iter().map(|d| d.path()).collect::<Vec<_>>(), ["/mnt/tank", "/mnt/tank/media"]);
        assert_eq!(l[1].name(), "media");
        assert_eq!(l[1].depth(), 1);
    }

    #[test]
    fn html_as_text() {
        assert_eq!(html_text("plain"), "plain");
        assert_eq!(html_text("a<br>b<br/>c"), "a\nb\nc");
        assert_eq!(html_text("<ul><li>one</li><li>two</li></ul>"), "• one\n• two");
        assert_eq!(html_text("x &lt;y&gt; &#65;&#x42; &unknown; z"), "x <y> AB &unknown; z");
    }
}
