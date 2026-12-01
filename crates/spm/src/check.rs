//! `spm check`: the project rules of DESIGN.md section 4 and 10.

use anyhow::Result;
use spm_core::{LIB_DIR, Lockfile, Manifest};
use spm_source::Store;
use std::collections::BTreeSet;
use std::path::Path;

pub fn check(_store: &Store, root: &Path, deep: bool) -> Result<usize> {
    let mut problems = 0;
    let mut bad = |msg: String| {
        println!("problem: {msg}");
        problems += 1;
    };
    let _ = Manifest::load(root)?;
    let lock = Lockfile::load(root)?.ok_or_else(|| anyhow::anyhow!("no spm.lock"))?;

    for p in lock.packages.iter().filter(|p| p.unreleased.is_some()) {
        println!("warning: {} is pinned to an unreleased commit (a dependency of a dependency; recorded in spm.lock)", p.id);
    }

    // foundry.toml / remappings.txt.
    if root.join("remappings.txt").exists() {
        bad("remappings.txt exists; delete it".into());
    }
    match std::fs::read_to_string(root.join("foundry.toml")).ok().map(|s| s.parse::<toml::Table>()) {
        Some(Ok(cfg)) => {
            let profiles = cfg.get("profile").and_then(|p| p.as_table()).cloned().unwrap_or_default();
            for (name, prof) in &profiles {
                if prof.get("remappings").is_some() {
                    bad(format!("foundry.toml [profile.{name}] sets `remappings`"));
                }
                if prof.get("include_paths").is_some() {
                    bad(format!("foundry.toml [profile.{name}] sets `include_paths`"));
                }
            }
            if profiles.get("default").and_then(|p| p.get("auto_detect_remappings")).and_then(|v| v.as_bool()) != Some(false) {
                bad("foundry.toml [profile.default] must set `auto_detect_remappings = false`".into());
            }
            let pinned = |k: &str| profiles.get("default").and_then(|p| p.get(k)).is_some();
            if !pinned("solc") && !pinned("solc_version") {
                println!("warning: solc version is not pinned in foundry.toml; bytecode can change with forge's default");
            }
            if !pinned("evm_version") {
                println!("warning: evm_version is not pinned in foundry.toml; forge's default changes between releases");
            }
        }
        Some(Err(e)) => bad(format!("foundry.toml does not parse: {e}")),
        None => println!("warning: no foundry.toml"),
    }

    // Project imports.
    let direct: BTreeSet<String> = lock.direct.values().map(|d| format!("{LIB_DIR}/{}/", d.package.dir())).collect();
    for dir in ["src", "test", "script"] {
        for file in spm_resolve::solidity_files(&root.join(dir)) {
            let file = format!("{dir}/{file}");
            let src = std::fs::read_to_string(root.join(&file))?;
            let Ok(imports) = spm_rewrite::find_imports(&src) else {
                bad(format!("{file}: import path with escape sequence"));
                continue;
            };
            for imp in imports {
                let p = &imp.path;
                let target = if p.starts_with("./") || p.starts_with("../") {
                    spm_rewrite::normalize(&Path::new(&file).parent().unwrap().join(p))
                } else if p.starts_with(&format!("{LIB_DIR}/")) {
                    spm_rewrite::normalize(Path::new(p))
                } else if root.join(p).is_file() {
                    // Non-relative import of a project file (`src/...`): fine without remappings.
                    continue;
                } else {
                    bad(format!("{file}: import \"{p}\" is neither relative nor under {LIB_DIR}/"));
                    continue;
                };
                let t = target.to_string_lossy().replace('\\', "/");
                if !root.join(&target).is_file() {
                    bad(format!("{file}: import \"{p}\" does not exist"));
                } else if (t.starts_with("lib/github/") || t.starts_with("lib/npm/")) && !direct.iter().any(|d| t.starts_with(d)) {
                    bad(format!("{file}: import \"{p}\" reaches a package that is not a direct dependency"));
                }
            }
        }
    }

    // lib/ matches the lockfile.
    let installed = spm_resolve::install::installed_dirs(&root.join(LIB_DIR));
    let wanted: BTreeSet<String> = lock.packages.iter().map(|p| p.id.dir()).collect();
    for d in wanted.difference(&installed) {
        bad(format!("{LIB_DIR}/{d} is missing; run `spm install`"));
    }
    for d in installed.difference(&wanted) {
        bad(format!("{LIB_DIR}/{d} is not in spm.lock; run `spm install`"));
    }
    let state: std::collections::BTreeMap<String, String> = std::fs::read_to_string(root.join(LIB_DIR).join(".spm-state.json"))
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
            bad(format!("{LIB_DIR}/{} differs from spm.lock (modified or stale); run `spm install`", p.id.dir()));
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
            bad(format!("{with} artifact(s) in out/ have remappings in their metadata; rebuild after fixing the above"));
        }
    }
    Ok(problems)
}
