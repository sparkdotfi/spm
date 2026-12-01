//! Installing locked packages into `lib/`: copy the pristine tree, rewrite the recorded imports to
//! relative paths, verify the tree hash.

use anyhow::{Context, Result, bail};
use spm_core::{LIB_DIR, LockedPackage, Lockfile};
use spm_store::Store;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const STATE_FILE: &str = ".spm-state.json";

/// Write one package, rewritten, into `dest` (which must not exist).
pub fn materialize(store: &Store, p: &LockedPackage, dest: &Path) -> Result<()> {
    let (pristine, _) = store.pristine(&p.id)?;
    let got = spm_core::tree_hash(&pristine)?;
    if got != p.pristine {
        bail!("{}: pristine tree hash {got} does not match lockfile {}", p.id, p.pristine);
    }
    spm_store::copy_tree(&pristine, dest)?;
    let own_dir = format!("{LIB_DIR}/{}", p.id.dir());
    for (file, imports) in &p.imports {
        let path = dest.join(file);
        let src = std::fs::read_to_string(&path).with_context(|| format!("reading {file} in {}", p.id))?;
        let from = format!("{own_dir}/{file}");
        let reps = spm_rewrite::find_imports(&src)
            .map_err(|e| anyhow::anyhow!("{file}: {e:?}"))?
            .into_iter()
            .filter_map(|imp| imports.get(&imp.path).map(|t| (imp, spm_rewrite::relative_import(&from, &t.installed_path()))))
            .collect();
        std::fs::write(&path, spm_rewrite::apply(&src, reps))?;
    }
    Ok(())
}

/// Build a package's installed (rewritten) tree once, into the store's cache keyed by its tree
/// hash. Returns (tree hash, cached directory). A tree already cached under `p.installed` is reused
/// without rebuilding.
pub fn build(store: &Store, p: &LockedPackage) -> Result<(String, PathBuf)> {
    if !p.installed.is_empty() {
        let cached = store.installed_dir(&p.installed);
        if cached.is_dir() {
            return Ok((p.installed.clone(), cached));
        }
    }
    let staging = store.root.join("installed").join(format!(".build-{}-{}", std::process::id(), p.id.dir().replace('/', "_")));
    let _ = std::fs::remove_dir_all(&staging);
    materialize(store, p, &staging)?;
    let h = spm_core::tree_hash(&staging)?;
    let dest = store.installed_dir(&h);
    if dest.is_dir() {
        std::fs::remove_dir_all(&staging)?;
    } else {
        std::fs::rename(&staging, &dest)?;
    }
    Ok((h, dest))
}

/// Tree hash of a package once installed (its tree is built into the store's cache, so `install`
/// later copies it instead of rebuilding).
pub fn installed_hash(store: &Store, p: &LockedPackage) -> Result<String> {
    Ok(build(store, p)?.0)
}

/// Make `lib/github` and `lib/npm` match the lockfile exactly. Other entries in `lib/` (e.g.
/// leftover submodules during a migration) are left alone.
pub fn install(store: &Store, root: &Path, lock: &Lockfile) -> Result<InstallReport> {
    let lib = root.join(LIB_DIR);
    std::fs::create_dir_all(&lib)?;
    let state_path = lib.join(STATE_FILE);
    let mut state: BTreeMap<String, String> =
        std::fs::read_to_string(&state_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let wanted: BTreeMap<String, &LockedPackage> = lock.packages.iter().map(|p| (p.id.dir(), p)).collect();
    let mut report = InstallReport::default();

    // Remove packages no longer in the lockfile.
    for dir in installed_dirs(&lib) {
        if !wanted.contains_key(&dir) {
            std::fs::remove_dir_all(lib.join(&dir))?;
            state.remove(&dir);
            report.removed.push(dir);
        }
    }
    for (dir, p) in &wanted {
        let dest = lib.join(dir);
        if dest.exists() && state.get(dir) == Some(&p.installed) {
            continue;
        }
        tracing::info!("  installing {}", p.id);
        let (_, built) = build(store, p)?;
        let tmp = dest.with_file_name(format!(".{}.tmp", dest.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&tmp);
        spm_store::copy_tree(&built, &tmp)?;
        // The copy is verified, whether it was just built or came from the cache.
        let h = spm_core::tree_hash(&tmp)?;
        if h != p.installed {
            let _ = std::fs::remove_dir_all(&tmp);
            bail!("{}: installed tree hash {h} does not match lockfile {}", p.id, p.installed);
        }
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        std::fs::rename(&tmp, &dest)?;
        state.insert(dir.clone(), p.installed.clone());
        report.installed.push(dir.clone());
    }
    state.retain(|d, _| wanted.contains_key(d));
    std::fs::write(&state_path, serde_json::to_string_pretty(&state)?)?;
    Ok(report)
}

#[derive(Debug, Default)]
pub struct InstallReport {
    pub installed: Vec<String>,
    pub removed: Vec<String>,
}

/// Package folders currently under lib/github and lib/npm.
pub fn installed_dirs(lib: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    // github/<org>/<repo>/<sha12>
    for org in read_dirs(&lib.join("github")) {
        for repo in read_dirs(&lib.join("github").join(&org)) {
            for v in read_dirs(&lib.join("github").join(&org).join(&repo)) {
                out.insert(format!("github/{org}/{repo}/{v}"));
            }
        }
    }
    // npm/<name>/<version> or npm/@scope/<name>/<version>
    for n in read_dirs(&lib.join("npm")) {
        if n.starts_with('@') {
            for n2 in read_dirs(&lib.join("npm").join(&n)) {
                for v in read_dirs(&lib.join("npm").join(&n).join(&n2)) {
                    out.insert(format!("npm/{n}/{n2}/{v}"));
                }
            }
        } else {
            for v in read_dirs(&lib.join("npm").join(&n)) {
                out.insert(format!("npm/{n}/{v}"));
            }
        }
    }
    out
}

fn read_dirs(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}
