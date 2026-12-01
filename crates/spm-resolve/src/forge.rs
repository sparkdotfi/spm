//! forge's own import resolution (foundry-config + foundry-compilers at the pinned release).

use foundry_compilers::{ProjectPathsConfig, solc::SolcLanguage};
use foundry_config::Config;
use spm_source::Store;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Make forge's config loading deterministic: no `FOUNDRY_*`/`DAPP_*` environment variables and no
/// global `~/.foundry/foundry.toml`. Git and curl still get the user's real home (see
/// `spm_source::user_home`).
pub fn isolate_environment(store: &Store) {
    if std::env::var_os("SPM_USER_HOME").is_none()
        && let Some(home) = std::env::var_os("HOME")
    {
        // SAFETY: called once while setting up, before spm starts any threads.
        unsafe { std::env::set_var("SPM_USER_HOME", home) };
    }
    let isolated = store.root.join("forge-home");
    let _ = std::fs::create_dir_all(&isolated);
    let keys: Vec<_> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| k.starts_with("FOUNDRY_") || k.starts_with("DAPP_") || k == "ETHERSCAN_API_KEY")
        .collect();
    // SAFETY: as above.
    unsafe {
        std::env::set_var("HOME", &isolated);
        for k in keys {
            std::env::remove_var(k);
        }
    }
}

#[derive(Default)]
pub struct Forge {
    /// Project paths (with remappings) per build root.
    paths: HashMap<PathBuf, Option<ProjectPathsConfig<SolcLanguage>>>,
}

impl Forge {
    /// Resolve `imp` in `file` (relative to `root`) the way `forge build` would with the build root
    /// being the nearest directory containing a `foundry.toml` (monorepo subpackages) or `root`.
    /// Returns an existing absolute path.
    pub fn resolve(&mut self, root: &Path, file: &str, imp: &str) -> Option<PathBuf> {
        let abs_file = root.join(file);
        let cwd = abs_file.parent()?;
        let build_root = build_root(root, cwd);
        let paths = self
            .paths
            .entry(build_root.clone())
            .or_insert_with(|| match Config::load_with_root(&build_root) {
                Ok(c) => Some(c.sanitized().project_paths::<SolcLanguage>()),
                Err(e) => {
                    eprintln!("    warning: forge config at {} failed to load: {e}", build_root.display());
                    None
                }
            })
            .as_ref()?;
        let p = paths.resolve_import(cwd, Path::new(imp)).ok()?;
        let p = spm_rewrite::normalize(&p);
        p.is_file().then(|| p.canonicalize().unwrap_or(p))
    }
}

fn build_root(root: &Path, cwd: &Path) -> PathBuf {
    let mut d = cwd;
    while d.starts_with(root) {
        if d.join("foundry.toml").is_file() {
            return d.to_path_buf();
        }
        if d == root {
            break;
        }
        match d.parent() {
            Some(p) => d = p,
            None => break,
        }
    }
    root.to_path_buf()
}
