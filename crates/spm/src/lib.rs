//! spm: a Solidity package manager without remappings or git submodules.
//!
//! This crate is the API a host (the `spm` CLI, or forge) calls. Operations return reports instead
//! of printing; presenting them is the caller's job.
//!
//! - [`add`], [`remove`], [`update`]: change `spm.toml`, re-lock, install, and point the project's
//!   imports at changed versions;
//! - [`install`]: make `lib/` match `spm.lock` (never resolves);
//! - all four also run [`project::setup`]: `.gitignore` and `foundry.toml` made to fit spm, so a
//!   new project needs no `init` step;
//! - [`check`]: the project rules and `lib/` against the lockfile;
//! - [`migrate`]: convert a git-submodule + remappings project;
//! - [`gc`]: remove from the store what no given project uses.

pub mod check;
pub mod gc;
pub mod migrate;
pub mod project;

pub use check::{CheckReport, check};
pub use gc::{GcReport, gc};
pub use migrate::{MigrateReport, migrate};
pub use spm_install::InstallReport;
pub use spm_store::Store;

use anyhow::{Context, Result, bail};
use spm_core::{DepSpec, Lockfile, Manifest, PackageId};
use std::path::Path;

/// What re-locking did.
#[derive(Debug)]
pub struct LockOutcome {
    pub lock: Lockfile,
    pub install: InstallReport,
    /// How the project's imports were moved to changed direct dependencies.
    pub retarget: project::Retarget,
    /// What [`project::setup`] changed (`add`, `remove` and `update` only).
    pub setup: project::Setup,
}

/// Re-lock `manifest` (reusing everything already in `spm.lock`; with `update`, re-resolving the
/// direct dependencies' requests), write `spm.lock`, install `lib/`, and point the project's
/// imports at the new versions of changed direct dependencies.
pub fn lock(store: &Store, root: &Path, manifest: &Manifest, update: bool) -> Result<LockOutcome> {
    lock_with(store, root, manifest, update, false)
}

/// [`lock`], optionally accepting every direct dependency's unreleased commit (`spm migrate`).
pub(crate) fn lock_with(store: &Store, root: &Path, manifest: &Manifest, update: bool, accept_unreleased_direct: bool) -> Result<LockOutcome> {
    let previous = Lockfile::load(root)?;
    let mut resolver = spm_resolve::Resolver::new(store);
    resolver.accept_unreleased_direct = accept_unreleased_direct;
    let lock = resolver.lock(manifest, previous.as_ref(), update)?;
    lock.save(root)?;
    let install = spm_install::install(store, root, &lock)?;
    let mut retarget = project::Retarget::default();
    if let Some(prev) = &previous {
        let changes: Vec<(PackageId, Option<PackageId>)> = prev
            .direct
            .iter()
            .filter_map(|(k, d)| match lock.direct.get(k) {
                Some(n) if n.package == d.package => None,
                Some(n) => Some((d.package.clone(), Some(n.package.clone()))),
                None => Some((d.package.clone(), None)),
            })
            .collect();
        if !changes.is_empty() {
            retarget = project::retarget(root, &changes)?;
        }
    }
    Ok(LockOutcome { lock, install, retarget, setup: project::Setup::default() })
}

/// Add a direct dependency under `key`.
pub fn add(store: &Store, root: &Path, key: &str, spec: DepSpec) -> Result<LockOutcome> {
    let mut manifest = Manifest::load_or_default(root)?;
    if manifest.dependencies.contains_key(key) {
        bail!("`{key}` is already a dependency; remove it first or pass --name");
    }
    spec.validate(key)?;
    manifest.dependencies.insert(key.to_string(), spec);
    let mut outcome = lock(store, root, &manifest, false)?;
    manifest.save(root)?;
    outcome.setup = project::setup(root)?;
    Ok(outcome)
}

/// Remove the direct dependency `key`.
pub fn remove(store: &Store, root: &Path, key: &str) -> Result<LockOutcome> {
    let mut manifest = Manifest::load(root)?;
    if manifest.dependencies.remove(key).is_none() {
        bail!("`{key}` is not a dependency");
    }
    let mut outcome = lock(store, root, &manifest, false)?;
    manifest.save(root)?;
    outcome.setup = project::setup(root)?;
    Ok(outcome)
}

/// Re-resolve every direct dependency from its request.
pub fn update(store: &Store, root: &Path) -> Result<LockOutcome> {
    let manifest = Manifest::load(root)?;
    let mut outcome = lock(store, root, &manifest, true)?;
    outcome.setup = project::setup(root)?;
    Ok(outcome)
}

/// Make `lib/` match `spm.lock`, and the project's settings fit spm ([`project::setup`]).
pub fn install(store: &Store, root: &Path) -> Result<(Lockfile, InstallReport, project::Setup)> {
    let lock = Lockfile::load(root)?.context("no spm.lock; run `spm add` or `spm migrate` first")?;
    let report = spm_install::install(store, root, &lock)?;
    let setup = project::setup(root)?;
    Ok((lock, report, setup))
}
