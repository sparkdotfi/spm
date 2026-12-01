//! Resolution: which file each import of each package refers to, and the resulting lockfile.
//!
//! For a GitHub package, imports are resolved exactly as forge (the pinned release, see
//! [`spm_core::FORGE_RESOLVER`]) resolves them when the package is the root project: its own
//! `foundry.toml`, `remappings.txt`, auto-detected remappings and nested libraries, evaluated in
//! the package's *view* (its tree with every submodule mounted at its pinned commit). Imports that
//! forge can't resolve fall back to npm semantics: workspace packages in the same repository,
//! then `package.json` dependencies from the registry, then undeclared ("phantom") dependencies
//! reachable through declared ones, as npm's hoisted `node_modules` would provide them.
//!
//! Each package uses its own pins (DESIGN.md 6.1); nothing is unified across packages.

mod forge;
pub mod install;
mod npm;

use anyhow::{Context, Result};
use spm_core::{DepSpec, LockedPackage, Lockfile, Manifest, PackageId, Target, is_excluded};
use spm_source::Store;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

/// Imports of one package.
#[derive(Debug, Default)]
pub struct Resolution {
    pub imports: BTreeMap<String, BTreeMap<String, Target>>,
    pub deps: BTreeSet<PackageId>,
    pub unresolved: Vec<String>,
    pub phantom: Vec<String>,
}

pub struct Resolver<'a> {
    pub store: &'a Store,
    forge: forge::Forge,
    npm: npm::Npm,
    /// Print progress to stderr.
    pub verbose: bool,
    direct: BTreeSet<PackageId>,
    /// GitHub commit -> the package id it was first claimed as (see [`Resolver::claim`]).
    by_commit: BTreeMap<String, PackageId>,
}

impl<'a> Resolver<'a> {
    pub fn new(store: &'a Store) -> Self {
        forge::isolate_environment(store);
        Self { store, forge: forge::Forge::default(), npm: npm::Npm::default(), verbose: true, direct: BTreeSet::new(), by_commit: BTreeMap::new() }
    }

    fn log(&self, msg: impl AsRef<str>) {
        if self.verbose {
            eprintln!("{}", msg.as_ref());
        }
    }

    /// Resolve a manifest dependency to an exact package.
    pub fn resolve_spec(&mut self, key: &str, spec: &DepSpec) -> Result<PackageId> {
        spec.validate(key)?;
        if let Some(gh) = &spec.github {
            let (org, repo) = spm_source::github::parse_url(gh, None)
                .or_else(|_| gh.split_once('/').map(|(o, r)| (o.to_string(), r.to_string())).context("expected org/repo"))?;
            let tag = spec.tag.as_deref().or(spec.release.as_deref());
            if spec.release.is_some() {
                self.log(format!("note: `release` resolves through its tag; the Release itself isn't checked in this draft"));
            }
            let (sha, _) = self.store.resolve_github_ref(&org, &repo, tag, spec.commit.as_deref())?;
            anyhow::ensure!(sha.len() == 40, "commit must be a full 40-character SHA: {sha}");
            let id = PackageId::github(&org, &repo, &sha);
            self.store.check_reachable(&id)?;
            Ok(id)
        } else {
            let name = spec.npm.as_deref().unwrap();
            let version = self.npm.select(name, spec.version.as_deref().unwrap_or("latest"))?;
            Ok(PackageId::npm(name, &version))
        }
    }

    /// Repository names are whatever they were claimed as (by `spm.toml` or by a parent's
    /// `.gitmodules`), lowercased. A commit identifies the same code under any name, so the first
    /// claim of a commit wins: names already in the lockfile, then `spm.toml`, then dependencies.
    /// This merges renamed or transferred repositories (`marsfoundation/x` vs `sparkdotfi/x`)
    /// without asking GitHub.
    pub fn claim(&mut self, id: PackageId) -> PackageId {
        match &id {
            PackageId::Github { commit, .. } => self.by_commit.entry(commit.clone()).or_insert(id).clone(),
            PackageId::Npm { .. } => id,
        }
    }

    /// Resolve every import of every non-test file of a package.
    pub fn resolve_package(&mut self, id: &PackageId) -> Result<Resolution> {
        let (pristine, _) = self.store.pristine(id)?;
        let view = match id {
            PackageId::Github { .. } => self.store.view(id)?.canonicalize()?,
            PackageId::Npm { .. } => pristine.canonicalize()?,
        };
        let mut res = Resolution::default();
        for file in solidity_files(&pristine) {
            if is_excluded(&file) {
                continue;
            }
            let src = std::fs::read_to_string(pristine.join(&file)).with_context(|| format!("reading {file} in {id}"))?;
            let imports = match spm_rewrite::find_imports(&src) {
                Ok(i) => i,
                Err(e) => {
                    res.unresolved.push(format!("{file}: {e:?}"));
                    continue;
                }
            };
            for imp in imports {
                self.resolve_import(id, &view, &pristine, &file, &imp.path, &mut res)?;
            }
        }
        res.deps.remove(id);
        Ok(res)
    }

    fn resolve_import(
        &mut self,
        id: &PackageId,
        view: &Path,
        pristine: &Path,
        file: &str,
        imp: &str,
        res: &mut Resolution,
    ) -> Result<()> {
        let relative = imp.starts_with("./") || imp.starts_with("../");
        let lexical = spm_rewrite::normalize(&Path::new(file).parent().unwrap_or(Path::new("")).join(imp));
        let record = |res: &mut Resolution, t: Target| {
            res.deps.insert(t.package.clone());
            res.imports.entry(file.to_string()).or_default().insert(imp.to_string(), t);
        };

        // 1. forge's resolution (GitHub packages only: npm packages resolve through package.json).
        if id.is_github()
            && let Some(abs) = self.forge.resolve(view, file, imp)
            && let Ok(rel) = abs.strip_prefix(view)
        {
            let rel = rel.to_string_lossy().replace('\\', "/");
            let (owner, inner) = self.store.owner_in_view(id, &rel)?;
            let unchanged_relative = relative && &owner == id && Path::new(&inner) == lexical;
            if !unchanged_relative {
                record(res, Target { package: owner, path: inner });
            }
            return Ok(());
        }
        // Relative imports staying inside the package need nothing.
        if relative {
            if pristine.join(&lexical).is_file() {
                return Ok(());
            }
            res.unresolved.push(format!("{file}: \"{imp}\""));
            return Ok(());
        }
        // 2. npm semantics: workspaces, declared dependencies, phantom dependencies.
        match self.npm.resolve(self.store, id, pristine, file, imp)? {
            Some((t, phantom)) => {
                if let Some(via) = phantom {
                    res.phantom.push(format!("{file}: \"{imp}\" -> {} (via {via})", t.package));
                }
                record(res, t);
            }
            None => res.unresolved.push(format!("{file}: \"{imp}\"")),
        }
        Ok(())
    }

    /// Produce a lockfile for `manifest`. Packages already in `previous` are reused unchanged
    /// (their resolution is never recomputed); with `update`, direct dependencies are re-resolved
    /// from their requests.
    pub fn lock(&mut self, manifest: &Manifest, previous: Option<&Lockfile>, update: bool) -> Result<Lockfile> {
        let mut lock = Lockfile::new();
        for p in previous.map(|p| p.packages.as_slice()).unwrap_or_default() {
            self.claim(p.id.clone());
        }
        for (key, spec) in &manifest.dependencies {
            let requested = spec.requested();
            let reuse = previous.and_then(|p| p.direct.get(key)).filter(|d| !update && d.requested == requested);
            let id = match reuse {
                Some(d) => d.package.clone(),
                None => {
                    self.log(format!("resolving {key} ({requested})"));
                    self.resolve_spec(key, spec)?
                }
            };
            let claimed = self.claim(id.clone());
            if claimed != id {
                self.log(format!("note: `{key}` is the same commit as {claimed}; using that name"));
            }
            let id = claimed;
            lock.direct.insert(key.clone(), spm_core::lock::DirectDep { package: id, requested });
        }
        self.direct = lock.direct.values().map(|d| d.package.clone()).collect();
        let mut queue: VecDeque<PackageId> = lock.direct.values().map(|d| d.package.clone()).collect();
        let mut seen = BTreeSet::new();
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let locked = match previous.and_then(|p| p.get(&id)) {
                Some(p) => p.clone(),
                None => self.lock_package(&id)?,
            };
            queue.extend(locked.deps.iter().cloned());
            lock.packages.push(locked);
        }
        lock.packages.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(lock)
    }

    fn lock_package(&mut self, id: &PackageId) -> Result<LockedPackage> {
        self.log(format!("  locking {id}"));
        // Direct dependencies must be released commits; a dependency of a dependency that isn't is
        // accepted with a warning and recorded, since the user can't fix it short of forking.
        let mut unreleased = None;
        if id.is_github()
            && let Err(e) = self.store.check_reachable(id)
        {
            if self.direct.contains(id) {
                return Err(e);
            }
            self.log(format!("    warning: {e:#} (a dependency of a dependency: accepted and recorded in spm.lock)"));
            unreleased = Some(format!("{e:#}"));
        }
        let mut res = self.resolve_package(id)?;
        // Merge packages reached under another name for the same commit.
        for targets in res.imports.values_mut() {
            for t in targets.values_mut() {
                t.package = self.claim(t.package.clone());
            }
        }
        res.deps = res.deps.into_iter().map(|d| self.claim(d)).filter(|d| d != id).collect();
        let (pristine, integrity) = self.store.pristine(id)?;
        let mut locked = LockedPackage {
            id: id.clone(),
            pristine: spm_core::tree_hash(&pristine)?,
            installed: String::new(),
            integrity,
            deps: res.deps.into_iter().collect(),
            unresolved: res.unresolved,
            unreleased,
            phantom: res.phantom,
            imports: res.imports,
        };
        for u in &locked.unresolved {
            self.log(format!("    warning: unresolved import in {id}: {u}"));
        }
        locked.installed = install::installed_hash(self.store, &locked)?;
        Ok(locked)
    }
}

/// Every `.sol` file under `dir`, relative and `/`-separated, sorted.
pub fn solidity_files(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x == "sol"))
        .filter_map(|e| e.path().strip_prefix(dir).ok().map(|p| p.to_string_lossy().replace('\\', "/")))
        .collect();
    out.sort();
    out
}

/// Project-level resolution for `spm migrate`: forge's resolution of the *project's* imports in
/// its current (submodule-based) checkout.
pub fn resolve_in_project(root: &Path, file: &str, imp: &str) -> Option<PathBuf> {
    forge::Forge::default().resolve(root, file, imp)
}
