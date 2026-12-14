//! Machine-readable descriptions of the server settings.
//!
//! Every key of `kairox.toml` that an admin may see or change is described
//! by a [`Setting`]: its dotted key (`http.listen`), type, default, limits,
//! plain-English help, whether a change needs a restart and whether the
//! value is secret. The server builds one [`Registry`] at start; the
//! settings API serves it and the web UI draws the Settings page from it,
//! so a new entry here appears in the UI with no frontend change.
//!
//! Adding settings from another crate: write a function that takes
//! `&mut Registry`, opens a [`Registry::section`] and [`Registry::add`]s one
//! [`Setting`] per key, with the key spelled as the TOML path that
//! `kairox-server`'s `Config` deserializes. Then call it from
//! `kairox_server::config::registry()`.
//!
//! Values are JSON ([`serde_json::Value`]); `null` means "not set" and is
//! only allowed for [`Setting::optional`] keys.

use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

/// A group of settings, one sub-page of the Settings page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section {
    pub id: String,
    pub title: String,
    pub help: String,
    /// Buttons shown with the section, e.g. "Test connection".
    pub actions: Vec<Action>,
}

/// A button on a settings section that runs a check on the server with
/// the values as edited (saved or not), e.g. testing a connection. The
/// server registers what it does under `id`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub help: String,
}

/// One allowed value of a [`Kind::Choice`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub help: String,
}

impl Choice {
    pub fn new(value: &str, label: &str, help: &str) -> Self {
        Choice { value: value.into(), label: label.into(), help: help.into() }
    }
}

/// The type of a setting's value, with its limits.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Kind {
    Bool,
    /// A whole number in `min..=max`.
    Integer {
        min: i64,
        max: i64,
    },
    /// Free text.
    Text,
    /// Text of several lines (a notice shown to people), at most
    /// [`PARAGRAPH_MAX`] characters.
    Paragraph,
    /// A file or directory on this node.
    Path,
    /// `host:port`, e.g. `0.0.0.0:8080` or `[::1]:8080`.
    Address,
    /// One of a fixed set of values.
    Choice {
        options: Vec<Choice>,
    },
    /// A list of text values (JSON array of strings).
    List,
    /// Names with a whole number each (JSON object), e.g. replication per datacenter.
    Map,
    /// Names with a text value each (JSON object), e.g. object storage
    /// credentials. Values of `secret_keys` are never sent back to clients
    /// (they come back as `null`; sending `null` keeps the saved value).
    /// `suggested` lists the usual names, for the editor.
    Options {
        suggested: Vec<String>,
        secret_keys: Vec<String>,
    },
}

/// Longest [`Kind::Paragraph`] value, in characters.
pub const PARAGRAPH_MAX: usize = 4000;

/// Description of one setting.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Setting {
    /// Dotted TOML path, e.g. `http.query_queue_timeout_secs`.
    pub key: String,
    /// [`Section::id`] it is shown under; set by [`Registry::add`].
    pub section: String,
    /// Short name for the UI, e.g. "Query wait time".
    pub label: String,
    /// Plain-English explanation for non-experts: what it does and when to change it.
    pub help: String,
    #[serde(flatten)]
    pub kind: Kind,
    /// Built-in default; `null` when the setting is unset by default.
    pub default: Value,
    /// How to describe the default when it is computed or unset,
    /// e.g. "2 × CPU cores" or "Same as the listen address".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_text: Option<String>,
    /// Unit of a number: `seconds`, `bytes`, `points`, ...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// May be left unset (`null`).
    pub optional: bool,
    /// A change takes effect only after the server restarts.
    pub restart: bool,
    /// Never sent back to clients (passwords, keys).
    pub secret: bool,
    /// Shown but only changeable in the config file or environment
    /// (for example the data directory, which holds the UI's own changes).
    pub read_only: bool,
    /// Environment variable that overrides it, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    /// Hint shown in an empty field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Rarely changed; the UI hides it until "Show advanced" is on.
    pub advanced: bool,
}

impl Setting {
    /// A setting that needs a restart, with no default (call [`Setting::default`]).
    pub fn new(key: &str, label: &str, kind: Kind) -> Self {
        Setting {
            key: key.into(),
            section: String::new(),
            label: label.into(),
            help: String::new(),
            kind,
            default: Value::Null,
            default_text: None,
            unit: None,
            optional: false,
            restart: true,
            secret: false,
            read_only: false,
            env: None,
            placeholder: None,
            advanced: false,
        }
    }
    pub fn bool(key: &str, label: &str) -> Self {
        Self::new(key, label, Kind::Bool)
    }
    pub fn int(key: &str, label: &str, min: i64, max: i64) -> Self {
        Self::new(key, label, Kind::Integer { min, max })
    }
    pub fn text(key: &str, label: &str) -> Self {
        Self::new(key, label, Kind::Text)
    }
    pub fn paragraph(key: &str, label: &str) -> Self {
        Self::new(key, label, Kind::Paragraph)
    }
    pub fn path(key: &str, label: &str) -> Self {
        Self::new(key, label, Kind::Path)
    }
    pub fn address(key: &str, label: &str) -> Self {
        Self::new(key, label, Kind::Address)
    }
    pub fn choice(key: &str, label: &str, options: Vec<Choice>) -> Self {
        Self::new(key, label, Kind::Choice { options })
    }
    pub fn list(key: &str, label: &str) -> Self {
        Self::new(key, label, Kind::List)
    }
    pub fn map(key: &str, label: &str) -> Self {
        Self::new(key, label, Kind::Map)
    }
    pub fn options(key: &str, label: &str, suggested: &[&str], secret_keys: &[&str]) -> Self {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Self::new(key, label, Kind::Options { suggested: own(suggested), secret_keys: own(secret_keys) })
    }

    /// `v` with the values of secret option keys replaced by `null`.
    pub fn mask(&self, v: &Value) -> Value {
        if self.secret {
            return Value::Null;
        }
        match (&self.kind, v) {
            (Kind::Options { secret_keys, .. }, Value::Object(m)) => Value::Object(
                m.iter()
                    .map(|(k, x)| (k.clone(), if secret_keys.contains(k) { Value::Null } else { x.clone() }))
                    .collect(),
            ),
            _ => v.clone(),
        }
    }

    /// For [`Kind::Options`]: a `null` secret value in `new` means "keep
    /// the saved one", taken from `current`.
    pub fn keep_secrets(&self, new: &Value, current: &Value) -> Value {
        let (Kind::Options { .. }, Value::Object(m)) = (&self.kind, new) else { return new.clone() };
        let mut out = serde_json::Map::new();
        for (k, v) in m {
            match (v, current.get(k)) {
                (Value::Null, Some(old)) if !old.is_null() => {
                    out.insert(k.clone(), old.clone());
                }
                (Value::Null, _) => {}
                _ => {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        Value::Object(out)
    }

    pub fn help(mut self, help: &str) -> Self {
        self.help = help.into();
        self
    }
    pub fn default(mut self, v: impl Into<Value>) -> Self {
        self.default = v.into();
        self
    }
    pub fn default_text(mut self, t: &str) -> Self {
        self.default_text = Some(t.into());
        self
    }
    pub fn unit(mut self, u: &str) -> Self {
        self.unit = Some(u.into());
        self
    }
    /// May be left unset.
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
    /// Applied at once when changed (the server registers how).
    pub fn live(mut self) -> Self {
        self.restart = false;
        self
    }
    pub fn secret(mut self) -> Self {
        self.secret = true;
        self
    }
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }
    pub fn env(mut self, var: &str) -> Self {
        self.env = Some(var.into());
        self
    }
    pub fn placeholder(mut self, p: &str) -> Self {
        self.placeholder = Some(p.into());
        self
    }
    pub fn advanced(mut self) -> Self {
        self.advanced = true;
        self
    }

    /// Check `v` and return it in canonical form (trimmed text, numbers
    /// from numeric strings, empty optional values as `null`), or a
    /// message for the admin.
    pub fn check(&self, v: &Value) -> Result<Value, String> {
        if v.is_null()
            || v.as_str().is_some_and(|s| s.trim().is_empty() && !matches!(self.kind, Kind::Text | Kind::Paragraph))
        {
            return if self.optional { Ok(Value::Null) } else { Err("A value is required.".into()) };
        }
        match &self.kind {
            Kind::Bool => match v {
                Value::Bool(_) => Ok(v.clone()),
                Value::String(s) if s == "true" || s == "false" => Ok(Value::Bool(s == "true")),
                _ => Err("Must be on or off (true or false).".into()),
            },
            Kind::Integer { min, max } => {
                let n = match v {
                    Value::Number(n) => n.as_i64().ok_or_else(|| "Must be a whole number.".to_string())?,
                    Value::String(s) => {
                        s.trim().replace(['_', ','], "").parse::<i64>().map_err(|_| "Must be a whole number.")?
                    }
                    _ => return Err("Must be a whole number.".into()),
                };
                if n < *min {
                    Err(format!("Must be at least {}.", group(*min)))
                } else if n > *max {
                    Err(format!("Must be at most {}.", group(*max)))
                } else {
                    Ok(Value::from(n))
                }
            }
            Kind::Text => {
                let s = v.as_str().ok_or("Must be text.")?.trim();
                if s.is_empty() {
                    return if self.optional { Ok(Value::Null) } else { Err("A value is required.".into()) };
                }
                if s.chars().any(char::is_control) {
                    return Err("Must not contain control characters.".into());
                }
                Ok(Value::from(s))
            }
            Kind::Paragraph => {
                let s = v.as_str().ok_or("Must be text.")?.trim().replace("\r\n", "\n");
                if s.is_empty() {
                    return if self.optional { Ok(Value::Null) } else { Err("A value is required.".into()) };
                }
                if s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
                    return Err("Must not contain control characters other than line breaks.".into());
                }
                if s.chars().count() > PARAGRAPH_MAX {
                    return Err(format!("Must be at most {PARAGRAPH_MAX} characters."));
                }
                Ok(Value::from(s))
            }
            Kind::Path => {
                let s = v.as_str().ok_or("Must be a path.")?.trim();
                if s.chars().any(char::is_control) {
                    return Err("Must not contain control characters.".into());
                }
                Ok(Value::from(s))
            }
            Kind::Address => {
                let s = v.as_str().ok_or("Must be an address like 0.0.0.0:8080.")?.trim();
                check_address(s)?;
                Ok(Value::from(s))
            }
            Kind::Choice { options } => {
                let s = v.as_str().unwrap_or_default();
                if options.iter().any(|o| o.value == s) {
                    Ok(Value::from(s))
                } else {
                    let all: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
                    Err(format!("Must be one of: {}.", all.join(", ")))
                }
            }
            Kind::List => {
                let items: Vec<String> = match v {
                    Value::Array(a) => a
                        .iter()
                        .map(|x| x.as_str().map(|s| s.trim().to_string()).ok_or("Every item must be text."))
                        .collect::<Result<_, _>>()?,
                    Value::String(s) => s.split([',', '\n']).map(|x| x.trim().to_string()).collect(),
                    _ => return Err("Must be a list of text values.".into()),
                };
                let items: Vec<String> = items.into_iter().filter(|s| !s.is_empty()).collect();
                if items.iter().any(|s| s.chars().any(char::is_control)) {
                    return Err("Must not contain control characters.".into());
                }
                if items.is_empty() {
                    return if self.optional { Ok(Value::Null) } else { Err("Give at least one value.".into()) };
                }
                Ok(Value::from(items))
            }
            Kind::Map => {
                let Value::Object(m) = v else { return Err("Must be names with a number each.".into()) };
                let mut out = serde_json::Map::new();
                for (k, n) in m {
                    let name = k.trim();
                    if name.is_empty() {
                        return Err("Every entry needs a name.".into());
                    }
                    let n = n.as_u64().filter(|n| *n <= u32::MAX as u64);
                    let Some(n) = n else { return Err(format!("{name}: must be a whole number of 0 or more.")) };
                    out.insert(name.to_string(), Value::from(n));
                }
                Ok(Value::Object(out))
            }
            Kind::Options { .. } => {
                let Value::Object(m) = v else { return Err("Must be names with a text value each.".into()) };
                let mut out = serde_json::Map::new();
                for (k, x) in m {
                    let name = k.trim();
                    if name.is_empty() || name.chars().any(|c| c.is_whitespace() || c.is_control()) {
                        return Err(format!("'{name}' is not a valid name (no spaces)."));
                    }
                    let text = match x {
                        Value::String(s) => s.trim().to_string(),
                        Value::Bool(b) => b.to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => return Err(format!("{name}: must be text.")),
                    };
                    if text.chars().any(char::is_control) {
                        return Err(format!("{name}: must not contain control characters."));
                    }
                    if !text.is_empty() {
                        out.insert(name.to_string(), Value::from(text));
                    }
                }
                Ok(Value::Object(out))
            }
        }
    }
}

/// `12345678` as `12,345,678`, for messages.
fn group(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn check_address(s: &str) -> Result<(), String> {
    let bad = || format!("'{s}' is not an address like 0.0.0.0:8080 (host or IP, a colon, then a port).");
    let (host, port) = s.rsplit_once(':').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let host_ok = !host.is_empty()
        && !host.contains(char::is_whitespace)
        && (host.starts_with('[') == host.ends_with(']'))
        && (host.starts_with('[') || !host.contains(':'));
    if port == 0 || !host_ok { Err(bad()) } else { Ok(()) }
}

/// A problem with a value, for the admin; `key` is `None` when it is not
/// about one setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub key: Option<String>,
    pub message: String,
}

impl Problem {
    pub fn at(key: &str, message: impl Into<String>) -> Self {
        Problem { key: Some(key.into()), message: message.into() }
    }
    pub fn general(message: impl Into<String>) -> Self {
        Problem { key: None, message: message.into() }
    }
}

/// Every known setting, grouped into sections, in display order.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Registry {
    pub sections: Vec<Section>,
    pub settings: Vec<Setting>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a section; the settings added next belong to it. Opening an
    /// existing id again adds to that section.
    pub fn section(&mut self, id: &str, title: &str, help: &str) -> &mut Self {
        if let Some(pos) = self.sections.iter().position(|s| s.id == id) {
            let s = self.sections.remove(pos);
            self.sections.push(s);
        } else {
            self.sections.push(Section { id: id.into(), title: title.into(), help: help.into(), actions: vec![] });
        }
        self
    }

    /// Add a button to the current section; see [`Action`].
    pub fn action(&mut self, id: &str, label: &str, help: &str) -> &mut Self {
        let s = self.sections.last_mut().expect("open a section before adding actions");
        s.actions.push(Action { id: id.into(), label: label.into(), help: help.into() });
        self
    }

    /// Add a setting to the current section.
    ///
    /// # Panics
    /// When the key is already registered or no section was opened: both
    /// are programming errors that a test catches.
    pub fn add(&mut self, mut s: Setting) -> &mut Self {
        let section = self.sections.last().expect("open a section before adding settings").id.clone();
        assert!(self.get(&s.key).is_none(), "setting {} registered twice", s.key);
        if s.section.is_empty() {
            s.section = section;
        }
        self.settings.push(s);
        self
    }

    pub fn get(&self, key: &str) -> Option<&Setting> {
        self.settings.iter().find(|s| s.key == key)
    }

    /// Defaults must pass their own checks; returns the keys that do not.
    pub fn bad_defaults(&self) -> Vec<String> {
        self.settings
            .iter()
            .filter(|s| !(s.default.is_null() && s.optional) && s.check(&s.default).as_ref() != Ok(&s.default))
            .map(|s| s.key.clone())
            .collect()
    }
}

/// The value at a dotted `key` in a JSON tree.
pub fn get_path<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.').try_fold(tree, |v, part| v.get(part))
}

/// Set the value at a dotted `key`, creating tables on the way (a
/// non-table in the way is replaced).
pub fn set_path(tree: &mut Value, key: &str, v: Value) {
    let mut cur = tree;
    for part in key.split('.') {
        if !cur.is_object() {
            *cur = Value::Object(Default::default());
        }
        cur = cur.as_object_mut().expect("object").entry(part).or_insert(Value::Null);
    }
    *cur = v;
}

/// Drop `null` values, then tables left empty: an unset optional key is
/// the same as a missing one, and a table with nothing set (`[http.tls]`)
/// is the same as no table.
pub fn prune_nulls(tree: &mut Value) {
    if let Value::Object(m) = tree {
        for v in m.values_mut() {
            prune_nulls(v);
        }
        m.retain(|_, v| !(v.is_null() || v.as_object().is_some_and(|o| o.is_empty())));
    }
}

/// `file` with `layers` applied in order (each a map of dotted key to
/// value), nulls pruned: the tree the server's `Config` is read from.
pub fn merged<'a>(file: &Value, layers: impl IntoIterator<Item = &'a BTreeMap<String, Value>>) -> Value {
    let mut tree = if file.is_object() { file.clone() } else { Value::Object(Default::default()) };
    for layer in layers {
        for (k, v) in layer {
            set_path(&mut tree, k, v.clone());
        }
    }
    prune_nulls(&mut tree);
    tree
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn integers() {
        let s = Setting::int("a.b", "B", 1, 3600);
        assert_eq!(s.check(&json!(10)), Ok(json!(10)));
        assert_eq!(s.check(&json!("1,200")), Ok(json!(1200)));
        assert_eq!(s.check(&json!(0)), Err("Must be at least 1.".into()));
        assert_eq!(s.check(&json!(5000)), Err("Must be at most 3,600.".into()));
        assert_eq!(s.check(&json!(1.5)), Err("Must be a whole number.".into()));
        assert_eq!(s.check(&json!("ten")), Err("Must be a whole number.".into()));
        assert_eq!(s.check(&Value::Null), Err("A value is required.".into()));
        assert_eq!(s.clone().optional().check(&json!("")), Ok(Value::Null));
    }

    #[test]
    fn text_choice_bool() {
        let t = Setting::text("a.t", "T");
        assert_eq!(t.check(&json!("  x ")), Ok(json!("x")));
        assert!(t.check(&json!("")).is_err());
        assert!(t.check(&json!("a\nb")).is_err());
        let c = Setting::choice("a.c", "C", vec![Choice::new("fsync", "Fsync", ""), Choice::new("os", "OS", "")]);
        assert_eq!(c.check(&json!("os")), Ok(json!("os")));
        assert_eq!(c.check(&json!("never")), Err("Must be one of: fsync, os.".into()));
        let b = Setting::bool("a.b", "B");
        assert_eq!(b.check(&json!("true")), Ok(json!(true)));
        assert!(b.check(&json!(1)).is_err());
    }

    #[test]
    fn paragraphs_keep_line_breaks() {
        let p = Setting::paragraph("a.p", "P").optional();
        assert_eq!(p.check(&json!("  Line one\r\nLine two\n")), Ok(json!("Line one\nLine two")));
        assert_eq!(p.check(&json!("  ")), Ok(Value::Null));
        assert!(p.check(&json!("a\u{7}b")).is_err());
        assert!(p.check(&json!("x".repeat(PARAGRAPH_MAX + 1))).is_err());
    }

    #[test]
    fn addresses() {
        let a = Setting::address("a.l", "L");
        for ok in ["0.0.0.0:8080", "localhost:80", "[::1]:8443", "kairox-1.example.com:8080"] {
            assert!(a.check(&json!(ok)).is_ok(), "{ok}");
        }
        for bad in ["8080", "host:", ":8080", "host:0", "host:70000", "::1:80", "a b:80"] {
            assert!(a.check(&json!(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn lists_and_maps() {
        let l = Setting::list("a.l", "L");
        assert_eq!(l.check(&json!("c1:9042, c2:9042\n")), Ok(json!(["c1:9042", "c2:9042"])));
        assert_eq!(l.check(&json!([" x "])), Ok(json!(["x"])));
        assert!(l.check(&json!([])).is_err());
        assert_eq!(l.clone().optional().check(&json!([])), Ok(Value::Null));
        let m = Setting::map("a.m", "M");
        assert_eq!(m.check(&json!({"dc1": 3})), Ok(json!({"dc1": 3})));
        assert!(m.check(&json!({"dc1": -1})).is_err());
        assert!(m.check(&json!({"": 1})).is_err());
    }

    #[test]
    fn registry_sections_and_duplicates() {
        let mut r = Registry::new();
        r.section("http", "Web", "").add(Setting::int("http.a", "A", 0, 9).default(1));
        r.section("wal", "WAL", "").add(Setting::int("wal.b", "B", 0, 9).default(99));
        r.section("http", "Web", "").add(Setting::bool("http.c", "C").default(true));
        assert_eq!(r.get("http.c").unwrap().section, "http");
        assert_eq!(r.bad_defaults(), vec!["wal.b".to_string()]);
        let dup = std::panic::catch_unwind(move || {
            r.add(Setting::bool("http.c", "again"));
        });
        assert!(dup.is_err());
    }

    #[test]
    fn paths_and_merging() {
        let file = json!({"http": {"listen": "0.0.0.0:8080", "tls": {"cert_file": "/c", "key_file": "/k"}}});
        assert_eq!(get_path(&file, "http.tls.key_file"), Some(&json!("/k")));
        assert_eq!(get_path(&file, "http.nope.x"), None);
        let ui: BTreeMap<String, Value> = [
            ("http.listen".to_string(), json!("127.0.0.1:9000")),
            ("http.tls.cert_file".to_string(), Value::Null),
            ("http.tls.key_file".to_string(), Value::Null),
            ("wal.max_bytes".to_string(), json!(5)),
        ]
        .into();
        let tree = merged(&file, [&ui]);
        assert_eq!(tree, json!({"http": {"listen": "127.0.0.1:9000"}, "wal": {"max_bytes": 5}}));
    }

    #[test]
    fn options_mask_and_keep_secrets() {
        let o = Setting::options("jobs.storage_options", "Options", &["region"], &["secret_access_key"]);
        let v = o.check(&json!({"region": " eu-west-1 ", "secret_access_key": "s3cr3t", "allow_http": true})).unwrap();
        assert_eq!(v, json!({"region": "eu-west-1", "secret_access_key": "s3cr3t", "allow_http": "true"}));
        assert!(o.check(&json!({"bad key": "x"})).is_err());
        assert!(o.check(&json!({"k": ["x"]})).is_err());
        assert_eq!(o.mask(&v), json!({"region": "eu-west-1", "secret_access_key": null, "allow_http": "true"}));
        // The UI sends the masked map back: null keeps the saved secret; a dropped key is removed.
        let back = o.keep_secrets(&json!({"region": "us-east-1", "secret_access_key": null}), &v);
        assert_eq!(back, json!({"region": "us-east-1", "secret_access_key": "s3cr3t"}));
        assert_eq!(o.keep_secrets(&json!({"secret_access_key": null}), &json!({})), json!({}));
        let mut r = Registry::new();
        r.section("jobs", "Jobs", "").action("test", "Test connection", "");
        assert_eq!(r.sections[0].actions[0].id, "test");
    }

    #[test]
    fn serializes_flat() {
        let s = Setting::int("http.q", "Q", 1, 60).default(10).unit("seconds").live();
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["type"], "integer");
        assert_eq!(v["min"], 1);
        assert_eq!(v["restart"], false);
        assert!(v.get("env").is_none());
    }
}
