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
//!
//! Only files reachable from the direct dependencies are resolved and rewritten (see
//! [`Resolver::lock`]).

mod forge;
pub mod install;
mod npm;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use spm_core::{DepSpec, LockedPackage, Lockfile, Manifest, PackageId, Phantom, Target, Unresolved, UnresolvedReason, is_excluded};
use spm_source::git::Reachability;
use spm_source::Store;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

/// How one file's imports resolve. Depends only on the package (and, for npm ranges, on when it
/// was first resolved), never on the project, so it is cached per package in the store.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileRes {
    /// Imports that are rewritten: import string -> target.
    pub targets: BTreeMap<String, Target>,
    /// Files of the same package reached through relative imports that stay as they are.
    pub local: Vec<String>,
    pub unresolved: Vec<Unresolved>,
    pub phantom: Vec<Phantom>,
}

#[derive(Default)]
struct Acc {
    imports: BTreeMap<String, BTreeMap<String, Target>>,
    deps: BTreeSet<PackageId>,
    unresolved: Vec<Unresolved>,
    phantom: Vec<Phantom>,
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
    /// Per-package file resolutions (loaded from / saved to the store).
    cache: BTreeMap<PackageId, BTreeMap<String, FileRes>>,
    dirty: BTreeSet<PackageId>,
    views: BTreeMap<PackageId, PathBuf>,
}

impl<'a> Resolver<'a> {
    pub fn new(store: &'a Store) -> Self {
        Self {
            store,
            forge: forge::Forge::new(store.root.join("forge-home")),
            npm: npm::Npm::default(),
            verbose: true,
            direct: BTreeSet::new(),
            by_commit: BTreeMap::new(),
            cache: BTreeMap::new(),
            dirty: BTreeSet::new(),
            views: BTreeMap::new(),
        }
    }

    fn log(&self, msg: impl AsRef<str>) {
        if self.verbose {
            eprintln!("{}", msg.as_ref());
        }
    }

    /// Resolve a manifest dependency to an exact package.
    pub fn resolve_spec(&mut self, key: &str, spec: &DepSpec) -> Result<PackageId> {
        if spec.github.is_some() {
            resolve_github_spec(self.store, key, spec)
        } else {
            spec.validate(key)?;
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

    fn check_all_reachable(&self, ids: &[PackageId]) -> BTreeMap<PackageId, Result<Reachability>> {
        let mut by_repo: BTreeMap<String, Vec<PackageId>> = BTreeMap::new();
        for id in ids {
            by_repo.entry(id.name()).or_default().push(id.clone());
        }
        if !by_repo.is_empty() {
            self.log(format!("  checking {} commit(s) in {} repositories against the commit rule", ids.len(), by_repo.len()));
        }
        let store = self.store;
        let groups: Vec<Vec<PackageId>> = by_repo.into_values().collect();
        let mut out = BTreeMap::new();
        for chunk in groups.chunks(8) {
            let results: Vec<Vec<(PackageId, Result<Reachability>)>> = std::thread::scope(|s| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|group| s.spawn(move || group.iter().map(|id| (id.clone(), store.reachability(id))).collect::<Vec<_>>()))
                    .collect();
                handles.into_iter().map(|h| h.join().expect("commit-rule thread panicked")).collect()
            });
            out.extend(results.into_iter().flatten());
        }
        out
    }

    fn cache_file(&self, id: &PackageId) -> PathBuf {
        self.store.root.join("meta").join("resolutions").join(format!("{}.json", id.dir()))
    }

    /// Resolve one file's imports, from the per-package cache when possible.
    pub fn resolve_file(&mut self, id: &PackageId, file: &str) -> Result<FileRes> {
        if !self.cache.contains_key(id) {
            let loaded: BTreeMap<String, FileRes> = std::fs::read_to_string(self.cache_file(id))
                .ok()
                .and_then(|s| serde_json::from_str::<CacheFile>(&s).ok())
                .filter(|c| c.format == CACHE_FORMAT && c.spm == spm_core::SPM_MAJOR && c.forge_resolver == spm_core::FORGE_RESOLVER)
                .map(|c| c.files)
                .unwrap_or_default();
            self.cache.insert(id.clone(), loaded);
        }
        if let Some(r) = self.cache[id].get(file) {
            return Ok(r.clone());
        }
        let (pristine, _) = self.store.pristine(id)?;
        let view = match self.views.get(id) {
            Some(v) => v.clone(),
            None => {
                let v = match id {
                    PackageId::Github { .. } => self.store.view(id)?.canonicalize()?,
                    PackageId::Npm { .. } => pristine.canonicalize()?,
                };
                self.views.insert(id.clone(), v.clone());
                v
            }
        };
        let mut res = FileRes::default();
        let src = std::fs::read_to_string(pristine.join(file)).with_context(|| format!("reading {file} in {id}"))?;
        match spm_rewrite::find_imports(&src) {
            Ok(imports) => {
                for imp in imports {
                    self.resolve_import(id, &view, &pristine, file, &imp.path, &mut res)?;
                }
            }
            Err(_) => res.unresolved.push(Unresolved { file: file.to_string(), import: String::new(), reason: UnresolvedReason::EscapedPath }),
        }
        res.local.sort();
        res.local.dedup();
        self.cache.get_mut(id).unwrap().insert(file.to_string(), res.clone());
        self.dirty.insert(id.clone());
        Ok(res)
    }

    fn save_caches(&mut self) -> Result<()> {
        for id in std::mem::take(&mut self.dirty) {
            let path = self.cache_file(&id);
            std::fs::create_dir_all(path.parent().unwrap())?;
            let c = CacheFile {
                format: CACHE_FORMAT,
                spm: spm_core::SPM_MAJOR,
                forge_resolver: spm_core::FORGE_RESOLVER.to_string(),
                files: self.cache[&id].clone(),
            };
            std::fs::write(path, serde_json::to_string(&c)?)?;
        }
        Ok(())
    }

    fn resolve_import(
        &mut self,
        id: &PackageId,
        view: &Path,
        pristine: &Path,
        file: &str,
        imp: &str,
        res: &mut FileRes,
    ) -> Result<()> {
        let relative = imp.starts_with("./") || imp.starts_with("../");
        let lexical = spm_rewrite::normalize(&Path::new(file).parent().unwrap_or(Path::new("")).join(imp));
        let lexical_s = lexical.to_string_lossy().replace('\\', "/");

        // 1. forge's resolution (GitHub packages only: npm packages resolve through package.json).
        if id.is_github()
            && let Some(abs) = self.forge.resolve(view, file, imp)?
            && let Ok(rel) = abs.strip_prefix(view)
        {
            let rel = rel.to_string_lossy().replace('\\', "/");
            let (owner, inner) = self.store.owner_in_view(id, &rel)?;
            if relative && &owner == id && inner == lexical_s {
                res.local.push(inner);
            } else {
                res.targets.insert(imp.to_string(), Target { package: owner, path: inner });
            }
            return Ok(());
        }
        // Relative imports staying inside the package are kept as they are.
        if relative {
            if pristine.join(&lexical).is_file() {
                res.local.push(lexical_s);
            } else {
                res.unresolved.push(Unresolved { file: file.to_string(), import: imp.to_string(), reason: UnresolvedReason::NotFound });
            }
            return Ok(());
        }
        // 2. npm semantics: workspaces, declared dependencies, phantom dependencies.
        match self.npm.resolve(self.store, id, pristine, file, imp)? {
            Some((t, phantom)) => {
                if let Some(via) = phantom {
                    res.phantom.push(Phantom { file: file.to_string(), import: imp.to_string(), provider: t.package.clone(), via });
                }
                res.targets.insert(imp.to_string(), t);
            }
            None => res.unresolved.push(Unresolved { file: file.to_string(), import: imp.to_string(), reason: UnresolvedReason::NotFound }),
        }
        Ok(())
    }

    /// Produce a lockfile for `manifest`.
    ///
    /// What gets resolved and rewritten: every non-test file of each **direct** dependency (the
    /// only packages project code may import), plus every file those reach, in any package.
    /// Files nothing reaches are installed untouched. The lockfile therefore depends only on
    /// `spm.toml`, never on the project's code.
    ///
    /// Resolutions already in `previous` are kept as they are; with `update`, direct dependencies
    /// are re-resolved from their requests.
    pub fn lock(&mut self, manifest: &Manifest, previous: Option<&Lockfile>, update: bool) -> Result<Lockfile> {
        let mut lock = Lockfile::new();
        for p in previous.map(|p| p.packages.as_slice()).unwrap_or_default() {
            self.claim(p.id.clone());
        }
        // Direct dependencies that need resolving: GitHub refs in parallel (network-bound).
        let todo: Vec<(&String, &DepSpec)> = manifest
            .dependencies
            .iter()
            .filter(|(k, s)| previous.and_then(|p| p.direct.get(*k)).filter(|d| !update && &d.requested == *s).is_none())
            .collect();
        for (k, s) in &todo {
            self.log(format!("resolving {k} ({})", s.requested()));
        }
        let store = self.store;
        let mut resolved: BTreeMap<String, Result<PackageId>> = std::thread::scope(|sc| {
            let hs: Vec<_> = todo
                .iter()
                .filter(|(_, s)| s.github.is_some())
                .map(|(k, s)| (k.to_string(), sc.spawn(move || resolve_github_spec(store, k, s))))
                .collect();
            hs.into_iter().map(|(k, h)| (k, h.join().expect("resolver thread panicked"))).collect()
        });
        for (key, spec) in &manifest.dependencies {
            let reuse = previous.and_then(|p| p.direct.get(key)).filter(|d| !update && &d.requested == spec);
            let id = match reuse {
                Some(d) => d.package.clone(),
                None => match resolved.remove(key) {
                    Some(r) => r?,
                    None => self.resolve_spec(key, spec)?,
                },
            };
            let claimed = self.claim(id.clone());
            if claimed != id {
                self.log(format!("note: `{key}` is the same commit as {claimed}; using that name"));
            }
            let id = claimed;
            lock.direct.insert(key.clone(), spm_core::lock::DirectDep { package: id, requested: spec.clone() });
        }
        self.direct = lock.direct.values().map(|d| d.package.clone()).collect();

        // Walk the file graph.
        let mut queue: VecDeque<(PackageId, String)> = VecDeque::new();
        for id in self.direct.clone() {
            let (pristine, _) = self.store.pristine(&id)?;
            for f in solidity_files(&pristine) {
                if !is_excluded(&f) {
                    queue.push_back((id.clone(), f));
                }
            }
        }
        let mut seen: BTreeSet<(PackageId, String)> = BTreeSet::new();
        let mut acc: BTreeMap<PackageId, Acc> = BTreeMap::new();
        let mut announced = BTreeSet::new();
        while let Some((id, file)) = queue.pop_front() {
            if !seen.insert((id.clone(), file.clone())) {
                continue;
            }
            if announced.insert(id.clone()) && previous.and_then(|p| p.get(&id)).is_none() {
                self.log(format!("  resolving {id}"));
            }
            let fr = self.resolve_file(&id, &file)?;
            let mut targets = fr.targets.clone();
            // Resolutions already in the lockfile are frozen.
            if let Some(prev) = previous.and_then(|p| p.get(&id)).and_then(|p| p.imports.get(&file)) {
                for (k, v) in prev {
                    targets.insert(k.clone(), v.clone());
                }
            }
            let a = acc.entry(id.clone()).or_default();
            a.unresolved.extend(fr.unresolved.iter().cloned());
            a.phantom.extend(fr.phantom.iter().cloned());
            let mut next = Vec::new();
            for (imp, mut t) in targets {
                t.package = self.claim(t.package.clone());
                next.push((t.package.clone(), t.path.clone()));
                let a = acc.get_mut(&id).unwrap();
                if t.package != id {
                    a.deps.insert(t.package.clone());
                }
                a.imports.entry(file.clone()).or_default().insert(imp, t);
            }
            next.extend(fr.local.iter().map(|l| (id.clone(), l.clone())));
            for (pid, path) in next {
                let (dir, _) = self.store.pristine(&pid)?;
                if dir.join(&path).is_file() {
                    queue.push_back((pid, path));
                }
            }
        }
        self.save_caches()?;

        // The commit rule (DESIGN.md 3.2), checked in parallel: one thread per repository, since
        // commits of the same repository share its history fetch.
        let to_check: Vec<PackageId> = acc
            .keys()
            .filter(|id| id.is_github() && previous.and_then(|p| p.get(id)).is_none())
            .cloned()
            .collect();
        let mut reach = self.check_all_reachable(&to_check);

        // Assemble packages.
        for (id, a) in acc {
            let deps: Vec<PackageId> = a.deps.into_iter().collect();
            if let Some(prev) = previous.and_then(|p| p.get(&id))
                && prev.imports == a.imports
                && prev.deps == deps
            {
                lock.packages.push(prev.clone());
                continue;
            }
            // Direct dependencies must be released commits; a dependency of a dependency that
            // isn't is accepted with a warning and recorded, since the user can't fix it short of
            // forking it.
            let mut unreleased = previous.and_then(|p| p.get(&id)).and_then(|p| p.unreleased.clone());
            if unreleased.is_none()
                && let Some(r) = reach.remove(&id)
            {
                let r = r.with_context(|| format!("checking {id} against the commit rule"))?;
                if !r.released() {
                    if self.direct.contains(&id) {
                        anyhow::bail!("{}", r.explain(&id));
                    }
                    self.log(format!("    warning: {} (a dependency of a dependency: accepted and recorded in spm.lock)", r.explain(&id)));
                    unreleased = r.unreleased();
                }
            }
            let (pristine, integrity) = self.store.pristine(&id)?;
            let mut unresolved = a.unresolved;
            unresolved.sort();
            unresolved.dedup();
            for u in &unresolved {
                self.log(format!("    warning: unresolved import in {id}: {u}"));
            }
            let symlinks = spm_source::store::symlinks(&pristine);
            if !symlinks.is_empty() {
                self.log(format!("    note: {id} contains {} symlinked non-Solidity file(s), not installed (listed in spm.lock)", symlinks.len()));
            }
            let mut locked = LockedPackage {
                id: id.clone(),
                pristine: spm_core::tree_hash(&pristine)?,
                installed: String::new(),
                integrity,
                deps,
                unresolved,
                unreleased,
                symlinks,
                phantom: a.phantom,
                imports: a.imports,
            };
            locked.installed = install::installed_hash(self.store, &locked)?;
            lock.packages.push(locked);
        }
        lock.packages.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(lock)
    }
}

const CACHE_FORMAT: u32 = 2;

#[derive(Serialize, Deserialize)]
struct CacheFile {
    /// Bumped whenever `FileRes` changes shape; a mismatched cache is discarded.
    #[serde(default)]
    format: u32,
    spm: u32,
    forge_resolver: String,
    files: BTreeMap<String, FileRes>,
}

/// Resolve a GitHub dependency's ref to a commit. The commit rule is checked separately, for
/// every package at once (see `Resolver::lock`).
fn resolve_github_spec(store: &Store, key: &str, spec: &DepSpec) -> Result<PackageId> {
    spec.validate(key)?;
    let gh = spec.github.as_deref().context("not a GitHub dependency")?;
    let (org, repo) = spm_source::github::parse_url(gh, None)
        .or_else(|_| gh.split_once('/').map(|(o, r)| (o.to_string(), r.to_string())).context("expected org/repo"))?;
    let tag = spec.tag.as_deref().or(spec.release.as_deref());
    let (sha, _) = store.resolve_github_ref(&org, &repo, tag, spec.commit.as_deref())?;
    anyhow::ensure!(sha.len() == 40, "commit must be a full 40-character SHA: {sha}");
    Ok(PackageId::github(&org, &repo, &sha))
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
/// its current (submodule-based) checkout, through the same isolated worker. Keep one instance:
/// forge's config (and its remapping discovery over every submodule) is loaded once per build root.
pub struct ProjectResolver(forge::Forge);

impl ProjectResolver {
    pub fn new(store: &Store) -> Self {
        Self(forge::Forge::new(store.root.join("forge-home")))
    }

    pub fn resolve(&mut self, root: &Path, file: &str, imp: &str) -> Result<Option<PathBuf>> {
        self.0.resolve(root, file, imp)
    }
}

/// Entry point of the forge worker subprocess (the CLI's hidden `__forge-worker` command).
pub use forge::{WORKER_ARG, serve_worker};
