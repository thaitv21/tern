//! Workspace persistence: one directory per collection, one JSON file per request.
//!
//! ```text
//! <root>/workspace.json
//! <root>/globals.json
//! <root>/environments/<slug>.env.json
//! <root>/collections/<slug>/_collection.json
//! <root>/collections/<slug>/<folder>/_folder.json
//! <root>/collections/<slug>/<request>.req.json
//! <root>/.local/{history.jsonl,cookies.json,secrets.json}
//! ```

use crate::error::{CoreError, Result};
use crate::model::*;
use crate::slug::{slugify, unique};
use crate::vars::VarScopes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const COLLECTION_FILE: &str = "_collection.json";
const FOLDER_FILE: &str = "_folder.json";
const REQ_EXT: &str = ".req.json";
const ENV_EXT: &str = ".env.json";
/// Collection environments live in `<collection>/_environments/` (folder slugs never start with `_`).
const COLLECTION_ENV_DIR: &str = "_environments";

fn merge_secrets(env: &mut Environment, secrets: &Secrets) {
    if let Some(s) = secrets.get(&env.id.to_string()) {
        for v in env.variables.iter_mut().filter(|v| v.secret) {
            if let Some(val) = s.get(&v.key) {
                v.value = val.clone();
            }
        }
    }
}

fn load_env_dir(dir: &Path, secrets: &Secrets, warnings: &mut Vec<String>) -> Vec<Environment> {
    let Ok(rd) = fs::read_dir(dir) else { return vec![] };
    let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(ENV_EXT)).collect();
    files.sort();
    let mut out: Vec<Environment> = vec![];
    for f in files {
        match read_json::<Environment>(&f) {
            Ok(mut env) => {
                if env.id.is_nil() || out.iter().any(|e| e.id == env.id) {
                    env.id = Uuid::new_v4();
                }
                merge_secrets(&mut env, secrets);
                out.push(env);
            }
            Err(e) => warnings.push(format!("Skipped environment {}: {e}", f.display())),
        }
    }
    out
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct WorkspaceMeta {
    name: String,
    collections: Vec<String>,
    active_environment: Option<Uuid>,
    /// Active collection-scoped environment per collection id.
    collection_environments: BTreeMap<String, Uuid>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct GlobalsFile {
    variables: Vec<Variable>,
}

type Secrets = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug, Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub name: String,
    pub collections: Vec<Collection>,
    pub environments: Vec<Environment>,
    pub globals: Vec<Variable>,
    pub active_environment: Option<Uuid>,
    /// Active collection environment per collection (machine-local choice).
    pub collection_env: HashMap<Uuid, Uuid>,
    collection_dirs: HashMap<Uuid, String>,
    environment_files: HashMap<Uuid, String>,
}

/// Write JSON atomically (temp file + rename).
pub fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp~");
    let data = serde_json::to_vec_pretty(value)?;
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let data = fs::read(path)?;
    serde_json::from_slice(&data).map_err(|e| CoreError::Invalid(format!("{}: {e}", path.display())))
}

fn read_value(path: &Path) -> Result<Value> {
    read_json(path)
}

/// Serialize a container (collection or folder) without children, plus an `order` list.
fn container_json<T: Serialize>(value: &T, order: Vec<String>) -> Result<Value> {
    let mut v = serde_json::to_value(value)?;
    if let Value::Object(map) = &mut v {
        map.remove("items");
        map.insert("order".into(), Value::Array(order.into_iter().map(Value::String).collect()));
    }
    Ok(v)
}

fn take_order(v: &mut Value) -> Vec<String> {
    match v.as_object_mut().and_then(|m| m.remove("order")) {
        Some(Value::Array(a)) => a.into_iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => vec![],
    }
}

/// Write `items` into `dir`, removing stale request files / folders. Returns the order list.
fn save_items(dir: &Path, items: &[Item]) -> Result<Vec<String>> {
    fs::create_dir_all(dir)?;
    let mut used: HashSet<String> = HashSet::new();
    let mut order = Vec::new();
    for item in items {
        match item {
            Item::Folder(f) => {
                let name = unique(&slugify(&f.name), |c| used.contains(c) || c == "_collection" || c == "_folder");
                used.insert(name.clone());
                let sub = dir.join(&name);
                let child_order = save_items(&sub, &f.items)?;
                write_json(&sub.join(FOLDER_FILE), &container_json(f, child_order)?)?;
                order.push(name);
            }
            Item::Request(r) => {
                let stem = unique(&slugify(&r.name), |c| used.contains(&format!("{c}{REQ_EXT}")));
                let file = format!("{stem}{REQ_EXT}");
                used.insert(file.clone());
                write_json(&dir.join(&file), r)?;
                order.push(file);
            }
        }
    }
    // Remove stale entries we own.
    for entry in fs::read_dir(dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        if used.contains(&name) {
            continue;
        }
        if name.ends_with(REQ_EXT) {
            let _ = fs::remove_file(&path);
        } else if path.is_dir() && path.join(FOLDER_FILE).exists() {
            let _ = fs::remove_dir_all(&path);
        }
    }
    Ok(order)
}

fn load_items(dir: &Path, order: &[String], warnings: &mut Vec<String>) -> Vec<Item> {
    let mut names: Vec<String> = order.to_vec();
    // Entries not listed in `order` (e.g. added by hand or via git) go last, sorted.
    let mut extra: Vec<String> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| !names.contains(n))
                .filter(|n| n.ends_with(REQ_EXT) || dir.join(n).join(FOLDER_FILE).exists())
                .collect()
        })
        .unwrap_or_default();
    extra.sort();
    names.extend(extra);

    let mut items = Vec::new();
    let mut seen_ids = HashSet::new();
    for name in names {
        let path = dir.join(&name);
        if name.ends_with(REQ_EXT) {
            match read_json::<Request>(&path) {
                Ok(mut r) => {
                    if r.id.is_nil() || !seen_ids.insert(r.id) {
                        r.id = Uuid::new_v4();
                    }
                    items.push(Item::Request(r));
                }
                Err(e) => warnings.push(format!("Skipped request {}: {e}", path.display())),
            }
        } else if path.join(FOLDER_FILE).exists() {
            match read_value(&path.join(FOLDER_FILE)) {
                Ok(mut v) => {
                    let child_order = take_order(&mut v);
                    match serde_json::from_value::<Folder>(v) {
                        Ok(mut f) => {
                            if f.id.is_nil() || !seen_ids.insert(f.id) {
                                f.id = Uuid::new_v4();
                            }
                            f.items = load_items(&path, &child_order, warnings);
                            items.push(Item::Folder(f));
                        }
                        Err(e) => warnings.push(format!("Skipped folder {}: {e}", path.display())),
                    }
                }
                Err(e) => warnings.push(format!("Skipped folder {}: {e}", path.display())),
            }
        }
    }
    items
}

impl Workspace {
    /// Open the workspace at `root`, creating the layout if missing.
    /// Returns warnings for files that could not be loaded.
    pub fn open(root: impl Into<PathBuf>) -> Result<(Workspace, Vec<String>)> {
        let root = root.into();
        fs::create_dir_all(root.join("collections"))?;
        fs::create_dir_all(root.join("environments"))?;
        fs::create_dir_all(root.join(".local"))?;
        let gitignore = root.join(".gitignore");
        if !gitignore.exists() {
            fs::write(&gitignore, ".local/\n*.tmp~\n")?;
        }
        let mut warnings = Vec::new();
        let meta: WorkspaceMeta = if root.join("workspace.json").exists() {
            read_json(&root.join("workspace.json")).unwrap_or_else(|e| {
                warnings.push(format!("workspace.json: {e}"));
                WorkspaceMeta::default()
            })
        } else {
            WorkspaceMeta { name: "My Workspace".into(), ..Default::default() }
        };

        let mut ws = Workspace {
            name: if meta.name.is_empty() { "My Workspace".into() } else { meta.name.clone() },
            root: root.clone(),
            collections: vec![],
            environments: vec![],
            globals: vec![],
            active_environment: meta.active_environment,
            collection_env: meta
                .collection_environments
                .iter()
                .filter_map(|(k, v)| Uuid::parse_str(k).ok().map(|k| (k, *v)))
                .collect(),
            collection_dirs: HashMap::new(),
            environment_files: HashMap::new(),
        };

        let secrets: Secrets = read_json(&ws.secrets_path()).unwrap_or_default();

        // Collections: listed order first, then any other directories.
        let coll_root = root.join("collections");
        let mut dirs = meta.collections.clone();
        let mut others: Vec<String> = fs::read_dir(&coll_root)?
            .flatten()
            .filter(|e| e.path().join(COLLECTION_FILE).exists())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| !dirs.contains(n))
            .collect();
        others.sort();
        dirs.extend(others);
        for dir in dirs {
            let path = coll_root.join(&dir);
            if !path.join(COLLECTION_FILE).exists() {
                continue;
            }
            match read_value(&path.join(COLLECTION_FILE)) {
                Ok(mut v) => {
                    let order = take_order(&mut v);
                    match serde_json::from_value::<Collection>(v) {
                        Ok(mut c) => {
                            if c.id.is_nil() || ws.collection_dirs.contains_key(&c.id) {
                                c.id = Uuid::new_v4();
                            }
                            c.items = load_items(&path, &order, &mut warnings);
                            c.environments = load_env_dir(&path.join(COLLECTION_ENV_DIR), &secrets, &mut warnings);
                            ws.collection_dirs.insert(c.id, dir.clone());
                            ws.collections.push(c);
                        }
                        Err(e) => warnings.push(format!("Skipped collection {dir}: {e}")),
                    }
                }
                Err(e) => warnings.push(format!("Skipped collection {dir}: {e}")),
            }
        }

        // Environments.
        let mut env_files: Vec<_> = fs::read_dir(root.join("environments"))?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(ENV_EXT))
            .collect();
        env_files.sort();
        for file in env_files {
            match read_json::<Environment>(&root.join("environments").join(&file)) {
                Ok(mut env) => {
                    if env.id.is_nil() || ws.environment_files.contains_key(&env.id) {
                        env.id = Uuid::new_v4();
                    }
                    merge_secrets(&mut env, &secrets);
                    ws.environment_files.insert(env.id, file);
                    ws.environments.push(env);
                }
                Err(e) => warnings.push(format!("Skipped environment {file}: {e}")),
            }
        }
        if let Some(active) = ws.active_environment
            && !ws.environments.iter().any(|e| e.id == active)
        {
            ws.active_environment = None;
        }
        let colls = ws.collections.clone();
        ws.collection_env
            .retain(|cid, eid| colls.iter().any(|c| c.id == *cid && c.environments.iter().any(|e| e.id == *eid)));

        if root.join("globals.json").exists() {
            match read_json::<GlobalsFile>(&root.join("globals.json")) {
                Ok(g) => ws.globals = g.variables,
                Err(e) => warnings.push(format!("globals.json: {e}")),
            }
        }
        ws.save_meta()?;
        Ok((ws, warnings))
    }

    pub fn local_dir(&self) -> PathBuf {
        self.root.join(".local")
    }

    fn secrets_path(&self) -> PathBuf {
        self.local_dir().join("secrets.json")
    }

    pub fn save_meta(&self) -> Result<()> {
        let collections = self.collections.iter().filter_map(|c| self.collection_dirs.get(&c.id).cloned()).collect();
        write_json(
            &self.root.join("workspace.json"),
            &WorkspaceMeta {
                name: self.name.clone(),
                collections,
                active_environment: self.active_environment,
                collection_environments: self.collection_env.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            },
        )
    }

    pub fn collection(&self, id: Uuid) -> Option<&Collection> {
        self.collections.iter().find(|c| c.id == id)
    }

    pub fn collection_mut(&mut self, id: Uuid) -> Option<&mut Collection> {
        self.collections.iter_mut().find(|c| c.id == id)
    }

    /// The collection that contains the item with `id`.
    pub fn collection_of(&self, item_id: Uuid) -> Option<&Collection> {
        self.collections.iter().find(|c| c.contains(item_id))
    }

    pub fn environment(&self, id: Uuid) -> Option<&Environment> {
        self.environments.iter().find(|e| e.id == id)
    }

    pub fn environment_mut(&mut self, id: Uuid) -> Option<&mut Environment> {
        self.environments.iter_mut().find(|e| e.id == id)
    }

    pub fn active_env(&self) -> Option<&Environment> {
        self.active_environment.and_then(|id| self.environment(id))
    }

    pub fn add_collection(&mut self, c: Collection) -> Result<Uuid> {
        let id = c.id;
        self.collections.push(c);
        self.save_collection(id)?;
        Ok(id)
    }

    /// Persist one collection (rewrites its directory, renames it if the name changed).
    pub fn save_collection(&mut self, id: Uuid) -> Result<()> {
        let Some(c) = self.collection(id) else {
            return Err(CoreError::Invalid(format!("collection {id} not found")));
        };
        let coll_root = self.root.join("collections");
        let base = slugify(&c.name);
        let current = self.collection_dirs.get(&id).cloned();
        let taken: HashSet<String> =
            self.collection_dirs.iter().filter(|(k, _)| **k != id).map(|(_, v)| v.clone()).collect();
        let dir_name = match &current {
            Some(cur) if crate::slug::matches_base(cur, &base) => cur.clone(),
            _ => unique(&base, |n| taken.contains(n) || (coll_root.join(n).exists() && current.as_deref() != Some(n))),
        };
        if let Some(cur) = &current
            && *cur != dir_name
            && coll_root.join(cur).exists()
        {
            fs::rename(coll_root.join(cur), coll_root.join(&dir_name))?;
        }
        let dir = coll_root.join(&dir_name);
        let order = save_items(&dir, &c.items)?;
        write_json(&dir.join(COLLECTION_FILE), &container_json(c, order)?)?;
        let envs = c.environments.clone();
        self.save_env_dir(&dir.join(COLLECTION_ENV_DIR), &envs)?;
        self.collection_dirs.insert(id, dir_name);
        self.save_meta()
    }

    pub fn delete_collection(&mut self, id: Uuid) -> Result<()> {
        if let Some(dir) = self.collection_dirs.remove(&id) {
            let path = self.root.join("collections").join(dir);
            if path.exists() {
                fs::remove_dir_all(path)?;
            }
        }
        self.collections.retain(|c| c.id != id);
        self.save_meta()
    }

    pub fn add_environment(&mut self, env: Environment) -> Result<Uuid> {
        let id = env.id;
        self.environments.push(env);
        self.save_environment(id)?;
        Ok(id)
    }

    pub fn save_environment(&mut self, id: Uuid) -> Result<()> {
        let Some(env) = self.environment(id).cloned() else {
            return Err(CoreError::Invalid(format!("environment {id} not found")));
        };
        let env_root = self.root.join("environments");
        let base = slugify(&env.name);
        let current = self.environment_files.get(&id).cloned();
        let taken: HashSet<String> =
            self.environment_files.iter().filter(|(k, _)| **k != id).map(|(_, v)| v.clone()).collect();
        let file = match &current {
            Some(cur) if crate::slug::matches_base(cur.trim_end_matches(ENV_EXT), &base) => cur.clone(),
            _ => format!("{}{ENV_EXT}", unique(&base, |n| taken.contains(&format!("{n}{ENV_EXT}")))),
        };
        if let Some(cur) = &current
            && *cur != file
        {
            let _ = fs::remove_file(env_root.join(cur));
        }
        let public = self.store_secrets(&[env])?.remove(0);
        write_json(&env_root.join(&file), &public)?;
        self.environment_files.insert(id, file);
        Ok(())
    }

    pub fn delete_environment(&mut self, id: Uuid) -> Result<()> {
        if let Some(file) = self.environment_files.remove(&id) {
            let _ = fs::remove_file(self.root.join("environments").join(file));
        }
        self.environments.retain(|e| e.id != id);
        let mut secrets: Secrets = read_json(&self.secrets_path()).unwrap_or_default();
        if secrets.remove(&id.to_string()).is_some() {
            write_json(&self.secrets_path(), &secrets)?;
        }
        if self.active_environment == Some(id) {
            self.active_environment = None;
        }
        self.save_meta()
    }

    /// Move secret values of `envs` into `.local/secrets.json`; returns the shareable copies.
    fn store_secrets(&self, envs: &[Environment]) -> Result<Vec<Environment>> {
        let mut secrets: Secrets = read_json(&self.secrets_path()).unwrap_or_default();
        let mut out = Vec::with_capacity(envs.len());
        for env in envs {
            let mut public = env.clone();
            let mut secret_values = BTreeMap::new();
            for v in public.variables.iter_mut().filter(|v| v.secret) {
                secret_values.insert(v.key.clone(), std::mem::take(&mut v.value));
            }
            if secret_values.is_empty() {
                secrets.remove(&env.id.to_string());
            } else {
                secrets.insert(env.id.to_string(), secret_values);
            }
            out.push(public);
        }
        write_json(&self.secrets_path(), &secrets)?;
        Ok(out)
    }

    /// Write collection environments as `<dir>/<slug>.env.json`, removing stale files.
    fn save_env_dir(&self, dir: &Path, envs: &[Environment]) -> Result<()> {
        if envs.is_empty() {
            if dir.exists() {
                fs::remove_dir_all(dir)?;
            }
            return Ok(());
        }
        fs::create_dir_all(dir)?;
        let public = self.store_secrets(envs)?;
        let mut used = HashSet::new();
        for env in &public {
            let stem = unique(&slugify(&env.name), |c| used.contains(&format!("{c}{ENV_EXT}")));
            let file = format!("{stem}{ENV_EXT}");
            write_json(&dir.join(&file), env)?;
            used.insert(file);
        }
        for entry in fs::read_dir(dir)?.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(ENV_EXT) && !used.contains(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    /// The active collection-scoped environment of a collection.
    pub fn active_collection_env(&self, collection: Uuid) -> Option<&Environment> {
        let env = *self.collection_env.get(&collection)?;
        self.collection(collection)?.environments.iter().find(|e| e.id == env)
    }

    /// Select (or clear) the active environment of a collection and persist the choice.
    pub fn set_collection_env(&mut self, collection: Uuid, env: Option<Uuid>) -> Result<()> {
        match env {
            Some(e) => {
                self.collection_env.insert(collection, e);
            }
            None => {
                self.collection_env.remove(&collection);
            }
        }
        self.save_meta()
    }

    /// Find a collection environment by id: (collection id, environment).
    pub fn collection_environment_mut(&mut self, env: Uuid) -> Option<(Uuid, &mut Environment)> {
        self.collections.iter_mut().find_map(|c| {
            let cid = c.id;
            c.environments.iter_mut().find(|e| e.id == env).map(|e| (cid, e))
        })
    }

    pub fn save_globals(&self) -> Result<()> {
        write_json(&self.root.join("globals.json"), &GlobalsFile { variables: self.globals.clone() })
    }

    /// Variable scopes for a request in `collection` (if any) with the active environment.
    pub fn var_scopes(&self, collection: Option<Uuid>) -> VarScopes {
        VarScopes {
            global: vars_to_map(&self.globals),
            collection: collection
                .and_then(|id| self.collection(id))
                .map(|c| vars_to_map(&c.variables))
                .unwrap_or_default(),
            environment: {
                // Workspace environment, overridden by the collection's own active environment.
                let mut env = self.active_env().map(|e| vars_to_map(&e.variables)).unwrap_or_default();
                if let Some(ce) = collection.and_then(|c| self.active_collection_env(c)) {
                    env.extend(vars_to_map(&ce.variables));
                }
                env
            },
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Collection {
        let mut c = Collection::new("My API");
        c.variables.push(Variable::new("v", "1"));
        let mut f = Folder::new("Users");
        f.items.push(Item::Request(Request::new_http("Get user", "GET", "http://h/u/1")));
        f.items.push(Item::Request(Request::new_http("Get user", "GET", "http://h/u/2")));
        c.items.push(Item::Folder(f));
        c.items.push(Item::Request(Request::new_http("Login", "POST", "http://h/login")));
        c
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, w) = Workspace::open(dir.path()).unwrap();
        assert!(w.is_empty());
        let c = sample();
        ws.add_collection(c.clone()).unwrap();
        let mut env = Environment::new("Dev");
        env.variables.push(Variable::new("host", "localhost"));
        env.variables.push(Variable { secret: true, ..Variable::new("token", "s3cret") });
        let env_id = ws.add_environment(env.clone()).unwrap();
        ws.active_environment = Some(env_id);
        ws.save_meta().unwrap();

        let (ws2, w2) = Workspace::open(dir.path()).unwrap();
        assert!(w2.is_empty(), "{w2:?}");
        assert_eq!(ws2.collections, vec![c]);
        assert_eq!(ws2.environments, vec![env]);
        assert_eq!(ws2.active_environment, Some(env_id));
        let env_file = fs::read_to_string(dir.path().join("environments/dev.env.json")).unwrap();
        assert!(!env_file.contains("s3cret"));
        assert!(dir.path().join("collections/my-api/users/get-user-2.req.json").exists());
    }

    #[test]
    fn rename_removes_stale_files() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _) = Workspace::open(dir.path()).unwrap();
        let id = ws.add_collection(sample()).unwrap();
        let c = ws.collection_mut(id).unwrap();
        let login = c.items[1].id();
        c.find_mut(login).unwrap().set_name("Sign in".into());
        c.name = "Renamed".into();
        ws.save_collection(id).unwrap();
        assert!(!dir.path().join("collections/my-api").exists());
        assert!(dir.path().join("collections/renamed/sign-in.req.json").exists());
        assert!(!dir.path().join("collections/renamed/login.req.json").exists());
        let (ws2, _) = Workspace::open(dir.path()).unwrap();
        assert_eq!(ws2.collections[0].items[1].name(), "Sign in");
    }

    #[test]
    fn collection_environments() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _) = Workspace::open(dir.path()).unwrap();
        let mut c = sample();
        let mut dev = Environment::new("Dev");
        dev.variables.push(Variable::new("host", "coll-dev"));
        dev.variables.push(Variable { secret: true, ..Variable::new("key", "hidden") });
        let dev_id = dev.id;
        c.environments.push(dev);
        let cid = ws.add_collection(c).unwrap();
        let mut g = Environment::new("Global");
        g.variables.push(Variable::new("host", "global"));
        g.variables.push(Variable::new("only", "g"));
        ws.active_environment = Some(ws.add_environment(g).unwrap());
        ws.set_collection_env(cid, Some(dev_id)).unwrap();
        assert!(dir.path().join("collections/my-api/_environments/dev.env.json").exists());
        let file = fs::read_to_string(dir.path().join("collections/my-api/_environments/dev.env.json")).unwrap();
        assert!(!file.contains("hidden"));

        let (ws2, w) = Workspace::open(dir.path()).unwrap();
        assert!(w.is_empty(), "{w:?}");
        let c2 = ws2.collection(cid).unwrap();
        assert_eq!(c2.environments.len(), 1);
        assert_eq!(c2.environments[0].variables[1].value, "hidden");
        let scopes = ws2.var_scopes(Some(cid));
        assert_eq!(scopes.get("host").unwrap(), "coll-dev");
        assert_eq!(scopes.get("only").unwrap(), "g");
        assert_eq!(ws2.var_scopes(None).get("host").unwrap(), "global");
        // Folders never collide with the environments directory.
        assert_eq!(c2.requests().len(), 3);
    }

    #[test]
    fn malformed_file_is_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _) = Workspace::open(dir.path()).unwrap();
        ws.add_collection(sample()).unwrap();
        fs::write(dir.path().join("collections/my-api/broken.req.json"), "{not json").unwrap();
        let (ws2, w) = Workspace::open(dir.path()).unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(ws2.collections[0].requests().len(), 3);
    }
}
