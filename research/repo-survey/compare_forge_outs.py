# Compare two forge out/ directories contract by contract (creation + deployed bytecode; metadata
# hashes masked, everything else exact).
#   compare_forge_outs.py <outA> <outB> [prefix=src/]
import glob, json, os, re, sys
MASK = re.compile(r'a264697066735822[0-9a-f]{68}')  # CBOR ipfs metadata hash (also inside embedded creation code)
mask = lambda c: MASK.sub('META', c)
def load(out, pre):
    r = {}
    for f in glob.glob(os.path.join(out, '**', '*.json'), recursive=True):
        try: a = json.load(open(f))
        except Exception: continue
        tgt = ((a.get('metadata') or {}).get('settings') or {}).get('compilationTarget') or {}
        for src, name in tgt.items():
            if src.startswith(pre):
                r[f'{src}:{name}'] = (mask(a['bytecode']['object']), mask(a['deployedBytecode']['object']), len(a['metadata']['settings'].get('remappings', [])))
    return r
pre = sys.argv[3] if len(sys.argv) > 3 else 'src/'
a, b = load(sys.argv[1], pre), load(sys.argv[2], pre)
withcode = [k for k in a if k in b and len(a[k][1]) > 2]
same = [k for k in withcode if a[k][:2] == b[k][:2]]
print(f'contracts: A={len(a)} B={len(b)} with code={len(withcode)} identical (creation+runtime)={len(same)}')
for k in sorted(set(withcode) - set(same)): print('  differs:', k)
print('remappings in metadata: A', sorted({v[2] for v in a.values()}), ' B', sorted({v[2] for v in b.values()}))
