# spm

A Solidity package manager with no remappings and no git submodules.

Every dependency is installed once per exact version, under `lib/github/<org>/<repo>/<sha12>/` or
`lib/npm/<name>/<version>/`. Every import inside it is rewritten to a **relative path**, so editors,
linters and compilers resolve it with no configuration. Compiled metadata carries **no remappings**,
and the same `spm.lock` produces the same bytecode everywhere.

Status: **first draft**. The design is in [`docs/DESIGN.md`](docs/DESIGN.md). The evidence behind it
is in [`docs/FINDINGS-repo-survey.md`](docs/FINDINGS-repo-survey.md).

## Build

```sh
cargo build --release          # needs Rust 1.100 (pinned in rust-toolchain.toml)
./target/release/spm --help
```

`spm` links forge's own resolution code from **forge v1.10.1**, so dependencies' imports are read
exactly as that forge release reads them. It needs `git` and `curl` on `PATH`.

## Use

```sh
spm add foundry-rs/forge-std                            # tip of the default branch
spm add OpenZeppelin/openzeppelin-contracts --tag v5.0.2 --name oz
spm add npm:@openzeppelin/contracts --version 5.0.2
spm install                                             # rebuild lib/ from spm.lock (never resolves)
spm tree --duplicates                                   # repositories installed at several versions
spm why forge-std                                       # which chains pull a package in
spm check                                               # project rules + lib/ matches spm.lock
spm -q update                                           # -q: warnings only; -v / -vv: more detail
spm gc --keep ../other-project                          # free the store (~/.spm) of what no listed project uses
```

In your own code, import **only direct dependencies** (those in `spm.toml`), and always with relative paths:

```solidity
import { Test } from "../lib/github/foundry-rs/forge-std/15b2df92a05d/src/Test.sol";
```

and set this in `foundry.toml`:

```toml
[profile.default]
auto_detect_remappings = false   # spm: imports are relative; no remappings
```

### Migrating a submodule project

```sh
git submodule update --init --recursive
spm migrate            # writes spm.toml, spm.lock, installs lib/, lists import changes in spm-migrate.json
spm migrate --apply    # ...and rewrites the project's imports (a one-time migration aid)
```

Then remove the submodules, delete `remappings`/`remappings.txt`, add `auto_detect_remappings = false`,
and run `spm check` and `forge build`.

## Layout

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

`research/` holds the survey and prototype scripts behind the findings.
