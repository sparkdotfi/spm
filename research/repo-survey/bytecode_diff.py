# Compare deployed bytecode (CBOR metadata stripped) of the project's own contracts between two compiled trees.
#   bytecode_diff.py <treeA> <treeB> [prefix=src/]
import json, os, sys
def load(t, prefix):
    o = json.load(open(os.path.join(t, 'solc-output.json')))
    out = {}
    for f, cs in o.get('contracts', {}).items():
        if not f.startswith(prefix): continue
        for n, c in cs.items():
            code = c['evm']['deployedBytecode']['object']
            if code and len(code) > 4:
                cut = int(code[-4:], 16) * 2 + 4  # last 2 bytes = CBOR length
                code = code[:-cut]
            out[f'{f}:{n}'] = code
    return out
pre = sys.argv[3] if len(sys.argv) > 3 else 'src/'
a, b = load(sys.argv[1], pre), load(sys.argv[2], pre)
same = [k for k in a if k in b and a[k] == b[k]]; diff = [k for k in a if k in b and a[k] != b[k]]
code = [k for k in same if a[k]]
print(f'contracts={len(a)} with-code={sum(bool(v) for v in a.values())} identical(with code)={len(code)} differ={len(diff)} only-in-A={len(set(a)-set(b))} only-in-B={len(set(b)-set(a))}')
for k in sorted(diff): print('  differs:', k, f'({len(a[k])//2} vs {len(b[k])//2} bytes)')
