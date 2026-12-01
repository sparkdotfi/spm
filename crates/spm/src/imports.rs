//! The project's own imports: which folders forge builds, and pointing imports at new versions
//! when `spm update` (or `add`/`remove`) changes a direct dependency.

use anyhow::Result;
use spm_core::{LIB_DIR, PackageId};
use std::path::Path;

/// Folders forge builds: src, test and script (from foundry.toml when set).
pub fn project_dirs(root: &Path) -> Vec<String> {
    let cfg: toml::Table = std::fs::read_to_string(root.join("foundry.toml")).ok().and_then(|s| s.parse().ok()).unwrap_or_default();
    let prof = cfg.get("profile").and_then(|p| p.get("default"));
    let get = |k: &str, d: &str| prof.and_then(|p| p.get(k)).and_then(|v| v.as_str()).unwrap_or(d).trim_end_matches('/').to_string();
    let mut v = vec![get("src", "src"), get("test", "test"), get("script", "script")];
    v.sort();
    v.dedup();
    v.retain(|d| root.join(d).is_dir());
    v
}

#[derive(Default)]
pub struct Retarget {
    pub rewritten: usize,
    pub files: usize,
    /// Imports that could not be moved: the file doesn't exist in the new version, or the
    /// dependency was removed.
    pub broken: Vec<String>,
}

/// For each `(old, new)` direct dependency change, rewrite project imports that point into
/// `lib/<old>/...` to the same path in `lib/<new>/...`. Imports keep their style: relative stays
/// relative, `lib/...` stays `lib/...`. Files missing in the new version are reported, not touched.
pub fn retarget(root: &Path, changes: &[(PackageId, Option<PackageId>)]) -> Result<Retarget> {
    let mut out = Retarget::default();
    for dir in project_dirs(root) {
        for f in spm_resolve::solidity_files(&root.join(&dir)) {
            let file = format!("{dir}/{f}");
            let src = std::fs::read_to_string(root.join(&file))?;
            let Ok(imports) = spm_rewrite::find_imports(&src) else { continue };
            let mut reps = Vec::new();
            for imp in imports {
                let p = imp.path.clone();
                let target = if p.starts_with("./") || p.starts_with("../") {
                    spm_rewrite::normalize(&Path::new(&file).parent().unwrap().join(&p))
                } else if p.starts_with(&format!("{LIB_DIR}/")) {
                    spm_rewrite::normalize(Path::new(&p))
                } else {
                    continue;
                };
                let t = target.to_string_lossy().replace('\\', "/");
                for (old, new) in changes {
                    let Some(inner) = t.strip_prefix(&format!("{LIB_DIR}/{}/", old.dir())) else { continue };
                    match new {
                        None => out.broken.push(format!("{file}: \"{p}\" points into removed dependency {old}")),
                        Some(new) => {
                            let nt = format!("{LIB_DIR}/{}/{inner}", new.dir());
                            if root.join(&nt).is_file() {
                                let np = if p.starts_with(&format!("{LIB_DIR}/")) { nt } else { spm_rewrite::relative_import(&file, &nt) };
                                reps.push((imp.clone(), np));
                            } else {
                                out.broken.push(format!("{file}: \"{p}\": `{inner}` does not exist in {new}"));
                            }
                        }
                    }
                }
            }
            if !reps.is_empty() {
                out.rewritten += reps.len();
                out.files += 1;
                std::fs::write(root.join(&file), spm_rewrite::apply(&src, reps))?;
            }
        }
    }
    Ok(out)
}
