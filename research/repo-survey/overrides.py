# For every non-relative import inside a dependency: does the consumer's resolution pick the same
# package (repo@commit) the dependency would pick when built on its own?
import json, os, re, subprocess, sys, collections
root, js, probe = sys.argv[1], sys.argv[2], sys.argv[3]
d = json.load(open(js)); nodes = {n['path']: n for n in d['nodes']}
def pkg_root(path):
    p = os.path.dirname(path)
    while p:
        if os.path.exists(os.path.join(root, p, '.git')): return p
        p = os.path.dirname(p)
    return ''
idc = {}
def ident(pr):
    if pr not in idc:
        g = lambda *a: subprocess.run(['git','-C',os.path.join(root,pr),*a],capture_output=True,text=True).stdout.strip()
        url = re.sub(r'^(https://github.com/|git@github.com:)','',g('config','--get','remote.origin.url').lower().removesuffix('.git'))
        idc[pr] = f"{url}@{g('rev-parse','HEAD')[:12]}"
    return idc[pr]
def build_root(path, pr):
    p = os.path.dirname(path)
    while len(p) >= len(pr):
        if os.path.exists(os.path.join(root, p, 'foundry.toml')): return p
        if p == pr: break
        p = os.path.dirname(p)
    return pr
rcache = {}
def remaps(br):
    if br not in rcache:
        out = subprocess.run([probe, os.path.join(root, br), '--remaps-only'], capture_output=True, text=True).stdout
        rs = []
        for r in json.loads(out or '[]'):
            ctx, rest = (r.split(':', 1) if ':' in r.split('=')[0] else ('', r))
            name, tgt = rest.split('=', 1); rs.append((ctx, name, tgt))
        rcache[br] = rs
    return rcache[br]
def resolve(br, file_rel, imp):
    cands = [(c, n, t) for c, n, t in remaps(br) if file_rel.startswith(c) and imp.startswith(n)]
    if cands:
        c, n, t = max(cands, key=lambda x: (len(x[0]), len(x[1])))
        p = os.path.normpath(os.path.join(br, t, imp[len(n):]))
        if not os.path.exists(os.path.join(root, p)) and imp[len(n):].startswith('contracts/') and t.rstrip('/').endswith('contracts'):
            p = os.path.normpath(os.path.join(br, t, imp[len(n) + 10:]))
        return p if os.path.exists(os.path.join(root, p)) else None
    for base in (br, os.path.join(br, 'lib')):
        p = os.path.normpath(os.path.join(base, imp))
        if os.path.exists(os.path.join(root, p)): return p
    return None
IMP = re.compile(r'^\s*import\s+(?:[^;]*?\bfrom\s+)?["\']([^"\']+)["\']', re.M)
def main():
    stats = collections.Counter(); rows = collections.defaultdict(set)
    for path, n in nodes.items():
        pr = pkg_root(path)
        if pr == '': continue
        br = build_root(path, pr)
        for imp in IMP.findall(open(os.path.join(root, path), errors='replace').read()):
            if imp.startswith('.'): continue
            base = imp.split('/')[-1]
            act = [t for t in n['imports'] if t.endswith('/' + base)]
            if len(act) != 1: stats['ambiguous'] += 1; continue
            act = act[0]; own = resolve(br, path[len(br)+1:] if br else path, imp)
            a_id = ident(pkg_root(act))
            if own is None:
                stats['dependency CANNOT resolve it standalone'] += 1; rows['standalone-unresolved'].add(f'{ident(pr)}: "{imp}" -> consumer used {a_id}')
                continue
            o_id = ident(pkg_root(own))
            if o_id == a_id: stats['same package'] += 1
            else:
                stats['consumer OVERRIDES to a different package/commit'] += 1
                rows['override'].add(f'{ident(pr)}: "{"/".join(imp.split("/")[:2])}/..." own={o_id} consumer={a_id}')
    print(dict(stats))
    for k, v in rows.items():
        print('==', k); [print('  ', x) for x in sorted(v)]

if __name__ == '__main__':
    main()
