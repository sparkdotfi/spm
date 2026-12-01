# Resolve every import in every non-test file of each package, using only the package's own config.
import json, os, re, sys, collections, importlib.util
spec = importlib.util.spec_from_file_location('ov', os.path.join(os.path.dirname(__file__), 'overrides.py'))
root, pkgs_json, probe = sys.argv[1], sys.argv[2], sys.argv[3]
sys.argv = [None, root, sys.argv[4], probe]
ov = importlib.util.module_from_spec(spec); spec.loader.exec_module(ov)
TEST = re.compile(r'(^|/)(test|tests|script|scripts)(/|$)|\.t\.sol$|\.s\.sol$')
pk = json.load(open(pkgs_json))
tot = collections.Counter()
for key, paths in sorted(pk.items()):
    pr = paths[0]; files = 0; unres = collections.Counter(); sample = {}
    for dp, dn, fn in os.walk(os.path.join(root, pr)):
        rel = os.path.relpath(dp, root)
        dn[:] = [x for x in dn if not (x in ('lib', 'node_modules', '.git') and True)]
        for f in fn:
            if not f.endswith('.sol'): continue
            path = os.path.join(rel, f); inner = path[len(pr)+1:]
            if TEST.search(inner): continue
            files += 1; br = ov.build_root(path, pr)
            for imp in ov.IMP.findall(open(os.path.join(root, path), errors='replace').read()):
                ok = os.path.exists(os.path.join(root, os.path.dirname(path), imp)) if imp.startswith('.') else ov.resolve(br, path[len(br)+1:] if br else path, imp)
                if not ok:
                    top = inner.split('/')[0]; unres[top] += 1; sample.setdefault(top, f'{inner}: "{imp}"')
    tot['files'] += files; tot['unresolved'] += sum(unres.values())
    if unres: print(f'{key[:-28]}: {files} non-test files, unresolved by top dir: {dict(unres)}'); [print('     e.g.', s) for s in list(sample.values())[:3]]
print(dict(tot))
