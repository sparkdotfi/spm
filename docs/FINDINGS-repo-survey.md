# Survey: `diamond-pau` and `spark-spells`

What the design (`DESIGN.md`) runs into when applied to two real projects.

## Method

- **Repos.** Both were cloned with all nested submodules (`sky-ecosystem/diamond-pau`, `sparkdotfi/spark-spells`, default branches as of 2026-12-01).
- **Resolution probe.** `forge` and `solc` downloads are blocked in the environment this survey ran in. Instead, `research/repo-survey/probe` replays forge's import resolution with `foundry-compilers` 0.21, the crate forge itself uses. It combines:
  - remappings from `foundry.toml` and `remappings.txt`
  - nested libraries' own remappings, scoped to the library they come from
  - `Remapping::find_many` auto-detection
- **Validation.** The probe resolves **every import in both projects with zero failures.** So the resolved graph below is the graph forge builds.
- **Scripts.** The Python scripts in `research/repo-survey/` analyse the graph.
- **Compilation (added later, see "Compile results" below).** Real `solc` builds of the `spm` layout. A second probe, `probe-forge`, links forge's own `foundry-config` for exact resolution, at three forge versions: each project's CI pin and current master.

## Headline numbers

| | diamond-pau | spark-spells |
|---|---|---|
| Files in the build graph (user files) | 465 (226) | 263 (31) |
| Packages (distinct repo + commit) | 23 | 29 |
| Repos present at more than one commit | OZ ×2, OZ-upgradeable ×2 | OZ ×4, v4-core ×2, LayerZero-v2 ×2, LZ devtools ×2, solidity-bytes-utils ×2 |
| Non-relative imports between packages, inside dependencies | 75 | 64 |
| … resolving to the commit the dependency itself pins | 43 | 31 |
| … **overridden by the top-level project** to another commit | **25** | **16** |
| … that the dependency **can't resolve on its own** | 7 | 17 |
| Relative imports that leave their package (into its own `lib/`) | 0 | 28 |
| Non-relative imports into the same package (e.g. `src/...`) | 13 | 6 |

## Findings

### F1. Today, the top-level project's versions win, implicitly

> **Caveat (from the compile results below):** these counts come from the first, approximate probe, which flattens nested libraries' remappings the way older forge releases do. Current forge (master `f77a94f`) scopes them, and the counts drop to **14** (`diamond-pau`) and **1** (`spark-spells`). The effect is real, but its size depends on the forge version.

A remapping without a context, such as `forge-std/=lib/forge-std/src/`, applies to every file in the build, dependencies included. That's true whether it's written in `foundry.toml` or auto-detected from the top-level `lib/`. The result is that forge already hoists dependencies npm-style: one version per import prefix, chosen by the top-level project. About a third of the imports between packages inside dependencies are silently redirected this way. Examples:

- `dss-test` pins forge-std `978ac6f`, but builds with pau's `bf909b2`.
- `spark-alm-controller` pins OZ v5.0.2, but builds with spells' OZ v5.4.0.
- `nfat`, `grove-basin` and `spark-vaults-v2` all build against pau's OZ v5.0.2, not their own pins.
- spells' `"lib/openzeppelin-contracts/=lib/openzeppelin-contracts/"` exists only to redirect `sparklend-advanced`'s *relative* import of its own OZ submodule.

**This breaks the "keep both versions, cast at the boundary" assumption.** Interfaces can be cast, but structs, enums, user-defined value types and errors can't. Example from `diamond-pau`'s `test/mainnet-fork/ForkTestBase.t.sol`:

```solidity
getChain("mainnet").createSelectFork(_getBlock());
//   ^ StdChains.Chain from forge-std@bf909b2
//                    ^ xchain-helpers' DomainHelpers takes StdChains.Chain from ITS forge-std@e4aef94
```

Under the design's "each package uses its own pins" rule, this is a type error with no cast to fix it. The user would have to fork `xchain-helpers`. Test-helper libraries (forge-std, dss-test, xchain-helpers) are exactly the packages most likely to pass structs across package boundaries.

This raises **Q42**: see `DESIGN.md` §12.

### F2. Repos change their names

Submodule URLs still use old organisation names that GitHub now redirects:
- `marsfoundation` → `sparkdotfi`
- `makerdao` → `sky-ecosystem`
- `morpho-labs` → `morpho-org`

(Checked: `git ls-remote` returns the same HEAD for both names.)

In `spark-spells`, `metamorpho@f5faa9c` is reached under both `morpho-labs/` and `morpho-org/`, and `erc20-helpers` under both `marsfoundation/` and `sparkdotfi/`. Unless names are canonicalised, identical code gets two package IDs.

### F3. npm/yarn workspace monorepos inside GitHub dependencies

LayerZero-v2, LayerZero devtools and Pendle are JavaScript monorepos. They import:

- **Sibling folders by npm workspace package name.** For example, `@layerzerolabs/lz-evm-protocol-v2/...` means `packages/layerzero-v2/evm/protocol/` in the same repo.
- **Packages declared in `package.json`.** LayerZero OApp declares `@openzeppelin/contracts ^4.8.1` and `solidity-bytes-utils ^0.8.0` (the latter as a peer dependency). Today the top-level project injects **OZ v5.0.2** instead.

None of these resolve from the git tree alone. Supporting them means reading `package.json`: the `workspaces` field maps workspace names to folders, and `dependencies`/`peerDependencies` are resolved through npm. Note that resolving LayerZero's own declaration would switch it from OZ v5 to OZ v4.

### F4. Forge already uses include paths, silently

For `diamond-pau`, forge passes `lib/spark-psm` and `lib/grove-basin` to solc as `--include-path`. Those packages use absolute `src/...` imports, so `lib/spark-psm/src/PSM3.sol` gets the source unit name **`src/PSM3.sol`**. That shares a namespace with pau's own `src/`. It's exactly the collision `DESIGN.md` §4 rule 3 forbids, and it's happening in production builds today. Rewriting these imports to relative paths removes it.

### F5. Rewriting every non-test file finds imports that can't be resolved

The test was: resolve every import in every non-test file (excluding `test/`, `script/`, `*.t.sol`, `*.s.sol`) of every package, using only that package's own config.

| | Files | Imports that can't be resolved |
|---|---|---|
| pau | 1,672 | 273 |
| spells | 2,546 | 1,235 |

Sources:
- **`certora/` harnesses** in OZ, OZ-upgradeable, aave-v3-origin and sparklend-v1-core. They import `../munged/` and `../patched/` code generated at verification time, so they can never resolve.
- **`examples/`** in LZ devtools, and `samples/` in Pendle.
- **npm workspace imports** (F3).
- **Genuinely broken source.** `uniswap/v4-periphery`'s `src/UniswapV4DeployerCompetition.sol` imports `@openzeppelin/contracts` without declaring it.

**Conclusion:** failing on an import that can't be resolved would block installing OZ, Aave, Uniswap v4 and LayerZero. "Warn and record" is the only workable option. Excluding `certora/` and `examples/` by default also avoids fetching packages nobody uses.

**Mocks must not be excluded.** `diamond-pau` imports OZ's `contracts/mocks/token/ERC20Mock.sol`.

### F6. Commit rules (Q41)

Across 51 package instances, every pinned commit is reachable from its repo's default branch or a tag, with one exception:
- `pendle-finance/pendle-core-v2-public@b026075` is a **direct** dependency of `spark-spells` and exists only on the branch `chore/npm-age-gate`.

No commit belonged only to a fork. Under the strict rule, `spark-spells` would have to re-pin Pendle; nothing else fails.

### F7. `foundry.lock` is already stale

`diamond-pau`'s `foundry.lock` disagrees with the actual pinned submodule commits for `grove-basin` (`be08b03` vs `a79269a`) and `spark-address-registry` (`b1eafa1` vs `5a6c42c`). `spm migrate` must read the pinned commits from the git tree, not from `foundry.lock`.

### F8. Smaller observations

- Relative imports into a package's own `lib/` (`metamorpho`'s `../../lib/morpho-blue/...`, `spark-alm-controller`'s `../lib/openzeppelin-contracts/...`) are common. `DESIGN.md` §7 step 2 already handles them.
- The same commit reached through several nested paths is common: OZ `dbb6104` sits under two submodule paths in each repo. Deduplicating by commit works.
- `spark-spells` keeps its tests in `src/` (`src/test-harness/`, `src/proposals/**/*.t.sol`). That's fine: user code isn't touched.

## Compile results

### Setup

`research/repo-survey/materialize.py` builds the `spm` layout and rewrites every reachable import to a relative path. `compile.py` compiles the result with the project's solc (0.8.34 for `diamond-pau`, 0.8.25 for `spark-spells`) through standard JSON, with **no remappings and no include paths**. `bytecode_diff.py` compares deployed bytecode with the CBOR metadata stripped. `source_diff.py` shows which sources differ between two builds of a contract.

Validation: built with the resolution of the forge version each project's CI pins, both compile with **0 errors**. Every metadata `remappings` array is `[]`, and the resolved graph matches forge's own graph edge for edge. So the pipeline reproduces the real builds. Moving to the `spm` layout alone changes nothing that matters.

### Results

| Build | diamond-pau (CI: forge v1.7.1) | spark-spells (CI: forge v1.5.1) |
|---|---|---|
| CI forge's resolution | 22 packages, **0 errors** | 26 packages, **0 errors** |
| **Current forge** (master `f77a94f`) | 28 packages, **1 error** | 31 packages, **2 errors** |
| **Option A** (each package uses its own pins) | 30 packages, **1 error** (same as current forge) | 34 packages, **2 errors** (same as current forge) |
| Option A after aligning pins (see below) | 26 packages, **0 errors** | 32 packages, **0 errors** |
| Bytecode vs the CI build (deployable contracts) | 42 of 43 identical | 13 of 17 identical |

### Cross-check against a real `forge build`

Real forge binaries were run at each project's CI version (`forge build --skip test --skip script`):
- `diamond-pau` with v1.7.1, compared against its `spm`-layout build;
- `spark-spells` with v1.5.1, likewise.

**All 57 deployable `src/` contracts have identical bytecode** once metadata is masked (`research/repo-survey/forge_vs_tree.py`):
- 56 match after stripping the trailing CBOR.
- `PAUFactory` embeds 6 child contracts' creation code, each with its own metadata hash. It matches once those hashes are masked too.

The forge artifacts embed **49** (`diamond-pau`) and **60** (`spark-spells`) remappings in every contract's metadata, against the 5 and 4 the projects declare. The `spm` builds embed none.

### F9. Current forge already breaks both projects, with exactly option A's errors

The errors under option A are the same ones current forge produces:

- **`diamond-pau`:** `ForkTestBase.t.sol:205`, `getChain("mainnet").createSelectFork(...)`.
- **`spark-spells`:** the same `StdChains.Chain` error in `SpellRunner.sol:133`, plus a `PoolKey` mismatch inside `spark-alm-controller`'s `UniswapV4Lib.sol:218`.

Both projects build only because their CI pins a forge release that flattens nested remappings. Forge is already moving towards option A's semantics. In other words: **today's builds depend on the forge version**. That's further evidence that resolution must be frozen in the lockfile (`DESIGN.md` §6).

### F10. What option A needs to compile

**`diamond-pau`**
- The struct conflict is between **two libraries**, not between the project and a library. `ForkTestBase` inherits `DssTest`, so `getChain()` returns a `Chain` from `dss-test`'s forge-std (`978ac6f`). `xchain-helpers` takes one from its own forge-std (`e4aef94`).
- Aligning the project's own forge-std pin therefore can't fix it. On their default branches, `dss-test` and `xchain-helpers` have shared a forge-std pin only once: `74cfb77`, in 2023.
- Simulating `dss-test` bumping to `e4aef94` exposed the next layer:
  - `DssInstance`: `dss-allocator` pins a different `dss-test` than the project does.
  - A missing `console.log` overload, because `e4aef94` is older than what the project uses.
- With forge-std and `dss-test` each at a single commit across the tree, the build has **0 errors**. Three OZ commits, two OZ-upgradeable and two erc20-helpers still coexist without trouble, because no types cross between them.

**`spark-spells`**
Two pin changes give **0 errors**:
1. A project-side alignment: pin the project's forge-std to `xchain-helpers`' pin (`6b72d0f`).
2. One upstream bump: `spark-alm-controller` pins `v4-core` at `e50237c`, while its own `v4-periphery` dependency pins `59d3ecf`. `spark-alm-controller` only compiles today because its *own* top-level remapping moves `v4-periphery` onto its `v4-core`. The hoisting in F1 also happens inside dependencies that are themselves top-level projects in their own repos.

**What this says about option A:** every conflict involved test helpers (forge-std, `dss-test`, `xchain-helpers`) or one library pair (`v4-core`/`v4-periphery`). All of them are resolved by pin changes in repos that Sky, Spark or the project itself control.

### F11. Bytecode changes are version changes

**`diamond-pau`:** only `LayerZeroFacet` differs (5,786 → 5,838 bytes). Under option A, LayerZero's `OptionsBuilder` builds with the dependencies LayerZero itself *declares* in `package.json`: OZ `^4.8.1` → 4.9.6 and solidity-bytes-utils 0.8.4. Today, `diamond-pau`'s remappings inject OZ 5.0.2 and solidity-bytes-utils 0.8.3.

**`spark-spells`:** the deployable spell `SparkEthereum_20261119` (21,663 → 21,936 bytes) and its three test contracts differ. `source_diff.py` attributes this to:
- the `v4-core` alignment in F10;
- LayerZero libraries now coming from the npm releases devtools declares (`@layerzerolabs/lz-evm-*-v2` 3.0.168, OZ 5.7.0 `SafeCast`, solidity-bytes-utils 0.8.4) instead of `spark-spells`' injected git checkouts;
- `spark-alm-controller` reading **its own** `spark-address-registry` pin (`89b15d2`) instead of `spark-spells`' (`1772efe`).

The registry versions differ only by added constants. But that last point is the core issue from F1: today, `spark-spells` compiles `spark-alm-controller` against address constants `spark-alm-controller` never pinned.

**Conclusion:** migrating a project to `spm` must be reviewed like a dependency upgrade. `DESIGN.md` §13 criterion 2 already says this.

### F12. npm "phantom" dependencies

LayerZero devtools' `OptionsBuilder.sol` imports `solidity-bytes-utils` without declaring it. npm resolves it only because `@layerzerolabs/lz-evm-messagelib-v2` depends on it and npm lifts it into the shared `node_modules`. The prototype resolves it by searching declared dependencies' own dependencies, breadth-first like npm, and records it as `PHANTOM`. See `DESIGN.md` §6.

### Reproducing

All of this runs from the scripts in `research/repo-survey/` (see its README), plus `probe-forge`. `probe-forge` needs Rust ≥ 1.100. For a given forge release, swap its `rev` and `[patch]` section and use that release's `Cargo.lock`.

## Draft acceptance (spm v0, forge resolver v1.10.1)

Each project was migrated by `spm migrate --apply` on a copy, then by hand: submodules removed, `remappings` deleted, `auto_detect_remappings = false` added. Then `spm check` and real `forge build`.

| | spark-deployments | diamond-pau | spark-spells |
|---|---|---|---|
| Direct dependencies / packages locked | 6 / 43 | 9 / 61 | 22 / 73 |
| Project imports rewritten | 68 in 7 files | 248 | 240 in 27 files |
| Migration time, cold store / warm | 8m22s / 12s | 6m05s / — | ~23m (incl. two aborted runs) / 7m |
| `spm check` | ok | ok | ok, after one manual import fix (see below) |
| `forge build` (v1.10.1) | **success** | 1 error: `createSelectFork` (F10) | 2 errors: `PoolKey`, `createFork` (F10) |
| Deployable bytecode vs original build | **17/17 identical, byte for byte** (no CBOR metadata in this project) | 42/43 identical (metadata masked); `LayerZeroFacet` differs (F11) | not comparable until the F10 fixes |
| Remappings in artifact metadata | 51 → **0** | 49 → **0** | 60 → **0** |
| Clean `spm install` from an empty store | 12,626 files byte-identical, 28s | — | — |

The build errors are exactly the ones predicted in F10: they need the same one project-side pin alignment and one upstream bump. Real forge reports the same errors as the prototype.

### F13. Rewriting every non-test file over-fetches badly

`spark-deployments` locks 43 packages, but its full build (tests and scripts included) compiles files from only **5** of them, and from **none** of the 22 npm packages. The rest are pulled in because LayerZero's monorepo packages have many files nobody imports: chain-specific libraries, hardhat-deploy proxies, Arbitrum/Optimism/Axelar/CCIP integrations. Each of those declares its own npm dependencies, and 5 OZ versions come along with them.

Rewriting only what the project actually reaches would cut this to the packages that are used. See `DESIGN.md` §12.

### F14. Commit-rule cases in the wild

- **Pendle rewrote its default branch.** `main` is now a single squashed commit (2026-11-16) with no shared history. `spark-spells`' direct pin `b026075` ("5.8.4", May 2025) survives only on a leftover branch, with no tag. Under the strict rule, the only valid pin is the new `main`. Re-pinning also changed Pendle's folder layout, so forge's auto-detected `pendle-core-v2-public/` remapping changed meaning, and one `spark-spells` import stopped resolving. That's a live example of auto-detected remappings silently depending on a dependency's layout.
- **A dependency of a dependency pinned to a deleted-branch commit.** `spark-gov-relay@60b57c9` pins `xchain-helpers` at `6be2397` (June 2024), which is on no branch or tag, probably a branch deleted after a squash merge. Through git alone this looks exactly like a fork-network commit. The first draft rejected it unless the user opted in. Decided since: dependencies of dependencies like this are accepted with a warning and recorded in `spm.lock`, and `spm check` reports them.

### F15. Canonical names need the GitHub API

The GitHub API isn't reachable from the environment these runs used, so renamed repositories keep the name their parent recorded: `makerdao/dss-test` rather than `sky-ecosystem/dss-test`, and `marsfoundation/*` rather than `sparkdotfi/*`. The same repository can then appear under two names in one graph. With API access, which needs a token for rate limits, names are canonicalised.

### After the decisions: rewrite only what direct dependencies reach, every import relative

Re-run with `research/acceptance.sh` and forge v1.10.1. The store was warm (pristine trees and views from earlier runs); per-file resolutions started cold.

| | spark-deployments | diamond-pau | spark-spells (Pendle re-pinned) |
|---|---|---|---|
| Packages locked (before → after) | 43 → **18** | 61 → **46** | 73 → **53** |
| Direct dependencies | 6 | 20 | 22 |
| Project imports rewritten (all relative) | 68 in 7 files | 248 in 94 files | 249 in 27 files |
| `migrate` | 37s | 260s | 246s |
| `spm check` | ok | ok | ok, warns about the recorded unreleased `xchain-helpers` commit |
| `forge build` | **success**, 17/17 contracts byte-identical to the original | the 1 predicted error (F10) | the 2 predicted errors (F10) |
| Clean `spm install` from an empty store | 7,750 files byte-identical | — | — |

`diamond-pau` now has 20 direct dependencies, against 9 under the earlier migration. Its project imports reach more packages directly, and each becomes an explicit direct dependency.

### F16. First-migration speed

Cold `spm migrate`, empty store, timed per phase:

| | Before | After | Lockfile |
|---|---|---|---|
| spark-deployments | 86s | **13s** | identical |
| diamond-pau | 330s | **21s** | identical (and identical import edits) |
| spark-spells | 324s | **40s** | identical; npm downloads 1.7 GB → 115 MB |

What it took:
1. **Resolve in place.** Every submodule checkout of the migrating project, at any depth, is registered as a local source. Pristine trees come from its git objects, so nothing is downloaded. A checkout at its pinned commit with nothing modified, untracked or ignored, recursively, is used as the package's resolution view in place. Here all 175–308 checkouts qualified, so no views were built.
2. **A bug: forge's config was reloaded for every project import.** That meant forge's remapping discovery over every submodule ran about 250 times in `diamond-pau`, around 225s of its 330s. It now runs once.
3. **Undeclared-dependency search.** It followed devDependencies of dependencies (which npm never installs) and downloaded whole tarballs to read their `package.json`. It now reads npm's abbreviated registry metadata, follows only `dependencies` and `peerDependencies`, downloads only the package that provides the import, and memoises failures.
4. **Network work in parallel.** The commit-rule history fetches run one thread per repository, and direct GitHub refs resolve in parallel.

What's left is mostly forge's own remapping discovery on the project (3–4s), plus the commit-rule history fetches.

### F17. The import scanner, checked against forge's parser

spm finds import paths with its own small scanner. A test runs it and forge's `solar`-based parser over every `.sol` file in the three Spark projects with all dependencies checked out (37,840 files, about 92,000 imports).

The first run found **155 files** where the scanner missed an import. The cause: a comment ending in `.` just before an import (forge-std's `// TODO Remove import.`) made the scanner take the next `import` for a member access. That check guarded against nothing, since `import` is a reserved word, so it was removed. After the fix the two agree exactly.

Effect on lockfiles: one package per affected project gained a previously missed import rewrite, in OZ-upgradeable's `StatelessUpgradeable.sol` mock and in a Pendle Euler adapter. Neither file is compiled by these projects, which is why no build failed.
