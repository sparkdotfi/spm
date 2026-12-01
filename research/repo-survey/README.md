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
