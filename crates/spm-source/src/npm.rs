//! npm registry access: version selection with npm's range semantics, tarball download and
//! integrity check.

use anyhow::{Context, Result, bail};
use base64::Engine;
use nodejs_semver::{Range, Version};
use sha2::{Digest, Sha512};
use std::io::Read;
use std::path::Path;

pub const DEFAULT_REGISTRY: &str = "https://registry.npmjs.org";

/// The npm registry: `SPM_NPM_REGISTRY` when set (a mirror, or a `file://` directory in tests),
/// else the public registry.
pub fn registry() -> String {
    std::env::var("SPM_NPM_REGISTRY").unwrap_or_else(|_| DEFAULT_REGISTRY.to_string()).trim_end_matches('/').to_string()
}

/// Registry document for one package (only what spm needs).
pub struct Packument {
    pub name: String,
    json: serde_json::Value,
}

impl Packument {
    pub fn fetch(name: &str) -> Result<Self> {
        let enc = name.replacen('/', "%2f", 1);
        // npm's abbreviated install metadata: versions, dist and dependencies, much smaller.
        let body = crate::run(std::process::Command::new("curl").args([
            "-sSfL",
            "--retry",
            "3",
            "-H",
            "Accept: application/vnd.npm.install-v1+json",
            &format!("{}/{enc}", registry()),
        ]))
        .with_context(|| format!("fetching npm package {name}"))?;
        Ok(Self { name: name.to_string(), json: serde_json::from_slice(&body)? })
    }

    /// Highest version satisfying `range` (npm syntax; `latest`/empty means the `latest` dist-tag).
    pub fn select(&self, range: &str) -> Result<String> {
        let r = range.trim();
        if r.is_empty() || r == "latest" {
            return self.json["dist-tags"]["latest"].as_str().map(String::from).context("no latest dist-tag");
        }
        if let Some(tag) = self.json["dist-tags"].get(r).and_then(|t| t.as_str()) {
            return Ok(tag.to_string());
        }
        let range = Range::parse(r).with_context(|| format!("unsupported npm range `{r}` for {}", self.name))?;
        let versions: Vec<Version> = self.json["versions"]
            .as_object()
            .context("no versions")?
            .keys()
            .filter_map(|v| Version::parse(v).ok())
            .collect();
        range
            .max_satisfying(&versions)
            .map(|v| v.to_string())
            .with_context(|| format!("no version of {} satisfies `{r}`", self.name))
    }

    /// What an installed copy of `version` brings along: its `dependencies` and
    /// `peerDependencies` (never `devDependencies`, which npm doesn't install for dependencies).
    pub fn deps(&self, version: &str) -> std::collections::BTreeMap<String, String> {
        let v = &self.json["versions"][version];
        let mut out = std::collections::BTreeMap::new();
        for section in ["dependencies", "peerDependencies"] {
            if let Some(m) = v.get(section).and_then(|m| m.as_object()) {
                for (k, r) in m {
                    if let Some(r) = r.as_str() {
                        out.insert(k.clone(), r.to_string());
                    }
                }
            }
        }
        out
    }

    /// (tarball URL, integrity string) for an exact version.
    pub fn dist(&self, version: &str) -> Result<(String, String)> {
        let d = &self.json["versions"][version]["dist"];
        let url = d["tarball"].as_str().with_context(|| format!("{}@{version} has no tarball", self.name))?;
        let integrity = d["integrity"].as_str().with_context(|| format!("{}@{version} has no integrity", self.name))?;
        Ok((url.to_string(), integrity.to_string()))
    }
}

/// Download, verify and extract a tarball into `dest` (the top-level folder, usually `package/`,
/// is stripped).
pub fn fetch_tarball(url: &str, integrity: &str, dest: &Path) -> Result<()> {
    let bytes = crate::http_get(url)?;
    let Some(expected) = integrity.strip_prefix("sha512-") else { bail!("unsupported integrity `{integrity}`") };
    let got = base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&bytes));
    if got != expected {
        bail!("integrity mismatch for {url}");
    }
    let mut tgz = Vec::new();
    flate2::read::GzDecoder::new(&bytes[..]).read_to_end(&mut tgz)?;
    let mut ar = tar::Archive::new(&tgz[..]);
    for entry in ar.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            let p = entry.path()?.display().to_string();
            if p.ends_with(".sol") {
                bail!("{url}: `{p}` is a symlink to Solidity code; packages containing such symlinks are not supported");
            }
            continue; // not installed, like symlinks in GitHub packages
        }
        if !kind.is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let rel: std::path::PathBuf = path.components().skip(1).collect();
        if rel.as_os_str().is_empty() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            continue;
        }
        let out = dest.join(rel);
        std::fs::create_dir_all(out.parent().unwrap())?;
        entry.unpack(&out)?;
    }
    Ok(())
}

/// npm dependency name a non-relative import starts with: `@scope/name` or `name`.
pub fn package_prefix(import: &str) -> Option<&str> {
    let mut idx = import.match_indices('/');
    let end = if import.starts_with('@') { idx.nth(1) } else { idx.next() }?.0;
    Some(&import[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        assert_eq!(package_prefix("@openzeppelin/contracts/token/ERC20.sol"), Some("@openzeppelin/contracts"));
        assert_eq!(package_prefix("solidity-bytes-utils/contracts/BytesLib.sol"), Some("solidity-bytes-utils"));
        assert_eq!(package_prefix("x.sol"), None);
    }
}
