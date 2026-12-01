# Which dependency files differ between two builds of one contract? Compares the metadata `sources`
# (source unit name -> keccak) with package commits stripped, so moved-but-identical files match.
#   source_diff.py <treeA> <treeB> <file:Contract>
import json, os, re, sys
def srcs(t, key):
    f, c = key.rsplit(':', 1)
    o = json.load(open(os.path.join(t, 'solc-output.json')))
    m = json.loads(o['contracts'][f][c]['metadata'])
    out = {}
    for name, s in m['sources'].items():
        k = re.sub(r'^lib/(github/[^/]+/[^/]+|npm/(@[^/]+/)?[^/]+)/[^/]+/', r'\1/', name)
        ver = re.match(r'^lib/(?:github/[^/]+/[^/]+|npm/(?:@[^/]+/)?[^/]+)/([^/]+)/', name)
        out.setdefault(k, set()).add((ver.group(1) if ver else '-', s['keccak256']))
    return out
a, b = srcs(sys.argv[1], sys.argv[3]), srcs(sys.argv[2], sys.argv[3])
for k in sorted(set(a) | set(b)):
    if a.get(k) != b.get(k):
        fa = {v for v, _ in a.get(k, ())}; fb = {v for v, _ in b.get(k, ())}
        print(f'{k}\n    A: {sorted(fa) or "absent"}   B: {sorted(fb) or "absent"}')
