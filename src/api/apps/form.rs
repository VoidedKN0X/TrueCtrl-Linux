// SPDX-License-Identifier: GPL-3.0-only
//! The install form of a catalog app (AppForm.kt): its questions in their groups (`schema.groups`,
//! `schema.questions`, a dict's `attrs`, a list's `items`), the values being edited (starting from
//! TrueNAS's own defaults for the version), show_if, what's sent, and the local checks. Everything
//! is read leniently: a field TrueCtrl doesn't know is still shown, as raw text or JSON, so a new
//! catalog never breaks the form.

use serde_json::{Map, Value};

use super::kstr;
use super::regex::Regex;
use crate::api::J;

/// Kotlin's lenient `long()`: a number, or text that reads as one.
pub fn klong(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| s.trim().parse::<f64>().ok().map(|f| f as i64)),
        _ => None,
    }
}

/// Kotlin's lenient `double()`.
fn kdouble(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Kotlin's lenient `bool()` (booleanOrNull: "true"/"false" text too).
fn kbool(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s == "true" => Some(true),
        Value::String(s) if s == "false" => Some(false),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Int,
    Boolean,
    Enum,
    Path,
    HostPath,
    Dict,
    List,
    Raw,
}

/// One question of the form.
#[derive(Clone, Debug)]
pub struct AppQuestion {
    pub variable: String,
    pub label: String,
    pub description: Option<String>,
    pub group: Option<String>,
    pub schema: Value,
}

impl AppQuestion {
    pub fn parse(j: &Value) -> Option<AppQuestion> {
        j.as_object()?;
        let variable = kstr(j.g("variable"))?;
        Some(AppQuestion {
            label: kstr(j.g("label")).filter(|s| !s.trim().is_empty()).unwrap_or_else(|| variable.clone()),
            variable,
            description: kstr(j.g("description")).filter(|s| !s.trim().is_empty()),
            group: kstr(j.g("group")),
            schema: if j.g("schema").is_object() { j.g("schema").clone() } else { Value::Object(Map::new()) },
        })
    }
    pub fn parse_list(j: &Value) -> Vec<AppQuestion> {
        j.arr().iter().filter_map(AppQuestion::parse).collect()
    }

    pub fn kind_type(&self) -> String {
        kstr(self.schema.g("type")).unwrap_or_else(|| "string".into())
    }
    pub fn required(&self) -> bool {
        kbool(self.schema.g("required")).unwrap_or(false)
    }
    pub fn hidden(&self) -> bool {
        kbool(self.schema.g("hidden")).unwrap_or(false)
    }
    pub fn editable(&self) -> bool {
        kbool(self.schema.g("editable")).unwrap_or(true)
    }
    /// Passwords and keys: typed masked.
    pub fn secret(&self) -> bool {
        kbool(self.schema.g("private")).unwrap_or(false)
    }
    pub fn nullable(&self) -> bool {
        kbool(self.schema.g("null")).unwrap_or(false)
    }
    pub fn default(&self) -> Option<&Value> {
        self.schema.as_object().and_then(|o| o.get("default"))
    }
    pub fn min(&self) -> Option<i64> {
        klong(self.schema.g("min"))
    }
    pub fn max(&self) -> Option<i64> {
        klong(self.schema.g("max"))
    }
    pub fn min_length(&self) -> Option<i64> {
        klong(self.schema.g("min_length"))
    }
    pub fn max_length(&self) -> Option<i64> {
        klong(self.schema.g("max_length"))
    }
    /// Like TrueNAS's check (Python re.match): the pattern must match from the start.
    pub fn valid_chars(&self) -> Option<Regex> {
        kstr(self.schema.g("valid_chars")).and_then(|p| Regex::new(&format!("^(?:{p})")))
    }
    /// `[{value, description}]`: a choice. Values can be strings, numbers, booleans or null.
    pub fn choices(&self) -> Option<Vec<(Value, String)>> {
        let list: Vec<(Value, String)> = self
            .schema
            .g("enum")
            .as_array()?
            .iter()
            .filter_map(|e| {
                let o = e.as_object()?;
                let v = o.get("value").cloned().unwrap_or(Value::Null);
                let label = kstr(e.g("description")).filter(|s| !s.trim().is_empty()).or_else(|| kstr(&v)).unwrap_or_else(|| "—".into());
                Some((v, label))
            })
            .collect();
        if list.is_empty() { None } else { Some(list) }
    }
    /// `[[variable, operator, value], …]` against the sibling values; all must hold.
    pub fn show_if(&self) -> Option<&Vec<Value>> {
        self.schema.g("show_if").as_array().filter(|a| !a.is_empty())
    }
    pub fn attrs(&self) -> Vec<AppQuestion> {
        AppQuestion::parse_list(self.schema.g("attrs"))
    }
    /// The schema of a list's items (TrueNAS uses exactly one).
    pub fn item(&self) -> Option<AppQuestion> {
        AppQuestion::parse_list(self.schema.g("items")).into_iter().next()
    }
    /// A port: TrueCtrl warns when another app already uses it.
    pub fn is_port(&self) -> bool {
        self.kind_type() == "int" && (self.variable == "port_number" || self.variable.ends_with("_port") || self.variable == "port")
    }

    pub fn kind(&self) -> FieldKind {
        let t = self.kind_type();
        if self.choices().is_some() && ["string", "int", "boolean", "text"].contains(&t.as_str()) {
            return FieldKind::Enum;
        }
        match t.as_str() {
            "string" | "text" | "ipaddr" | "uri" => FieldKind::Text,
            "int" => FieldKind::Int,
            "boolean" => FieldKind::Boolean,
            "path" => FieldKind::Path,
            "hostpath" => FieldKind::HostPath,
            "dict" => {
                if self.schema.g("attrs").as_array().is_some_and(|a| !a.is_empty()) {
                    FieldKind::Dict
                } else {
                    FieldKind::Raw
                }
            }
            "list" => {
                if self.item().is_some() {
                    FieldKind::List
                } else {
                    FieldKind::Raw
                }
            }
            _ => FieldKind::Raw,
        }
    }

    /// The value for a new field or list item: the schema's default, or an empty value of the type.
    pub fn initial_value(&self) -> Value {
        if let Some(d) = self.default() {
            if !d.is_null() || self.nullable() {
                return d.clone();
            }
        }
        match self.kind() {
            FieldKind::Boolean => Value::Bool(false),
            FieldKind::Int => {
                if self.nullable() {
                    Value::Null
                } else {
                    Value::from(self.min().unwrap_or(0))
                }
            }
            FieldKind::Enum => self.choices().and_then(|c| c.into_iter().next()).map(|c| c.0).unwrap_or(Value::Null),
            FieldKind::Dict => Value::Object(self.attrs().iter().map(|a| (a.variable.clone(), a.initial_value())).collect()),
            FieldKind::List => Value::Array(vec![]),
            FieldKind::Raw => match self.kind_type().as_str() {
                "dict" => Value::Object(Map::new()),
                "list" => Value::Array(vec![]),
                _ => Value::Null,
            },
            _ => {
                if self.nullable() {
                    Value::Null
                } else {
                    Value::String(String::new())
                }
            }
        }
    }
}

/// A form group (`schema.groups`): a heading and its questions.
#[derive(Clone, Debug)]
pub struct AppGroup {
    pub name: String,
    pub description: Option<String>,
    pub questions: Vec<AppQuestion>,
}

pub fn groups(schema: Option<&Value>) -> Vec<AppGroup> {
    let Some(schema) = schema else { return vec![] };
    let questions = AppQuestion::parse_list(schema.g("questions"));
    let declared: Vec<(String, Option<String>)> =
        schema.g("groups").arr().iter().filter_map(|g| g.as_object().and(kstr(g.g("name"))).map(|n| (n, kstr(g.g("description")).filter(|d| !d.trim().is_empty())))).collect();
    let known: Vec<&String> = declared.iter().map(|d| &d.0).collect();
    let mut result: Vec<AppGroup> =
        declared.iter().map(|(name, desc)| AppGroup { name: name.clone(), description: desc.clone(), questions: questions.iter().filter(|q| q.group.as_ref() == Some(name)).cloned().collect() }).collect();
    let rest: Vec<AppQuestion> = questions.iter().filter(|q| q.group.as_ref().is_none_or(|g| !known.contains(&g))).cloned().collect();
    if !rest.is_empty() {
        result.push(AppGroup { name: String::new(), description: None, questions: rest });
    }
    result.into_iter().filter(|g| g.questions.iter().any(|q| !q.hidden())).collect()
}

/// The questions of a version's schema.
pub fn questions(schema: Option<&Value>) -> Vec<AppQuestion> {
    schema.map(|s| AppQuestion::parse_list(s.g("questions"))).unwrap_or_default()
}

/// The starting values: the version's defaults from TrueNAS, filled in with each question's own default.
pub fn initial_values(schema: Option<&Value>, defaults: Option<&Value>) -> Value {
    let base = defaults.and_then(|d| d.as_object()).cloned().unwrap_or_default();
    Value::Object(fill(&questions(schema), base))
}

fn fill(questions: &[AppQuestion], values: Map<String, Value>) -> Map<String, Value> {
    let mut out = values;
    for q in questions {
        let v = out.get(&q.variable).cloned();
        let nv = match v {
            None => {
                let init = q.initial_value();
                match (q.kind(), init) {
                    (FieldKind::Dict, Value::Object(o)) => Value::Object(fill(&q.attrs(), o)),
                    (_, i) => i,
                }
            }
            Some(Value::Object(o)) if q.kind() == FieldKind::Dict => Value::Object(fill(&q.attrs(), o)),
            Some(v) => v,
        };
        out.insert(q.variable.clone(), nv);
    }
    out
}

/// Whether `q` is shown, given its sibling `values` (its show_if). Unknown operators count as shown.
pub fn visible(q: &AppQuestion, values: &Value) -> bool {
    let Some(cond) = q.show_if() else { return true };
    cond.iter().all(|c| {
        let Some(parts) = c.as_array() else { return true };
        let Some(key) = parts.first().and_then(kstr) else { return true };
        let op = parts.get(1).and_then(kstr).unwrap_or_else(|| "=".into());
        let null = Value::Null;
        let want = parts.get(2).unwrap_or(&null);
        let have = values.g(&key);
        match op.as_str() {
            "=" => same(have, want),
            "!=" => !same(have, want),
            "in" => want.as_array().is_none_or(|a| a.iter().any(|w| same(have, w))),
            "nin" => want.as_array().is_none_or(|a| !a.iter().any(|w| same(have, w))),
            ">" => cmp(have, want).is_none_or(|o| o > 0),
            ">=" => cmp(have, want).is_none_or(|o| o >= 0),
            "<" => cmp(have, want).is_none_or(|o| o < 0),
            "<=" => cmp(have, want).is_none_or(|o| o <= 0),
            _ => true,
        }
    })
}

fn is_primitive(v: &Value) -> bool {
    matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn same(a: &Value, b: &Value) -> bool {
    if a.is_null() || b.is_null() {
        return a.is_null() && b.is_null();
    }
    if is_primitive(a) && is_primitive(b) {
        if let (Some(da), Some(db)) = (kdouble(a), kdouble(b)) {
            if kbool(a).is_none() && kbool(b).is_none() {
                return da == db;
            }
        }
        return kstr(a) == kstr(b);
    }
    a == b
}

fn cmp(a: &Value, b: &Value) -> Option<i32> {
    let (da, db) = (kdouble(a)?, kdouble(b)?);
    Some(if da < db { -1 } else if da > db { 1 } else { 0 })
}

/// What's sent to app.create: the values with every field that's hidden by its show_if left out
/// (TrueNAS would otherwise validate them; the web UI doesn't send them either).
pub fn prune(questions: &[AppQuestion], values: &Value) -> Value {
    let Some(obj) = values.as_object() else { return values.clone() };
    let mut out = Map::new();
    for (k, v) in obj {
        match questions.iter().find(|q| &q.variable == k) {
            None => {
                out.insert(k.clone(), v.clone());
            }
            Some(q) => {
                if !visible(q, values) {
                    continue;
                }
                out.insert(k.clone(), prune_value(q, v));
            }
        }
    }
    Value::Object(out)
}

/// The settings of an installed app that changed: `after` and `before` without what their show_if
/// hides, compared per top-level field (app.update replaces those whole).
pub fn changes(questions: &[AppQuestion], before: &Value, after: &Value) -> Value {
    let (old, new) = (prune(questions, before), prune(questions, after));
    let mut out = Map::new();
    for (k, v) in new.as_object().into_iter().flatten() {
        if old.as_object().and_then(|o| o.get(k)) != Some(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// Fields an installed app can't change any more ("immutable") are shown but not editable. Not in a
/// list's items: a new item has to be filled in.
pub fn lock_immutable(schema: &mut Value) {
    fn walk(list: Option<&mut Value>) {
        for q in list.and_then(Value::as_array_mut).into_iter().flatten() {
            let Some(s) = q.get_mut("schema").and_then(Value::as_object_mut) else { continue };
            if s.get("immutable").and_then(kbool).unwrap_or(false) {
                s.insert("editable".into(), Value::Bool(false));
            }
            walk(s.get_mut("attrs"));
        }
    }
    walk(schema.get_mut("questions"));
}

fn prune_value(q: &AppQuestion, v: &Value) -> Value {
    match (q.kind(), v) {
        (FieldKind::Dict, Value::Object(_)) => prune(&q.attrs(), v),
        (FieldKind::List, Value::Array(a)) => match q.item() {
            None => v.clone(),
            Some(item) => Value::Array(a.iter().map(|e| prune_value(&item, e)).collect()),
        },
        _ => v.clone(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Required,
    Number,
    Range,
    Length,
    Chars,
    /// A raw field's text isn't valid JSON (marked on the field itself).
    #[allow(dead_code)]
    Json,
}

/// The first problem with the visible `values`, as the field's label path and what's wrong; None
/// when everything that's checked locally is fine (TrueNAS checks the rest).
pub fn first_problem(questions: &[AppQuestion], values: &Value, prefix: &str) -> Option<(String, Problem)> {
    for q in questions {
        if !visible(q, values) || q.hidden() {
            continue;
        }
        let v = values.g(&q.variable);
        let wher = if prefix.is_empty() { q.label.clone() } else { format!("{prefix} › {}", q.label) };
        if let Some(p) = problem(q, v) {
            return Some((wher, p));
        }
        match (q.kind(), v) {
            (FieldKind::Dict, Value::Object(_)) => {
                if let Some(r) = first_problem(&q.attrs(), v, &wher) {
                    return Some(r);
                }
            }
            (FieldKind::List, Value::Array(items)) => {
                let Some(item) = q.item() else { continue };
                for (i, e) in items.iter().enumerate() {
                    let w = format!("{wher} {}", i + 1);
                    if item.kind() == FieldKind::Dict && e.is_object() {
                        if let Some(r) = first_problem(&item.attrs(), e, &w) {
                            return Some(r);
                        }
                    } else if let Some(p) = problem(&item, e) {
                        return Some((w, p));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

pub fn problem(q: &AppQuestion, v: &Value) -> Option<Problem> {
    let empty = v.is_null() || v.as_str().is_some_and(str::is_empty);
    let kind = q.kind();
    if q.required() && empty && !matches!(kind, FieldKind::Boolean | FieldKind::Dict | FieldKind::List) {
        return Some(Problem::Required);
    }
    // An empty number that can't be null can't be sent.
    if empty && kind == FieldKind::Int && !q.nullable() {
        return Some(Problem::Required);
    }
    if empty {
        return None;
    }
    match kind {
        FieldKind::Int => {
            let n = match v {
                Value::Number(_) => klong(v),
                _ => None,
            };
            let Some(n) = n else { return Some(Problem::Number) };
            if q.min().is_some_and(|m| n < m) || q.max().is_some_and(|m| n > m) {
                return Some(Problem::Range);
            }
        }
        FieldKind::Text | FieldKind::Path | FieldKind::HostPath => {
            let s = kstr(v)?;
            // Kotlin's length counts UTF-16 units.
            let len = s.encode_utf16().count() as i64;
            if q.min_length().is_some_and(|m| len < m) || q.max_length().is_some_and(|m| len > m) {
                return Some(Problem::Length);
            }
            if let Some(re) = q.valid_chars() {
                if !re.matches_start(&s) {
                    return Some(Problem::Chars);
                }
            }
        }
        FieldKind::List => {
            let size = v.as_array()?.len() as i64;
            if q.min().is_some_and(|m| size < m) || q.max().is_some_and(|m| size > m) {
                return Some(Problem::Range);
            }
        }
        _ => {}
    }
    None
}

/// Text for a raw (unknown type) field: a string as it is, anything else as JSON.
pub fn raw_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Reads a raw field back: JSON when it parses as JSON, otherwise the text as a string; None when
/// invalid JSON was meant.
pub fn parse_raw(text: &str, kind_type: &str) -> Option<Value> {
    let t = text.trim();
    if t.is_empty() {
        return Some(match kind_type {
            "dict" => Value::Object(Map::new()),
            "list" => Value::Array(vec![]),
            _ => Value::Null,
        });
    }
    let looks_json = t.starts_with('{') || t.starts_with('[') || kind_type == "dict" || kind_type == "list";
    if looks_json { serde_json::from_str(t).ok() } else { Some(Value::String(text.to_string())) }
}

/// App names TrueNAS accepts: lowercase letters, digits and hyphens, starting with a letter, up to 40.
pub fn app_name_valid(name: &str) -> bool {
    let b = name.as_bytes();
    if b.is_empty() || b.len() > 40 || !b[0].is_ascii_lowercase() {
        return false;
    }
    if b.len() > 1 && b[b.len() - 1] == b'-' {
        return false;
    }
    b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Ports used by `values` at any depth (port fields that are set), to check against other apps.
pub fn ports(questions: &[AppQuestion], values: &Value) -> Vec<i64> {
    if !values.is_object() {
        return vec![];
    }
    questions
        .iter()
        .flat_map(|q| {
            if !visible(q, values) {
                return vec![];
            }
            let v = values.g(&q.variable);
            if q.is_port() {
                klong(v).into_iter().collect()
            } else if q.kind() == FieldKind::Dict {
                ports(&q.attrs(), v)
            } else {
                vec![]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changed_settings_only() {
        let s = schema();
        let qs = questions(Some(&s));
        let config = json!({"network": {"web_port": 30013, "host_network": false}, "ix_context": {"app_name": "x"}, "secret": "abcdefgh", "TZ": "Europe/Brussels"});
        let before = initial_values(Some(&s), Some(&config));
        assert_eq!(changes(&qs, &before, &before), json!({}));
        let mut after = before.clone();
        after["network"]["web_port"] = json!(30020);
        // A field its show_if hides doesn't count, nor does what TrueNAS keeps for itself.
        after["network"]["extra_port"] = json!(5);
        assert_eq!(changes(&qs, &before, &after), json!({"network": {"web_port": 30020, "host_network": false}}));
        after["TZ"] = json!("Etc/UTC");
        assert_eq!(changes(&qs, &before, &after).as_object().unwrap().len(), 2);
    }

    #[test]
    fn immutable_fields_are_locked() {
        let mut s = json!({"questions": [
            {"variable": "a", "schema": {"type": "string", "immutable": true}},
            {"variable": "d", "schema": {"type": "dict", "attrs": [{"variable": "b", "schema": {"type": "int", "immutable": true}}, {"variable": "c", "schema": {"type": "int"}}]}},
            {"variable": "l", "schema": {"type": "list", "items": [{"variable": "i", "schema": {"type": "string", "immutable": true}}]}}
        ]});
        lock_immutable(&mut s);
        let qs = questions(Some(&s));
        assert!(!qs[0].editable());
        assert_eq!(qs[1].attrs().iter().map(|q| q.editable()).collect::<Vec<_>>(), [false, true]);
        assert!(qs[2].item().unwrap().editable());
    }

    fn schema() -> Value {
        json!({
            "groups": [{"name": "Network", "description": "Ports"}, {"name": "Storage"}, {"name": "Empty"}],
            "questions": [
                {"variable": "TZ", "label": "Timezone", "group": "Other", "schema": {"type": "string", "default": "Etc/UTC", "enum": [{"value": "Etc/UTC", "description": "UTC"}, {"value": "Europe/Brussels", "description": ""}]}},
                {"variable": "network", "label": "Network", "group": "Network", "schema": {"type": "dict", "attrs": [
                    {"variable": "web_port", "label": "Web port", "schema": {"type": "int", "default": 30013, "min": 1, "max": 65535, "required": true}},
                    {"variable": "host_network", "label": "Host network", "schema": {"type": "boolean", "default": false}},
                    {"variable": "extra_port", "label": "Extra", "schema": {"type": "int", "null": true, "show_if": [["host_network", "=", true]]}}
                ]}},
                {"variable": "storage", "label": "Storage", "group": "Storage", "schema": {"type": "dict", "attrs": [
                    {"variable": "config", "label": "Config", "schema": {"type": "dict", "attrs": [
                        {"variable": "type", "label": "Type", "schema": {"type": "string", "default": "ix_volume", "enum": [{"value": "ix_volume", "description": "ixVolume"}, {"value": "host_path", "description": "Host path"}]}},
                        {"variable": "host_path", "label": "Host path", "schema": {"type": "hostpath", "required": true, "show_if": [["type", "=", "host_path"]]}}
                    ]}},
                    {"variable": "additional", "label": "Additional storage", "schema": {"type": "list", "items": [{"variable": "item", "label": "Storage", "schema": {"type": "dict", "attrs": [
                        {"variable": "mount_path", "label": "Mount path", "schema": {"type": "path", "required": true}}
                    ]}}]}}
                ]}},
                {"variable": "secret", "label": "Password", "schema": {"type": "string", "private": true, "min_length": 8, "valid_chars": "[a-zA-Z0-9]+$"}},
                {"variable": "weird", "label": "Weird", "schema": {"type": "cron"}},
                {"variable": "hidden_thing", "label": "Hidden", "group": "Empty", "schema": {"type": "string", "hidden": true}}
            ]
        })
    }

    #[test]
    fn groups_follow_the_declared_order_and_skip_empty_ones() {
        let g = groups(Some(&schema()));
        assert_eq!(g.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Network", "Storage", ""]);
        assert_eq!(g[0].description.as_deref(), Some("Ports"));
        assert_eq!(g[2].questions.iter().map(|q| q.variable.as_str()).collect::<Vec<_>>(), ["TZ", "secret", "weird"]);
    }

    #[test]
    fn kinds_and_initial_values() {
        let qs = questions(Some(&schema()));
        let kinds: Vec<FieldKind> = qs.iter().map(|q| q.kind()).collect();
        assert_eq!(kinds, [FieldKind::Enum, FieldKind::Dict, FieldKind::Dict, FieldKind::Text, FieldKind::Raw, FieldKind::Text]);
        let v = initial_values(Some(&schema()), Some(&json!({"TZ": "Europe/Brussels", "network": {"web_port": 8096}})));
        assert_eq!(v["TZ"], "Europe/Brussels");
        assert_eq!(v["network"]["web_port"], 8096);
        assert_eq!(v["network"]["host_network"], false);
        assert_eq!(v["network"]["extra_port"], Value::Null);
        assert_eq!(v["storage"]["config"]["type"], "ix_volume");
        assert_eq!(v["storage"]["additional"], json!([]));
        assert_eq!(v["secret"], "");
        assert_eq!(v["weird"], Value::Null);
        assert_eq!(qs[0].choices().unwrap()[1].1, "Europe/Brussels");
    }

    #[test]
    fn show_if_prune_and_problems() {
        let qs = questions(Some(&schema()));
        let mut v = initial_values(Some(&schema()), None);
        v["secret"] = json!("longenough1");
        // The host path is hidden while the type is ixVolume, so it's neither checked nor sent.
        assert_eq!(first_problem(&qs, &v, ""), None);
        let sent = prune(&qs, &v);
        assert!(sent["storage"]["config"].get("host_path").is_none());
        assert!(sent["network"].get("extra_port").is_none());
        v["storage"]["config"]["type"] = json!("host_path");
        assert_eq!(first_problem(&qs, &v, ""), Some(("Storage › Config › Host path".into(), Problem::Required)));
        v["storage"]["config"]["host_path"] = json!("/mnt/tank/apps");
        v["storage"]["additional"] = json!([{"mount_path": ""}]);
        assert_eq!(first_problem(&qs, &v, ""), Some(("Storage › Additional storage 1 › Mount path".into(), Problem::Required)));
        v["storage"]["additional"] = json!([{"mount_path": "/data"}]);
        v["network"]["web_port"] = json!(70000);
        assert_eq!(first_problem(&qs, &v, "").map(|p| p.1), Some(Problem::Range));
        v["network"]["web_port"] = json!("80a");
        assert_eq!(first_problem(&qs, &v, "").map(|p| p.1), Some(Problem::Number));
        v["network"]["web_port"] = json!(8080);
        v["secret"] = json!("short");
        assert_eq!(first_problem(&qs, &v, "").map(|p| p.1), Some(Problem::Length));
        v["secret"] = json!("has spaces in it");
        assert_eq!(first_problem(&qs, &v, "").map(|p| p.1), Some(Problem::Chars));
        v["secret"] = json!("fine12345");
        assert_eq!(first_problem(&qs, &v, ""), None);
        assert_eq!(ports(&qs, &v), [8080]);
        v["network"]["host_network"] = json!(true);
        v["network"]["extra_port"] = json!(9000);
        assert_eq!(ports(&qs, &v), [8080, 9000]);
        assert!(qs[3].secret());
    }

    #[test]
    fn show_if_operators() {
        let q = |cond: Value| AppQuestion::parse(&json!({"variable": "x", "schema": {"type": "string", "show_if": cond}})).unwrap();
        let vals = json!({"a": 5, "b": "on", "c": null, "d": true});
        assert!(visible(&q(json!([["a", "=", 5.0]])), &vals));
        assert!(visible(&q(json!([["a", "=", "5"]])), &vals));
        assert!(visible(&q(json!([["b", "!=", "off"]])), &vals));
        assert!(visible(&q(json!([["b", "in", ["on", "x"]]])), &vals));
        assert!(!visible(&q(json!([["b", "nin", ["on"]]])), &vals));
        assert!(visible(&q(json!([["a", ">", 4]])), &vals));
        assert!(!visible(&q(json!([["a", "<", 4]])), &vals));
        assert!(visible(&q(json!([["c", "=", null]])), &vals));
        assert!(!visible(&q(json!([["c", "=", 0]])), &vals));
        assert!(visible(&q(json!([["d", "=", true]])), &vals));
        assert!(visible(&q(json!([["zz", "~", 1]])), &vals));
        assert!(!visible(&q(json!([["a", "=", 5], ["b", "=", "off"]])), &vals));
    }

    #[test]
    fn raw_values() {
        assert_eq!(parse_raw("", "dict"), Some(json!({})));
        assert_eq!(parse_raw(" ", "cron"), Some(Value::Null));
        assert_eq!(parse_raw("{\"a\":1}", "x"), Some(json!({"a": 1})));
        assert_eq!(parse_raw("{bad", "x"), None);
        assert_eq!(parse_raw("plain text", "x"), Some(json!("plain text")));
        assert_eq!(parse_raw("abc", "list"), None);
        assert_eq!(raw_text(&json!({"a": 1})), "{\"a\":1}");
        assert_eq!(raw_text(&json!("s")), "s");
    }

    #[test]
    fn app_names() {
        assert!(app_name_valid("jellyfin"));
        assert!(app_name_valid("a"));
        assert!(app_name_valid("my-app-2"));
        assert!(!app_name_valid("2app"));
        assert!(!app_name_valid("app-"));
        assert!(!app_name_valid("App"));
        assert!(!app_name_valid(""));
        assert!(!app_name_valid(&"a".repeat(41)));
    }
}
