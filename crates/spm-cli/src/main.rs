//! `spm`: a Solidity package manager without remappings or git submodules. Command-line front end
//! over the `spm` library: parses arguments, calls the library, prints its reports.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use spm::{LockOutcome, Store};
use spm_core::{DepSpec, Lockfile, PackageId};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "spm", version, about = "A Solidity package manager without remappings or git submodules")]
struct Cli {
    /// Project root (default: current directory).
    #[arg(long, global = true)]
    root: Option<PathBuf>,
    /// Only print warnings and errors.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    quiet: bool,
    /// More detail (-v debug, -vv trace).
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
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
        #[arg(long, conflicts_with_all = ["commit", "version"])]
        tag: Option<String>,
        #[arg(long, conflicts_with = "version")]
        commit: Option<String>,
        /// npm version or range.
        #[arg(long)]
        version: Option<String>,
        /// Accept a commit that is not on the default branch or a tag (GitHub only). Saved in
        /// spm.toml; the commit is recorded in spm.lock as unreleased and warned about.
        #[arg(long, requires = "commit")]
        allow_unreleased: bool,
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
    /// Remove from the store (~/.spm) everything this project's spm.lock, and those of any --keep
    /// projects, don't use.
    Gc {
        /// Also keep what this project's spm.lock uses (repeatable).
        #[arg(long)]
        keep: Vec<PathBuf>,
    },
    /// Convert a git-submodule + remappings project, completely: write spm.toml and spm.lock,
    /// install lib/, rewrite the project's imports, remove the submodules, drop remappings from
    /// foundry.toml (and set auto_detect_remappings = false), delete remappings.txt, update
    /// .gitignore, and run `spm check`. Requires the project's tracked files to be committed.
    Migrate {
        /// Leave the project's own files as they are: only write spm.toml, spm.lock, lib/ and
        /// spm-migrate.json (the import changes), for review before migrating for real.
        #[arg(long)]
        keep_existing: bool,
    },
}

fn main() {
    // The isolated forge-resolution worker (see spm_resolve::serve_worker); never typed by users.
    if std::env::args().nth(1).as_deref() == Some(spm_resolve::WORKER_ARG) {
        init_logging(tracing::Level::WARN);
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

/// Progress and warnings go to stderr through `tracing`; reports go to stdout.
fn init_logging(level: tracing::Level) {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(level)
        .without_time()
        .with_target(false)
        .with_level(false)
        .try_init();
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    init_logging(match (cli.quiet, cli.verbose) {
        (true, _) => tracing::Level::WARN,
        (_, 0) => tracing::Level::INFO,
        (_, 1) => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    });
    let root = match cli.root {
        Some(r) => r,
        None => std::env::current_dir()?,
    }
    .canonicalize()?;
    let store = Store::open()?;
    match cli.cmd {
        Cmd::Add { source, name, tag, commit, version, allow_unreleased } => {
            let (key, mut spec) = parse_source(&source)?;
            spec.tag = tag;
            spec.commit = commit;
            spec.allow_unreleased = allow_unreleased;
            if version.is_some() {
                spec.version = version;
            }
            let key = name.unwrap_or(key);
            let outcome = spm::add(&store, &root, &key, spec)?;
            print_retarget(&outcome);
            println!("added {key} = {}", outcome.lock.direct[&key].package);
            print_duplicates(&outcome.lock);
        }
        Cmd::Remove { name } => {
            let outcome = spm::remove(&store, &root, &name)?;
            print_retarget(&outcome);
            println!("removed {name}");
        }
        Cmd::Update => {
            let outcome = spm::update(&store, &root)?;
            print_retarget(&outcome);
            print_duplicates(&outcome.lock);
        }
        Cmd::Install => {
            let (lock, r, setup) = spm::install(&store, &root)?;
            print_setup(&setup);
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
            let r = spm::check(&store, &root, deep)?;
            for w in &r.warnings {
                println!("warning: {w}");
            }
            for p in &r.problems {
                println!("problem: {p}");
            }
            if !r.ok() {
                bail!("{} problem(s) found", r.problems.len());
            }
            println!("ok");
        }
        Cmd::Gc { keep } => {
            let mut projects = vec![root.clone()];
            for k in keep {
                projects.push(k.canonicalize().with_context(|| format!("--keep {}", k.display()))?);
            }
            let r = spm::gc(&store, &projects)?;
            println!(
                "removed {} package version(s) and {} repository cache(s) from {}, freed {:.1} MB",
                r.packages,
                r.repositories,
                store.root.display(),
                r.bytes as f64 / 1e6
            );
        }
        Cmd::Migrate { keep_existing } => {
            let r = spm::migrate(&store, &root, keep_existing)?;
            println!("using {} local submodule checkout(s), {} clean enough to resolve in place", r.local_sources, r.resolved_in_place);
            print_retarget(&r.outcome);
            println!("\nwrote spm.toml ({} direct dependencies) and spm.lock ({} packages)", r.direct_dependencies, r.outcome.lock.packages.len());
            for id in &r.promoted {
                println!("note: project imports reach {id}, which was a nested submodule; it is now a direct dependency");
            }
            for u in &r.unreleased {
                println!(
                    "warning: `{}` ({}) is pinned to a commit {}, not on the default branch or a tag; migrated with `allow_unreleased = true` in spm.toml. Move it to a released commit later",
                    u.key, u.package, u.unreleased
                );
            }
            if !r.unresolved.is_empty() {
                println!("warning: {} project import(s) did not resolve in the current checkout:", r.unresolved.len());
                for u in &r.unresolved {
                    println!("  {u}");
                }
            }
            match &r.finish {
                Some(f) => {
                    println!("rewrote {} import(s) in {} file(s) (listed in spm-migrate.json)", r.edits.len(), r.applied.unwrap_or(0));
                    println!("removed {} submodule(s): {}", f.removed_submodules.len(), f.removed_submodules.join(", "));
                    for c in &f.foundry_toml {
                        println!("foundry.toml: {c}");
                    }
                    if f.removed_remappings_txt {
                        println!("deleted remappings.txt");
                    }
                    if !f.gitignore.is_empty() {
                        println!(".gitignore: added {}", f.gitignore.join(", "));
                    }
                    for w in &f.check.warnings {
                        println!("warning: {w}");
                    }
                    for p in &f.check.problems {
                        println!("problem: {p}");
                    }
                    if f.check.ok() {
                        println!("spm check: ok");
                    }
                    println!("\nnext: run `forge build`, review `git status`, and commit");
                }
                None => {
                    println!("{} project import(s) must change; they are listed in spm-migrate.json", r.edits.len());
                    println!("kept the project as it is (--keep-existing); run `spm migrate` without it to finish the migration");
                }
            }
            print_duplicates(&r.outcome.lock);
        }
    }
    Ok(())
}

fn print_retarget(o: &LockOutcome) {
    print_setup(&o.setup);
    if o.retarget.rewritten > 0 {
        println!("updated {} import(s) in {} file(s) to the new versions", o.retarget.rewritten, o.retarget.files);
    }
    for b in &o.retarget.broken {
        println!("warning: {b}");
    }
}

fn print_setup(s: &spm::project::Setup) {
    if !s.gitignore.is_empty() {
        println!("added to .gitignore: {}", s.gitignore.join(", "));
    }
    for c in &s.foundry_toml {
        println!("foundry.toml: {c}");
    }
    if !s.still_uses.is_empty() {
        println!(
            "note: the project still uses {}; left foundry.toml as it is. Run `spm migrate` to move everything to spm",
            s.still_uses.join(", ")
        );
    }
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
