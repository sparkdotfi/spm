//! Git access through the user's own `git` binary and configuration.
//!
//! Two bare repositories per GitHub repository live in the store:
//! - `<repo>.git`: shallow fetches of exact commits, for their file contents;
//! - `<repo>.history.git`: commit history without trees or blobs (`--filter=tree:0`), to check
//!   that a commit is reachable from a tag or the default branch.

use crate::run;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Repo {
    pub org: String,
    pub repo: String,
    content: PathBuf,
    history: PathBuf,
}

/// A submodule pinned inside a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gitlink {
    pub path: String,
    pub commit: String,
    /// URL from `.gitmodules`, if the gitlink has an entry there.
    pub url: Option<String>,
}

/// How a commit is reachable from the repository's refs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reachability {
    DefaultBranch(String),
    Tag(String),
    /// Only on another branch: allowed by git, rejected by spm.
    OtherBranch(String),
    /// Not reachable from any branch or tag (fork network or deleted branch).
    Unreachable,
}

fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).env("GIT_TERMINAL_PROMPT", "0").env("GIT_LFS_SKIP_SMUDGE", "1");
    c
}

fn init_bare(dir: &Path, url: &str) -> Result<()> {
    // Idempotent: two threads may initialise the same repository (two commits of one repo).
    if !dir.join("HEAD").exists() {
        std::fs::create_dir_all(dir)?;
        let _ = run(Command::new("git").args(["init", "-q", "--bare"]).arg(dir));
    }
    if git(dir).args(["remote", "get-url", "origin"]).output().map(|o| !o.status.success()).unwrap_or(true) {
        let added = run(git(dir).args(["remote", "add", "origin", url]));
        if added.is_err() && git(dir).args(["remote", "get-url", "origin"]).output().map(|o| !o.status.success()).unwrap_or(true) {
            added?;
        }
    }
    Ok(())
}

impl Repo {
    pub fn open(store_git: &Path, org: &str, repo: &str) -> Result<Self> {
        let base = store_git.join(org);
        let content = base.join(format!("{repo}.git"));
        let history = base.join(format!("{repo}.history.git"));
        let url = crate::github::fetch_url(org, repo);
        init_bare(&content, &url)?;
        Ok(Self { org: org.into(), repo: repo.into(), content, history })
    }

    fn url(&self) -> String {
        crate::github::fetch_url(&self.org, &self.repo)
    }

    /// `ls-remote`: (HEAD's branch, HEAD sha, tags peeled to commits).
    pub fn remote_refs(&self) -> Result<RemoteRefs> {
        let out = run(git(&self.content).args(["ls-remote", "--symref", "origin"]))
            .with_context(|| format!("listing refs of {}/{}", self.org, self.repo))?;
        let mut r = RemoteRefs::default();
        for line in String::from_utf8_lossy(&out).lines() {
            if let Some(rest) = line.strip_prefix("ref: refs/heads/") {
                r.default_branch = rest.split('\t').next().unwrap_or_default().to_string();
                continue;
            }
            let Some((sha, name)) = line.split_once('\t') else { continue };
            if name == "HEAD" {
                r.head = sha.to_string();
            } else if let Some(t) = name.strip_prefix("refs/tags/") {
                match t.strip_suffix("^{}") {
                    Some(peeled) => {
                        r.tags.insert(peeled.to_string(), sha.to_string());
                    }
                    None => {
                        r.tags.entry(t.to_string()).or_insert_with(|| sha.to_string());
                    }
                }
            }
        }
        if r.head.is_empty() {
            bail!("{}/{} has no HEAD", self.org, self.repo);
        }
        Ok(r)
    }

    pub fn has_commit(&self, sha: &str) -> bool {
        git(&self.content).args(["cat-file", "-e", &format!("{sha}^{{commit}}")]).output().map(|o| o.status.success()).unwrap_or(false)
    }

    /// Make the commit's full tree available locally.
    pub fn fetch_commit(&self, sha: &str) -> Result<()> {
        if !self.has_commit(sha) {
            run(git(&self.content).args(["fetch", "-q", "--depth", "1", "origin", sha]))
                .with_context(|| format!("fetching {}/{}@{sha}", self.org, self.repo))?;
        }
        Ok(())
    }

    /// Write the commit's tree (without submodules) into `dest`.
    pub fn extract(&self, sha: &str, dest: &Path) -> Result<()> {
        self.fetch_commit(sha)?;
        archive_in(&self.content, sha, dest)
    }

    /// Submodules pinned in the commit, with their `.gitmodules` URLs.
    pub fn gitlinks(&self, sha: &str) -> Result<Vec<Gitlink>> {
        self.fetch_commit(sha)?;
        gitlinks_in(&self.content, sha)
    }

    /// Is `sha` reachable from the default branch or a tag?
    pub fn reachability(&self, sha: &str, refs: &RemoteRefs) -> Result<Reachability> {
        init_bare(&self.history, &self.url())?;
        let h = &self.history;
        if !git(h).args(["cat-file", "-e", &format!("{sha}^{{commit}}")]).output()?.status.success() {
            run(git(h).args([
                "fetch",
                "-q",
                "--filter=tree:0",
                "--tags",
                "origin",
                "+refs/heads/*:refs/remotes/origin/*",
            ]))
            .with_context(|| format!("fetching history of {}/{}", self.org, self.repo))?;
        }
        if !git(h).args(["cat-file", "-e", &format!("{sha}^{{commit}}")]).output()?.status.success() {
            return Ok(Reachability::Unreachable);
        }
        let def = format!("refs/remotes/origin/{}", refs.default_branch);
        if git(h).args(["merge-base", "--is-ancestor", sha, &def]).output()?.status.success() {
            return Ok(Reachability::DefaultBranch(refs.default_branch.clone()));
        }
        let tags = run(git(h).args(["tag", "--contains", sha]))?;
        if let Some(t) = String::from_utf8_lossy(&tags).lines().next() {
            return Ok(Reachability::Tag(t.to_string()));
        }
        let brs = run(git(h).args(["branch", "-r", "--contains", sha]))?;
        if let Some(b) = String::from_utf8_lossy(&brs).lines().next() {
            return Ok(Reachability::OtherBranch(b.trim().trim_start_matches("origin/").to_string()));
        }
        Ok(Reachability::Unreachable)
    }
}

/// `git archive` of `sha` from any repository (bare store repo or a local checkout) into `dest`.
/// Reads git objects only, so a dirty working tree doesn't matter.
pub fn archive_in(repo_dir: &Path, sha: &str, dest: &Path) -> Result<()> {
    let tar = run(git(repo_dir).args(["archive", "--format=tar", sha]))?;
    std::fs::create_dir_all(dest)?;
    tar::Archive::new(&tar[..]).unpack(dest).with_context(|| format!("unpacking into {}", dest.display()))?;
    Ok(())
}

/// Submodules pinned in commit `sha` of any repository, with their `.gitmodules` URLs.
pub fn gitlinks_in(repo_dir: &Path, sha: &str) -> Result<Vec<Gitlink>> {
    let tree = run(git(repo_dir).args(["ls-tree", "-r", "-z", sha]))?;
    let links = parse_gitlinks(&tree);
    if links.is_empty() {
        return Ok(links);
    }
    let cfg = git(repo_dir).args(["config", "--blob", &format!("{sha}:.gitmodules"), "--list"]).output()?;
    Ok(with_urls(links, &String::from_utf8_lossy(&cfg.stdout)))
}

/// Submodules pinned in the index of the working tree at `dir` (the commits a checkout pins),
/// with URLs from the working tree's `.gitmodules`.
pub fn worktree_submodules(dir: &Path) -> Result<Vec<Gitlink>> {
    let index = run(git(dir).args(["ls-files", "-s", "-z"]))?;
    let links = parse_gitlinks(&index);
    if links.is_empty() {
        return Ok(links);
    }
    let cfg = git(dir).args(["config", "-f", ".gitmodules", "--list"]).output()?;
    Ok(with_urls(links, &String::from_utf8_lossy(&cfg.stdout)))
}

/// Gitlink entries (mode 160000) from NUL-separated `ls-tree -z` (`160000 commit <sha>\t<path>`)
/// or `ls-files -s -z` (`160000 <sha> <stage>\t<path>`) output.
fn parse_gitlinks(out: &[u8]) -> Vec<Gitlink> {
    let mut links = Vec::new();
    for entry in out.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let e = String::from_utf8_lossy(entry);
        let Some((meta, path)) = e.split_once('\t') else { continue };
        let fields: Vec<&str> = meta.split(' ').collect();
        if fields.first() != Some(&"160000") {
            continue;
        }
        let Some(commit) = fields.iter().find(|f| f.len() == 40 && f.bytes().all(|b| b.is_ascii_hexdigit())) else { continue };
        links.push(Gitlink { path: path.to_string(), commit: commit.to_string(), url: None });
    }
    links
}

/// Attach URLs from `git config --list` output of a `.gitmodules` file.
fn with_urls(mut links: Vec<Gitlink>, gitmodules: &str) -> Vec<Gitlink> {
    let mut by_name: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    for line in gitmodules.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let Some(k) = k.strip_prefix("submodule.") else { continue };
        if let Some(name) = k.strip_suffix(".path") {
            by_name.entry(name.to_string()).or_default().0 = Some(v.to_string());
        } else if let Some(name) = k.strip_suffix(".url") {
            by_name.entry(name.to_string()).or_default().1 = Some(v.to_string());
        }
    }
    for l in &mut links {
        l.url = by_name.values().find(|(p, _)| p.as_deref() == Some(&l.path)).and_then(|(_, u)| u.clone());
    }
    links
}

/// Whether the repository at `dir` has commit `sha`'s objects.
pub fn has_commit_at(dir: &Path, sha: &str) -> bool {
    git(dir).args(["cat-file", "-e", &format!("{sha}^{{commit}}")]).output().map(|o| o.status.success()).unwrap_or(false)
}

/// A local checkout at exactly `sha` with nothing modified, untracked or ignored (ignored files
/// such as `out/` or `node_modules/` would change what forge auto-detects).
pub fn is_pristine_checkout(dir: &Path, sha: &str) -> bool {
    let head = git(dir).args(["rev-parse", "HEAD"]).output().ok().filter(|o| o.status.success());
    if head.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()) != Some(sha.to_string()) {
        return false;
    }
    git(dir)
        .args(["status", "--porcelain", "--ignored", "--untracked-files=all", "--ignore-submodules=dirty"])
        .output()
        .map(|o| o.status.success() && o.stdout.is_empty())
        .unwrap_or(false)
}

impl Reachability {
    /// On the default branch or a tag.
    pub fn released(&self) -> bool {
        matches!(self, Self::DefaultBranch(_) | Self::Tag(_))
    }

    /// Why `id`'s commit fails the commit rule, for messages.
    pub fn explain(&self, id: &spm_core::PackageId) -> String {
        match self {
            Self::OtherBranch(b) => {
                format!("{id}: commit is only on branch `{b}`, not on the default branch or a tag; pin a released commit")
            }
            Self::Unreachable => format!("{id}: commit is not on any branch or tag (a deleted branch, or a commit from a fork)"),
            Self::DefaultBranch(_) | Self::Tag(_) => format!("{id}: released"),
        }
    }

    /// The lockfile record for an unreleased commit.
    pub fn unreleased(&self) -> Option<spm_core::Unreleased> {
        use spm_core::{Unreleased, UnreleasedReason};
        match self {
            Self::OtherBranch(b) => Some(Unreleased { reason: UnreleasedReason::OtherBranch, branch: Some(b.clone()) }),
            Self::Unreachable => Some(Unreleased { reason: UnreleasedReason::NoBranchOrTag, branch: None }),
            Self::DefaultBranch(_) | Self::Tag(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn gitlinks_from_ls_tree_and_ls_files() {
        let tree = format!("100644 blob {B}\tREADME.md\0160000 commit {A}\tlib/forge-std\0");
        let index = format!("100644 {B} 0\tREADME.md\0160000 {A} 0\tlib/forge-std\0");
        for out in [tree, index] {
            let links = parse_gitlinks(out.as_bytes());
            assert_eq!(links, vec![Gitlink { path: "lib/forge-std".into(), commit: A.into(), url: None }]);
        }
        let cfg = "submodule.forge-std.path=lib/forge-std\nsubmodule.forge-std.url=https://github.com/foundry-rs/forge-std\n";
        let links = with_urls(parse_gitlinks(format!("160000 commit {A}\tlib/forge-std\0").as_bytes()), cfg);
        assert_eq!(links[0].url.as_deref(), Some("https://github.com/foundry-rs/forge-std"));
    }
}

#[derive(Clone, Debug, Default)]
pub struct RemoteRefs {
    pub default_branch: String,
    pub head: String,
    /// tag name -> commit (peeled).
    pub tags: BTreeMap<String, String>,
}
