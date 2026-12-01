//! Fetching packages: GitHub repositories through the user's own `git` (so private repositories
//! work with their credentials or SSH setup), npm packages from the public registry, and the
//! local store that holds pristine trees and resolution views.

pub mod git;
pub mod github;
pub mod npm;
pub mod store;

pub use store::Store;

use anyhow::{Context, Result, bail};
use std::process::Command;

/// Run a command, returning stdout; on failure the error includes stderr.
pub(crate) fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    cmd.env("HOME", user_home());
    let out = cmd.output().with_context(|| format!("running {cmd:?}"))?;
    if !out.status.success() {
        bail!("{cmd:?} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// HTTPS GET through the user's environment (proxy settings and CA bundle included).
pub(crate) fn http_get(url: &str) -> Result<Vec<u8>> {
    run(Command::new("curl").args(["-sSfL", "--retry", "3", url]))
}

/// The user's real home directory. `spm` points `HOME` elsewhere while it runs forge's config
/// loading (see `spm-resolve`), but git and curl must see the real one for credentials.
pub fn user_home() -> std::ffi::OsString {
    std::env::var_os("SPM_USER_HOME").or_else(|| std::env::var_os("HOME")).unwrap_or_default()
}
