//! `gc`: remove from the store everything the given projects' lockfiles don't use.
//!
//! The store only ever grows otherwise: every version ever locked keeps its pristine tree, its
//! built (installed) tree, its resolution view and caches, and every repository its git caches.

use anyhow::{Context, Result};
use spm_core::{Lockfile, PackageId};
use spm_store::Store;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What `gc` removed.
#[derive(Debug, Default)]
pub struct GcReport {
    /// Package versions removed (by their folder, e.g. `github/acme/lib/0123456789ab`).
    pub packages: usize,
    /// Repositories whose git caches were removed.
    pub repositories: usize,
    pub bytes: u64,
}

/// Keep what the lockfiles of `projects` use; remove the rest of the store.
pub fn gc(store: &Store, projects: &[PathBuf]) -> Result<GcReport> {
    let mut keep_ids: BTreeSet<PackageId> = BTreeSet::new();
    for p in projects {
        let lock = Lockfile::load(p)?.with_context(|| format!("no spm.lock in {}", p.display()))?;
        keep_ids.extend(lock.packages.iter().map(|p| p.id.clone()));
    }
    let keep_dirs: BTreeSet<String> = keep_ids.iter().map(|id| id.dir()).collect();
    let keep_installed: BTreeSet<String> = projects
        .iter()
        .filter_map(|p| Lockfile::load(p).ok().flatten())
        .flat_map(|l| l.packages.into_iter().map(|p| p.installed))
        .collect();
    let keep_repos: BTreeSet<String> = keep_ids.iter().filter(|id| id.is_github()).map(|id| id.name()).collect();

    let root = &store.root;
    let mut r = GcReport::default();
    let mut removed_dirs = BTreeSet::new();

    // Per-package trees: pristine/ and views/ (github/<org>/<repo>/<sha12>, npm/<name>/<version>).
    for area in ["pristine", "views"] {
        for dir in spm_install::installed_dirs(&root.join(area)) {
            if !keep_dirs.contains(&dir) {
                r.bytes += remove(&root.join(area).join(&dir))?;
                removed_dirs.insert(dir);
            }
        }
    }
    // Built trees: installed/<tree hash>, plus leftovers of interrupted builds.
    for e in read_dir(&root.join("installed")) {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !keep_installed.contains(&name) {
            r.bytes += remove(&e.path())?;
        }
    }
    // Per-package caches: meta/<dir>.json, meta/<dir>.integrity, meta/<kind>/<dir>.json.
    for e in walkdir::WalkDir::new(root.join("meta")).into_iter().flatten().filter(|e| e.file_type().is_file()) {
        let rel = e.path().strip_prefix(root.join("meta")).unwrap_or(e.path()).to_string_lossy().replace('\\', "/");
        let key = rel.trim_end_matches(".json").trim_end_matches(".integrity");
        let key = key.split_once('/').filter(|(kind, _)| !matches!(*kind, "github" | "npm")).map(|(_, k)| k).unwrap_or(key);
        if (key.starts_with("github/") || key.starts_with("npm/")) && !keep_dirs.contains(key) {
            r.bytes += remove(e.path())?;
        }
    }
    // Git caches of repositories nothing kept comes from: git/<org>/<repo>.git and .history.git.
    for org in read_dir(&root.join("git")) {
        for repo in read_dir(&org.path()) {
            let name = repo.file_name().to_string_lossy().into_owned();
            let base = name.trim_end_matches(".git").trim_end_matches(".history");
            let id_name = format!("github/{}/{base}", org.file_name().to_string_lossy());
            if !keep_repos.contains(&id_name) {
                r.bytes += remove(&repo.path())?;
                if name.ends_with(".history.git") {
                    r.repositories += 1;
                }
            }
        }
    }
    // Scratch space, and folders the removals left empty.
    r.bytes += remove(&root.join("tmp"))?;
    for area in ["pristine", "views", "meta", "git", "installed"] {
        prune_empty(&root.join(area));
    }
    r.packages = removed_dirs.len();
    Ok(r)
}

/// Remove empty directories under `dir` (not `dir` itself), deepest first.
fn prune_empty(dir: &Path) {
    for e in walkdir::WalkDir::new(dir).min_depth(1).contents_first(true).into_iter().flatten() {
        if e.file_type().is_dir() {
            let _ = std::fs::remove_dir(e.path()); // fails, harmlessly, unless empty
        }
    }
}

fn read_dir(dir: &Path) -> Vec<std::fs::DirEntry> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().collect()).unwrap_or_default()
}

/// Remove a file or directory tree; returns the bytes it held (0 if absent).
fn remove(path: &Path) -> Result<u64> {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return Ok(0) };
    if meta.is_dir() {
        let bytes = walkdir::WalkDir::new(path).into_iter().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum();
        std::fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
        Ok(bytes)
    } else {
        std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
        Ok(meta.len())
    }
}
