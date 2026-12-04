//! `check`: the project rules (DESIGN.md sections 4 and 10) and `lib/` against `spm.lock`.

use crate::project;
use anyhow::Result;
use spm_core::{LIB_DIR, Lockfile, Manifest};
use spm_store::Store;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Problems make the project invalid; warnings don't.
#[derive(Debug, Default)]
pub struct CheckReport {
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

impl CheckReport {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// Check the project at `root`. With `deep`, every installed package is re-hashed instead of
/// trusting the install state.
pub fn check(_store: &Store, root: &Path, deep: bool) -> Result<CheckReport> {
    let mut r = CheckReport::default();
    let _ = Manifest::load(root)?;
    let lock = Lockfile::load(root)?.ok_or_else(|| anyhow::anyhow!("no spm.lock"))?;

    for p in &lock.packages {
        if let Some(u) = &p.unreleased {
            let why = match lock.direct.iter().find(|(_, d)| d.package == p.id) {
                Some((k, _)) => format!("direct dependency `{k}`, allowed in spm.toml"),
                None => "a dependency of a dependency".into(),
            };
            r.warnings.push(format!("{} is pinned to an unreleased commit, {u} ({why}; recorded in spm.lock)", p.id));
        }
    }

    // foundry.toml / remappings.txt.
    if root.join("remappings.txt").exists() {
        r.problems.push("remappings.txt exists; delete it".into());
    }
    match std::fs::read_to_string(root.join("foundry.toml")).ok().map(|s| s.parse::<toml::Table>()) {
        Some(Ok(cfg)) => {
            let profiles = cfg.get("profile").and_then(|p| p.as_table()).cloned().unwrap_or_default();
            for (name, prof) in &profiles {
                if prof.get("remappings").is_some() {
                    r.problems.push(format!("foundry.toml [profile.{name}] sets `remappings`"));
                }
                if prof.get("include_paths").is_some() {
                    r.problems.push(format!("foundry.toml [profile.{name}] sets `include_paths`"));
                }
            }
            if profiles.get("default").and_then(|p| p.get("auto_detect_remappings")).and_then(|v| v.as_bool()) != Some(false) {
                r.problems.push("foundry.toml [profile.default] must set `auto_detect_remappings = false`".into());
            }
            let pinned = |k: &str| profiles.get("default").and_then(|p| p.get(k)).is_some();
            if !pinned("solc") && !pinned("solc_version") {
                r.warnings.push("solc version is not pinned in foundry.toml; bytecode can change with forge's default".into());
            }
            if !pinned("evm_version") {
                r.warnings.push("evm_version is not pinned in foundry.toml; forge's default changes between releases".into());
            }
        }
        Some(Err(e)) => r.problems.push(format!("foundry.toml does not parse: {e}")),
        None => r.warnings.push("no foundry.toml".into()),
    }

    // Project imports: relative, existing, and only into direct dependencies.
    let direct: BTreeSet<String> = lock.direct.values().map(|d| format!("{LIB_DIR}/{}/", d.package.dir())).collect();
    for file in project::source_files(root)? {
        let Some(imports) = &file.imports else {
            r.problems.push(format!("{}: import path with escape sequence", file.path));
            continue;
        };
        for imp in imports {
            let p = &imp.path;
            // Every import is relative: it then resolves the same way whatever the compiler's base
            // path, in every tool.
            let Some(t) = project::relative_target(&file.path, p) else {
                r.problems.push(format!("{}: import \"{p}\" is not relative (use ./ or ../)", file.path));
                continue;
            };
            if !root.join(&t).is_file() {
                r.problems.push(format!("{}: import \"{p}\" does not exist", file.path));
            } else if (t.starts_with("lib/github/") || t.starts_with("lib/npm/")) && !direct.iter().any(|d| t.starts_with(d)) {
                r.problems.push(format!("{}: import \"{p}\" reaches a package that is not a direct dependency", file.path));
            }
        }
    }

    // lib/ matches the lockfile.
    let installed = spm_install::installed_dirs(&root.join(LIB_DIR));
    let wanted: BTreeSet<String> = lock.packages.iter().map(|p| p.id.dir()).collect();
    for d in wanted.difference(&installed) {
        r.problems.push(format!("{LIB_DIR}/{d} is missing; run `spm install`"));
    }
    for d in installed.difference(&wanted) {
        r.problems.push(format!("{LIB_DIR}/{d} is not in spm.lock; run `spm install`"));
    }
    let state: BTreeMap<String, String> = std::fs::read_to_string(root.join(LIB_DIR).join(".spm-state.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    for p in &lock.packages {
        let dir = root.join(LIB_DIR).join(p.id.dir());
        if !dir.exists() {
            continue;
        }
        let h = if deep { spm_core::tree_hash(&dir)? } else { state.get(&p.id.dir()).cloned().unwrap_or_default() };
        if h != p.installed {
            r.problems.push(format!("{LIB_DIR}/{} differs from spm.lock (modified or stale); run `spm install`", p.id.dir()));
        }
    }

    // Compiled artifacts carry no remappings.
    let out = root.join("out");
    if out.is_dir() {
        let mut with = 0;
        for e in walkdir::WalkDir::new(&out).into_iter().flatten() {
            if e.path().extension().is_some_and(|x| x == "json")
                && let Ok(s) = std::fs::read_to_string(e.path())
                && let Ok(v) = serde_json::from_str::<serde_json::Value>(&s)
                && v["metadata"]["settings"]["remappings"].as_array().is_some_and(|a| !a.is_empty())
            {
                with += 1;
            }
        }
        if with > 0 {
            r.problems.push(format!("{with} artifact(s) in out/ have remappings in their metadata; rebuild after fixing the above"));
        }
    }
    Ok(r)
}
