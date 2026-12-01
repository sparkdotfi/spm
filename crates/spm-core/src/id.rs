use anyhow::{Context, Result, bail};
use std::fmt;

/// A package's identity: its source plus an exact version. Folder names derive from it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PackageId {
    /// `org`/`repo` are lowercase (GitHub names are case-insensitive); `commit` is the full SHA.
    Github { org: String, repo: String, commit: String },
    /// `name` may be scoped (`@scope/name`); `version` is exact.
    Npm { name: String, version: String },
}

impl PackageId {
    /// A GitHub package. `commit` must be a full 40-character SHA; names are lowercased.
    pub fn github(org: &str, repo: &str, commit: &str) -> Result<Self> {
        let valid_name = |s: &str| !s.is_empty() && !s.contains('/') && !s.contains('@') && s != "." && s != "..";
        if !valid_name(org) || !valid_name(repo) {
            bail!("invalid GitHub repository `{org}/{repo}`");
        }
        if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("`{org}/{repo}`: a commit must be a full 40-character SHA, got `{commit}`");
        }
        Ok(Self::Github { org: org.to_lowercase(), repo: repo.to_lowercase(), commit: commit.to_lowercase() })
    }

    pub fn npm(name: &str, version: &str) -> Self {
        Self::Npm { name: name.to_string(), version: version.to_string() }
    }

    /// Folder relative to `lib/`: `github/<org>/<repo>/<sha12>` or `npm/<name>/<version>`.
    pub fn dir(&self) -> String {
        match self {
            Self::Github { org, repo, commit } => format!("github/{org}/{repo}/{}", &commit[..crate::SHORT_SHA]),
            Self::Npm { name, version } => format!("npm/{name}/{version}"),
        }
    }

    /// The repository or package name without version, for duplicate reports.
    pub fn name(&self) -> String {
        match self {
            Self::Github { org, repo, .. } => format!("github/{org}/{repo}"),
            Self::Npm { name, .. } => format!("npm/{name}"),
        }
    }

    /// Short version label (12-char commit or npm version).
    pub fn version(&self) -> String {
        match self {
            Self::Github { commit, .. } => commit[..crate::SHORT_SHA].to_string(),
            Self::Npm { version, .. } => version.clone(),
        }
    }

    pub fn is_github(&self) -> bool {
        matches!(self, Self::Github { .. })
    }
}

/// Canonical string form, used as the lockfile key: `github/<org>/<repo>@<full sha>` or
/// `npm/<name>@<version>`.
impl fmt::Display for PackageId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Github { org, repo, commit } => write!(f, "github/{org}/{repo}@{commit}"),
            Self::Npm { name, version } => write!(f, "npm/{name}@{version}"),
        }
    }
}

impl std::str::FromStr for PackageId {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let (name, ver) = s.rsplit_once('@').with_context(|| format!("package id without version: {s}"))?;
        if let Some(rest) = name.strip_prefix("github/") {
            let (org, repo) = rest.split_once('/').with_context(|| format!("bad github id: {s}"))?;
            Self::github(org, repo, ver)
        } else if let Some(n) = name.strip_prefix("npm/") {
            Ok(Self::npm(n, ver))
        } else {
            bail!("unknown package source in id: {s}")
        }
    }
}

impl serde::Serialize for PackageId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for PackageId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// A file inside a package: `<package id>:<path in package>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Target {
    pub package: PackageId,
    pub path: String,
}

impl Target {
    /// Path relative to the project root once installed.
    pub fn installed_path(&self) -> String {
        format!("{}/{}/{}", crate::LIB_DIR, self.package.dir(), self.path)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.package, self.path)
    }
}

impl std::str::FromStr for Target {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        // The id contains no ':' (npm names and versions don't either), so split on the first one.
        let (id, path) = s.split_once(':').with_context(|| format!("bad target: {s}"))?;
        Ok(Self { package: id.parse()?, path: path.to_string() })
    }
}

impl serde::Serialize for Target {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Target {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "dbb6104ce834628e473d2173bbc9d47f81a9eec3";

    #[test]
    fn github_roundtrip_and_dir() {
        let id = PackageId::github("OpenZeppelin", "openzeppelin-contracts", SHA).unwrap();
        assert_eq!(id.to_string(), format!("github/openzeppelin/openzeppelin-contracts@{SHA}"));
        assert_eq!(id.dir(), "github/openzeppelin/openzeppelin-contracts/dbb6104ce834");
        assert_eq!(id.to_string().parse::<PackageId>().unwrap(), id);
    }

    #[test]
    fn npm_scoped_roundtrip() {
        let id = PackageId::npm("@openzeppelin/contracts", "4.9.6");
        assert_eq!(id.dir(), "npm/@openzeppelin/contracts/4.9.6");
        assert_eq!(id.to_string().parse::<PackageId>().unwrap(), id);
        let t: Target = "npm/@openzeppelin/contracts@4.9.6:utils/math/SafeCast.sol".parse().unwrap();
        assert_eq!(t.package, id);
        assert_eq!(t.installed_path(), "lib/npm/@openzeppelin/contracts/4.9.6/utils/math/SafeCast.sol");
    }

    #[test]
    fn rejects_short_commit() {
        assert!("github/a/b@abc".parse::<PackageId>().is_err());
        // The constructor validates too, so a folder name (which slices the commit) never panics.
        assert!(PackageId::github("a", "b", "abc").is_err());
        assert!(PackageId::github("a", "b", &"g".repeat(40)).is_err());
        assert!(PackageId::github("a/x", "b", SHA).is_err());
    }

    #[test]
    fn claims_merge_one_commit_under_two_names() {
        let mut c = Claims::default();
        let first = c.claim(PackageId::github("marsfoundation", "x", SHA).unwrap());
        let again = c.claim(PackageId::github("sparkdotfi", "x", SHA).unwrap());
        assert_eq!(first, again);
        assert_eq!(again.name(), "github/marsfoundation/x");
    }
}

/// Merges packages by commit: a commit identifies the same code under any repository name (a
/// renamed or transferred repository, a mirror), so the first name a commit is claimed under wins.
#[derive(Clone, Debug, Default)]
pub struct Claims(std::collections::BTreeMap<String, PackageId>);

impl Claims {
    /// The id to use for `id`: the first one claimed for its commit (npm ids are returned as is).
    pub fn claim(&mut self, id: PackageId) -> PackageId {
        match &id {
            PackageId::Github { commit, .. } => self.0.entry(commit.clone()).or_insert(id).clone(),
            PackageId::Npm { .. } => id,
        }
    }
}
