//! Offline integration-test harness.
//!
//! Each test builds a [`World`]: a temp directory holding
//! - `remotes/<org>/<repo>`: fixture git repositories. A git config with `url.insteadOf` maps
//!   `https://github.com/<org>/<repo>` onto them, so spm's real fetch, history and archive code
//!   paths run unchanged, with no network;
//! - `registry/`: an npm registry stub (abbreviated metadata documents + `.tgz` tarballs), served
//!   to spm through `SPM_NPM_REGISTRY=file://…`;
//! - `spm-home*/`: spm stores, one per test (or more, to test a fresh store);
//! - `projects/<name>`: projects that run `spm`.

#![allow(dead_code)]

use base64::Engine;
use sha2::Digest;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub struct World {
    dir: tempfile::TempDir,
}

impl World {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let w = Self { dir };
        for d in ["remotes", "registry/tarballs", "home", "projects"] {
            std::fs::create_dir_all(w.root().join(d)).unwrap();
        }
        let cfg = format!(
            "[url \"file://{}/\"]\n\tinsteadOf = https://github.com/\n\
             [protocol \"file\"]\n\tallow = always\n\
             [user]\n\tname = spm-test\n\temail = test@spm.invalid\n\
             [init]\n\tdefaultBranch = main\n\
             [uploadpack]\n\tallowAnySHA1InWant = true\n\tallowFilter = true\n\
             [advice]\n\tdetachedHead = false\n\
             [commit]\n\tgpgsign = false\n",
            w.root().join("remotes").display()
        );
        std::fs::write(w.gitconfig(), cfg).unwrap();
        w
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    fn gitconfig(&self) -> PathBuf {
        self.root().join("gitconfig")
    }

    /// The environment every git and spm process in this world runs with.
    pub fn env(&self, cmd: &mut Command) {
        cmd.env("GIT_CONFIG_GLOBAL", self.gitconfig())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", self.root().join("home"))
            .env("SPM_NPM_REGISTRY", format!("file://{}", self.root().join("registry").display()))
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            // Offline, enforced: any request that tries the network hits a dead proxy and fails.
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env("https_proxy", "http://127.0.0.1:9")
            .env("http_proxy", "http://127.0.0.1:9")
            .env("all_proxy", "http://127.0.0.1:9")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env_remove("SPM_USER_HOME")
            .env_remove("SPM_GIT_PROTOCOL");
    }

    /// Run git in `dir`, panicking with its output on failure; returns trimmed stdout.
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let mut c = Command::new("git");
        c.arg("-C").arg(dir).args(args);
        self.env(&mut c);
        let o = c.output().expect("git");
        assert!(o.status.success(), "git {args:?} in {} failed:\n{}", dir.display(), String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    /// A new fixture repository at `remotes/<org>/<name>` (served as github.com/<org>/<name>).
    pub fn repo(&self, org: &str, name: &str) -> Repo<'_> {
        let dir = self.root().join("remotes").join(org).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        self.git(&dir, &["init", "-q"]);
        Repo { w: self, dir }
    }

    /// A copy of a fixture repository under another name (a fork or a renamed repository):
    /// same commits, same SHAs.
    pub fn mirror(&self, from: &Repo, org: &str, name: &str) -> Repo<'_> {
        let dir = self.root().join("remotes").join(org).join(name);
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        self.git(self.root(), &["clone", "-q", &from.dir.display().to_string(), &dir.display().to_string()]);
        Repo { w: self, dir }
    }

    /// A new, empty project directory (a git repository, for `migrate`).
    pub fn project(&self, name: &str) -> Repo<'_> {
        let dir = self.root().join("projects").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        self.git(&dir, &["init", "-q"]);
        Repo { w: self, dir }
    }

    pub fn store(&self, name: &str) -> PathBuf {
        self.root().join(format!("spm-home-{name}"))
    }

    /// Run spm in `dir` with the store `spm-home-default`.
    pub fn spm(&self, dir: &Path, args: &[&str]) -> Run {
        self.spm_with(dir, args, "default")
    }

    /// Run spm in `dir` with a named store.
    pub fn spm_with(&self, dir: &Path, args: &[&str], store: &str) -> Run {
        self.spm_env(dir, args, store, &[])
    }

    /// Run spm in `dir` with a named store and extra environment variables.
    pub fn spm_env(&self, dir: &Path, args: &[&str], store: &str, vars: &[(&str, &str)]) -> Run {
        let mut c = Command::new(env!("CARGO_BIN_EXE_spm"));
        c.current_dir(dir).args(args);
        self.env(&mut c);
        c.env("SPM_HOME", self.store(store));
        for (k, v) in vars {
            c.env(k, v);
        }
        Run { args: args.iter().map(|a| a.to_string()).collect(), out: c.output().expect("spm") }
    }

    /// The home directory every process in this world sees.
    pub fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    /// Publish a package version to the registry stub. `files` are paths inside the package;
    /// `deps` become its `dependencies`. The highest version published becomes `latest`.
    pub fn publish_npm(&self, name: &str, version: &str, files: &[(&str, &str)], deps: &[(&str, &str)]) {
        let reg = self.root().join("registry");
        let deps_json: serde_json::Map<String, serde_json::Value> = deps.iter().map(|(n, r)| (n.to_string(), (*r).into())).collect();
        let pkg_json = serde_json::json!({"name": name, "version": version, "dependencies": deps_json});
        // Tarball with the conventional `package/` prefix.
        let mut tar = tar::Builder::new(Vec::new());
        let mut add = |path: &str, content: &[u8]| {
            let mut h = tar::Header::new_gnu();
            h.set_size(content.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, format!("package/{path}"), content).unwrap();
        };
        add("package.json", serde_json::to_string_pretty(&pkg_json).unwrap().as_bytes());
        for (p, c) in files {
            add(p, c.as_bytes());
        }
        let tar = tar.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&tar).unwrap();
        let tgz = gz.finish().unwrap();
        let file = reg.join("tarballs").join(format!("{}-{version}.tgz", name.replace('/', "__")));
        std::fs::write(&file, &tgz).unwrap();
        let integrity = format!("sha512-{}", base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(&tgz)));

        let doc_path = reg.join(name);
        std::fs::create_dir_all(doc_path.parent().unwrap()).unwrap();
        let mut doc: serde_json::Value = std::fs::read_to_string(&doc_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| serde_json::json!({"name": name, "dist-tags": {}, "versions": {}}));
        doc["versions"][version] = serde_json::json!({
            "name": name, "version": version, "dependencies": deps_json,
            "dist": {"tarball": format!("file://{}", file.display()), "integrity": integrity}
        });
        let latest = doc["versions"].as_object().unwrap().keys().max_by(|a, b| semver_cmp(a, b)).unwrap().clone();
        doc["dist-tags"]["latest"] = latest.into();
        std::fs::write(&doc_path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
    }
}

fn semver_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let p = |s: &str| s.split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    p(a).cmp(&p(b))
}

/// A git repository being built (a fixture remote or a project).
pub struct Repo<'a> {
    w: &'a World,
    pub dir: PathBuf,
}

impl Repo<'_> {
    pub fn write(&self, path: &str, content: &str) -> &Self {
        let p = self.dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
        self
    }

    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.dir.join(path)).unwrap_or_else(|e| panic!("reading {path}: {e}"))
    }

    pub fn git(&self, args: &[&str]) -> String {
        self.w.git(&self.dir, args)
    }

    /// Stage everything and commit; returns the new commit's SHA.
    pub fn commit(&self, msg: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", msg]);
        self.head()
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn tag(&self, name: &str) -> &Self {
        self.git(&["tag", name]);
        self
    }

    /// Add a submodule at `path` pointing at `https://github.com/<org>/<name>`, checked out at
    /// `sha` (fetched by SHA if it isn't on a branch), with its own submodules initialised.
    pub fn submodule(&self, path: &str, org: &str, name: &str, sha: &str) -> &Self {
        let url = format!("https://github.com/{org}/{name}");
        self.git(&["submodule", "add", "-q", &url, path]);
        let sub = self.dir.join(path);
        let mut probe = Command::new("git");
        probe.arg("-C").arg(&sub).args(["cat-file", "-e", &format!("{sha}^{{commit}}")]);
        self.w.env(&mut probe);
        if !probe.stderr(std::process::Stdio::null()).status().map(|s| s.success()).unwrap_or(false) {
            self.w.git(&sub, &["fetch", "-q", "origin", sha]);
        }
        self.w.git(&sub, &["checkout", "-q", sha]);
        self.w.git(&sub, &["submodule", "update", "-q", "--init", "--recursive"]);
        self.git(&["add", path]);
        self
    }

    pub fn spm(&self, args: &[&str]) -> Run {
        self.w.spm(&self.dir, args)
    }

    pub fn spm_with(&self, args: &[&str], store: &str) -> Run {
        self.w.spm_with(&self.dir, args, store)
    }

    pub fn spm_env(&self, args: &[&str], store: &str, vars: &[(&str, &str)]) -> Run {
        self.w.spm_env(&self.dir, args, store, vars)
    }

    /// The installed folder of a GitHub package, relative to the project root.
    pub fn lib_dir(org: &str, repo: &str, sha: &str) -> String {
        format!("lib/github/{org}/{repo}/{}", &sha[..12])
    }

    /// Every file under `lib/github` and `lib/npm` with its bytes, sorted.
    pub fn lib_snapshot(&self) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for top in ["lib/github", "lib/npm"] {
            let base = self.dir.join(top);
            if !base.exists() {
                continue;
            }
            for e in walk(&base) {
                let rel = e.strip_prefix(&self.dir).unwrap().display().to_string();
                out.push((rel, std::fs::read(&e).unwrap()));
            }
        }
        out.sort();
        out
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// One spm invocation.
pub struct Run {
    args: Vec<String>,
    pub out: Output,
}

impl Run {
    pub fn text(&self) -> String {
        format!("{}{}", String::from_utf8_lossy(&self.out.stdout), String::from_utf8_lossy(&self.out.stderr))
    }

    /// Assert success; returns stdout + stderr.
    #[track_caller]
    pub fn ok(&self) -> String {
        assert!(self.out.status.success(), "spm {:?} failed:\n{}", self.args, self.text());
        self.text()
    }

    /// Assert failure; returns stdout + stderr.
    #[track_caller]
    pub fn err(&self) -> String {
        assert!(!self.out.status.success(), "spm {:?} unexpectedly succeeded:\n{}", self.args, self.text());
        self.text()
    }
}

/// A minimal Solidity file.
pub fn sol(body: &str) -> String {
    format!("// SPDX-License-Identifier: MIT\npragma solidity ^0.8.0;\n\n{body}\n")
}
