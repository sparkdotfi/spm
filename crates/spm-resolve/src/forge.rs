//! forge's own import resolution (foundry-config + foundry-compilers at the pinned release).
//!
//! forge's configuration reads more than the project's files: the global
//! `~/.foundry/foundry.toml`, `FOUNDRY_*`/`DAPP_*` environment variables (including
//! `FOUNDRY_REMAPPINGS`, read by its remapping provider). Any of those would make a lockfile depend
//! on the machine. So forge's resolution runs in a **worker subprocess**: spm starts itself once
//! with a cleared environment and an empty home, and sends it requests over a pipe. Forge sees only
//! the package's own files; spm's own process environment is never modified.
//!
//! (A foundry-config option to load a config without the environment and the global file would
//! make the worker unnecessary; deferred, see the hardening plan.)

use anyhow::{Context, Result, bail};
use foundry_compilers::{ProjectPathsConfig, solc::SolcLanguage};
use foundry_config::Config;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// Hidden subcommand that runs [`serve_worker`].
pub const WORKER_ARG: &str = "__forge-worker";

#[derive(Serialize, Deserialize)]
struct Request {
    root: PathBuf,
    file: String,
    import: String,
}

#[derive(Serialize, Deserialize)]
struct Response {
    path: Option<PathBuf>,
}

/// Client side: talks to the worker, started on first use.
pub struct Forge {
    /// Empty directory used as the worker's home (no global foundry.toml there).
    home: PathBuf,
    worker: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
}

impl Forge {
    pub fn new(isolated_home: PathBuf) -> Self {
        Self { home: isolated_home, worker: None }
    }

    fn start(&mut self) -> Result<()> {
        let exe = match std::env::var_os("SPM_FORGE_WORKER") {
            Some(p) => PathBuf::from(p),
            None => std::env::current_exe().context("locating the spm binary for the forge worker")?,
        };
        std::fs::create_dir_all(&self.home)?;
        let mut child = Command::new(exe)
            .arg(WORKER_ARG)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("starting the forge worker")?;
        let stdin = child.stdin.take().context("worker stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("worker stdout")?);
        self.worker = Some((child, stdin, stdout));
        Ok(())
    }

    /// Resolve `imp` in `file` (relative to `root`) the way `forge build` would with the build root
    /// being the nearest directory containing a `foundry.toml` (monorepo subpackages) or `root`.
    /// Returns an existing absolute path.
    pub fn resolve(&mut self, root: &Path, file: &str, imp: &str) -> Result<Option<PathBuf>> {
        if self.worker.is_none() {
            self.start()?;
        }
        let (_, stdin, stdout) = self.worker.as_mut().unwrap();
        let req = Request { root: root.to_path_buf(), file: file.to_string(), import: imp.to_string() };
        writeln!(stdin, "{}", serde_json::to_string(&req)?)?;
        stdin.flush()?;
        let mut line = String::new();
        if stdout.read_line(&mut line)? == 0 {
            bail!("the forge worker exited unexpectedly");
        }
        Ok(serde_json::from_str::<Response>(&line)?.path)
    }
}

impl Drop for Forge {
    fn drop(&mut self) {
        if let Some((mut child, stdin, _)) = self.worker.take() {
            drop(stdin); // EOF ends the worker's loop
            let _ = child.wait();
        }
    }
}

/// Worker side: answer requests on stdin until EOF. Runs in a process whose environment the client
/// cleared.
pub fn serve_worker() -> Result<()> {
    let mut local = Local::default();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let req: Request = serde_json::from_str(&line?)?;
        let path = local.resolve(&req.root, &req.file, &req.import);
        writeln!(out, "{}", serde_json::to_string(&Response { path })?)?;
        out.flush()?;
    }
    Ok(())
}

/// In-process resolution with forge's config; only ever used inside the worker.
#[derive(Default)]
struct Local {
    /// Project paths (with remappings) per build root.
    paths: HashMap<PathBuf, Option<ProjectPathsConfig<SolcLanguage>>>,
}

impl Local {
    fn resolve(&mut self, root: &Path, file: &str, imp: &str) -> Option<PathBuf> {
        let abs_file = root.join(file);
        let cwd = abs_file.parent()?;
        let build_root = build_root(root, cwd);
        let paths = self
            .paths
            .entry(build_root.clone())
            .or_insert_with(|| match Config::load_with_root(&build_root) {
                Ok(c) => Some(c.sanitized().project_paths::<SolcLanguage>()),
                Err(e) => {
                    tracing::warn!("    warning: forge config at {} failed to load: {e}", build_root.display());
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
