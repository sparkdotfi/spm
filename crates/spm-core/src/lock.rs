use crate::{PackageId, Target};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const LOCK_FILE: &str = "spm.lock";
pub const LOCK_FORMAT: u32 = 1;

/// `spm.lock`: the fully resolved graph. `spm install` is a pure function of this file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Lockfile {
    pub format: u32,
    /// spm major version: fixes the rewrite algorithm.
    pub spm: u32,
    /// forge release whose resolution logic produced the import tables.
    pub forge_resolver: String,
    /// Direct dependencies: manifest key -> package.
    #[serde(default)]
    pub direct: BTreeMap<String, DirectDep>,
    #[serde(default, rename = "package")]
    pub packages: Vec<LockedPackage>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirectDep {
    pub package: PackageId,
    /// The request this was resolved from, field by field. A changed request re-resolves; how a
    /// request is displayed never matters.
    pub requested: crate::DepSpec,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockedPackage {
    pub id: PackageId,
    /// Tree hash of the pristine upstream tree.
    pub pristine: String,
    /// Tree hash of the installed (rewritten) tree.
    pub installed: String,
    /// npm registry integrity (sha512), for npm packages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
    /// Packages this one imports from.
    #[serde(default)]
    pub deps: Vec<PackageId>,
    /// Imports that could not be resolved. Left untouched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved: Vec<Unresolved>,
    /// Set when the commit is not reachable from a tag or the default branch of its repository and
    /// was accepted anyway: always for dependencies of dependencies, and for direct dependencies whose
    /// request sets `allow_unreleased`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreleased: Option<Unreleased>,
    /// Symlinks in the package (files or folders). Symlinks are never installed; they are listed so
    /// their absence from `lib/` is visible, and an import through one is `unresolved`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symlinks: Vec<String>,
    /// Undeclared npm dependencies resolved the way npm's hoisted node_modules would.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phantom: Vec<Phantom>,
    /// Per file, every import that is rewritten: import string -> target.
    #[serde(default)]
    pub imports: BTreeMap<String, BTreeMap<String, Target>>,
}

impl Lockfile {
    pub fn new() -> Self {
        Self {
            format: LOCK_FORMAT,
            spm: crate::SPM_MAJOR,
            forge_resolver: crate::FORGE_RESOLVER.to_string(),
            direct: BTreeMap::new(),
            packages: vec![],
        }
    }

    pub fn load(root: &Path) -> Result<Option<Self>> {
        let p = root.join(LOCK_FILE);
        if !p.exists() {
            return Ok(None);
        }
        let s = std::fs::read_to_string(&p)?;
        let l: Self = toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))?;
        anyhow::ensure!(l.format == LOCK_FORMAT, "unsupported lockfile format {}", l.format);
        l.validate()?;
        anyhow::ensure!(
            l.spm == crate::SPM_MAJOR,
            "lockfile was written by spm major version {}, this is {}",
            l.spm,
            crate::SPM_MAJOR
        );
        Ok(Some(l))
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        let mut l = self.clone();
        l.packages.sort_by(|a, b| a.id.cmp(&b.id));
        for p in &mut l.packages {
            p.deps.sort();
            p.deps.dedup();
            p.unresolved.sort();
            p.phantom.sort();
        }
        std::fs::write(root.join(LOCK_FILE), toml::to_string_pretty(&l)?)?;
        Ok(())
    }

    /// Invariants a lockfile must hold: no two packages share an installed folder. Two commits of
    /// one repository that share their first 12 characters would (DESIGN.md section 3); that is a
    /// hard error, never a silent overwrite.
    pub fn validate(&self) -> Result<()> {
        let mut by_dir: std::collections::BTreeMap<String, &PackageId> = std::collections::BTreeMap::new();
        for p in &self.packages {
            if let Some(other) = by_dir.insert(p.id.dir(), &p.id)
                && other != &p.id
            {
                anyhow::bail!(
                    "{other} and {} would both install into lib/{}: two commits share their first {} characters",
                    p.id,
                    p.id.dir(),
                    crate::SHORT_SHA
                );
            }
        }
        Ok(())
    }

    pub fn get(&self, id: &PackageId) -> Option<&LockedPackage> {
        self.packages.iter().find(|p| &p.id == id)
    }

    /// Repositories present at more than one version: name -> versions.
    pub fn duplicates(&self) -> BTreeMap<String, Vec<PackageId>> {
        let mut by: BTreeMap<String, Vec<PackageId>> = BTreeMap::new();
        for p in &self.packages {
            by.entry(p.id.name()).or_default().push(p.id.clone());
        }
        by.retain(|_, v| v.len() > 1);
        by
    }

    /// Packages that depend on `id`.
    pub fn dependents(&self, id: &PackageId) -> Vec<PackageId> {
        self.packages.iter().filter(|p| p.deps.contains(id)).map(|p| p.id.clone()).collect()
    }
}

impl Default for Lockfile {
    fn default() -> Self {
        Self::new()
    }
}

// Structured lockfile entries: facts only, never formatted messages, so rewording spm's output
// never changes a lockfile.

/// An import that could not be resolved; the file is installed with it untouched.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unresolved {
    pub file: String,
    /// Empty when the whole file could not be scanned (see `reason`).
    pub import: String,
    pub reason: UnresolvedReason,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum UnresolvedReason {
    /// Nothing provides the imported file.
    NotFound,
    /// An import path contains an escape sequence, which spm doesn't decode.
    EscapedPath,
    /// The imported file is a symlink or inside a symlinked folder: symlinks are not installed.
    Symlink,
}

/// An import of an npm package that isn't declared, resolved the way npm's hoisted
/// `node_modules` would provide it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Phantom {
    pub file: String,
    pub import: String,
    /// The package that provides the import.
    pub provider: PackageId,
    /// The declared dependency it was found through.
    pub via: PackageId,
}

/// Why a commit is not "released" (reachable from a tag or the default branch).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Unreleased {
    pub reason: UnreleasedReason,
    /// For `other-branch`: the branch the commit is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum UnreleasedReason {
    /// Only on a branch other than the default one.
    OtherBranch,
    /// On no branch or tag (a deleted branch, or a commit from a fork).
    NoBranchOrTag,
}

impl std::fmt::Display for Unresolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.reason {
            UnresolvedReason::NotFound => write!(f, "{}: \"{}\"", self.file, self.import),
            UnresolvedReason::EscapedPath => write!(f, "{}: an import path contains an escape sequence", self.file),
            UnresolvedReason::Symlink => write!(f, "{}: \"{}\" goes through a symlink, which is not installed", self.file, self.import),
        }
    }
}

impl std::fmt::Display for Unreleased {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.reason, &self.branch) {
            (UnreleasedReason::OtherBranch, Some(b)) => write!(f, "only on branch `{b}`"),
            (UnreleasedReason::OtherBranch, None) => write!(f, "only on a non-default branch"),
            (UnreleasedReason::NoBranchOrTag, _) => write!(f, "not on any branch or tag"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(id: PackageId) -> LockedPackage {
        LockedPackage {
            id,
            pristine: String::new(),
            installed: String::new(),
            integrity: None,
            deps: vec![],
            unresolved: vec![],
            unreleased: None,
            symlinks: vec![],
            phantom: vec![],
            imports: BTreeMap::new(),
        }
    }

    #[test]
    fn two_commits_sharing_a_folder_are_rejected() {
        let a = PackageId::github("acme", "lib", "aaaaaaaaaaaa1111111111111111111111111111").unwrap();
        let b = PackageId::github("acme", "lib", "aaaaaaaaaaaa2222222222222222222222222222").unwrap();
        let c = PackageId::github("acme", "lib", "bbbbbbbbbbbb2222222222222222222222222222").unwrap();
        let mut lock = Lockfile::new();
        lock.packages = vec![pkg(a.clone()), pkg(c)];
        lock.validate().unwrap();
        lock.packages.push(pkg(b));
        let err = lock.validate().unwrap_err().to_string();
        assert!(err.contains("would both install into lib/github/acme/lib/aaaaaaaaaaaa"), "{err}");
    }
}
