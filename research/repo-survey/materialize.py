# Prototype of `spm install` + user import migration for a submodule-based project.
#
#   materialize.py <orig_root> <out_dir> <mode> <probe> [graph.json]
#
# mode = actual : resolve every import the way forge does today (top-level remappings win)
# mode = own    : Q42 option A, every package resolves imports with its OWN config and pins
#                 (+ package.json workspaces and npm dependencies when its config can't resolve)
#
# Builds <out_dir> with the spm layout (lib/github/<org>/<repo>/<sha12>/, lib/npm/<name>/<ver>/),
# rewriting every import reachable from the project's src/test/script into a relative path.
# Writes <out_dir>/spm-report.json. If graph.json (probe output) is given in `actual` mode, every
# resolution is checked against forge's own graph.
import glob, json, os, re, shutil, subprocess, sys, tarfile, collections

orig = os.path.realpath(sys.argv[1]); out = os.path.realpath(sys.argv[2]); mode = sys.argv[3]; probe = sys.argv[4]
graph = json.load(open(sys.argv[5])) if len(sys.argv) > 5 else None
npm_store = os.path.join(os.path.dirname(out), 'npm-store')
ALIASES = {'marsfoundation': 'sparkdotfi', 'makerdao': 'sky-ecosystem', 'morpho-labs': 'morpho-org'}  # findings F2

# ---------- packages ----------
def git_pkg_root(p):  # absolute dir of the innermost git checkout containing p ('' = project)
    d = p if os.path.isdir(p) else os.path.dirname(p)
    while d.startswith(orig) and d != orig:
        if os.path.exists(os.path.join(d, '.git')): return d
        d = os.path.dirname(d)
    return orig

_ident = {}
def pkg_of(p):
    """-> (package id, package dir) for an absolute original path."""
    if p.startswith(npm_store + os.sep):
        name_ver = os.path.relpath(p, npm_store).split(os.sep)
        n = 3 if name_ver[0].startswith('@') else 2
        return 'npm/' + '/'.join(name_ver[:n]), os.path.join(npm_store, *name_ver[:n])
    d = git_pkg_root(p)
    if d == orig: return '', orig
    if d not in _ident:
        g = lambda *a: subprocess.run(['git', '-C', d, *a], capture_output=True, text=True).stdout.strip()
        url = re.sub(r'^(https://github.com/|git@github.com:)', '', g('config', '--get', 'remote.origin.url').lower()).removesuffix('.git').rstrip('/')
        org, repo = url.split('/')[-2:]
        _ident[d] = f'github/{ALIASES.get(org, org)}/{repo}/{g("rev-parse", "HEAD")[:12]}'
    return _ident[d], d

def new_path(p):
    pid, pdir = pkg_of(p)
    inner = os.path.relpath(p, pdir)
    return inner if pid == '' else os.path.join('lib', pid, inner)

# ---------- remappings (forge-equivalent, via probe) ----------
_remaps = {}
def remaps(br):
    if br not in _remaps:
        o = subprocess.run([probe, br, '--remaps-only'], capture_output=True, text=True).stdout
        rs = []
        for r in json.loads(o or '[]'):
            head, tgt = r.split('=', 1)
            ctx, name = head.split(':', 1) if ':' in head else ('', head)
            rs.append((ctx, name, tgt))
        _remaps[br] = rs
    return _remaps[br]

def build_root(p, pdir):  # nearest foundry.toml inside the package (monorepo subpackages)
    d = os.path.dirname(p)
    while d.startswith(pdir):
        if os.path.exists(os.path.join(d, 'foundry.toml')): return d
        if d == pdir: break
        d = os.path.dirname(d)
    return pdir

def apply_remap(br, file_rel, imp):
    cands = [(c, n, t) for c, n, t in remaps(br) if file_rel.startswith(c) and imp.startswith(n)]
    if not cands: return None
    c, n, t = max(cands, key=lambda x: (len(x[0]), len(x[1])))
    rest = imp[len(n):]
    p = os.path.normpath(os.path.join(br, t, rest))
    if not os.path.exists(p) and rest.startswith('contracts/') and t.rstrip('/').endswith('contracts'):
        p = os.path.normpath(os.path.join(br, t, rest[len('contracts/'):]))
    return p if os.path.exists(p) else None

# ---------- npm (own mode only) ----------
def nearest_package_json(p, pdir):
    d = os.path.dirname(p)
    while d.startswith(pdir):
        f = os.path.join(d, 'package.json')
        if os.path.exists(f): return f
        if d == pdir: break
        d = os.path.dirname(d)

_ws = {}
def workspaces(pdir):  # npm/yarn workspace package name -> folder, for the whole repo
    if pdir not in _ws:
        m = {}
        for f in glob.glob(os.path.join(pdir, '**', 'package.json'), recursive=True):
            if '/node_modules/' in f or '/lib/' in f[len(pdir):]: continue
            try: name = json.load(open(f)).get('name')
            except Exception: continue
            if name: m[name] = os.path.dirname(f)
        _ws[pdir] = m
    return _ws[pdir]

_npm_ver = {}
def npm_install(name, rng):
    key = (name, rng)
    if key not in _npm_ver:
        r = subprocess.run(['npm', 'view', f'{name}@{rng}', 'version', '--json'], capture_output=True, text=True)
        vs = json.loads(r.stdout or 'null')
        ver = vs[-1] if isinstance(vs, list) else vs
        dest = os.path.join(npm_store, name, ver)
        if not os.path.exists(dest):
            tmp = os.path.join(npm_store, '.tmp'); os.makedirs(tmp, exist_ok=True)
            tgz = subprocess.run(['npm', 'pack', f'{name}@{ver}', '--silent'], cwd=tmp, capture_output=True, text=True).stdout.strip().split('\n')[-1]
            with tarfile.open(os.path.join(tmp, tgz)) as t:
                for m in t.getmembers():
                    if m.isfile() and m.name.startswith('package/'):
                        m.name = m.name[len('package/'):]; t.extract(m, dest, filter='data')
        _npm_ver[key] = (ver, dest)
    return _npm_ver[key]

def npm_resolve(p, pdir, imp):
    for name, d in sorted(workspaces(pdir).items(), key=lambda x: -len(x[0])):
        if imp.startswith(name + '/'):
            t = os.path.join(d, imp[len(name) + 1:])
            if os.path.exists(t): return t, f'workspace {name}'
    pj = nearest_package_json(p, pdir)
    if not pj: return None, None
    j = json.load(open(pj))
    deps = {**j.get('devDependencies', {}), **j.get('dependencies', {}), **j.get('peerDependencies', {})}
    for name in sorted(deps, key=len, reverse=True):
        if imp.startswith(name + '/') and not deps[name].startswith('workspace:'):
            ver, dest = npm_install(name, deps[name])
            t = os.path.join(dest, imp[len(name) + 1:])
            if os.path.exists(t): return t, f'npm {name}@{deps[name]} -> {ver}'
    # Phantom dependency: not declared, but npm's hoisted node_modules would provide it through a
    # declared dependency's own dependencies. Breadth-first, like node_modules hoisting.
    frontier = [(n, r) for n, r in deps.items() if not r.startswith('workspace:')]
    seen_ = set()
    for _ in range(3):
        nxt = []
        for n, r in frontier:
            if (n, r) in seen_: continue
            seen_.add((n, r))
            try: ver, dest = npm_install(n, r)
            except Exception: continue
            sub = json.load(open(os.path.join(dest, 'package.json')))
            for n2, r2 in {**sub.get('dependencies', {}), **sub.get('peerDependencies', {})}.items():
                if imp.startswith(n2 + '/'):
                    v2, d2 = npm_install(n2, r2)
                    t = os.path.join(d2, imp[len(n2) + 1:])
                    if os.path.exists(t): return t, f'PHANTOM npm {n2}@{r2} -> {v2} (via {n})'
                nxt.append((n2, r2))
        frontier = nxt
    return None, None

# ---------- resolution ----------
def resolve(p, imp):
    """-> (absolute target, how) for import `imp` in original file `p`."""
    pid, pdir = pkg_of(p)
    if imp.startswith('.'):
        t = os.path.normpath(os.path.join(os.path.dirname(p), imp))
        if mode == 'actual':  # forge re-applies remappings to relative results (spells' lib/openzeppelin hack)
            r = apply_remap(orig, os.path.relpath(p, orig), os.path.relpath(t, orig))
            if r and r != t: return r, 'relative+remap'
        return (t, 'relative') if os.path.exists(t) else (None, None)
    if pid.startswith('npm/'):
        return npm_resolve(p, pdir, imp)
    br = orig if mode == 'actual' else build_root(p, pdir)
    t = apply_remap(br, os.path.relpath(p, br), imp)
    if t: return t, 'remapping'
    for cand in [os.path.join(br, 'lib', imp)]:
        if os.path.exists(cand): return os.path.normpath(cand), 'libs dir'
    d = os.path.dirname(p)  # forge: absolute import inside a nested library (include paths)
    while d.startswith(pdir if mode == 'own' else orig):
        if os.path.exists(os.path.join(d, imp)): return os.path.normpath(os.path.join(d, imp)), 'absolute (include path)'
        if d == orig: break
        d = os.path.dirname(d)
    if mode == 'own' and pid:
        return npm_resolve(p, pdir, imp)
    return None, None

# ---------- BFS + rewrite ----------
IMP = re.compile(r'(^[ \t]*import\b[^;"\']*?["\'])([^"\']+)(["\'])', re.M)
if os.path.exists(out): shutil.rmtree(out)
queue = collections.deque(); seen = set()
for top in ('src', 'test', 'script'):
    for f in glob.glob(os.path.join(orig, top, '**', '*.sol'), recursive=True):
        queue.append(os.path.realpath(f))
seen.update(queue)
report = {'unresolved': [], 'how': collections.Counter(), 'files': 0, 'mismatch_vs_forge': []}
forge_edges = {n['path']: set(n['imports']) for n in graph['nodes']} if graph else None
while queue:
    p = queue.popleft(); report['files'] += 1
    src = open(p, encoding='utf-8', errors='surrogateescape').read()
    np_ = new_path(p)
    def sub(m):
        imp = m.group(2)
        t, how = resolve(p, imp)
        if not t:
            report['unresolved'].append(f'{os.path.relpath(p, orig)}: "{imp}"'); return m.group(0)
        report['how'][how] += 1
        if forge_edges is not None:
            rp, rt = os.path.relpath(p, orig), os.path.relpath(t, orig)
            if rp in forge_edges and rt not in forge_edges[rp]: report['mismatch_vs_forge'].append(f'{rp}: "{imp}" -> {rt}')
        if t not in seen: seen.add(t); queue.append(t)
        rel = os.path.relpath(new_path(t), os.path.dirname(np_))
        if not rel.startswith('.'): rel = './' + rel
        return m.group(1) + rel + m.group(3)
    dst = os.path.join(out, np_); os.makedirs(os.path.dirname(dst), exist_ok=True)
    open(dst, 'w', encoding='utf-8', errors='surrogateescape').write(IMP.sub(sub, src))

pk = collections.defaultdict(int)
for p in seen: pk[pkg_of(p)[0] or '(project)'] += 1
report['packages'] = dict(sorted(pk.items()))
report['how'] = dict(report['how'])
json.dump(report, open(os.path.join(out, 'spm-report.json'), 'w'), indent=1)
print(json.dumps({k: (v if not isinstance(v, list) else len(v)) for k, v in report.items() if k != 'packages'}))
dups = collections.defaultdict(list)
for pid in pk:
    if pid.count('/') >= 3: dups[pid.rsplit('/', 1)[0]].append(pid.rsplit('/', 1)[1])
print('packages:', len(pk) - 1, '| repos at several versions:', {k: v for k, v in dups.items() if len(v) > 1})
