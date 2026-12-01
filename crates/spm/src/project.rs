//! The project's own code: which folders forge builds, where each import points, rewriting imports.
//! `check`, `migrate` and `update` all go through here, so they agree on what "the project's
//! imports" are.

use anyhow::Result;
use spm_core::{LIB_DIR, PackageId};
use spm_rewrite::ImportPath;
use std::collections::BTreeMap;
use std::path::Path;

/// Folders forge builds: `src`, `test` and `script`, as `foundry.toml`'s default profile sets them.
/// Only folders that exist are returned.
pub fn source_dirs(root: &Path) -> Vec<String> {
    let cfg: toml::Table = std::fs::read_to_string(root.join("foundry.toml")).ok().and_then(|s| s.parse().ok()).unwrap_or_default();
    let prof = cfg.get("profile").and_then(|p| p.get("default"));
    let get = |k: &str, d: &str| prof.and_then(|p| p.get(k)).and_then(|v| v.as_str()).unwrap_or(d).trim_end_matches('/').to_string();
    let mut v = vec![get("src", "src"), get("test", "test"), get("script", "script")];
    v.sort();
    v.dedup();
    v.retain(|d| root.join(d).is_dir());
    v
}

/// One Solidity file of the project.
pub struct SourceFile {
    /// Path relative to the project root, `/`-separated.
    pub path: String,
    pub src: String,
    /// Its imports; `None` if an import path contains an escape sequence (not supported).
    pub imports: Option<Vec<ImportPath>>,
}

/// Every Solidity file in the project's source folders.
pub fn source_files(root: &Path) -> Result<Vec<SourceFile>> {
    let mut out = Vec::new();
    for dir in source_dirs(root) {
        for f in spm_resolve::solidity_files(&root.join(&dir)) {
            let path = format!("{dir}/{f}");
            let src = std::fs::read_to_string(root.join(&path))?;
            let imports = spm_rewrite::find_imports(&src).ok();
            out.push(SourceFile { path, src, imports });
        }
    }
    Ok(out)
}

pub fn is_relative(import: &str) -> bool {
    import.starts_with("./") || import.starts_with("../")
}

/// Where a relative import in `file` points, relative to the project root. `None` for a
/// non-relative import (whose meaning depends on the compiler's base path).
pub fn relative_target(file: &str, import: &str) -> Option<String> {
    is_relative(import).then(|| {
        spm_rewrite::normalize(&Path::new(file).parent().unwrap_or(Path::new("")).join(import)).to_string_lossy().replace('\\', "/")
    })
}

/// Replace imports in `file`: `edits` maps an import string to its new string. Returns how many
/// import statements changed. Every other byte of the file is kept.
pub fn rewrite(root: &Path, file: &SourceFile, edits: &BTreeMap<String, String>) -> Result<usize> {
    let Some(imports) = &file.imports else { return Ok(0) };
    let reps: Vec<(ImportPath, String)> = imports.iter().filter_map(|i| edits.get(&i.path).map(|n| (i.clone(), n.clone()))).collect();
    if !reps.is_empty() {
        std::fs::write(root.join(&file.path), spm_rewrite::apply(&file.src, reps.clone()))?;
    }
    Ok(reps.len())
}

/// Result of [`retarget`].
#[derive(Debug, Default)]
pub struct Retarget {
    pub rewritten: usize,
    pub files: usize,
    /// Imports that could not be moved: the file doesn't exist in the new version, or the
    /// dependency was removed.
    pub broken: Vec<String>,
}

/// For each `(old, new)` direct-dependency change, rewrite project imports that point into
/// `lib/<old>/...` to the same path in `lib/<new>/...`. Files missing in the new version, and
/// imports into a removed dependency (`new` = `None`), are reported, not touched.
pub fn retarget(root: &Path, changes: &[(PackageId, Option<PackageId>)]) -> Result<Retarget> {
    let mut out = Retarget::default();
    for file in source_files(root)? {
        let mut edits = BTreeMap::new();
        for imp in file.imports.iter().flatten() {
            let Some(t) = relative_target(&file.path, &imp.path) else { continue };
            for (old, new) in changes {
                let Some(inner) = t.strip_prefix(&format!("{LIB_DIR}/{}/", old.dir())) else { continue };
                match new {
                    None => out.broken.push(format!("{}: \"{}\" points into removed dependency {old}", file.path, imp.path)),
                    Some(new) => {
                        let nt = format!("{LIB_DIR}/{}/{inner}", new.dir());
                        if root.join(&nt).is_file() {
                            edits.insert(imp.path.clone(), spm_rewrite::relative_import(&file.path, &nt));
                        } else {
                            out.broken.push(format!("{}: \"{}\": `{inner}` does not exist in {new}", file.path, imp.path));
                        }
                    }
                }
            }
        }
        let n = rewrite(root, &file, &edits)?;
        if n > 0 {
            out.rewritten += n;
            out.files += 1;
        }
    }
    Ok(out)
}

/// What spm needs from the project's settings, done by [`setup`].
#[derive(Debug, Default)]
pub struct Setup {
    /// Lines added to `.gitignore`.
    pub gitignore: Vec<String>,
    /// Changes made to `foundry.toml`.
    pub foundry_toml: Vec<String>,
    /// What the project still uses that spm replaces (git submodules, remappings). While any is
    /// left, `foundry.toml` is not touched: turning off remapping auto-detection would break the
    /// imports that still rely on it.
    pub still_uses: Vec<String>,
}

/// spm's generated paths, which `.gitignore` must list (not all of `lib/`: projects may commit files there).
pub const GITIGNORED: [&str; 3] = ["lib/github/", "lib/npm/", "lib/.spm-state.json"];

/// Make the project's settings fit spm, without touching its code: list spm's generated paths in
/// `.gitignore`, and, once nothing relies on remappings any more, set
/// `auto_detect_remappings = false` in `foundry.toml`. Idempotent; `add`, `remove`, `update` and
/// `install` run it, so a new project needs no separate setup step.
pub fn setup(root: &Path) -> Result<Setup> {
    let mut s = Setup { gitignore: ensure_gitignore(root)?, ..Default::default() };
    if std::fs::read_to_string(root.join(".gitmodules")).is_ok_and(|t| !t.trim().is_empty()) {
        s.still_uses.push("git submodules (.gitmodules)".into());
    }
    if root.join("remappings.txt").is_file() {
        s.still_uses.push("remappings.txt".into());
    }
    let ft = root.join("foundry.toml");
    let cfg: toml::Table = std::fs::read_to_string(&ft).ok().and_then(|t| t.parse().ok()).unwrap_or_default();
    if let Some(profiles) = cfg.get("profile").and_then(|p| p.as_table()) {
        for (name, p) in profiles {
            if p.get("remappings").and_then(|r| r.as_array()).is_some_and(|r| !r.is_empty()) {
                s.still_uses.push(format!("remappings in foundry.toml [profile.{name}]"));
            }
        }
    }
    if s.still_uses.is_empty() && ft.is_file() {
        s.foundry_toml = edit_foundry_toml(root, false)?;
    }
    Ok(s)
}

/// Add spm's generated paths to `.gitignore` (creating it if needed). Returns the lines added.
pub fn ensure_gitignore(root: &Path) -> Result<Vec<String>> {
    let gi = root.join(".gitignore");
    let existing = std::fs::read_to_string(&gi).unwrap_or_default();
    let have: Vec<&str> = existing.lines().map(str::trim).collect();
    let missing: Vec<String> = GITIGNORED.into_iter().filter(|l| !have.contains(l)).map(String::from).collect();
    if !missing.is_empty() {
        let mut s = existing.clone();
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        if !s.is_empty() {
            s.push('\n');
        }
        s.push_str("# spm: generated from spm.lock by `spm install`\n");
        for l in &missing {
            s.push_str(l);
            s.push('\n');
        }
        std::fs::write(&gi, s)?;
    }
    Ok(missing)
}

/// Set `auto_detect_remappings = false` in `foundry.toml`'s default profile, and with
/// `strip_remappings` also remove `remappings` and `include_paths` from every profile, keeping the
/// rest of the file (comments, order) as it is. Returns the changes made.
pub fn edit_foundry_toml(root: &Path, strip_remappings: bool) -> Result<Vec<String>> {
    use anyhow::Context;
    let path = root.join("foundry.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text.parse().with_context(|| format!("parsing {}", path.display()))?;
    let mut changes = Vec::new();
    if strip_remappings && let Some(profiles) = doc.get_mut("profile").and_then(|p| p.as_table_like_mut()) {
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
