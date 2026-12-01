# Repo survey tools

These scripts produce `docs/FINDINGS-repo-survey.md`. Each takes a cloned repo with all its submodules (`git submodule update --init --recursive`).

```sh
cargo build --release --manifest-path probe/Cargo.toml
P=probe/target/release/probe
$P <repo> > g.json                                     # forge-equivalent resolved import graph
python3 -I analyze.py   <repo> g.json                  # packages, duplicates, import kinds (writes g.json.pkgs.json)
python3 -I overrides.py <repo> g.json $P               # does the top-level project override dependencies' pins?
python3 -I fullpkg.py   <repo> g.json.pkgs.json $P g.json   # unresolvable imports when rewriting whole packages
python3 -I reach.py     <scratch-dir> g.json.pkgs.json # is each pinned commit on the default branch, a tag, or neither?
```

These are approximations for research, not `spm` code. `fullpkg.py` and `overrides.py` reimplement solc's remapping rules (longest context, then longest prefix) in Python.

## Compile experiments

```sh
python3 -I materialize.py <repo> <out> actual|own <probe> [graph.json]   # build the spm layout, rewrite imports
python3 -I compile.py   <solc> <out> [evm] [runs]                        # solc standard JSON, no remappings
python3 -I bytecode_diff.py <outA> <outB> [prefix]                       # deployed bytecode, metadata stripped
python3 -I source_diff.py   <outA> <outB> <file:Contract>                # which dependency sources differ
```

`probe-forge/` links forge's own `foundry-config`, so it reproduces forge's resolution exactly. It needs Rust ≥ 1.100. To match another forge release, change the `rev`, copy that release's `[patch]` section, and use its `Cargo.lock` and `foundry-compilers` version.
