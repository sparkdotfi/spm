//! GitHub repository names: parsing submodule URLs and canonicalising names.

use anyhow::{Result, bail};

/// `(org, repo)` from a GitHub URL as found in `.gitmodules` or given on the command line.
/// Relative submodule URLs (`../repo`, `./repo`) are resolved against `parent`.
pub fn parse_url(url: &str, parent: Option<(&str, &str)>) -> Result<(String, String)> {
    let u = url.trim();
    if u.starts_with("../") || u.starts_with("./") {
        let Some((porg, _)) = parent else { bail!("relative submodule URL `{u}` without a parent repository") };
        let mut parts: Vec<&str> = vec![porg, "_"];
        for seg in u.split('/') {
            match seg {
                "." | "" => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
        if parts.len() != 2 {
            bail!("unsupported relative submodule URL `{u}`");
        }
        return Ok((parts[0].to_string(), strip_git(parts[1])));
    }
    let rest = ["https://github.com/", "http://github.com/", "git://github.com/", "ssh://git@github.com/", "git@github.com:", "github:"]
        .iter()
        .find_map(|p| u.strip_prefix(p));
    let Some(rest) = rest else { bail!("not a GitHub repository URL: `{u}` (only GitHub and npm sources are supported)") };
    let rest = rest.trim_end_matches('/');
    let mut it = rest.split('/');
    match (it.next(), it.next(), it.next()) {
        (Some(o), Some(r), None) if !o.is_empty() && !r.is_empty() => Ok((o.to_string(), strip_git(r))),
        _ => bail!("cannot parse GitHub repository from `{u}`"),
    }
}

fn strip_git(r: &str) -> String {
    r.strip_suffix(".git").unwrap_or(r).to_string()
}

/// URL `git` fetches from. HTTPS by default; set `SPM_GIT_PROTOCOL=ssh` to use SSH.
pub fn fetch_url(org: &str, repo: &str) -> String {
    if std::env::var("SPM_GIT_PROTOCOL").as_deref() == Ok("ssh") {
        format!("git@github.com:{org}/{repo}.git")
    } else {
        format!("https://github.com/{org}/{repo}")
    }
}

/// Canonical (current, lowercase) `org/repo`, following renames and transfers through the GitHub
/// API when it is reachable. Falls back to the given name, lowercased. The result is frozen in the
/// lockfile, so `install` never depends on it.
pub fn canonical(org: &str, repo: &str) -> (String, String) {
    let api = format!("https://api.github.com/repos/{org}/{repo}");
    if let Ok(body) = crate::http_get(&api)
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body)
        && let Some(full) = v.get("full_name").and_then(|f| f.as_str())
        && let Some((o, r)) = full.split_once('/')
    {
        return (o.to_lowercase(), r.to_lowercase());
    }
    (org.to_lowercase(), repo.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let p = |u| parse_url(u, Some(("Parent", "p"))).unwrap();
        assert_eq!(p("https://github.com/foundry-rs/forge-std"), ("foundry-rs".into(), "forge-std".into()));
        assert_eq!(p("https://github.com/Uniswap/v4-periphery.git"), ("Uniswap".into(), "v4-periphery".into()));
        assert_eq!(p("git@github.com:a/b.git"), ("a".into(), "b".into()));
        assert_eq!(p("../sibling"), ("Parent".into(), "sibling".into()));
        assert!(parse_url("https://gitlab.com/a/b", None).is_err());
    }
}
