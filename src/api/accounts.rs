// SPDX-License-Identifier: GPL-3.0-only
//! Making and changing a user or a group: what the form holds, what is wrong with it, and what is
//! sent. A change sends only the fields that changed, so everything TrueCtrl doesn't show (roles,
//! sudo, two-factor, home folder permissions) stays as it is.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UserForm {
    pub username: String,
    pub full_name: String,
    /// Only ever sent, never read; "" leaves it as it is.
    pub password: String,
    /// The user has a password already (an existing user).
    pub has_password: bool,
    pub email: String,
    pub smb: bool,
    pub locked: bool,
    /// A folder under /mnt/, or "" / "/var/empty" for none.
    pub home: String,
    pub ssh_key: String,
    /// API IDs of the groups besides the primary one.
    pub groups: BTreeSet<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Name,
    NameTaken,
    /// SMB needs a password.
    SmbPassword,
    Email,
    Home,
    /// Not one public key per line.
    Key,
    /// A key is kept in the home folder.
    KeyHome,
}

/// TrueNAS's rule for user and group names: letters, digits, _ . - (not first: . and -), at most 32.
pub fn name_ok(n: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    !n.is_empty() && n.len() <= 32 && n.chars().all(ok) && !n.starts_with(['.', '-'])
}

/// Lines of an authorized_keys file: a key type, the key, and perhaps a comment. A private key
/// (pasted by mistake) isn't one.
fn keys_ok(text: &str) -> bool {
    const TYPES: [&str; 4] = ["ssh-", "ecdsa-", "sk-ssh-", "sk-ecdsa-"];
    text.lines().map(str::trim).filter(|l| !l.is_empty()).all(|l| {
        let mut p = l.split_whitespace();
        let (kind, key) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
        TYPES.iter().any(|t| kind.starts_with(t)) && key.len() >= 40 && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
    })
}

/// What TrueNAS wants as "home" together with "home_create": the folder the user's own folder is
/// made in, as it adds the user name itself ("/mnt/tank/home/alice" would become ".../alice/alice").
fn home_parent<'a>(home: &'a str, username: &str) -> &'a str {
    let h = home.trim().trim_end_matches('/');
    match h.rsplit_once('/') {
        Some((dir, last)) if last == username.trim() && dir.matches('/').count() >= 2 => dir,
        _ => h,
    }
}

fn no_home(h: &str) -> bool {
    matches!(h.trim(), "" | "/var/empty" | "/nonexistent")
}

impl UserForm {
    /// What stops it from being saved. `taken`: names in use by other users.
    pub fn problems(&self, old: Option<&UserForm>, taken: &[String]) -> Vec<Problem> {
        let mut v = vec![];
        if old.is_none() && !name_ok(&self.username) {
            v.push(Problem::Name);
        }
        if old.is_none() && taken.iter().any(|t| t.eq_ignore_ascii_case(&self.username)) {
            v.push(Problem::NameTaken);
        }
        let smb_now = self.smb && !old.is_some_and(|o| o.smb);
        if smb_now && self.password.is_empty() && !self.has_password {
            v.push(Problem::SmbPassword);
        }
        let mail = self.email.trim();
        if !mail.is_empty() && !mail.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@') && !mail.contains(char::is_whitespace)) {
            v.push(Problem::Email);
        }
        let h = self.home.trim();
        let same_home = old.is_some_and(|o| o.home.trim() == h);
        if !same_home && !no_home(h) && !(h.starts_with("/mnt/") && h.trim_end_matches('/').matches('/').count() >= 2) {
            v.push(Problem::Home);
        }
        if !old.is_some_and(|o| o.ssh_key.trim() == self.ssh_key.trim()) && !self.ssh_key.trim().is_empty() {
            if !keys_ok(&self.ssh_key) {
                v.push(Problem::Key);
            } else if no_home(h) {
                v.push(Problem::KeyHome);
            }
        }
        v
    }

    fn key(&self) -> String {
        self.ssh_key.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
    }

    /// user.create's argument.
    pub fn create(&self) -> Value {
        let full = self.full_name.trim();
        let mut m = Map::new();
        m.insert("username".into(), json!(self.username));
        m.insert("full_name".into(), json!(if full.is_empty() { self.username.as_str() } else { full }));
        m.insert("group_create".into(), json!(true));
        m.insert("smb".into(), json!(self.smb));
        if self.password.is_empty() {
            m.insert("password_disabled".into(), json!(true));
        } else {
            m.insert("password".into(), json!(self.password));
        }
        if !self.email.trim().is_empty() {
            m.insert("email".into(), json!(self.email.trim()));
        }
        if !no_home(&self.home) {
            m.insert("home".into(), json!(home_parent(&self.home, &self.username)));
            m.insert("home_create".into(), json!(true));
        }
        if !self.key().is_empty() {
            m.insert("sshpubkey".into(), json!(self.key()));
        }
        if !self.groups.is_empty() {
            m.insert("groups".into(), json!(self.groups));
        }
        Value::Object(m)
    }

    /// user.update's second argument: what changed since `old` (empty: nothing).
    pub fn changes(&self, old: &UserForm) -> Map<String, Value> {
        let mut m = Map::new();
        if self.full_name.trim() != old.full_name.trim() && !self.full_name.trim().is_empty() {
            m.insert("full_name".into(), json!(self.full_name.trim()));
        }
        if !self.password.is_empty() {
            m.insert("password".into(), json!(self.password));
            if !old.has_password {
                m.insert("password_disabled".into(), json!(false));
            }
        }
        if self.email.trim() != old.email.trim() {
            m.insert("email".into(), if self.email.trim().is_empty() { Value::Null } else { json!(self.email.trim()) });
        }
        if self.smb != old.smb {
            m.insert("smb".into(), json!(self.smb));
        }
        if self.locked != old.locked {
            m.insert("locked".into(), json!(self.locked));
        }
        if self.home.trim() != old.home.trim() {
            if no_home(&self.home) {
                m.insert("home".into(), json!("/var/empty"));
            } else {
                m.insert("home".into(), json!(home_parent(&self.home, &self.username)));
                m.insert("home_create".into(), json!(true));
            }
        }
        if self.key() != old.key() {
            m.insert("sshpubkey".into(), json!(self.key()));
        }
        if self.groups != old.groups {
            m.insert("groups".into(), json!(self.groups));
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEXAMPLEEXAMPLEEXAMPLEEXAMPLEEXAMPLE alice@laptop";

    #[test]
    fn names_and_keys() {
        for n in ["alice", "_svc", "a.b-c", "A1"] {
            assert!(name_ok(n), "{n}");
        }
        for n in ["", "-a", ".a", "a b", "é", "a:b", &"x".repeat(33)] {
            assert!(!name_ok(n), "{n}");
        }
        assert!(keys_ok(KEY) && keys_ok(&format!("{KEY}\n\n{KEY}\n")));
        assert!(!keys_ok("-----BEGIN OPENSSH PRIVATE KEY-----\nabc") && !keys_ok("ssh-ed25519") && !keys_ok("hello"));
    }

    #[test]
    fn a_new_user() {
        let mut u = UserForm { username: "bob".into(), smb: true, ..Default::default() };
        assert_eq!(u.problems(None, &["Bob".into()]), [Problem::NameTaken, Problem::SmbPassword]);
        u.password = "pw".into();
        assert!(u.problems(None, &[]).is_empty());
        assert_eq!(u.create(), json!({"username": "bob", "full_name": "bob", "group_create": true, "smb": true, "password": "pw"}));
        u.smb = false;
        u.password.clear();
        u.ssh_key = KEY.into();
        assert_eq!(u.problems(None, &[]), [Problem::KeyHome]);
        u.home = "/tank/bob".into();
        assert_eq!(u.problems(None, &[]), [Problem::Home]);
        u.home = "/mnt/tank/bob/".into();
        u.groups.insert(41);
        assert!(u.problems(None, &[]).is_empty());
        assert_eq!(u.create(), json!({"username": "bob", "full_name": "bob", "group_create": true, "smb": false, "password_disabled": true, "home": "/mnt/tank", "home_create": true, "sshpubkey": KEY, "groups": [41]}));
    }

    #[test]
    fn the_folder_the_home_is_made_in() {
        assert_eq!(home_parent("/mnt/tank/home/bob/", "bob"), "/mnt/tank/home");
        assert_eq!(home_parent("/mnt/tank/home", "bob"), "/mnt/tank/home");
        assert_eq!(home_parent("/mnt/tank/bob", "bob"), "/mnt/tank");
        assert_eq!(home_parent("/mnt/bob", "bob"), "/mnt/bob");
        assert_eq!(home_parent("/mnt/tank/thebob", "bob"), "/mnt/tank/thebob");
    }

    #[test]
    fn a_change_sends_only_what_changed() {
        let old = UserForm { username: "alice".into(), full_name: "Alice".into(), has_password: true, email: "a@example.org".into(), smb: true, home: "/mnt/tank/alice".into(), ssh_key: format!("{KEY}\n"), groups: [40, 41].into(), ..Default::default() };
        assert!(old.clone().changes(&old).is_empty());
        let mut n = old.clone();
        n.email = " ".into();
        n.locked = true;
        n.groups.remove(&40);
        assert_eq!(Value::Object(n.changes(&old)), json!({"email": null, "locked": true, "groups": [41]}));
        let mut h = old.clone();
        h.home = "/mnt/fast/home/alice".into();
        assert_eq!(Value::Object(h.changes(&old)), json!({"home": "/mnt/fast/home", "home_create": true}));
        // An existing odd home or key isn't a problem until it's changed.
        let odd = UserForm { home: "/root".into(), ssh_key: "legacy".into(), ..old.clone() };
        assert!(odd.problems(Some(&odd), &[]).is_empty());
        let mut w = odd.clone();
        w.home = "/etc".into();
        assert_eq!(w.problems(Some(&odd), &[]), [Problem::Home]);
        let nopw = UserForm { has_password: false, smb: false, ..old.clone() };
        let mut p = nopw.clone();
        p.password = "new".into();
        assert_eq!(Value::Object(p.changes(&nopw)), json!({"password": "new", "password_disabled": false}));
    }
}
