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
mod npm;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use spm_core::lock::DirectDep;
use spm_core::{Claims, DepSpec, LockedPackage, Lockfile, Manifest, PackageId, Phantom, Target, Unresolved, UnresolvedReason, is_excluded};
use spm_source::git::Reachability;
use spm_store::Store;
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
    direct: BTreeSet<PackageId>,
    /// Direct dependencies whose request sets `allow_unreleased`.
    allow_unreleased: BTreeSet<PackageId>,
    /// Accept every direct dependency's unreleased commit (recorded in the lockfile as usual).
    /// `spm migrate` sets this: the project's submodules pin those commits, and it then marks the
    /// dependencies that needed it with `allow_unreleased` in `spm.toml`.
    pub accept_unreleased_direct: bool,
    /// The name each GitHub commit was first claimed under (see [`Resolver::claim`]).
    claims: Claims,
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
            direct: BTreeSet::new(),
            allow_unreleased: BTreeSet::new(),
            accept_unreleased_direct: false,
            claims: Claims::default(),
            cache: BTreeMap::new(),
            dirty: BTreeSet::new(),
            views: BTreeMap::new(),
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
        self.claims.claim(id)
    }

    fn check_all_reachable(&self, ids: &[PackageId]) -> BTreeMap<PackageId, Result<Reachability>> {
        let mut by_repo: BTreeMap<String, Vec<PackageId>> = BTreeMap::new();
        for id in ids {
            by_repo.entry(id.name()).or_default().push(id.clone());
        }
        if !by_repo.is_empty() {
            tracing::info!("  checking {} commit(s) in {} repositories against the commit rule", ids.len(), by_repo.len());
        }
        // A fixed pool of workers pulls one repository at a time; commits of one repository stay
        // on one worker (they share its history fetch).
        const WORKERS: usize = 8;
        let store = self.store;
        let queue = std::sync::Mutex::new(by_repo.into_values().collect::<Vec<Vec<PackageId>>>());
        let results = std::sync::Mutex::new(BTreeMap::new());
        std::thread::scope(|s| {
            for _ in 0..WORKERS {
                s.spawn(|| {
                    while let Some(group) = queue.lock().unwrap().pop() {
                        for id in group {
                            let r = store.reachability(&id);
                            results.lock().unwrap().insert(id, r);
                        }
                    }
                });
            }
        });
        results.into_inner().unwrap()
    }

    /// Resolve one file's imports, from the per-package cache when possible.
    pub fn resolve_file(&mut self, id: &PackageId, file: &str) -> Result<FileRes> {
        if !self.cache.contains_key(id) {
            let loaded: BTreeMap<String, FileRes> = self
                .store
                .read_meta::<CacheFile>(RESOLUTIONS, id)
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
            let c = CacheFile {
                format: CACHE_FORMAT,
                spm: spm_core::SPM_MAJOR,
                forge_resolver: spm_core::FORGE_RESOLVER.to_string(),
                files: self.cache[&id].clone(),
            };
            self.store.write_meta(RESOLUTIONS, &id, &c)?;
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
            if self.through_symlink(&owner, &inner)? {
                res.unresolved.push(Unresolved { file: file.to_string(), import: imp.to_string(), reason: UnresolvedReason::Symlink });
            } else if relative && &owner == id && inner == lexical_s {
                res.local.push(inner);
            } else {
                res.targets.insert(imp.to_string(), Target { package: owner, path: inner });
            }
            return Ok(());
        }
        // Relative imports staying inside the package are kept as they are.
        if relative {
            if through_symlink(pristine, &lexical_s) {
                res.unresolved.push(Unresolved { file: file.to_string(), import: imp.to_string(), reason: UnresolvedReason::Symlink });
            } else if pristine.join(&lexical).is_file() {
                res.local.push(lexical_s);
            } else {
                res.unresolved.push(Unresolved { file: file.to_string(), import: imp.to_string(), reason: UnresolvedReason::NotFound });
            }
            return Ok(());
        }
        // 2. npm semantics: workspaces, declared dependencies, phantom dependencies.
        match self.npm.resolve(self.store, id, pristine, file, imp)? {
            Some((t, _)) if self.through_symlink(&t.package, &t.path)? => {
                res.unresolved.push(Unresolved { file: file.to_string(), import: imp.to_string(), reason: UnresolvedReason::Symlink });
            }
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

    /// Whether `path` in `package` is a symlink or inside a symlinked folder.
    fn through_symlink(&self, package: &PackageId, path: &str) -> Result<bool> {
        Ok(through_symlink(&self.store.pristine(package)?.0, path))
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
        for p in previous.map(|p| p.packages.as_slice()).unwrap_or_default() {
            self.claim(p.id.clone());
        }
        let mut lock = Lockfile::new();
        lock.direct = self.resolve_direct(manifest, previous, update)?;
        self.direct = lock.direct.values().map(|d| d.package.clone()).collect();
        self.allow_unreleased = lock.direct.values().filter(|d| d.requested.allow_unreleased).map(|d| d.package.clone()).collect();
        let reached = self.walk_files(previous)?;
        let to_check: Vec<PackageId> =
            reached.keys().filter(|id| id.is_github() && previous.and_then(|p| p.get(id)).is_none()).cloned().collect();
        let mut reach = self.check_all_reachable(&to_check);
        for (id, a) in reached {
            let reach = reach.remove(&id);
            lock.packages.push(self.assemble(id, a, previous, reach)?);
        }
        lock.packages.sort_by(|a, b| a.id.cmp(&b.id));
        lock.validate()?;
        Ok(lock)
    }

    /// Step 1: each manifest dependency -> its package. Unchanged requests reuse `previous`;
    /// GitHub refs resolve in parallel (network-bound).
    fn resolve_direct(&mut self, manifest: &Manifest, previous: Option<&Lockfile>, update: bool) -> Result<BTreeMap<String, DirectDep>> {
        let reuse = |key: &String, spec: &DepSpec| previous.and_then(|p| p.direct.get(key)).filter(|d| !update && &d.requested == spec);
        let todo: Vec<(&String, &DepSpec)> = manifest.dependencies.iter().filter(|(k, s)| reuse(k, s).is_none()).collect();
        for (k, s) in &todo {
            tracing::info!("resolving {k} ({})", s.requested());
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
        let mut direct = BTreeMap::new();
        for (key, spec) in &manifest.dependencies {
            let id = match reuse(key, spec) {
                Some(d) => d.package.clone(),
                None => match resolved.remove(key) {
                    Some(r) => r?,
                    None => self.resolve_spec(key, spec)?,
                },
            };
            let claimed = self.claim(id.clone());
            if claimed != id {
                tracing::info!("note: `{key}` is the same commit as {claimed}; using that name");
            }
            direct.insert(key.clone(), DirectDep { package: claimed, requested: spec.clone() });
        }
        Ok(direct)
    }

    /// Step 2: walk the file graph from every non-test file of the direct dependencies, resolving
    /// each reached file once. Resolutions already in `previous` are frozen.
    fn walk_files(&mut self, previous: Option<&Lockfile>) -> Result<BTreeMap<PackageId, Acc>> {
        let mut queue: VecDeque<(PackageId, String)> = VecDeque::new();
        for id in self.direct.clone() {
            let (pristine, _) = self.store.pristine(&id)?;
            queue.extend(solidity_files(&pristine).into_iter().filter(|f| !is_excluded(f)).map(|f| (id.clone(), f)));
        }
        let mut seen: BTreeSet<(PackageId, String)> = BTreeSet::new();
        let mut acc: BTreeMap<PackageId, Acc> = BTreeMap::new();
        while let Some((id, file)) = queue.pop_front() {
            if !seen.insert((id.clone(), file.clone())) {
                continue;
            }
            if !acc.contains_key(&id) && previous.and_then(|p| p.get(&id)).is_none() {
                tracing::info!("  resolving {id}");
            }
            let fr = self.resolve_file(&id, &file)?;
            let mut targets = fr.targets.clone();
            if let Some(prev) = previous.and_then(|p| p.get(&id)).and_then(|p| p.imports.get(&file)) {
                targets.extend(prev.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            // Order matters: the first name a commit is reached under wins (see `claim`), so the
            // walk order is part of the result. Imports of other packages first, then local files.
            let mut next: Vec<(PackageId, String)> = Vec::new();
            let a = acc.entry(id.clone()).or_default();
            a.unresolved.extend(fr.unresolved.iter().cloned());
            a.phantom.extend(fr.phantom.iter().cloned());
            for (imp, mut t) in targets {
                t.package = self.claims.claim(t.package.clone());
                if t.package != id {
                    a.deps.insert(t.package.clone());
                }
                next.push((t.package.clone(), t.path.clone()));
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
        Ok(acc)
    }

    /// Step 3: one package's lockfile entry. Unchanged packages are reused from `previous`;
    /// new ones get the commit rule's verdict (`reach`), hashes and their built tree.
    fn assemble(&mut self, id: PackageId, a: Acc, previous: Option<&Lockfile>, reach: Option<Result<Reachability>>) -> Result<LockedPackage> {
        let deps: Vec<PackageId> = a.deps.into_iter().collect();
        let prev = previous.and_then(|p| p.get(&id));
        let direct = self.direct.contains(&id);
        let allowed = self.allow_unreleased.contains(&id) || self.accept_unreleased_direct;
        // A direct dependency recorded as unreleased whose request no longer allows it.
        if let Some(u) = prev.and_then(|p| p.unreleased.as_ref())
            && direct
            && !allowed
        {
            anyhow::bail!("{id}: commit is {u}, not on the default branch or a tag; {UNRELEASED_HINT}");
        }
        if let Some(prev) = prev
            && prev.imports == a.imports
            && prev.deps == deps
        {
            return Ok(prev.clone());
        }
        // Direct dependencies must be released commits unless their request allows otherwise; a
        // dependency of a dependency that isn't is accepted with a warning and recorded, since the
        // user can't fix it short of forking it.
        let mut unreleased = prev.and_then(|p| p.unreleased.clone());
        if unreleased.is_none()
            && let Some(r) = reach
        {
            let r = r.with_context(|| format!("checking {id} against the commit rule"))?;
            if !r.released() {
                if direct && !allowed {
                    anyhow::bail!("{}; {UNRELEASED_HINT}", r.explain(&id));
                }
                if direct && !self.allow_unreleased.contains(&id) {
                    // spm migrate: it warns about these itself, once the dependencies are named.
                    tracing::info!("    {} (pinned by a project submodule: accepted)", r.explain(&id));
                } else {
                    let why = if direct { "allowed by `allow_unreleased` in spm.toml" } else { "a dependency of a dependency" };
                    tracing::warn!("    warning: {} ({why}: accepted and recorded in spm.lock)", r.explain(&id));
                }
                unreleased = r.unreleased();
            }
        }
        let (pristine, integrity) = self.store.pristine(&id)?;
        let mut unresolved = a.unresolved;
        unresolved.sort();
        unresolved.dedup();
        for u in &unresolved {
            tracing::warn!("    warning: unresolved import in {id}: {u}");
        }
        let symlinks = spm_store::symlinks(&pristine);
        if !symlinks.is_empty() {
            let shown: Vec<&str> = symlinks.iter().take(5).map(String::as_str).collect();
            let more = if symlinks.len() > shown.len() { format!(" and {} more", symlinks.len() - shown.len()) } else { String::new() };
            tracing::warn!("    warning: {id}: ignored {} symlink(s), not installed (listed in spm.lock): {}{more}", symlinks.len(), shown.join(", "));
        }
        let mut locked = LockedPackage {
            id,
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
        locked.installed = spm_install::installed_hash(self.store, &locked)?;
        Ok(locked)
    }
}

const CACHE_FORMAT: u32 = 2;
/// Store cache kind holding per-package file resolutions.
const RESOLUTIONS: &str = "resolutions";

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
    let tag = spec.tag.as_deref();
    let (sha, _) = store.resolve_github_ref(&org, &repo, tag, spec.commit.as_deref())?;
    anyhow::ensure!(sha.len() == 40, "commit must be a full 40-character SHA: {sha}");
    PackageId::github(&org, &repo, &sha)
}

/// Every `.sol` file under `dir`, relative and `/`-separated, sorted.
/// How to get past the commit rule for a direct dependency, for error messages.
const UNRELEASED_HINT: &str =
    "move to a released commit, or set `allow_unreleased = true` on this dependency in spm.toml to accept it (`spm add --commit <sha> --allow-unreleased` does this)";

/// Whether `rel` under `root` is a symlink or inside a symlinked folder.
pub fn through_symlink(root: &Path, rel: &str) -> bool {
    let mut at = root.to_path_buf();
    rel.split('/').filter(|c| !c.is_empty() && *c != ".").any(|c| {
        at.push(c);
        std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink())
    })
}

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
