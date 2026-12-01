# Compare two forge out/ directories contract by contract (creation + deployed bytecode, exact).
#   compare_forge_outs.py <outA> <outB> [prefix=src/]
import glob, json, os, sys
def load(out, pre):
    r = {}
    for f in glob.glob(os.path.join(out, '**', '*.json'), recursive=True):
        try: a = json.load(open(f))
        except Exception: continue
        tgt = ((a.get('metadata') or {}).get('settings') or {}).get('compilationTarget') or {}
        for src, name in tgt.items():
            if src.startswith(pre):
                r[f'{src}:{name}'] = (a['bytecode']['object'], a['deployedBytecode']['object'], len(a['metadata']['settings'].get('remappings', [])))
    return r
pre = sys.argv[3] if len(sys.argv) > 3 else 'src/'
a, b = load(sys.argv[1], pre), load(sys.argv[2], pre)
withcode = [k for k in a if k in b and len(a[k][1]) > 2]
same = [k for k in withcode if a[k][:2] == b[k][:2]]
print(f'contracts: A={len(a)} B={len(b)} with code={len(withcode)} identical (creation+runtime)={len(same)}')
for k in sorted(set(withcode) - set(same)): print('  differs:', k)
print('remappings in metadata: A', sorted({v[2] for v in a.values()}), ' B', sorted({v[2] for v in b.values()}))
