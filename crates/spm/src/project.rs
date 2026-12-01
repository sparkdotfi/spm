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
