# spm: design

A Solidity package manager with no remappings and no git submodules.

Status: draft, design agreed, no implementation yet.

## 1. Goals

1. **The same lockfile gives the same bytecode,** CBOR metadata included, on any machine.
2. **No remappings, ever.** `settings.remappings` in every artifact's metadata is `[]`.
3. **Portable code.** Every import in an installed package is a relative path, so editors, linters and compilers resolve it with no configuration.
4. **npm-style workflow.** Packages are installed only through `spm`, all package work happens at install time, and `lib/` is regenerated rather than committed.
5. **Installing is stable.** Adding a package never changes the metadata of contracts that already compile.
6. **Built to move into forge.** Library crates with a thin CLI, built on `foundry-compilers` and `solar`.

## 2. Non-goals

- Being a drop-in for existing projects. Users fix their own imports; `spm` **never rewrites user code**.
- Remappings, include paths, or any other search-path mechanism, including in user projects.
- Merging different versions of a package into one. Different commits are different packages (see §6).
- Local-path or unpublished dependencies, and overrides that point at them.
- Installing a subfolder of a repo. A package is always the whole repo or the whole npm tarball.
- Git LFS. Symlinks inside packages are ignored with a warning: never installed, listed in the lockfile (`symlinks`), and an import through one (a symlinked file, or a file inside a symlinked folder) is recorded as unresolved with `reason = "symlink"`. Packages use them in tests and scripts, which aren't resolved; LayerZero-v2, for example, symlinks Move files between chains. npm tarball links are skipped with a warning.
- Recovering packages whose upstream has disappeared.
- Making dependencies' own tests and scripts compile.

## 3. Sources and package identity

Only two sources are supported: **GitHub** and **npm**.

A package's identity is its source plus an exact version. Names are not deduplicated: two identical trees from different sources are two packages.

| Source | Identity | Folder |
|---|---|---|
| GitHub | `org/repo` + commit SHA | `lib/github/<org>/<repo>/<sha12>/` |
| npm | package name + exact version | `lib/npm/<name>/<version>/` (scoped: `lib/npm/@scope/name/<version>/`) |

- `<sha12>` is the first 12 hex characters of the commit. If two commits of the same repo in one graph share a prefix, that's a hard error. Names are never lengthened automatically, because that would make a folder's name depend on the rest of the graph.
- Tags never appear in folder names: tags can be moved, and may not exist.
- GitHub `org` and `repo` are **whatever they were claimed as**, lowercased: by the user in `spm.toml`, or by a parent package's `.gitmodules`. No GitHub API is needed.
- **A commit is the same code under any name**, so within a lockfile the first claim of a commit wins: names already in the lockfile, then `spm.toml`, then dependencies. A renamed or transferred repository (`marsfoundation/x` vs `sparkdotfi/x`, findings F2/F15) reached at the same commit is therefore one package, not two copies with incompatible types.

### 3.1 Requesting a version

| Request | Resolves to |
|---|---|
| GitHub, no ref | the commit at the tip of the default branch |
| GitHub, `tag = "v5.0.2"` | the commit the tag points to (annotated tags are peeled) |
| GitHub, `commit = "<sha>"` | that commit, after the checks in §3.2 |
| npm, no version | the `latest` dist-tag |
| npm, `version = "5.0.2"` | that exact version |

Whatever a request resolves to is frozen in the lockfile. `install` never resolves anything again; only `add` and `update` do.

### 3.2 Which commits are accepted

GitHub serves any commit in a repo's **fork network** under the parent repo's URL. Without a check, `github/OpenZeppelin/openzeppelin-contracts/<sha>` could be an attacker's fork commit.

- **Direct dependencies:** the commit must be reachable from a tag or from the default branch of the named repo. This also enforces "no depending on unmerged work". The exception is explicit, per dependency: `spm add … --commit <sha> --allow-unreleased` saves `allow_unreleased = true` in `spm.toml`. The commit is then accepted like an unreleased dependency of a dependency: warned about, recorded (`unreleased`), and reported by `spm check`. If the line is removed, the next re-lock rejects the commit. `spm migrate` sets `allow_unreleased = true` automatically, but only on the dependencies whose submodule pin is unreleased, and warns about each one by name so it can be moved to a released commit later. The project already builds against those commits, so refusing to migrate would only block the move; every other dependency keeps the rule. The lockfile it writes is exactly what re-locking the saved `spm.toml` gives.
- **Dependencies of dependencies:** a commit on no tag or default branch is **accepted with a warning**, recorded in the lockfile (`unreleased`), and reported by `spm check`. The user can't fix someone else's pin short of forking, and the tool should curb behaviour without making existing packages unusable. A real case: `spark-gov-relay` pins `xchain-helpers` at a deleted-branch commit (findings F14). Through git alone, a deleted-branch commit is indistinguishable from a fork-network commit.
- A commit that is only reachable through the fork network is always rejected.

## 4. Project layout and rules

```
project/
├── spm.toml          # manifest (committed)
├── spm.lock          # lockfile (committed)
├── foundry.toml      # must contain: auto_detect_remappings = false
├── src/  test/  script/
└── lib/              # generated by `spm install`, gitignored
    ├── github/OpenZeppelin/openzeppelin-contracts/5f2a1b3c4d5e/...
    └── npm/@openzeppelin/contracts/5.0.2/...
```

Rules for user code, all enforced by `spm check` (§9):

1. Every import is relative (`./`, `../`), including imports of the project's own files. A non-relative import depends on the compiler's base path (a `lib/...` or `src/...` import resolves only when the base path is the project root), which breaks portability. `migrate` and `update` always write relative imports, and `spm check` rejects any other kind.
2. No remappings anywhere: none in `foundry.toml`, no `remappings.txt`, and `auto_detect_remappings = false`.
   The flag must stay: forge would otherwise invent remappings from what it finds in `lib/`.
   `lib/` stays in forge's `libs` so forge keeps treating it as third-party code (coverage, warnings, lint).
3. No `include_paths`. A search root lets one file be reached under two source unit names, so it compiles twice and its types don't match.
4. User code imports only **direct** dependencies listed in `spm.toml`. Importing a package that is only a transitive dependency is an error, like pnpm's strict mode.

## 5. Manifest: `spm.toml`

```toml
[spm]
version = "1"            # required spm major version
forge = ">=1.3.0"        # optional: required forge version range, enforced by spm

[dependencies]
# The key is only a label for CLI commands (`spm remove forge-std`).
# Imports always use the folder path, never this key.
forge-std = { github = "foundry-rs/forge-std" }
openzeppelin-contracts = { github = "OpenZeppelin/openzeppelin-contracts", tag = "v5.0.2" }
morpho-blue = { github = "morpho-org/morpho-blue", commit = "8c3a1f0e..." }
oz-npm = { npm = "@openzeppelin/contracts", version = "5.0.2" }
```

`spm.toml` is deliberately not part of `foundry.toml`.

## 6. Resolution

Resolution runs only in `add` and `update`. Its output is frozen in the lockfile.

For each package, `spm` builds a **resolution table**: import prefix → (target package, path inside it). It is computed by emulating how `forge build` would resolve imports **if the package were the root project**, using `foundry-compilers` linked into `spm`. The resolution logic is therefore fixed by `spm`'s version, not by whichever forge is installed. Inputs:

- the package's `foundry.toml` remappings (default profile) and its `remappings.txt`
- forge's auto-detected remappings over the package's `lib/`. For this, `spm` fetches its submodules at their pinned commits.
- `.gitmodules` plus the commits the submodules are pinned to, read from the git tree
- for npm packages, and for GitHub repos that have a `package.json`: `dependencies` and `peerDependencies`, which resolve imports through `node_modules`
- npm/yarn **workspaces**: the `workspaces` field maps a workspace package name (e.g. `@layerzerolabs/lz-evm-protocol-v2`) to a folder in the same repo, so the import resolves to the package itself (findings F3)
- context-specific remappings (`context:prefix=target`), so the table is keyed by (context, prefix)

- **Phantom npm dependencies:** an import of an npm package that isn't declared, but that npm's shared `node_modules` would provide through a declared dependency's own dependencies, is resolved the same way, breadth-first. It is recorded as `phantom` in the lockfile and warned about (findings F12).

"Emulating forge" means `spm`'s own embedded, pinned copy of forge's resolution logic, never whichever forge is installed. It runs in a **worker subprocess** with a cleared environment and an empty home. forge's configuration also reads the global `~/.foundry/foundry.toml` and `FOUNDRY_*`/`DAPP_*` variables (including `FOUNDRY_REMAPPINGS`), and none of those may influence a lockfile. `spm`'s own process environment is never modified. A `foundry-config` option to skip them would remove the worker; that upstream change is deferred until after the Spark team's acceptance. Forge's semantics change between releases: the same project resolves differently under forge v1.5.1, v1.7.1 and current master (findings F9). The table frozen in the lockfile is what makes the result independent of forge versions.

Each resolved target becomes a package ID:

| Remapping target lands in… | Becomes |
|---|---|
| a submodule path | `github/<org>/<repo>` at the pinned commit. A submodule URL that isn't on GitHub is an error. |
| `node_modules/<name>` | `npm/<name>` at the highest version matching the declared range, at resolve time |
| a path inside the package itself (e.g. `src/`) | the package itself |

Rules:

- **Different versions are never merged.** If A pins OZ at `abc` and B pins it at `def`, both are installed, and any type mismatch is the developer's to resolve with an explicit cast. Identical IDs share a single folder.
- **Once a package ID is in the lockfile, its table is reused and never recomputed,** even if, for example, a newer npm version now matches one of its ranges. Only `spm update` re-resolves.
- Together these make an installed package's content a pure function of (its upstream source, `spm` major version). It is byte-identical in every project that installs it.

### 6.1 Duplicates and type conflicts (decided: Q42 option A)

Each package uses **its own pins**. There is no automatic merging and no override mechanism. Findings F1 shows what today's remappings do instead: the top-level project silently redirects about a third of the imports between dependencies to other commits.

Why this is right for Solidity:
- Cargo, Go and npm merge two versions only when the publisher has promised compatibility through semver.
- Solidity packages make no such promise, and an audited exact commit matters more than a version range.
- So "never merge" is the strict form of what those ecosystems do.

Consequences:
- **Interfaces** can be cast across copies of a package. **Structs, enums, user-defined value types and errors can't.** For example, forge-std's `StdChains.Chain` passed into `xchain-helpers`.
- **The project can always line up with a dependency.** Pinning your direct dependency to the same commit a library pins puts both in one folder, so their types are identical. This is choosing a compatible version, not overriding one.
- If two dependencies expose types from *different* pins of the same repo and your code connects them, the fix is upstream: one of them bumps its pin. The tool surfaces this incompatibility instead of hiding it.

The tool must make this easy to act on:
- `spm add`, `spm check` and `spm tree --duplicates` list every repo installed at more than one commit, and which packages pull in each.
- `spm explain` (also run automatically when `forge build` fails) maps solc type-mismatch errors back to packages. For example: "`StdChains.Chain` from forge-std@e4aef94 (via xchain-helpers) vs forge-std@bf909b2 (your direct dependency): pin forge-std to e4aef94, or ask xchain-helpers to upgrade."
- `spm align <name> --to-match <package>` sets a direct dependency's pin to the commit another package uses. It's a convenience, not an override.

## 7. Rewriting

Rewriting happens when a package is installed. It applies to every **non-test file of each direct dependency** (the only packages project code may import, §4 rule 4), and to **every file those reach**, in any package and whether or not it looks like a test file. Files nothing reaches are installed untouched, and nothing is fetched for their imports. So every import a user may write is already resolved, and the lockfile depends only on `spm.toml`. Per-file resolutions don't depend on the project, so they are cached per package in the store (`meta/resolutions/`).

Excluded files:
- files under the package's configured `test`/`script` folders (default `test/`, `script/`)
- `tests/`, `scripts/`, `certora/` and `examples/` folders
- files ending in `*.t.sol` or `*.s.sol`

`mocks/` is deliberately **not** excluded: projects import OZ's `contracts/mocks/` (findings F5).

Excluded files are copied unchanged, and nothing is fetched for their imports.

Algorithm, for each import in each non-test `.sol` file:

1. Find the import paths with spm's own small scanner (`spm-rewrite`), which understands comments, strings and the `import` keyword. A test compares it with forge's own `solar`-based parser over a corpus and fails on any difference. Over the three Spark projects with every dependency checked out (37,841 files, 91,999 imports) they agree exactly. The comparison found one scanner bug, a comment ending in `.` just before an import, now fixed.
2. Resolve the import string against the package's **original** layout:
   - A relative import that lands inside the package itself is kept. Its form is normalised (step 3).
   - A relative import that leaves the package itself (e.g. `../lib/forge-std/src/Test.sol` into a submodule), or a non-relative import, is resolved by the longest prefix match in the resolution table.
3. Compute the path from the importing file's folder to the target file. Always use `/`, and always start with `./` or `../`. Without that prefix, solc would treat the path as non-relative.
4. Replace **only the byte span of the path string**. Every other byte stays as it was.
5. If an import can't be resolved: leave it untouched, record it under `unresolved` in the lockfile, and warn. Never fail. Failing would block OZ, Aave, Uniswap v4 and LayerZero, which all ship files that can't be resolved, such as Certora harnesses and undeclared imports (findings F5). `spm check` reports it if user code reaches such a file.

Because a file's source unit name decides how relative imports resolve, every file in `lib/` ends up with a source unit name `lib/<source>/<id>/<path>`. This holds no matter how the user's code reaches it.

The rewrite algorithm is part of the bytecode. Any change to it requires a major `spm` version bump. The lockfile records that major version.

## 8. Lockfile: `spm.lock`

```toml
format = 1
spm = 1                                   # spm major version: fixes the rewrite algorithm

[[package]]
id = "github/OpenZeppelin/openzeppelin-contracts/5f2a1b3c4d5e"
commit = "5f2a1b3c4d5e..."                # full 40-character SHA
requested = { tag = "v5.0.2" }            # direct dependencies only
pristine = "sha256-…"                     # tree hash of the extracted upstream archive
installed = "sha256-…"                    # tree hash after rewriting

[package.resolution]
"@openzeppelin/contracts/" = { package = "github/OpenZeppelin/openzeppelin-contracts/5f2a1b3c4d5e", path = "contracts/" }
"forge-std/" = { package = "github/foundry-rs/forge-std/1714bee72e28", path = "src/" }

[[package]]
id = "npm/@openzeppelin/contracts/5.0.2"
integrity = "sha512-…"                    # npm registry tarball integrity
pristine = "sha256-…"
installed = "sha256-…"
```

**Tree hash.** The paths are sorted by byte order. Each file is encoded as `path NUL len NUL contents` and hashed with SHA-256. File modes and the `.git` folder are ignored.

The hash is always computed over the **extracted tree**, never over the archive file: GitHub's archive bytes aren't stable. Downloading archives instead of cloning also avoids `core.autocrlf` changing line endings, which would change the keccak hashes in metadata.

## 9. Install and the store

- `spm install` makes `lib/` exactly match the lockfile. It adds missing packages and removes anything not listed.
- **Draft:** GitHub packages are fetched with the user's `git`: a shallow fetch of the exact commit, then `git archive`. A separate history-only fetch (`--filter=tree:0`) checks the commit rule. npm packages come as registry tarballs, verified against their `integrity`. Archive downloads (codeload) can replace the git fetch later; the tree hash makes the method irrelevant.
- Store (`$SPM_HOME`, default `~/.spm`): `git/` bare repos, `pristine/` upstream trees, `views/` packages with their submodules mounted (forge resolution only), `installed/<tree hash>/` each package's rewritten tree, built once when it is locked and copied by `install`, and `meta/` per-package caches (submodule mounts, file resolutions).
- **Private repos** are fetched with the user's own `git` setup (credential helper or SSH): a shallow fetch of the exact commit, then `git archive`. Access is the user's responsibility. Because hashes are over the extracted tree, the fetch method never affects the result.
- A global content-addressed store at `~/.spm/store/<installed-hash>/` holds rewritten trees. `lib/` gets **copies**, or reflinks where the filesystem supports them.
  - Never symlinks: a symlinked folder would break the `../` structure for IDEs.
  - Never hardlinks: editing a file in `lib/` would silently corrupt the store.
- `pristine` is verified after every download, and `installed` after every rewrite. A mismatch is a hard error.
- One process uses a store at a time: `spm` takes an exclusive lock on `$SPM_HOME/.lock`, and a second process waits (with a message) instead of racing it.
- `spm.lock` is validated on load and when written: two packages may never share an installed folder (two commits of one repository sharing their first 12 characters). That is a hard error, never a silent overwrite.

## 10. CLI

| Command | Purpose |
|---|---|
| `spm add <source> [--tag|--commit [--allow-unreleased]|--version]` | resolve, lock and install a direct dependency (`release` was removed: checking that a GitHub Release exists needs the GitHub API, and silently treating it as a tag was misleading) |
| `spm remove <name>` | drop a direct dependency, then prune whatever is no longer needed |
| `spm update [name]` | re-resolve direct dependencies to their requested refs (or the new default-branch tip), and **point the project's imports at the new versions**: same path, new folder, same import style. Files that no longer exist in the new version are reported and left alone. `remove` reports imports into the removed package. |
| `spm install` | rebuild `lib/` from the lockfile; never resolves |
| (setup) | there is no `spm init`: `add`, `remove`, `update` and `install` add spm's generated paths to `.gitignore` and, once the project uses no submodules or remappings, set `auto_detect_remappings = false` in `foundry.toml`. Idempotent; settings only, never code; otherwise a note points to `migrate` |
| `spm tree` | print the dependency graph |
| `spm why <package-id>` | show the dependency chain that requires a package |
| `spm gc [--keep <project>...]` | remove from the store everything not used by this project's `spm.lock` or the `--keep` projects' (pristine and built trees, views, caches, and git caches of unused repositories) |
| `spm check` | verify the project rules (§4) and, after a build, that metadata contains no remappings |
| `spm migrate [--keep-existing]` | convert a submodule-plus-remappings project completely: lock and install (submodules pinned to unreleased commits get `allow_unreleased = true`, with a warning each), rewrite the project's imports, remove the submodules, drop `remappings`/`include_paths` from `foundry.toml` and set `auto_detect_remappings = false`, delete `remappings.txt`, update `.gitignore`, run `check`. Requires committed tracked files; never commits. `--keep-existing` only writes `spm.toml`, `spm.lock`, `lib/` and the import report |

`spm check` verifies:
- `foundry.toml` has `auto_detect_remappings = false`, no `remappings`, and no `include_paths`; there is no `remappings.txt`
- every user import is relative or starts with `lib/`, targets an installed package, and that package is a direct dependency
- `lib/` matches the lockfile. A quick check uses a stamp file; `--deep` re-hashes the files.
- warning if `solc` or `evm_version` aren't pinned in `foundry.toml`: they change bytecode independently of `spm`
- if `out/` exists: every artifact's metadata has `settings.remappings == []`, and every source unit is under the project or a locked package

## 11. Crates

| Crate | Responsibility | Depends on |
|---|---|---|
| `spm-core` | package IDs, tree hash, `spm.toml` / `spm.lock` formats | — |
| `spm-rewrite` | finding import paths in Solidity, relative paths, byte-span edits | — |
| `spm-source` | git (the user's own credentials) and npm registry access | core |
| `spm-store` | the store (`$SPM_HOME`, default `~/.spm`): pristine trees, resolution views, local sources, per-package caches | core, source |
| `spm-install` | materialising `lib/` from `spm.lock`, verifying tree hashes | core, rewrite, store |
| `spm-resolve` | forge v1.10.1's resolution (in an isolated worker process), npm fallback, the lockfile closure | core, rewrite, source, store, install |
| `spm` | the library API: `add`, `remove`, `update`, `install`, `check`, `migrate`, returning reports; `project` holds everything about the project's own imports | all of the above |
| `spm-cli` | the `spm` binary: argument parsing and printing only | spm |

Each crate is usable on its own. forge would call the `spm` library directly, so integrating means wiring, not porting.

## 12. Open questions

Q42 is decided: see §6.1. Each package uses its own pins.

Decided after the draft's acceptance runs (findings F13–F15):

- **Unreleased commits in dependencies of dependencies:** warn and record (§3.2).
- **Repository names:** as claimed, merged by commit (§3).
- **Changing a pin:** `spm update` rewrites the project's import paths (§10).

- **How much to rewrite:** only what direct dependencies reach (§7). Locked packages: `spark-deployments` 43 → 18, `diamond-pau` 61 → 46, `spark-spells` 73 → 53.
- **Imports:** all relative, everywhere (§4).

- **Speed of a first migration:** fixed (findings F16). `migrate` resolves in place from the project's own submodule checkouts.

**Smaller open item:** bytecode equivalence verified for `spark-deployments` (identical) and `diamond-pau` (explained difference); `spark-spells` awaits the upstream bump.

## 13. v1 scope and acceptance

In scope: everything above.

Acceptance:
1. `spark-spells` and `sky-ecosystem/diamond-pau`, migrated by hand, build with `spm`.
2. Their bytecode, ignoring metadata, is identical to the original submodule-plus-remappings build *wherever today's build doesn't override a dependency's pins*. Every difference must be explained by a version change listed by `spm tree --duplicates`.
3. Every artifact's metadata has `settings.remappings == []`.
4. Two clean machines with the same lockfile produce identical CBOR metadata.
5. Adding an unrelated package and rebuilding changes no existing artifact's metadata.
