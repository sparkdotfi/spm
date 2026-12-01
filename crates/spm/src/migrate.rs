//! `migrate`: turn a git-submodule + remappings project into an spm project.
//!
//! 1. The project's submodules (pinned commits) become direct dependencies in `spm.toml`.
//! 2. Every submodule checkout, at any depth, is registered as a local source (no downloads; a
//!    clean checkout is used in place to resolve the package).
//! 3. Every import in the project's source folders is resolved with forge's own logic in the
//!    current checkout. Imports that reach into nested submodules make those packages direct
//!    dependencies too.
//! 4. `spm.lock` is written and `lib/` installed.
//! 5. Each project import that must change is reported; with `apply` it is rewritten.

use crate::project::{self, SourceFile};
use anyhow::{Context, Result};
use spm_core::{Claims, DepSpec, LIB_DIR, Manifest, PackageId};
use spm_store::{Mount, Store};
use std::collections::BTreeMap;
use std::path::Path;

/// One project import that must change.
#[derive(Debug, Clone)]
pub struct Edit {
    pub file: String,
    pub import: String,
    pub new: String,
}

/// What `migrate` did.
#[derive(Debug)]
pub struct MigrateReport {
    /// Submodule checkouts registered as local sources, and how many of them were clean enough to
    /// resolve in place.
    pub local_sources: usize,
    pub resolved_in_place: usize,
    pub direct_dependencies: usize,
    pub outcome: crate::LockOutcome,
    /// Packages that were nested submodules but are imported by the project, so became direct.
    pub promoted: Vec<PackageId>,
    /// Project imports that didn't resolve in the current checkout.
    pub unresolved: Vec<String>,
    /// Import changes (also written to `spm-migrate.json`).
    pub edits: Vec<Edit>,
    /// Whether `edits` were applied, and to how many files.
    pub applied: Option<usize>,
}

pub fn migrate(store: &Store, root: &Path, apply: bool) -> Result<MigrateReport> {
    let mounts = top_level_submodules(root)?;
    let (local_sources, resolved_in_place) = register_local(store, root);
    let files = project::source_files(root)?;
    let plan = plan(store, root, &mounts, &files)?;
    let manifest = manifest_for(root, &plan.needed)?;
    let outcome = crate::lock(store, root, &manifest, false)?;
    manifest.save(root)?;
    let applied = record_and_apply(root, &files, &plan.edits, apply)?;
    Ok(MigrateReport {
        local_sources,
        resolved_in_place,
        direct_dependencies: manifest.dependencies.len(),
        outcome,
        promoted: plan.needed.keys().filter(|id| !mounts.iter().any(|m| &m.id == *id)).cloned().collect(),
        unresolved: plan.unresolved,
        edits: plan.edits,
        applied,
    })
}

/// Step 1: the project's own submodules (pinned commits), which must be checked out.
fn top_level_submodules(root: &Path) -> Result<Vec<Mount>> {
    let mut mounts = Vec::new();
    for l in spm_source::git::worktree_submodules(root)? {
        let url = l.url.as_deref().with_context(|| format!("submodule {} has no .gitmodules entry", l.path))?;
        let (o, r) = spm_source::github::parse_url(url, None)?;
        mounts.push(Mount { id: PackageId::github(&o, &r, &l.commit)?, path: l.path });
    }
    anyhow::ensure!(!mounts.is_empty(), "no git submodules found in {}", root.display());
    for m in &mounts {
        anyhow::ensure!(
            std::fs::read_dir(root.join(&m.path)).map(|mut d| d.next().is_some()).unwrap_or(false),
            "submodule {} is not checked out; run `git submodule update --init --recursive` first",
            m.path
        );
    }
    Ok(mounts)
}

/// Step 2: register every submodule checkout under `dir`, recursively, as a local source.
/// Returns (registered, usable as views in place).
fn register_local(store: &Store, dir: &Path) -> (usize, usize) {
    /// Returns whether every submodule under `dir` is usable in place.
    fn walk(store: &Store, dir: &Path, counts: &mut (usize, usize)) -> bool {
        let Ok(links) = spm_source::git::worktree_submodules(dir) else { return false };
        let mut all_ok = true;
        for l in links {
            let child = dir.join(&l.path);
            if !child.join(".git").exists() || !spm_source::git::has_commit_at(&child, &l.commit) {
                all_ok = false;
                continue;
            }
            let children_ok = walk(store, &child, counts);
            let view_ok = children_ok && spm_source::git::is_pristine_checkout(&child, &l.commit);
            all_ok &= view_ok;
            counts.0 += 1;
            counts.1 += view_ok as usize;
            store.add_local(&l.commit, spm_store::LocalSource { dir: child, view_ok });
        }
        all_ok
    }
    let mut counts = (0, 0);
    walk(store, dir, &mut counts);
    counts
}

/// What the project's imports need.
struct Plan {
    /// Direct dependencies-to-be, with the manifest key to give them.
    needed: BTreeMap<PackageId, String>,
    edits: Vec<Edit>,
    unresolved: Vec<String>,
}

/// Step 3: resolve every project import with forge in the current checkout.
fn plan(store: &Store, root: &Path, mounts: &[Mount], files: &[SourceFile]) -> Result<Plan> {
    let mut plan = Plan { needed: BTreeMap::new(), edits: Vec::new(), unresolved: Vec::new() };
    // The same commit reached under another name (renamed repository) is one package.
    let mut claims = Claims::default();
    for m in mounts {
        let id = claims.claim(m.id.clone());
        plan.needed.entry(id).or_insert_with(|| m.path.rsplit('/').next().unwrap().to_string());
    }
    let mut resolver = spm_resolve::ProjectResolver::new(store);
    for file in files {
        for imp in file.imports.iter().flatten() {
            let Some(abs) = resolver.resolve(root, &file.path, &imp.path)? else {
                plan.unresolved.push(format!("{}: \"{}\"", file.path, imp.path));
                continue;
            };
            let Ok(rel) = abs.strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let Some((owner, inner)) = owner(store, mounts, &rel)? else {
                // A project file imported non-relatively (e.g. `src/Foo.sol`): make it relative.
                if !project::is_relative(&imp.path) {
                    plan.edits.push(Edit { file: file.path.clone(), import: imp.path.clone(), new: spm_rewrite::relative_import(&file.path, &rel) });
                }
                continue;
            };
            let owner = claims.claim(owner);
            plan.needed.entry(owner.clone()).or_insert_with(|| match &owner {
                PackageId::Github { repo, .. } => repo.clone(),
                PackageId::Npm { name, .. } => name.clone(),
            });
            let new = spm_rewrite::relative_import(&file.path, &format!("{LIB_DIR}/{}/{inner}", owner.dir()));
            if new != imp.path {
                plan.edits.push(Edit { file: file.path.clone(), import: imp.path.clone(), new });
            }
        }
    }
    Ok(plan)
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

/// Step 4: one direct dependency per needed package, pinned to its commit (not yet saved).
fn manifest_for(root: &Path, needed: &BTreeMap<PackageId, String>) -> Result<Manifest> {
    let mut manifest = Manifest::load_or_default(root)?;
    let mut keys: BTreeMap<String, usize> = BTreeMap::new();
    for (id, name) in needed {
        let PackageId::Github { org, repo, commit } = id else { continue };
        let n = keys.entry(name.clone()).or_default();
        *n += 1;
        let key = if *n == 1 { name.clone() } else { format!("{name}-{}", &commit[..8]) };
        manifest.dependencies.insert(key, DepSpec { github: Some(format!("{org}/{repo}")), commit: Some(commit.clone()), ..Default::default() });
    }
    Ok(manifest)
}

/// Step 5: write `spm-migrate.json`; with `apply`, rewrite the imports. Returns the number of files
/// rewritten when applied.
fn record_and_apply(root: &Path, files: &[SourceFile], edits: &[Edit], apply: bool) -> Result<Option<usize>> {
    let json: Vec<_> = edits.iter().map(|e| serde_json::json!({"file": e.file, "import": e.import, "new": e.new})).collect();
    std::fs::write(root.join("spm-migrate.json"), serde_json::to_string_pretty(&json)?)?;
    if !apply {
        return Ok(None);
    }
    let mut by_file: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    for e in edits {
        by_file.entry(&e.file).or_default().insert(e.import.clone(), e.new.clone());
    }
    for file in files {
        if let Some(map) = by_file.get(file.path.as_str()) {
            project::rewrite(root, file, map)?;
        }
    }
    Ok(Some(by_file.len()))
}
