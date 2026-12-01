//! `spm`: a Solidity package manager without remappings or git submodules.

mod check;
mod imports;
mod migrate;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use spm_core::{DepSpec, Lockfile, Manifest, PackageId};
use spm_resolve::Resolver;
use spm_source::Store;
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "spm", version, about = "A Solidity package manager without remappings or git submodules")]
struct Cli {
    /// Project root (default: current directory).
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Add a direct dependency: `github:org/repo`, `org/repo` or `npm:name`.
    Add {
        source: String,
        /// Manifest key (defaults to the repository or package name).
        #[arg(long)]
        name: Option<String>,
        #[arg(long, conflicts_with_all = ["release", "commit", "version"])]
        tag: Option<String>,
        #[arg(long, conflicts_with_all = ["commit", "version"])]
        release: Option<String>,
        #[arg(long, conflicts_with = "version")]
        commit: Option<String>,
        /// npm version or range.
        #[arg(long)]
        version: Option<String>,
    },
    /// Remove a direct dependency.
    Remove { name: String },
    /// Re-resolve direct dependencies from their requests (e.g. move to a new default-branch tip).
    Update,
    /// Make lib/ match spm.lock exactly. Never resolves anything.
    Install,
    /// Show the dependency tree.
    Tree {
        /// Only list repositories present at more than one version, and who pulls each in.
        #[arg(long)]
        duplicates: bool,
    },
    /// Show why a package is installed: every chain from a direct dependency to it.
    Why { package: String },
    /// Verify the project follows spm's rules and lib/ matches the lockfile.
    Check {
        /// Re-hash every installed package instead of trusting the install state.
        #[arg(long)]
        deep: bool,
    },
    /// Convert a submodule + remappings project: write spm.toml/spm.lock, install, and report
    /// (or with --apply, rewrite) the project's imports.
    Migrate {
        /// Rewrite the project's own imports to the new paths (a one-time migration aid).
        #[arg(long)]
        apply: bool,
    },
}

fn main() {
    // The isolated forge-resolution worker (see spm_resolve::serve_worker); never typed by users.
    if std::env::args().nth(1).as_deref() == Some(spm_resolve::WORKER_ARG) {
        if let Err(e) = spm_resolve::serve_worker() {
            eprintln!("forge worker: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let root = match cli.root {
        Some(r) => r,
        None => std::env::current_dir()?,
    }
    .canonicalize()?;
    let store = Store::open()?;
    match cli.cmd {
        Cmd::Add { source, name, tag, release, commit, version } => {
            let (key, mut spec) = parse_source(&source)?;
            spec.tag = tag;
            spec.release = release;
            spec.commit = commit;
            if version.is_some() {
                spec.version = version;
            }
            let key = name.unwrap_or(key);
            let mut manifest = Manifest::load_or_default(&root)?;
            if manifest.dependencies.contains_key(&key) {
                bail!("`{key}` is already a dependency; remove it first or pass --name");
            }
            spec.validate(&key)?;
            manifest.dependencies.insert(key.clone(), spec);
            relock_and_install(&store, &root, &manifest, false)?;
            manifest.save(&root)?;
            let lock = Lockfile::load(&root)?.unwrap();
            println!("added {key} = {}", lock.direct[&key].package);
            print_duplicates(&lock);
        }
        Cmd::Remove { name } => {
            let mut manifest = Manifest::load(&root)?;
            if manifest.dependencies.remove(&name).is_none() {
                bail!("`{name}` is not a dependency");
            }
            relock_and_install(&store, &root, &manifest, false)?;
            manifest.save(&root)?;
            println!("removed {name}");
        }
        Cmd::Update => {
            let manifest = Manifest::load(&root)?;
            relock_and_install(&store, &root, &manifest, true)?;
            print_duplicates(&Lockfile::load(&root)?.unwrap());
        }
        Cmd::Install => {
            let lock = Lockfile::load(&root)?.context("no spm.lock; run `spm add` or `spm migrate` first")?;
            let r = spm_resolve::install::install(&store, &root, &lock, true)?;
            println!("installed {} package(s), removed {}, {} up to date", r.installed.len(), r.removed.len(), lock.packages.len() - r.installed.len());
        }
        Cmd::Tree { duplicates } => {
            let lock = Lockfile::load(&root)?.context("no spm.lock")?;
            if duplicates {
                print_duplicates(&lock);
            } else {
                for (key, d) in &lock.direct {
                    println!("{key} = {}", d.package);
                    print_tree(&lock, &d.package, 1, &mut BTreeSet::new());
                }
            }
        }
        Cmd::Why { package } => {
            let lock = Lockfile::load(&root)?.context("no spm.lock")?;
            why(&lock, &package);
        }
        Cmd::Check { deep } => {
            let problems = check::check(&store, &root, deep)?;
            if problems > 0 {
                bail!("{problems} problem(s) found");
            }
            println!("ok");
        }
        Cmd::Migrate { apply } => migrate::migrate(&store, &root, apply)?,
    }
    Ok(())
}

pub fn relock_and_install(store: &Store, root: &std::path::Path, manifest: &Manifest, update: bool) -> Result<()> {
    let previous = Lockfile::load(root)?;
    let mut r = Resolver::new(store);
    let lock = r.lock(manifest, previous.as_ref(), update)?;
    lock.save(root)?;
    spm_resolve::install::install(store, root, &lock, true)?;
    // Point the project's imports at the new versions of changed direct dependencies.
    if let Some(prev) = &previous {
        let changes: Vec<(PackageId, Option<PackageId>)> = prev
            .direct
            .iter()
            .filter_map(|(k, d)| match lock.direct.get(k) {
                Some(n) if n.package == d.package => None,
                Some(n) => Some((d.package.clone(), Some(n.package.clone()))),
                None => Some((d.package.clone(), None)),
            })
            .collect();
        if !changes.is_empty() {
            let r = imports::retarget(root, &changes)?;
            if r.rewritten > 0 {
                println!("updated {} import(s) in {} file(s) to the new versions", r.rewritten, r.files);
            }
            for b in &r.broken {
                println!("warning: {b}");
            }
        }
    }
    Ok(())
}

fn parse_source(s: &str) -> Result<(String, DepSpec)> {
    if let Some(n) = s.strip_prefix("npm:") {
        let (name, version) = match n.rfind('@').filter(|i| *i > 0) {
            Some(i) => (&n[..i], Some(n[i + 1..].to_string())),
            None => (n, None),
        };
        let key = name.rsplit('/').next().unwrap_or(name).to_string();
        return Ok((key, DepSpec { npm: Some(name.to_string()), version, ..Default::default() }));
    }
    let gh = s.strip_prefix("github:").unwrap_or(s);
    let (gh, tag) = match gh.split_once('@') {
        Some((g, t)) => (g, Some(t.to_string())),
        None => (gh, None),
    };
    let (_, repo) = spm_source::github::parse_url(gh, None)
        .or_else(|_| gh.split_once('/').map(|(o, r)| (o.to_string(), r.to_string())).context("expected org/repo"))?;
    Ok((repo, DepSpec { github: Some(gh.to_string()), tag, ..Default::default() }))
}

fn print_tree(lock: &Lockfile, id: &PackageId, depth: usize, seen: &mut BTreeSet<PackageId>) {
    let Some(p) = lock.get(id) else { return };
    for d in &p.deps {
        let repeat = !seen.insert(d.clone());
        println!("{}{}{}", "  ".repeat(depth), d, if repeat { " (*)" } else { "" });
        if !repeat {
            print_tree(lock, d, depth + 1, seen);
        }
    }
}

fn print_duplicates(lock: &Lockfile) {
    let dups = lock.duplicates();
    if dups.is_empty() {
        println!("no repository is installed at more than one version");
        return;
    }
    println!("repositories installed at more than one version:");
    for (name, ids) in dups {
        println!("  {name}");
        for id in ids {
            let by: Vec<String> = lock.dependents(&id).iter().map(|d| format!("{}@{}", d.name(), d.version())).collect();
            let direct: Vec<&String> = lock.direct.iter().filter(|(_, d)| d.package == id).map(|(k, _)| k).collect();
            let mut who = by;
            who.extend(direct.iter().map(|k| format!("spm.toml `{k}`")));
            println!("    {}  <- {}", id.version(), who.join(", "));
        }
    }
    println!("types (structs, enums, errors) from different versions are not interchangeable; see `spm why`");
}

fn why(lock: &Lockfile, needle: &str) {
    let targets: Vec<&PackageId> = lock.packages.iter().map(|p| &p.id).filter(|id| id.to_string().contains(needle)).collect();
    if targets.is_empty() {
        println!("no installed package matches `{needle}`");
    }
    for t in targets {
        println!("{t}");
        for (key, d) in &lock.direct {
            let mut path = vec![d.package.clone()];
            chains(lock, t, &mut path, &format!("spm.toml `{key}`"));
        }
    }
}

fn chains(lock: &Lockfile, target: &PackageId, path: &mut Vec<PackageId>, head: &str) {
    let last = path.last().unwrap().clone();
    if &last == target {
        let s: Vec<String> = path.iter().map(|p| format!("{}@{}", p.name(), p.version())).collect();
        println!("  {head} -> {}", s.join(" -> "));
        return;
    }
    if let Some(p) = lock.get(&last) {
        for d in &p.deps {
            if !path.contains(d) {
                path.push(d.clone());
                chains(lock, target, path, head);
                path.pop();
            }
        }
    }
}
