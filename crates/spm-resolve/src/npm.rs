//! npm semantics for imports forge can't resolve: workspaces, declared dependencies, phantoms.

use anyhow::Result;
use spm_core::{PackageId, Target};
use spm_source::{Store, npm::Packument};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;

#[derive(Default)]
pub struct Npm {
    packuments: HashMap<String, Option<Packument>>,
    selected: HashMap<(String, String), Option<String>>,
    workspaces: HashMap<PackageId, BTreeMap<String, String>>,
}

/// Dependencies declared in a package.json: name -> range. Non-registry specs are skipped.
fn declared(pkg_json: &Path) -> BTreeMap<String, String> {
    let Ok(s) = std::fs::read_to_string(pkg_json) else { return BTreeMap::new() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { return BTreeMap::new() };
    let mut out = BTreeMap::new();
    for section in ["devDependencies", "dependencies", "peerDependencies"] {
        if let Some(m) = v.get(section).and_then(|m| m.as_object()) {
            for (k, r) in m {
                let Some(r) = r.as_str() else { continue };
                if ["workspace:", "file:", "link:", "git", "http", "npm:", "github:"].iter().any(|p| r.starts_with(p)) || r.contains('/') {
                    continue;
                }
                out.insert(k.clone(), r.to_string());
            }
        }
    }
    out
}

impl Npm {
    pub fn select(&mut self, name: &str, range: &str) -> Result<String> {
        if !self.packuments.contains_key(name) {
            self.packuments.insert(name.to_string(), Packument::fetch(name).ok());
        }
        match self.packuments.get(name).and_then(|p| p.as_ref()) {
            Some(p) => p.select(range),
            None => anyhow::bail!("npm package {name} not found"),
        }
    }

    fn try_select(&mut self, name: &str, range: &str) -> Option<String> {
        let key = (name.to_string(), range.to_string());
        if let Some(v) = self.selected.get(&key) {
            return v.clone();
        }
        let v = self.select(name, range).ok();
        self.selected.insert(key, v.clone());
        v
    }

    /// npm workspace package name -> folder, within one GitHub package.
    fn workspaces(&mut self, id: &PackageId, pristine: &Path) -> &BTreeMap<String, String> {
        self.workspaces.entry(id.clone()).or_insert_with(|| {
            let mut m = BTreeMap::new();
            for e in walkdir::WalkDir::new(pristine).into_iter().filter_entry(|e| e.file_name() != "node_modules").flatten() {
                if e.file_name() != "package.json" {
                    continue;
                }
                let Ok(s) = std::fs::read_to_string(e.path()) else { continue };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { continue };
                if let Some(name) = v.get("name").and_then(|n| n.as_str())
                    && let Some(dir) = e.path().parent().and_then(|d| d.strip_prefix(pristine).ok())
                {
                    m.insert(name.to_string(), dir.to_string_lossy().replace('\\', "/"));
                }
            }
            m
        })
    }

    /// Resolve a non-relative import with npm semantics. Returns the target and, for phantom
    /// dependencies, the declared package it was found through.
    pub fn resolve(
        &mut self,
        store: &Store,
        id: &PackageId,
        pristine: &Path,
        file: &str,
        imp: &str,
    ) -> Result<Option<(Target, Option<String>)>> {
        // Workspace siblings inside the same GitHub repository.
        if id.is_github() {
            let ws = self.workspaces(id, pristine).clone();
            for (name, dir) in ws.iter().rev() {
                if let Some(rest) = imp.strip_prefix(&format!("{name}/")) {
                    let path = if dir.is_empty() { rest.to_string() } else { format!("{dir}/{rest}") };
                    if pristine.join(&path).is_file() {
                        return Ok(Some((Target { package: id.clone(), path }, None)));
                    }
                }
            }
        }
        let Some(prefix) = spm_source::npm::package_prefix(imp) else { return Ok(None) };
        let rest = &imp[prefix.len() + 1..];
        // Declared dependencies of the nearest package.json.
        let mut dir = Path::new(file).parent();
        let mut deps = BTreeMap::new();
        while let Some(d) = dir {
            let pj = pristine.join(d).join("package.json");
            if pj.is_file() {
                deps = declared(&pj);
                break;
            }
            if d.as_os_str().is_empty() {
                break;
            }
            dir = d.parent();
        }
        if let Some(range) = deps.get(prefix).cloned()
            && let Some(t) = self.npm_target(store, prefix, &range, rest)?
        {
            return Ok(Some((t, None)));
        }
        // Phantom: breadth-first through declared dependencies' own dependencies (depth 3).
        let mut frontier: VecDeque<(String, String, usize)> = deps.into_iter().map(|(n, r)| (n, r, 0)).collect();
        let mut seen = std::collections::BTreeSet::new();
        while let Some((name, range, depth)) = frontier.pop_front() {
            if depth >= 3 || !seen.insert((name.clone(), range.clone())) {
                continue;
            }
            let Some(version) = self.try_select(&name, &range) else { continue };
            let Ok((dir, _)) = store.pristine(&PackageId::npm(&name, &version)) else { continue };
            let sub = declared(&dir.join("package.json"));
            if let Some(r2) = sub.get(prefix).cloned()
                && let Some(t) = self.npm_target(store, prefix, &r2, rest)?
            {
                return Ok(Some((t, Some(format!("npm/{name}@{version}")))));
            }
            frontier.extend(sub.into_iter().map(|(n, r)| (n, r, depth + 1)));
        }
        Ok(None)
    }

    fn npm_target(&mut self, store: &Store, name: &str, range: &str, rest: &str) -> Result<Option<Target>> {
        let Some(version) = self.try_select(name, range) else { return Ok(None) };
        let pid = PackageId::npm(name, &version);
        let (dir, _) = store.pristine(&pid)?;
        Ok(dir.join(rest).is_file().then(|| Target { package: pid, path: rest.to_string() }))
    }
}
