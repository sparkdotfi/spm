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
- **Not verified.** No compilation was done here. Bytecode equivalence is still untested.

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
