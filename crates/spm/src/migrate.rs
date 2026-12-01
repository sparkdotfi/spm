//! `spm migrate`: turn a git-submodule + remappings project into an spm project.
//!
//! 1. The project's submodules (pinned commits) become direct dependencies in `spm.toml`.
//! 2. Every import in the project's `src/`, `test/` and `script/` is resolved with forge's own
//!    logic in the current checkout. Imports that reach into nested submodules make those
//!    packages direct dependencies too.
//! 3. `spm.lock` is written and `lib/` installed.
//! 4. Each project import that must change is reported; with `--apply` it is rewritten.

use anyhow::{Context, Result};
use spm_core::{DepSpec, LIB_DIR, Lockfile, Manifest, PackageId};
use spm_source::{Store, store::Mount};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

struct Edit {
    file: String,
    import: String,
    new: String,
}

pub fn migrate(store: &Store, root: &Path, apply: bool) -> Result<()> {
    // Top-level submodules from the index (the pinned commits) and .gitmodules.
    let ls = Command::new("git").arg("-C").arg(root).args(["ls-files", "-s"]).output()?;
    let gm = Command::new("git").arg("-C").arg(root).args(["config", "-f", ".gitmodules", "--list"]).output()?;
    let mut urls = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for line in String::from_utf8_lossy(&gm.stdout).lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let Some(k) = k.strip_prefix("submodule.") else { continue };
        if let Some(n) = k.strip_suffix(".url") {
            urls.insert(n.to_string(), v.to_string());
        } else if let Some(n) = k.strip_suffix(".path") {
            paths.insert(v.to_string(), n.to_string());
        }
    }
    let mut mounts = Vec::new();
    for line in String::from_utf8_lossy(&ls.stdout).lines() {
        let Some((meta, path)) = line.split_once('\t') else { continue };
        let m: Vec<&str> = meta.split(' ').collect();
        if m.first() != Some(&"160000") {
            continue;
        }
        let url = paths.get(path).and_then(|n| urls.get(n)).with_context(|| format!("submodule {path} has no .gitmodules entry"))?;
        let (o, r) = spm_source::github::parse_url(url, None)?;
        mounts.push(Mount { path: path.to_string(), id: PackageId::github(&o, &r, m[1]) });
    }
    anyhow::ensure!(!mounts.is_empty(), "no git submodules found in {}", root.display());
    for m in &mounts {
        anyhow::ensure!(
            std::fs::read_dir(root.join(&m.path)).map(|mut d| d.next().is_some()).unwrap_or(false),
            "submodule {} is not checked out; run `git submodule update --init --recursive` first",
            m.path
        );
    }

    // Every submodule checkout, at any depth, is a local source: its objects give pristine trees
    // without downloads, and a clean one is the package's resolution view in place.
    let (n_local, n_view) = register_local(store, root);
    eprintln!("using {n_local} local submodule checkout(s), {n_view} clean enough to resolve in place");

    // Resolve the project's own imports with forge, in the current checkout.
    let mut edits = Vec::new();
    let mut unresolved = Vec::new();
    let mut needed: BTreeMap<PackageId, String> = BTreeMap::new();
    for m in &mounts {
        let id = same_commit(&needed, m.id.clone());
        needed.entry(id).or_insert_with(|| m.path.rsplit('/').next().unwrap().to_string());
    }
    let mut project = spm_resolve::ProjectResolver::new(store);
    for dir in crate::imports::project_dirs(root) {
        for file in spm_resolve::solidity_files(&root.join(&dir)) {
            let file = format!("{dir}/{file}");
            let src = std::fs::read_to_string(root.join(&file))?;
            let Ok(imports) = spm_rewrite::find_imports(&src) else { continue };
            for imp in imports {
                let Some(abs) = project.resolve(root, &file, &imp.path)? else {
                    unresolved.push(format!("{file}: \"{}\"", imp.path));
                    continue;
                };
                let Ok(rel) = abs.strip_prefix(root) else { continue };
                let rel = rel.to_string_lossy().replace('\\', "/");
                let Some((owner, inner)) = owner(store, &mounts, &rel)? else {
                    // A project file imported non-relatively (e.g. `src/Foo.sol`): make it relative.
                    if !imp.path.starts_with("./") && !imp.path.starts_with("../") {
                        edits.push(Edit { file: file.clone(), import: imp.path.clone(), new: spm_rewrite::relative_import(&file, &rel) });
                    }
                    continue;
                };
                // The same commit reached under another name (renamed repository) is one package.
                let owner = same_commit(&needed, owner);
                needed.entry(owner.clone()).or_insert_with(|| match &owner {
                    PackageId::Github { repo, .. } => repo.clone(),
                    PackageId::Npm { name, .. } => name.clone(),
                });
                let target = format!("{LIB_DIR}/{}/{inner}", owner.dir());
                let new = spm_rewrite::relative_import(&file, &target);
                if new != imp.path {
                    edits.push(Edit { file: file.clone(), import: imp.path.clone(), new });
                }
            }
        }
    }

    // Manifest: one direct dependency per needed package, pinned to its commit.
    let mut manifest = Manifest::load_or_default(root)?;
    let mut keys: BTreeMap<String, usize> = BTreeMap::new();
    for (id, name) in &needed {
        let PackageId::Github { org, repo, commit } = id else { continue };
        let n = keys.entry(name.clone()).or_default();
        *n += 1;
        let key = if *n == 1 { name.clone() } else { format!("{name}-{}", &commit[..8]) };
        manifest.dependencies.insert(key, DepSpec { github: Some(format!("{org}/{repo}")), commit: Some(commit.clone()), ..Default::default() });
    }
    crate::relock_and_install(store, root, &manifest, false)?;
    manifest.save(root)?;
    let lock = Lockfile::load(root)?.unwrap();

    // Report.
    println!("\nwrote spm.toml ({} direct dependencies) and spm.lock ({} packages)", manifest.dependencies.len(), lock.packages.len());
    let nested: Vec<_> = needed.keys().filter(|id| !mounts.iter().any(|m| &m.id == *id)).collect();
    for id in nested {
        println!("note: project imports reach {id}, which was a nested submodule; it is now a direct dependency");
    }
    if !unresolved.is_empty() {
        println!("warning: {} project import(s) did not resolve in the current checkout:", unresolved.len());
        for u in &unresolved {
            println!("  {u}");
        }
    }
    let report = root.join("spm-migrate.json");
    let json: Vec<_> = edits.iter().map(|e| serde_json::json!({"file": e.file, "import": e.import, "new": e.new})).collect();
    std::fs::write(&report, serde_json::to_string_pretty(&json)?)?;
    if apply {
        let mut by_file: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
        for e in &edits {
            by_file.entry(&e.file).or_default().insert(&e.import, &e.new);
        }
        for (file, map) in &by_file {
            let src = std::fs::read_to_string(root.join(file))?;
            let reps = spm_rewrite::find_imports(&src)
                .map_err(|e| anyhow::anyhow!("{file}: {e:?}"))?
                .into_iter()
                .filter_map(|i| map.get(i.path.as_str()).map(|n| (i, n.to_string())))
                .collect();
            std::fs::write(root.join(file), spm_rewrite::apply(&src, reps))?;
        }
        println!("rewrote {} import(s) in {} file(s) (listed in spm-migrate.json)", edits.len(), by_file.len());
    } else {
        println!("{} project import(s) must change; they are listed in spm-migrate.json (rerun with --apply to rewrite them)", edits.len());
    }
    println!(
        "\nto finish:\n  1. remove the git submodules (`git rm` each, delete .gitmodules) and add `lib/` to .gitignore\n  2. in foundry.toml: delete `remappings`, add `auto_detect_remappings = false`; delete remappings.txt\n  3. run `spm check` and `forge build`"
    );
    crate::print_duplicates(&lock);
    Ok(())
}

/// Which package owns a project-relative path, walking submodule mounts. None = the project.
fn owner(store: &Store, mounts: &[Mount], rel: &str) -> Result<Option<(PackageId, String)>> {
    for m in mounts {
        if let Some(rest) = rel.strip_prefix(&format!("{}/", m.path)) {
            return Ok(Some(store.owner_in_view(&m.id, rest)?));
        }
    }
    Ok(None)
}

fn same_commit(needed: &BTreeMap<PackageId, String>, id: PackageId) -> PackageId {
    let PackageId::Github { commit, .. } = &id else { return id };
    needed
        .keys()
        .find(|k| matches!(k, PackageId::Github { commit: c, .. } if c == commit))
        .cloned()
        .unwrap_or(id)
}

/// Register every submodule under `dir` (recursively) as a local source. Returns (registered,
/// usable as views in place).
fn register_local(store: &Store, dir: &Path) -> (usize, usize) {
    fn walk(store: &Store, dir: &Path, counts: &mut (usize, usize)) -> bool {
        let ls = Command::new("git").arg("-C").arg(dir).args(["ls-files", "-s"]).output();
        let Ok(ls) = ls else { return false };
        let mut all_ok = true;
        for line in String::from_utf8_lossy(&ls.stdout).lines() {
            let Some((meta, path)) = line.split_once('\t') else { continue };
            let m: Vec<&str> = meta.split(' ').collect();
            if m.first() != Some(&"160000") {
                continue;
            }
            let (sha, child) = (m[1], dir.join(path));
            if !child.join(".git").exists() {
                all_ok = false;
                continue;
            }
            let has = Command::new("git").arg("-C").arg(&child).args(["cat-file", "-e", &format!("{sha}^{{commit}}")]).status();
            if !has.map(|s| s.success()).unwrap_or(false) {
                all_ok = false;
                continue;
            }
            let children_ok = walk(store, &child, counts);
            let view_ok = children_ok && spm_source::git::is_pristine_checkout(&child, sha);
            all_ok &= view_ok;
            counts.0 += 1;
            counts.1 += view_ok as usize;
            store.add_local(sha, spm_source::store::LocalSource { dir: child, view_ok });
        }
        all_ok
    }
    let mut counts = (0, 0);
    walk(store, dir, &mut counts);
    counts
}
