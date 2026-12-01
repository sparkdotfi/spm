# How many packages would be locked if only files reachable from the *direct* dependencies'
# non-test files were resolved (instead of every non-test file of every package)?
#   reach_from_direct.py <project with spm.lock> <SPM_HOME>
import os, re, sys, tomllib
proj, home = sys.argv[1], sys.argv[2]
lock = tomllib.load(open(os.path.join(proj, 'spm.lock'), 'rb'))
pk = {p['id']: p for p in lock['package']}
def pdir(i):
    n, v = i.rsplit('@', 1)
    return os.path.join(home, 'pristine', f'{n}/{v[:12]}' if n.startswith('github/') else f'{n}/{v}')
EXCL = re.compile(r'(^|/)(test|tests|script|scripts|certora|examples|node_modules)(/|$)|\.t\.sol$|\.s\.sol$')
IMP = re.compile(r'^\s*import\s+(?:[^;]*?\bfrom\s+)?["\']([^"\']+)["\']', re.M)
direct = {d['package'] for d in lock['direct'].values()}
queue, seen = [], set()
for i in direct:
    root = pdir(i)
    for dp, _, fs in os.walk(root):
        for f in fs:
            rel = os.path.relpath(os.path.join(dp, f), root)
            if f.endswith('.sol') and not EXCL.search(rel): queue.append((i, rel))
while queue:
    i, f = queue.pop()
    if (i, f) in seen: continue
    seen.add((i, f))
    path = os.path.join(pdir(i), f)
    if not os.path.isfile(path): continue
    table = pk[i].get('imports', {}).get(f, {})
    for imp in IMP.findall(open(path, errors='replace').read()):
        if imp in table:
            t = table[imp]; tid, tpath = t.split(':', 1); queue.append((tid, tpath))
        elif imp.startswith('.'):
            queue.append((i, os.path.normpath(os.path.join(os.path.dirname(f), imp))))
used = {i for i, _ in seen}
print(f'locked today: {len(pk)} packages ({sum(i.startswith("npm/") for i in pk)} npm)')
print(f'reachable from direct deps: {len(used)} packages ({sum(i.startswith("npm/") for i in used)} npm)')
print('dropped:', len(set(pk) - used))
un = [i for i in used if pk[i].get('unreleased')]
print('unreleased commits still reached:', un or 'none')
