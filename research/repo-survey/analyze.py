import json, os, re, subprocess, sys, collections
root, js = sys.argv[1], sys.argv[2]
d = json.load(open(js))
nodes = {n['path']: n for n in d['nodes']}

def pkg_root(path):
    p = os.path.dirname(path)
    while p:
        if os.path.exists(os.path.join(root, p, '.git')): return p
        p = os.path.dirname(p)
    return ''
info = {}
def pkg_info(pr):
    if pr not in info:
        g = lambda *a: subprocess.run(['git','-C',os.path.join(root,pr),*a],capture_output=True,text=True).stdout.strip()
        url = g('config','--get','remote.origin.url').lower().removesuffix('.git').rstrip('/')
        url = re.sub(r'^(https://github.com/|git@github.com:)','',url)
        info[pr] = (url, g('rev-parse','HEAD'))
    return info[pr]

IMP = re.compile(r'^\s*import\s+(?:[^;]*?\bfrom\s+)?["\']([^"\']+)["\']', re.M)
pkgs = collections.defaultdict(lambda: {'files':0,'paths':set()})
cats = collections.Counter(); examples = collections.defaultdict(list)
testish = collections.defaultdict(set)
TEST = re.compile(r'(^|/)(test|tests|script|scripts|mocks?|harness(es)?|certora|echidna|fuzz)(/|$)|\.t\.sol$|\.s\.sol$', re.I)
for path, n in nodes.items():
    pr = pkg_root(path)
    if pr == '': continue  # user project
    ident = pkg_info(pr); pk = pkgs[ident]; pk['files'] += 1; pk['paths'].add(pr)
    inner = path[len(pr)+1:]
    if TEST.search(inner): testish[ident].add(inner)
    src = open(os.path.join(root, path), errors='replace').read()
    for imp in IMP.findall(src):
        if imp.startswith('.'):
            tgt = os.path.normpath(os.path.join(os.path.dirname(path), imp))
            c = 'relative, within package' if pkg_root(tgt) == pr else 'relative, ESCAPES package'
        else:
            # find which resolved import corresponds: match by suffix of filename
            cands = [t for t in n['imports'] if t.endswith('/' + imp.split('/')[-1]) or t == imp]
            tgt = cands[0] if len(cands) == 1 else None
            if tgt is None: c = 'non-relative, ambiguous match'
            elif pkg_root(tgt) == pr: c = 'non-relative, into SAME package'
            else: c = 'non-relative, into other package'
        cats[c] += 1
        if len(examples[c]) < 4 and 'within' not in c: examples[c].append(f'{path}: "{imp}"')

print('== packages reached (by repo@commit):', len(pkgs))
byrepo = collections.defaultdict(list)
for (url, sha), v in sorted(pkgs.items()): byrepo[url].append((sha[:12], v['files'], sorted(v['paths'])))
for url, lst in sorted(byrepo.items()):
    print(f'  {url}  x{len(lst)}')
    for sha, f, ps in lst: print(f'     {sha} files={f} at {ps[:3]}{"..." if len(ps)>3 else ""}')
print('== import categories in reached dependency files'); [print(f'  {k}: {v}') for k, v in cats.most_common()]
for k, v in examples.items(): print(' ', k); [print('     ', e) for e in v]
print('== reached dependency files that look like test/script/mock files')
for (url, sha), fs in testish.items(): print(f'  {url}@{sha[:12]}: {len(fs)} e.g. {sorted(fs)[:4]}')
json.dump({f'{u}@{s}': sorted(v['paths']) for (u, s), v in pkgs.items()}, open(js + '.pkgs.json', 'w'), indent=1)
