//! `migrate`: turn a git-submodule + remappings project into an spm project.
//!
//! 1. The project's submodules (pinned commits) become direct dependencies in `spm.toml`.
//! 2. Every submodule checkout, at any depth, is registered as a local source (no downloads; a
//!    clean checkout is used in place to resolve the package).
//! 3. Every import in the project's source folders is resolved with forge's own logic in the
//!    current checkout. Imports that reach into nested submodules make those packages direct
//!    dependencies too.
//! 4. `spm.lock` is written and `lib/` installed.
//! 5. Each project import that must change is recorded in `spm-migrate.json`.
//!
//! Then, unless `keep_existing`, the migration is finished automatically ([`Finish`]): imports
//! are rewritten, the submodules removed, `remappings` / `include_paths` dropped from
//! `foundry.toml` and `auto_detect_remappings = false` set, `remappings.txt` deleted, spm's folders
//! added to `.gitignore`, and `check` run. Because that edits the project, it requires the tracked
//! files to be committed first, so git can always undo it. Nothing is committed.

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
    /// The automatic finish; `None` with `keep_existing`.
    pub finish: Option<Finish>,
}

/// What finishing the migration changed in the project.
#[derive(Debug, Default)]
pub struct Finish {
    pub removed_submodules: Vec<String>,
    /// Changes made to `foundry.toml`, in words.
    pub foundry_toml: Vec<String>,
    pub removed_remappings_txt: bool,
    /// Lines added to `.gitignore`.
    pub gitignore: Vec<String>,
    /// `spm check` on the finished project.
    pub check: crate::CheckReport,
}

/// Migrate the project at `root`. With `keep_existing`, the project's own files are left as they
/// are: only `spm.toml`, `spm.lock`, `lib/github`, `lib/npm` and `spm-migrate.json` are written.
pub fn migrate(store: &Store, root: &Path, keep_existing: bool) -> Result<MigrateReport> {
    if !keep_existing {
        ensure_committed(root)?;
    }
    let mounts = top_level_submodules(root)?;
    for m in &mounts {
        anyhow::ensure!(
            !matches!(m.path.as_str(), "lib/github" | "lib/npm"),
            "submodule {} is where spm installs packages; move it before migrating",
            m.path
        );
    }
    let (local_sources, resolved_in_place) = register_local(store, root);
    let files = project::source_files(root)?;
    let plan = plan(store, root, &mounts, &files)?;
    let manifest = manifest_for(root, &plan.needed)?;
    let outcome = crate::lock(store, root, &manifest, false)?;
    manifest.save(root)?;
    let applied = record_and_apply(root, &files, &plan.edits, !keep_existing)?;
    let finish = if keep_existing { None } else { Some(finish(store, root, &mounts)?) };
    Ok(MigrateReport {
        local_sources,
        resolved_in_place,
        direct_dependencies: manifest.dependencies.len(),
        outcome,
        promoted: plan.needed.keys().filter(|id| !mounts.iter().any(|m| &m.id == *id)).cloned().collect(),
        unresolved: plan.unresolved,
        edits: plan.edits,
        applied,
        finish,
    })
}

/// The full migration edits the project, so its tracked files must be committed: then git can
/// always undo it. Untracked files and dirty submodule contents don't count.
fn ensure_committed(root: &Path) -> Result<()> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain", "--untracked-files=no", "--ignore-submodules=dirty"])
        .output()
        .context("running git status")?;
    anyhow::ensure!(out.status.success(), "{} is not a git repository", root.display());
    let changed = String::from_utf8_lossy(&out.stdout);
    anyhow::ensure!(
        changed.trim().is_empty(),
        "the project has uncommitted changes; commit or stash them first (migrating edits the project, and git is how you undo it), or pass --keep-existing:\n{}",
        changed.trim_end()
    );
    Ok(())
}

/// Step 6: finish the migration (see the module docs).
fn finish(store: &Store, root: &Path, mounts: &[Mount]) -> Result<Finish> {
    let mut f = Finish::default();
    // Submodules: deinit, remove from the index, .gitmodules and the working tree, and drop their
    // git directories.
    let git_dir = git(root, &["rev-parse", "--absolute-git-dir"])?;
    let names = git(root, &["config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"]).unwrap_or_default();
    for m in mounts {
        git(root, &["submodule", "deinit", "-q", "-f", "--", &m.path])?;
        git(root, &["rm", "-q", "-f", "--", &m.path])?;
        let name = names
            .lines()
            .find_map(|l| l.strip_suffix(&format!(" {}", m.path)).and_then(|k| k.strip_prefix("submodule.")).and_then(|k| k.strip_suffix(".path")))
            .unwrap_or(&m.path);
        let _ = std::fs::remove_dir_all(Path::new(&git_dir).join("modules").join(name));
        f.removed_submodules.push(m.path.clone());
    }
    let gm = root.join(".gitmodules");
    if gm.is_file() && std::fs::read_to_string(&gm)?.trim().is_empty() {
        git(root, &["rm", "-q", "-f", "--", ".gitmodules"])?;
    }
    // foundry.toml and remappings.txt.
    f.foundry_toml = edit_foundry_toml(root)?;
    let rt = root.join("remappings.txt");
    if rt.is_file() {
        if git(root, &["rm", "-q", "-f", "--", "remappings.txt"]).is_err() {
            std::fs::remove_file(&rt)?;
        }
        f.removed_remappings_txt = true;
    }
    // .gitignore: spm's generated folders (not all of lib/: projects may commit files there).
    let gi = root.join(".gitignore");
    let existing = std::fs::read_to_string(&gi).unwrap_or_default();
    let have: Vec<&str> = existing.lines().map(str::trim).collect();
    let missing: Vec<&str> = ["lib/github/", "lib/npm/", "lib/.spm-state.json"].into_iter().filter(|l| !have.contains(l)).collect();
    if !missing.is_empty() {
        let mut s = existing.clone();
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        s.push_str("\n# spm: generated from spm.lock by `spm install`\n");
        for l in &missing {
            s.push_str(l);
            s.push('\n');
        }
        std::fs::write(&gi, s)?;
        f.gitignore = missing.iter().map(|s| s.to_string()).collect();
    }
    f.check = crate::check(store, root, false)?;
    Ok(f)
}

/// Remove `remappings` and `include_paths` from every profile and set
/// `auto_detect_remappings = false`, keeping the rest of the file (comments, order) as it is.
fn edit_foundry_toml(root: &Path) -> Result<Vec<String>> {
    let path = root.join("foundry.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("parsing {}", path.display()))?;
    let mut changes = Vec::new();
    if let Some(profiles) = doc.get_mut("profile").and_then(|p| p.as_table_like_mut()) {
        for (name, prof) in profiles.iter_mut() {
            let Some(t) = prof.as_table_like_mut() else { continue };
            for key in ["remappings", "include_paths"] {
                if t.remove(key).is_some() {
                    changes.push(format!("removed `{key}` from [profile.{}]", name.get()));
                }
            }
        }
    }
    let profiles = doc.entry("profile").or_insert_with(|| {
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        toml_edit::Item::Table(t)
    });
    let default = profiles
        .as_table_like_mut()
        .context("foundry.toml: `profile` is not a table")?
        .entry("default")
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    let table = default.as_table_like_mut().context("foundry.toml: `profile.default` is not a table")?;
    if table.get("auto_detect_remappings").and_then(|v| v.as_bool()) != Some(false) {
        let mut v = toml_edit::Value::from(false);
        v.decor_mut().set_suffix("  # spm: imports are relative; no remappings");
        table.insert("auto_detect_remappings", toml_edit::Item::Value(v));
        changes.push("set `auto_detect_remappings = false` in [profile.default]".into());
    }
    if !changes.is_empty() {
        std::fs::write(&path, doc.to_string())?;
    }
    Ok(changes)
}

/// Run git in `dir`; stdout on success.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output()?;
    anyhow::ensure!(out.status.success(), "git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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
