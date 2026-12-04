use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const MANIFEST_FILE: &str = "spm.toml";

/// `spm.toml`: the direct dependencies a project asks for.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    #[serde(default)]
    pub spm: SpmSection,
    /// Key is only a label for CLI commands; imports always use folder paths.
    #[serde(default)]
    pub dependencies: BTreeMap<String, DepSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpmSection {
    /// Required spm major version.
    pub version: String,
    /// Optional required forge version range (informational in this draft).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<String>,
}

impl Default for SpmSection {
    fn default() -> Self {
        Self { version: crate::SPM_MAJOR.to_string(), forge: None }
    }
}

/// One direct dependency. Exactly one of `github` / `npm`; at most one ref field. Unknown keys
/// (typos, or the removed `release`) are errors rather than silently ignored.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DepSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub npm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Accept a commit that is not on the default branch or a tag (GitHub only). It is recorded in
    /// `spm.lock` as unreleased and warned about, like an unreleased dependency of a dependency.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_unreleased: bool,
}

impl DepSpec {
    pub fn validate(&self, key: &str) -> Result<()> {
        match (&self.github, &self.npm) {
            (Some(_), None) => {
                if self.version.is_some() {
                    bail!("dependency `{key}`: `version` is for npm; use tag or commit");
                }
                if self.tag.is_some() && self.commit.is_some() {
                    bail!("dependency `{key}`: give at most one of tag, commit");
                }
                if self.allow_unreleased && self.commit.is_none() {
                    bail!("dependency `{key}`: `allow_unreleased` needs a `commit` (tags and the default branch are released)");
                }
            }
            (None, Some(_)) => {
                if self.tag.is_some() || self.commit.is_some() {
                    bail!("dependency `{key}`: npm dependencies take `version` only");
                }
                if self.allow_unreleased {
                    bail!("dependency `{key}`: `allow_unreleased` is for GitHub dependencies");
                }
            }
            _ => bail!("dependency `{key}`: needs exactly one of `github` or `npm`"),
        }
        Ok(())
    }

    /// Human-readable request, recorded in the lockfile for direct dependencies.
    pub fn requested(&self) -> String {
        let src = self.github.as_ref().map(|g| format!("github:{g}")).or(self.npm.as_ref().map(|n| format!("npm:{n}")));
        let r = if let Some(t) = &self.tag {
            format!(" tag={t}")
        } else if let Some(c) = &self.commit {
            format!(" commit={c}")
        } else if let Some(v) = &self.version {
            format!(" version={v}")
        } else {
            " latest".to_string()
        };
        let allow = if self.allow_unreleased { " allow-unreleased" } else { "" };
        format!("{}{r}{allow}", src.unwrap_or_default())
    }
}

impl Manifest {
    pub fn load(root: &Path) -> Result<Self> {
        let p = root.join(MANIFEST_FILE);
        let s = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        let m: Self = toml::from_str(&s).with_context(|| format!("parsing {}", p.display()))?;
        for (k, d) in &m.dependencies {
            d.validate(k)?;
        }
        Ok(m)
    }

    pub fn load_or_default(root: &Path) -> Result<Self> {
        if root.join(MANIFEST_FILE).exists() { Self::load(root) } else { Ok(Self::default()) }
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        std::fs::write(root.join(MANIFEST_FILE), toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_validate() {
        let m: Manifest = toml::from_str(
            r#"
            [spm]
            version = "0"
            [dependencies]
            forge-std = { github = "foundry-rs/forge-std" }
            oz = { github = "OpenZeppelin/openzeppelin-contracts", tag = "v5.0.2" }
            ozn = { npm = "@openzeppelin/contracts", version = "5.0.2" }
            "#,
        )
        .unwrap();
        for (k, d) in &m.dependencies {
            d.validate(k).unwrap();
        }
        assert_eq!(m.dependencies["oz"].requested(), "github:OpenZeppelin/openzeppelin-contracts tag=v5.0.2");
        let bad = DepSpec { github: Some("a/b".into()), tag: Some("x".into()), commit: Some("y".into()), ..Default::default() };
        assert!(bad.validate("bad").is_err());
        // `release` was removed (it silently behaved like `tag`); unknown keys are errors.
        let err = toml::from_str::<Manifest>("[dependencies]\nx = { github = \"a/b\", release = \"v1\" }\n").unwrap_err().to_string();
        assert!(err.contains("release"), "{err}");
    }
}
