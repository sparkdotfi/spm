#!/usr/bin/env bash
# Migrate a submodule-based Foundry project with spm on a copy (completely, as `spm migrate`
# does), then `spm check` and `forge build`.
#   acceptance.sh <original checkout (submodules initialised)> <work dir> <forge binary> [forge build args...]
set -uo pipefail
orig=$1; work=$2; forge=$3; shift 3
spm=${SPM:-$(dirname "$0")/../target/release/spm}
rm -rf "$work" && cp -a "$orig" "$work" && rm -rf "$work/out" "$work/cache"
cd "$work"
echo "== spm migrate (complete: imports, submodules, foundry.toml, .gitignore, check)"
start=$SECONDS
"$spm" migrate > migrate.log 2>&1 || { tail -5 migrate.log; exit 1; }
echo "migrate took $((SECONDS - start))s"
grep -E "^wrote|^rewrote|^removed|^foundry.toml|^deleted|^\.gitignore|^note|^problem|^spm check|warning: (github|npm).*unreleased" migrate.log
echo "== spm check"; "$spm" check
echo "== forge build $*"; "$forge" build "$@" 2>&1 | grep -E "^Error \(|^ *--> |Compiler run" | head -12
