//! The spm store (`$SPM_HOME`, default `~/.spm`):
//!
//! - `git/`: bare repositories (see [`crate::git`]);
//! - `pristine/<package dir>/`: unmodified upstream trees, verified by tree hash;
//! - `meta/<package dir>.json`: cached facts about a package (its submodule mounts);
//! - `meta/<kind>/<package dir>.json`: other per-package caches (see [`Store::read_meta`]), e.g.
//!   the resolver's per-file resolutions;
//! - `views/<package dir>/`: a package as its own authors build it: the pristine tree with every
//!   submodule mounted at its pinned commit, recursively. Used only to run forge's resolution on
//!   the package; files are hard links into `pristine/`, never modified.

use spm_source::git::{Reachability, RemoteRefs, Repo};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use spm_core::PackageId;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Store {
    pub root: PathBuf,
    /// Exclusive lock on the store, held for the life of this `Store` (see [`Store::open`]).
    _lock: std::fs::File,
    /// Local checkouts of GitHub commits (e.g. a migrating project's submodules), by commit.
    local: Mutex<BTreeMap<String, LocalSource>>,
}

/// A local git checkout that holds a commit.
#[derive(Clone, Debug)]
pub struct LocalSource {
    pub dir: PathBuf,
    /// The checkout is at the commit, clean (nothing modified, untracked or ignored), and so are
    /// all its submodules, recursively: it can serve as the package's view in place.
    pub view_ok: bool,
}

/// A submodule of a package, as a package id mounted at a path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Mount {
    pub path: String,
    pub id: PackageId,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Meta {
    mounts: Vec<Mount>,
    /// Submodules that could not be mounted (non-GitHub URL, missing .gitmodules entry).
    skipped: Vec<String>,
}

impl Store {
    pub fn open() -> Result<Self> {
        let root = match std::env::var_os("SPM_HOME") {
            Some(p) => PathBuf::from(p),
            None => {
                let home = spm_source::user_home();
                anyhow::ensure!(!home.is_empty(), "HOME not set");
                PathBuf::from(home).join(".spm")
            }
        };
        std::fs::create_dir_all(&root)?;
        let lock = Self::lock(&root)?;
        Ok(Self { root, _lock: lock, local: Mutex::new(BTreeMap::new()) })
    }

    /// One process at a time uses a store: the store is written in place (pristine trees, views,
    /// caches), and a concurrent `spm` could delete or rename what another is reading. A second
    /// process waits for the first to finish. Open one `Store` per process: a second `open` in the
    /// same process would wait forever.
    fn lock(root: &Path) -> Result<std::fs::File> {
        let path = root.join(".lock");
        let file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                tracing::warn!("waiting for another spm process to finish with the store at {}", root.display());
                file.lock().with_context(|| format!("locking {}", path.display()))?;
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e).with_context(|| format!("locking {}", path.display())),
        }
        Ok(file)
    }

    pub fn repo(&self, org: &str, repo: &str) -> Result<Repo> {
        Repo::open(&self.root.join("git"), org, repo)
    }

    /// Resolve a GitHub ref to a commit. `tag`/`release` -> tag commit, `commit` -> itself,
    /// none -> tip of the default branch.
    pub fn resolve_github_ref(&self, org: &str, repo: &str, tag: Option<&str>, commit: Option<&str>) -> Result<(String, RemoteRefs)> {
        let r = self.repo(org, repo)?;
        let refs = r.remote_refs()?;
        let sha = if let Some(t) = tag {
            refs.tags.get(t).cloned().with_context(|| format!("{org}/{repo} has no tag `{t}`"))?
        } else if let Some(c) = commit {
            c.to_lowercase()
        } else {
            refs.head.clone()
        };
        Ok((sha, refs))
    }

    /// How a commit stands against the commit rule (DESIGN.md 3.2). Errors are failures to find
    /// out (network, git); whether an unreleased commit is acceptable is the caller's decision.
    pub fn reachability(&self, id: &PackageId) -> Result<Reachability> {
        let PackageId::Github { org, repo, commit } = id else { return Ok(Reachability::Tag("npm".into())) };
        let r = self.repo(org, repo)?;
        let refs = r.remote_refs()?;
        r.reachability(commit, &refs)
    }

    /// Register a local checkout of a GitHub commit. Its objects supply the pristine tree and the
    /// submodule list without network access; if `view_ok`, it is also used as the view in place.
    pub fn add_local(&self, commit: &str, source: LocalSource) {
        self.local.lock().unwrap().entry(commit.to_string()).or_insert(source);
    }

    fn local_for(&self, id: &PackageId) -> Option<LocalSource> {
        let PackageId::Github { commit, .. } = id else { return None };
        self.local.lock().unwrap().get(commit).cloned()
    }

    /// Read a per-package cache entry (`meta/<kind>/<package dir>.json`); `None` if absent or
    /// unreadable (caches are always safe to drop).
    pub fn read_meta<T: serde::de::DeserializeOwned>(&self, kind: &str, id: &PackageId) -> Option<T> {
        let s = std::fs::read_to_string(self.meta_path(kind, id)).ok()?;
        serde_json::from_str(&s).ok()
    }

    /// Write a per-package cache entry (`meta/<kind>/<package dir>.json`).
    pub fn write_meta<T: Serialize>(&self, kind: &str, id: &PackageId, value: &T) -> Result<()> {
        let path = self.meta_path(kind, id);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, serde_json::to_string(value)?)?;
        Ok(())
    }

    fn meta_path(&self, kind: &str, id: &PackageId) -> PathBuf {
        self.root.join("meta").join(kind).join(format!("{}.json", id.dir()))
    }

    /// Where a package's rewritten (installed) tree is cached, keyed by its tree hash. Content
    /// addressed: one directory per distinct installed tree, never modified once written.
    pub fn installed_dir(&self, tree_hash: &str) -> PathBuf {
        self.root.join("installed").join(tree_hash)
    }

    pub fn pristine_dir(&self, id: &PackageId) -> PathBuf {
        self.root.join("pristine").join(id.dir())
    }

    /// The pristine tree, fetching it if needed. Returns (path, npm integrity if npm).
    pub fn pristine(&self, id: &PackageId) -> Result<(PathBuf, Option<String>)> {
        let dir = self.pristine_dir(id);
        let integrity_file = self.root.join("meta").join(format!("{}.integrity", id.dir()));
        if dir.exists() {
            let integrity = std::fs::read_to_string(&integrity_file).ok();
            return Ok((dir, integrity));
        }
        let tmp = tmp_sibling(&dir);
        let _ = std::fs::remove_dir_all(&tmp);
        let mut integrity = None;
        match id {
            PackageId::Github { org, repo, commit } => match self.local_for(id) {
                Some(l) => spm_source::git::archive_in(&l.dir, commit, &tmp)?,
                None => self.repo(org, repo)?.extract(commit, &tmp)?,
            },
            PackageId::Npm { name, version } => {
                let p = spm_source::npm::Packument::fetch(name)?;
                let (url, integ) = p.dist(version)?;
                spm_source::npm::fetch_tarball(&url, &integ, &tmp)?;
                std::fs::create_dir_all(integrity_file.parent().unwrap())?;
                std::fs::write(&integrity_file, &integ)?;
                integrity = Some(integ);
            }
        }
        // Symlinks are not installed (DESIGN.md non-goals). One that could hide Solidity code (a
        // `.sol` file or a directory) would leave the package incomplete, so it is an error; other
        // symlinked files are listed in the lockfile (see `symlinks`).
        if let Some(link) = symlinks(&tmp).into_iter().find(|l| l.ends_with(".sol") || tmp.join(l).is_dir()) {
            let _ = std::fs::remove_dir_all(&tmp);
            bail!("{id}: `{link}` is a symlink to Solidity code or a directory; packages containing such symlinks are not supported");
        }
        std::fs::create_dir_all(dir.parent().unwrap())?;
        std::fs::rename(&tmp, &dir)?;
        Ok((dir, integrity))
    }

    /// Submodules of a GitHub package as package ids (canonical names), cached.
    pub fn mounts(&self, id: &PackageId) -> Result<Vec<Mount>> {
        let PackageId::Github { org, repo, commit } = id else { return Ok(vec![]) };
        let meta_file = self.root.join("meta").join(format!("{}.json", id.dir()));
        if let Ok(s) = std::fs::read_to_string(&meta_file) {
            return Ok(serde_json::from_str::<Meta>(&s)?.mounts);
        }
        let mut meta = Meta::default();
        let links = match self.local_for(id) {
            Some(l) => spm_source::git::gitlinks_in(&l.dir, commit)?,
            None => self.repo(org, repo)?.gitlinks(commit)?,
        };
        for l in links {
            let Some(url) = &l.url else {
                meta.skipped.push(format!("{} (no .gitmodules entry)", l.path));
                continue;
            };
            match spm_source::github::parse_url(url, Some((org, repo))) {
                Ok((o, r)) => {
                    meta.mounts.push(Mount { path: l.path.clone(), id: PackageId::github(&o, &r, &l.commit)? });
                }
                Err(e) => meta.skipped.push(format!("{}: {e}", l.path)),
            }
        }
        std::fs::create_dir_all(meta_file.parent().unwrap())?;
        std::fs::write(&meta_file, serde_json::to_string_pretty(&meta)?)?;
        Ok(meta.mounts)
    }

    /// The package with all its submodules mounted, recursively (see module docs).
    pub fn view(&self, id: &PackageId) -> Result<PathBuf> {
        if let Some(l) = self.local_for(id).filter(|l| l.view_ok) {
            return Ok(l.dir);
        }
        let dir = self.root.join("views").join(id.dir());
        if dir.join(".spm-view-complete").exists() {
            return Ok(dir);
        }
        let (pristine, _) = self.pristine(id)?;
        let tmp = tmp_sibling(&dir);
        let _ = std::fs::remove_dir_all(&tmp);
        link_tree(&pristine, &tmp)?;
        for m in self.mounts(id)? {
            let child = self.view(&m.id).with_context(|| format!("mounting {} at {} in {id}", m.id, m.path))?;
            let at = tmp.join(&m.path);
            let _ = std::fs::remove_dir_all(&at);
            link_tree(&child, &at)?;
            let _ = std::fs::remove_file(at.join(".spm-view-complete"));
        }
        std::fs::write(tmp.join(".spm-view-complete"), "")?;
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.parent().unwrap())?;
        std::fs::rename(&tmp, &dir)?;
        Ok(dir)
    }

    /// Which package owns a path inside `view(root)`: walks mounts from the root package.
    /// Returns (package, path inside that package).
    pub fn owner_in_view(&self, root: &PackageId, rel: &str) -> Result<(PackageId, String)> {
        let mut pkg = root.clone();
        let mut rest = rel.to_string();
        'outer: loop {
            for m in self.mounts(&pkg)? {
                if let Some(r) = rest.strip_prefix(&format!("{}/", m.path)) {
                    rest = r.to_string();
                    pkg = m.id;
                    continue 'outer;
                }
            }
            return Ok((pkg, rest));
        }
    }
}

/// Every symlink under `dir`, as sorted relative paths. Symlinks are never installed.
pub fn symlinks(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = walkdir::WalkDir::new(dir)
        .into_iter()
        .flatten()
        .filter(|e| e.path_is_symlink())
        .map(|e| e.path().strip_prefix(dir).unwrap_or(e.path()).display().to_string())
        .collect();
    v.sort();
    v
}

fn tmp_sibling(dir: &Path) -> PathBuf {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dir.with_file_name(format!(".{name}.tmp-{}", std::process::id()))
}

/// Recreate `src` at `dst` with hard links (copies where linking fails).
pub fn link_tree(src: &Path, dst: &Path) -> Result<()> {
    for e in walkdir::WalkDir::new(src) {
        let e = e?;
        let rel = e.path().strip_prefix(src)?;
        let out = dst.join(rel);
        if e.file_type().is_dir() {
            std::fs::create_dir_all(&out)?;
        } else if e.file_type().is_file() {
            if std::fs::hard_link(e.path(), &out).is_err() {
                std::fs::copy(e.path(), &out)?;
            }
        }
    }
    Ok(())
}

/// Copy `src` to `dst` as independent files (never links: installed files get rewritten).
pub fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    for e in walkdir::WalkDir::new(src) {
        let e = e?;
        let rel = e.path().strip_prefix(src)?;
        let out = dst.join(rel);
        if e.file_type().is_dir() {
            std::fs::create_dir_all(&out)?;
        } else if e.file_type().is_file() {
            std::fs::copy(e.path(), &out)?;
        }
    }
    Ok(())
}
