# spm

**A Solidity package manager with no remappings and no git submodules.**

spm installs every dependency once per exact version, and rewrites every import inside it to a
**relative path**. Compilers, editors and linters then resolve every import with no configuration.
Compiled metadata carries **no remappings**, and the same `spm.lock` produces the same bytecode on
any machine. The model is `npm`'s or Cargo's, adapted to a language whose packages mostly have no
semantic versions.

> **Status: working first version.** It has been tested by migrating copies of three production
> Spark/Sky projects (see [Proof so far](#proof-so-far)); none has switched over yet. It is built
> as a set of Rust crates so it can later become part of `forge`. The design is in
> [`docs/DESIGN.md`](docs/DESIGN.md). The measurements behind it are in
> [`docs/FINDINGS-repo-survey.md`](docs/FINDINGS-repo-survey.md).

---

## Contents

- [Why spm exists](#why-spm-exists)
- [Why not Soldeer?](#why-not-soldeer)
- [How it works: portability and consistency by design](#how-it-works-portability-and-consistency-by-design)
- [Getting started](#getting-started)
- [Using spm](#using-spm)
- [Migrating an existing project](#migrating-an-existing-project)
- [Proof so far](#proof-so-far)
- [Caveats and future work](#caveats-and-future-work)
- [Repository layout](#repository-layout)

---

## Why spm exists

Foundry projects today get their dependencies as **git submodules**, and find their imports through
**remappings**: rules like `@openzeppelin/contracts/=lib/openzeppelin-contracts/contracts/` that
rewrite import strings at compile time. That setup has problems you can measure. These numbers come
from surveying two real projects, `sky-ecosystem/diamond-pau` and `sparkdotfi/spark-spells`:

| Problem | What we measured |
|---|---|
| **Remappings end up in your bytecode's metadata, and most of them you never wrote.** forge auto-detects remappings from whatever is in `lib/`. | Every contract's metadata embeds **49** (`diamond-pau`) and **60** (`spark-spells`) remappings; the projects declare **5** and **4**. |
| **Your remappings silently change your dependencies' code.** A top-level remapping applies to every file in the build, dependencies included, so dependencies compile against versions they never pinned. | About a third of the cross-package imports inside dependencies were redirected to a different commit than the dependency pins. `spark-spells` compiled `spark-alm-controller` against address constants it never pinned. |
| **The same project resolves differently under different forge versions.** | Both projects build only on the older forge their CI pins (v1.7.1 / v1.5.1). Current forge fails with type errors, because its remapping semantics changed. |
| **Hidden namespace collisions.** Dependencies that import their own files as `src/...` get compiled through solc include paths. | A dependency's `src/PSM3.sol` became the source unit `src/PSM3.sol`, sharing a namespace with the project's own `src/`. |
| **Submodules nest without bound.** | 175 and 308 nested submodule checkouts, 372 MB and 729 MB on disk, to compile **4 MB** and **2.5 MB** of Solidity. |
| **Version information drifts.** | `diamond-pau`'s `foundry.lock` disagreed with its actual submodule pins for two repositories. |

What spm does instead:

- **No remappings, anywhere.** Every import is a relative path to a file that exists on disk. The
  compiler's metadata records `remappings: []`.
- **No submodules.** Dependencies are declared in `spm.toml` and pinned in `spm.lock`; `lib/` is
  generated, like `node_modules`.
- **Identical bytecode.** The lockfile freezes exactly which file every import resolves to.
  `spm install` reproduces `lib/` byte for byte, from the lockfile alone.
- **Portable code.** Because imports are relative, a file means the same thing in every tool and on
  every machine, whatever the compiler's base path.

## Why not Soldeer?

[Soldeer](https://github.com/mario-eth/soldeer) is the package manager built into forge
(`forge soldeer`). It solves a real problem well: **fetching** versioned dependencies from a
registry or git, without submodules. At the time of writing it installs each one into a versioned
folder, such as `dependencies/<name>-<version>/`.

It does not change how imports are **resolved**: it generates remappings that point import prefixes
at those folders. So with Soldeer:

- remappings are still recorded in your contracts' metadata;
- each dependency's own imports still go through remappings, so the top-level project's remappings
  can still redirect them, and what a dependency's code compiles against can still depend on the
  project and the forge version;
- forge's auto-detection still applies.

spm's difference is one step further: it **rewrites the imports themselves**, so there is nothing
left to remap. Fetching is the easy part; resolving the same way everywhere is what spm adds.
The two are not exclusive. Soldeer's registry could become a third package source for spm.
Changing Soldeer's core model was judged a harder path than building this as separate crates that
forge can adopt.

## How it works: portability and consistency by design

**One folder per exact version.** Each package is identified by its source plus an exact version:

```
lib/
├── github/<org>/<repo>/<first 12 chars of the commit>/   # e.g. lib/github/openzeppelin/openzeppelin-contracts/dbb6104ce834/
└── npm/<name>/<version>/                                 # e.g. lib/npm/@openzeppelin/contracts/4.9.6/
```

Tags are resolved to commits and never appear in folder names, since tags can move.

**Every import becomes relative.** For each package, spm works out which file each import refers
to, and rewrites only the bytes of the path string. Every other byte of every file is kept:

```solidity
// in lib/github/makerdao/dss-test/f2a2b2bbea71/src/DssTest.sol
import "forge-std/Test.sol";                                       // before
import "../../../../foundry-rs/forge-std/978ac6fadb62/src/Test.sol"; // after
```

**Each package is resolved exactly as forge resolves it when that package is the root project.**
spm reads the package's own `foundry.toml`, `remappings.txt` and auto-detected remappings, and
those of its own submodules, using **forge's own code**: `foundry-config` and `foundry-compilers`,
pinned to **forge v1.10.1**. forge's config also reads the global `~/.foundry/foundry.toml` and
`FOUNDRY_*` environment variables, and those must never influence a lockfile. So resolution runs in
an isolated worker process with a cleared environment. JavaScript-style packages (npm workspaces,
`package.json` dependencies, and undeclared dependencies npm would hoist) are handled with npm's
semantics.

**Every package keeps its own pins.** Nothing is merged across packages. If two dependencies pin
two different commits of OpenZeppelin, both are installed, and each package compiles against
exactly what its authors pinned. Interfaces can be cast across copies; structs, enums and errors
can't, so `spm tree --duplicates` shows every repository installed at several versions, and who
pulls each in.

**The lockfile is a pure function of `spm.toml`.** spm resolves every non-test file of each
**direct** dependency, plus every file those reach. Files nothing reaches are installed untouched.
Your own code may only import direct dependencies, so every import you can write is already
resolved: there is no sync step, and the lockfile changes only when `spm.toml` does. Once a package
is in the lockfile, its resolution is frozen; only `spm update` re-resolves.

**Verified at every step.**
- **Tree hashes.** Every package records two in `spm.lock`, the pristine upstream tree and the
  installed tree, checked on every install.
- **The commit rule.** A **direct** dependency must be a commit on a tag or on the default branch,
  so you can't depend on unmerged or deleted work. A dependency of a dependency that breaks this rule
  is accepted with a warning and recorded in the lockfile, since you can't fix it short of forking it.
- **Repository names.** These are whatever the depending package called them. One commit reached
  under two names (a renamed or transferred repository) is treated as one package.

**The project rules**, enforced by `spm check`:

1. Every import in your code is relative (`./` or `../`).
2. Your code imports only direct dependencies, never something only a dependency depends on.
3. No remappings, no `remappings.txt`, no `include_paths`, and `auto_detect_remappings = false`.
4. `lib/` matches `spm.lock` exactly.

## Getting started

### Install a prebuilt binary

Every tagged release has binaries for Linux and macOS on the
[Releases page](https://github.com/sparkdotfi/spm/releases):

| Your machine | `TARGET` |
|---|---|
| macOS, Apple Silicon (M1 and later) | `aarch64-apple-darwin` |
| macOS, Intel | `x86_64-apple-darwin` |
| Linux, x86_64 | `x86_64-unknown-linux-gnu` |
| Linux, ARM64 | `aarch64-unknown-linux-gnu` |

Download, verify and install (no `sudo` needed; this puts `spm` in `~/.local/bin`):

```sh
VERSION=v0.1.0
TARGET=aarch64-apple-darwin          # from the table above
NAME="spm-$VERSION-$TARGET"
BASE="https://github.com/sparkdotfi/spm/releases/download/$VERSION"

cd "$(mktemp -d)"
curl -fsSLO "$BASE/$NAME.tar.gz"
curl -fsSLO "$BASE/$NAME.tar.gz.sha256"
shasum -a 256 -c "$NAME.tar.gz.sha256"   # must print: OK  (or: sha256sum -c ...)
tar -xzf "$NAME.tar.gz"
mkdir -p ~/.local/bin && mv "$NAME/spm" ~/.local/bin/
```

Make sure `~/.local/bin` is on your `PATH` (for example, add `export PATH="$HOME/.local/bin:$PATH"`
to `~/.zshrc` or `~/.bashrc`), then check:

```sh
spm --version
```

- **macOS:** the binary isn't signed. If Gatekeeper blocks it ("cannot be opened because the
  developer cannot be verified"), run `xattr -d com.apple.quarantine ~/.local/bin/spm` once.
- **Linux:** the binaries need glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36, or later).
- **Both:** `spm` needs `git` and `curl` on your `PATH` (it uses your own `git` setup, so private
  repositories work with your usual credentials).

To upgrade, repeat with the new `VERSION`. To uninstall: `rm ~/.local/bin/spm`, and optionally
`rm -rf ~/.spm` (the store of downloaded packages).

### First steps

In a new Foundry project:

```sh
spm add foundry-rs/forge-std
spm add OpenZeppelin/openzeppelin-contracts --tag v5.0.2 --name oz
```

This writes `spm.toml` and `spm.lock` and installs both packages into `lib/`. Import them with
relative paths (the folder names are in `spm.lock` and `lib/`):

```solidity
import { Test } from "../lib/github/foundry-rs/forge-std/<sha12>/src/Test.sol";
import { ERC20 } from "../lib/github/openzeppelin/openzeppelin-contracts/dbb6104ce834/contracts/token/ERC20/ERC20.sol";
```

There is no `init` step: `add`, `remove`, `update` and `install` also set the project up. They
add `lib/github/`, `lib/npm/` and `lib/.spm-state.json` to `.gitignore`, and set
`auto_detect_remappings = false` in `foundry.toml`. Only the settings are changed, never your code,
and running them again changes nothing. Commit `spm.toml` and `spm.lock`, then run `spm check` and
`forge build`. On another machine or in CI, `spm install` recreates `lib/` exactly from `spm.lock`.

While the project still uses git submodules or remappings, `foundry.toml` is left alone, because
turning auto-detection off would break those imports, and spm prints a note. That includes a
project where `forge init` added `forge-std` as a submodule. Commit your work and run `spm migrate`:
it moves everything over for you (see [Migrating an existing project](#migrating-an-existing-project)).

### Build from source

Requirements: **Rust 1.100** (pinned in `rust-toolchain.toml`; forge v1.10.1's crates need it),
**`git`** and **`curl`** on `PATH`. Tested on Linux; macOS is expected to work but is untested.

```sh
git clone https://github.com/sparkdotfi/spm && cd spm
cargo build --release
./target/release/spm --help
```

## Using spm

```sh
spm add foundry-rs/forge-std                          # tip of the default branch, locked to its commit
spm add OpenZeppelin/openzeppelin-contracts --tag v5.0.2 --name oz
spm add some-org/some-repo --commit <full 40-char sha>
spm add some-org/some-repo --commit <sha> --allow-unreleased  # a commit not on the default branch or a tag
spm add npm:@openzeppelin/contracts --version ^5.0.0  # highest match, locked to an exact version
spm remove oz
spm update                                            # re-resolve every direct dependency's request
spm install                                           # rebuild lib/ from spm.lock (never resolves)
spm tree                                              # the dependency graph
spm tree --duplicates                                 # repositories at more than one version, and who pulls each in
spm why forge-std                                     # every chain from a direct dependency to a package
spm check [--deep]                                    # the project rules; --deep re-hashes every package
spm gc [--keep ../other-project]                      # free the store of what no listed project uses
```

A direct dependency's commit must be on its repository's default branch or a tag. On GitHub, any
commit from a fork is also served under the original repository's name, so this check is what
stops a fork's commit posing as the real package. `--allow-unreleased` lifts the rule for one
dependency, for example a fix that hasn't been merged yet. It is saved as `allow_unreleased = true`
in `spm.toml`, the commit is recorded in `spm.lock` as unreleased, and `add` and `spm check` warn
about it. Remove the line from `spm.toml` and the next `spm update` rejects the commit again.
`spm migrate` sets it by itself on submodules pinned to such commits (see
[Migrating an existing project](#migrating-an-existing-project)).

Every command takes `-q` (warnings only), `-v` or `-vv` (more detail), and `--root <dir>`.

Import dependencies with relative paths from your file to `lib/`:

```solidity
import { Test } from "../lib/github/foundry-rs/forge-std/15b2df92a05d/src/Test.sol";
```

**Changing versions.** Because folder names contain the version, `spm update` (and `add`/`remove`)
**rewrites your imports** to point at the new version's folder. If a file no longer exists in the
new version, the import is left alone and reported, so the build fails with a clear cause.

**`spm.toml`** lists what you asked for. **`spm.lock`** records what that resolved to: the exact
packages, their tree hashes, and every rewritten import.

```toml
# spm.toml
[spm]
version = "0"

[dependencies]
forge-std = { github = "foundry-rs/forge-std" }
oz = { github = "OpenZeppelin/openzeppelin-contracts", tag = "v5.0.2" }
oz-npm = { npm = "@openzeppelin/contracts", version = "5.0.2" }
```

**Private repositories** use your own `git` setup: credential helpers, or SSH with
`SPM_GIT_PROTOCOL=ssh`. If you can clone it, spm can fetch it.

**Environment variables:**

| Variable | Meaning |
|---|---|
| `SPM_HOME` | the store, default `~/.spm`: downloaded trees, built trees, caches |
| `SPM_GIT_PROTOCOL=ssh` | fetch GitHub over SSH instead of HTTPS |
| `SPM_NPM_REGISTRY` | npm registry URL (a mirror; tests use a `file://` directory) |

**The store** (`~/.spm`) is shared by all your projects and grows over time. `spm gc` keeps what the
current project's lockfile (and any `--keep` projects') uses and removes the rest. One `spm` process
uses a store at a time; a second one waits for the first to finish.

## Migrating an existing project

```sh
git submodule update --init --recursive   # spm reads your current checkout
git status                                # commit or stash first: migrating edits the project
spm migrate                               # migrate completely
spm migrate --keep-existing               # or: only write spm.toml, spm.lock, lib/ and spm-migrate.json, for review
```

`spm migrate` does the whole migration:

1. turns your submodules (at their pinned commits) into direct dependencies, and promotes any nested
   submodule you import directly to a direct dependency;
2. resolves your imports exactly as your current forge build does, writes `spm.toml` and
   `spm.lock`, and installs `lib/`. It reuses your submodule checkouts instead of downloading them
   again, so this takes seconds to a minute. A submodule pinned to a commit that isn't on its
   default branch or a tag (unmerged work, say) is migrated anyway: that dependency, and only that
   one, gets `allow_unreleased = true` in `spm.toml`, and a warning names it so you can move it to
   a released commit later. Every other dependency keeps the normal rule;
3. rewrites your imports to relative paths (every change is listed in `spm-migrate.json`);
4. removes the submodules (working tree, index, `.gitmodules` and their git directories);
5. removes `remappings` and `include_paths` from `foundry.toml`, sets
   `auto_detect_remappings = false`, and deletes `remappings.txt`, keeping the rest of `foundry.toml`
   (comments and order) as it is;
6. adds `lib/github/`, `lib/npm/` and `lib/.spm-state.json` to `.gitignore` (not all of `lib/`,
   in case you commit other files there);
7. runs `spm check`.

It never commits. Run `forge build`, review `git status`, and commit. Because it edits the project,
it refuses to start while tracked files have uncommitted changes, so `git checkout`/`git reset`
can always undo it. `--keep-existing` leaves your project's own files exactly as they are.

Review a migration like a dependency upgrade. Today's remappings may have been compiling some
dependencies against versions they never pinned; under spm each uses its own pins. Every
difference is a real version change that `spm tree --duplicates` explains.

## Proof so far

| | spark-deployments | diamond-pau | spark-spells |
|---|---|---|---|
| Cold `spm migrate` | 13 s | 21 s | 40 s |
| Remappings in contract metadata | 51 → **0** | 49 → **0** | 60 → **0** |
| Build with real forge | **all 17 contracts byte-identical** to the original build | 42 of 43 identical | needs two pin fixes |
| Clean `spm install` from an empty store | 7,750 files, byte-identical | — | — |

- **`diamond-pau`:** the one changed contract builds LayerZero code against the dependencies
  LayerZero itself declares, instead of the ones `diamond-pau`'s remappings substituted.
- **`spark-spells` and `diamond-pau` build errors:** the remaining failures are struct-type
  conflicts between libraries that pin different forge-std / `v4-core` commits. Current forge
  reports exactly the same errors. They are fixed by aligning those pins upstream
  (`spark-alm-controller`, `dss-test`, `xchain-helpers`), not by spm.
- **The import scanner** is checked against forge's own `solar`-based parser. Over all 37,841
  Solidity files in these projects and their dependencies (about 92,000 imports), the two agree
  exactly.
- **Tests:** 26 offline end-to-end tests (fixture git repositories and a local npm registry, with
  network access blocked) plus unit tests run in CI on every push.

## Caveats and future work

**Removed: `--release`.** A GitHub *Release* is not part of git, so checking that one exists needs
the GitHub API. Earlier versions silently treated `--release` as `--tag`. It was removed rather than
left misleading; use `--tag`. It can return once spm uses the GitHub API (with a token where
available).

**Windows is untested.** Path handling assumes `/`, symlink handling and its tests are Unix-only,
and spm shells out to `git` and `curl`. Linux is tested (CI runs on Ubuntu); macOS should work
but has not been tested.

**A future Foundry option would simplify spm.**
- **The resolution worker.** spm runs forge's resolution in a separate worker process for one
  reason: `foundry-config` can't load a project's configuration without also reading environment
  variables (including `FOUNDRY_REMAPPINGS`) and the global `~/.foundry/foundry.toml`. A small
  upstream option to skip both would let spm resolve in-process and delete the worker.
- **Built into forge.** The longer-term goal is for forge to call the `spm` library directly
  (`forge build` would then need neither remappings nor `auto_detect_remappings = false`).
- **Timing.** Both upstream steps are deferred until the Spark team has adopted spm.

**Other known limitations:**

- **Pins can conflict across packages.** Every package keeps its own pins, so two libraries that
  exchange structs from different versions of a shared dependency won't compile together until one
  of them aligns its pin. spm surfaces this (`spm tree --duplicates`, `spm why`); it doesn't hide it.
- **`spm explain` and `spm align`** (from the design) aren't built yet. They would map a type error
  to the two conflicting versions, and set a direct dependency's pin to match another package's.
- **Repository names come from whoever claimed them**, so a renamed repository's old name can
  persist. Asking the GitHub API for the current name needs a token, and is future work alongside
  `--release`.
- **Network access goes through `curl` and `git`** instead of a Rust HTTP client. Fine on Linux;
  worth replacing before forge integration.
- **No tests build with a real solc or forge yet**: the end-to-end suite stops at the lockfile and
  `lib/`. A separate CI job that compiles is planned.
- **Not supported:** git LFS and npm alias specs (`npm:`).
- **Symlinks inside packages are ignored, with a warning.** They are not installed and are listed in
  the lockfile (`symlinks`). In practice they are used by tests and scripts, which spm doesn't
  resolve. If a resolved file does import through one, that import is recorded as unresolved
  (`reason = "symlink"`) and warned about, rather than pointing at a file `lib/` doesn't have.
- **Dependencies' tests and scripts** (`test/`, `script/`, `*.t.sol`, `*.s.sol`, `certora/`,
  `examples/`) are installed but not rewritten. You can't import them.

## Repository layout

| Crate | Responsibility |
|---|---|
| `spm-core` | package IDs, tree hash, `spm.toml` / `spm.lock` formats |
| `spm-rewrite` | finding import paths in Solidity, relative paths, byte-span edits |
| `spm-source` | git (your own credentials) and npm registry access |
| `spm-store` | the store: pristine trees, resolution views, local sources, caches, the store lock |
| `spm-install` | building `lib/` from `spm.lock`, verifying tree hashes |
| `spm-resolve` | forge v1.10.1's resolution (in an isolated worker), npm semantics, the lockfile |
| `spm` | the library API forge would call: `add`, `remove`, `update`, `install`, `check`, `migrate`, `gc` |
| `spm-cli` | the `spm` command |

- [`docs/DESIGN.md`](docs/DESIGN.md): the design and every decision behind it.
- [`docs/FINDINGS-repo-survey.md`](docs/FINDINGS-repo-survey.md): the measurements on real projects.
- `research/`: the survey and prototype scripts that produced those findings.
- Tests: `cargo test --workspace`. To also check the import scanner against forge's parser on your
  own projects: `SPM_LEXER_CORPUS=/path/to/project cargo test -p spm-resolve --test lexer_vs_solar`.
