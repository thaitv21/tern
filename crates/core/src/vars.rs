//! `{{variable}}` resolution with Postman precedence and dynamic variables.

use indexmap::IndexMap;
use std::ops::Range;

pub type VarMap = IndexMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Local,
    Data,
    Environment,
    Collection,
    Global,
    Dynamic,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::Local => "local",
            Scope::Data => "data",
            Scope::Environment => "environment",
            Scope::Collection => "collection",
            Scope::Global => "global",
            Scope::Dynamic => "dynamic",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VarScopes {
    pub global: VarMap,
    pub collection: VarMap,
    pub environment: VarMap,
    pub data: VarMap,
    pub local: VarMap,
}

pub const DYNAMIC_VARS: [&str; 9] = [
    "$guid",
    "$randomUUID",
    "$timestamp",
    "$isoTimestamp",
    "$randomInt",
    "$randomBoolean",
    "$randomAlphaNumeric",
    "$randomEmail",
    "$randomFirstName",
];

fn dynamic(name: &str) -> Option<String> {
    use rand::Rng;
    let mut rng = rand::rng();
    Some(match name {
        "$guid" | "$randomUUID" => uuid::Uuid::new_v4().to_string(),
        "$timestamp" => chrono::Utc::now().timestamp().to_string(),
        "$isoTimestamp" => chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "$randomInt" => rng.random_range(0..1000).to_string(),
        "$randomBoolean" => rng.random_bool(0.5).to_string(),
        "$randomAlphaNumeric" => {
            const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
            (CHARS[rng.random_range(0..CHARS.len())] as char).to_string()
        }
        "$randomEmail" => format!("user{}@example.com", rng.random_range(1000..99999)),
        "$randomFirstName" => {
            const NAMES: [&str; 8] = ["Alice", "Bob", "Carol", "Dave", "Eve", "Frank", "Grace", "Heidi"];
            NAMES[rng.random_range(0..NAMES.len())].to_string()
        }
        _ => return None,
    })
}

/// Find `{{name}}` occurrences: returns (byte range of the whole `{{...}}`, trimmed name).
pub fn find_vars(s: &str) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            if let Some(end) = s[i + 2..].find("}}") {
                let inner = &s[i + 2..i + 2 + end];
                if !inner.contains('{') && !inner.contains('\n') {
                    let range = i..i + 2 + end + 2;
                    out.push((range.clone(), inner.trim().to_string()));
                    i = range.end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

impl VarScopes {
    /// Look up a variable by name following precedence local > data > environment > collection > global.
    pub fn lookup(&self, key: &str) -> Option<(&str, Scope)> {
        for (map, scope) in [
            (&self.local, Scope::Local),
            (&self.data, Scope::Data),
            (&self.environment, Scope::Environment),
            (&self.collection, Scope::Collection),
            (&self.global, Scope::Global),
        ] {
            if let Some(v) = map.get(key) {
                return Some((v.as_str(), scope));
            }
        }
        None
    }

    pub fn get(&self, key: &str) -> Option<String> {
        if let Some((v, _)) = self.lookup(key) {
            return Some(v.to_string());
        }
        if key.starts_with('$') {
            return dynamic(key);
        }
        None
    }

    pub fn is_defined(&self, key: &str) -> bool {
        self.lookup(key).is_some() || (key.starts_with('$') && DYNAMIC_VARS.contains(&key))
    }

    /// Replace every `{{name}}` with its value. Unknown variables are kept literally.
    /// Values may themselves reference variables (resolved up to 5 levels deep).
    pub fn substitute(&self, s: &str) -> String {
        let mut current = s.to_string();
        for _ in 0..5 {
            let found = find_vars(&current);
            if found.is_empty() {
                break;
            }
            let mut out = String::with_capacity(current.len());
            let mut last = 0;
            let mut changed = false;
            for (range, name) in found {
                out.push_str(&current[last..range.start]);
                match self.get(&name) {
                    Some(v) => {
                        out.push_str(&v);
                        changed = true;
                    }
                    None => out.push_str(&current[range.clone()]),
                }
                last = range.end;
            }
            out.push_str(&current[last..]);
            current = out;
            if !changed {
                break;
            }
        }
        current
    }

    /// Names referenced in `s` that cannot be resolved.
    pub fn unresolved(&self, s: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (_, name) in find_vars(&self.substitute(s)) {
            if !self.is_defined(&name) && !out.contains(&name) {
                out.push(name);
            }
        }
        out
    }

    /// Every visible variable with its winning scope (for the "quick look" popover).
    pub fn all(&self) -> Vec<(String, String, Scope)> {
        let mut seen: IndexMap<String, (String, Scope)> = IndexMap::new();
        for (map, scope) in [
            (&self.local, Scope::Local),
            (&self.data, Scope::Data),
            (&self.environment, Scope::Environment),
            (&self.collection, Scope::Collection),
            (&self.global, Scope::Global),
        ] {
            for (k, v) in map {
                seen.entry(k.clone()).or_insert((v.clone(), scope));
            }
        }
        seen.into_iter().map(|(k, (v, s))| (k, v, s)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scopes() -> VarScopes {
        let mut s = VarScopes::default();
        s.global.insert("host".into(), "global.example".into());
        s.collection.insert("host".into(), "collection.example".into());
        s.collection.insert("version".into(), "v1".into());
        s.environment.insert("host".into(), "env.example".into());
        s.environment.insert("base".into(), "https://{{host}}/{{version}}".into());
        s
    }

    #[test]
    fn precedence() {
        let mut s = scopes();
        assert_eq!(s.get("host").unwrap(), "env.example");
        s.local.insert("host".into(), "local".into());
        assert_eq!(s.get("host").unwrap(), "local");
        assert_eq!(s.lookup("version").unwrap().1, Scope::Collection);
    }

    #[test]
    fn substitute_nested_and_unresolved() {
        let s = scopes();
        assert_eq!(s.substitute("{{base}}/users/{{ id }}"), "https://env.example/v1/users/{{ id }}");
        assert_eq!(s.unresolved("{{base}}/{{id}}"), vec!["id".to_string()]);
    }

    #[test]
    fn dynamic_vars() {
        let s = VarScopes::default();
        assert_eq!(s.substitute("{{$guid}}").len(), 36);
        assert!(s.substitute("{{$timestamp}}").parse::<i64>().is_ok());
        assert!(s.unresolved("{{$randomInt}}").is_empty());
    }

    #[test]
    fn find_vars_ranges() {
        let v = find_vars("a {{x}} b {{ y }}");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].0, 2..7);
        assert_eq!(v[1].1, "y");
    }
}
