#!/usr/bin/env bash
# Migrate a submodule-based Foundry project with spm on a copy, finish the manual steps, then
# `spm check` and `forge build`.
#   acceptance.sh <original checkout (submodules initialised)> <work dir> <forge binary> [forge build args...]
set -uo pipefail
orig=$1; work=$2; forge=$3; shift 3
spm=${SPM:-$(dirname "$0")/../target/release/spm}
rm -rf "$work" && cp -a "$orig" "$work" && rm -rf "$work/out" "$work/cache"
cd "$work"
echo "== spm migrate --apply"
start=$SECONDS
"$spm" migrate --apply > migrate.log 2>&1 || { tail -5 migrate.log; exit 1; }
echo "migrate took $((SECONDS - start))s"
grep -E "^wrote|^rewrote|^note|warning: (github|npm).*unreleased|warning: [0-9]+ project" migrate.log
echo "== manual steps: remove submodules, drop remappings, auto_detect_remappings = false"
for p in $(git config -f .gitmodules --get-regexp path | awk '{print $2}'); do rm -rf "$p"; done
rm -f .gitmodules remappings.txt
python3 - <<'PY'
import re
s = open('foundry.toml').read()
s = re.sub(r'\nremappings\s*=\s*\[.*?\]\n', '\n', s, flags=re.S)
s = s.replace('[profile.default]\n', '[profile.default]\nauto_detect_remappings = false  # spm: imports are relative; no remappings\n', 1)
open('foundry.toml', 'w').write(s)
PY
echo "== spm check"; "$spm" check
echo "== forge build $*"; "$forge" build "$@" 2>&1 | grep -E "^Error \(|^ *--> |Compiler run" | head -12
