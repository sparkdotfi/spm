# Compare a real `forge build` (out/) with a compiled spm tree: deployed bytecode, CBOR metadata stripped.
#   forge_vs_tree.py <project-with-out/> <tree> [prefix=src/]
import glob, json, os, sys
def strip(code):
    code = code.removeprefix('0x')
    return code[:-(int(code[-4:], 16) * 2 + 4)] if len(code) > 4 else code
proj, tree = sys.argv[1], sys.argv[2]; pre = sys.argv[3] if len(sys.argv) > 3 else 'src/'
forge = {}; n_remaps = []
for f in glob.glob(os.path.join(proj, 'out', '**', '*.json'), recursive=True):
    try: a = json.load(open(f))
    except Exception: continue
    tgt = ((a.get('metadata') or {}).get('settings') or {}).get('compilationTarget') or {}
    for src, name in tgt.items():
        if src.startswith(pre) and 'deployedBytecode' in a:
            forge[f'{src}:{name}'] = strip(a['deployedBytecode']['object'])
            n_remaps.append(len(a['metadata']['settings'].get('remappings', [])))
o = json.load(open(os.path.join(tree, 'solc-output.json')))
ours = {f'{f}:{n}': strip(c['evm']['deployedBytecode']['object']) for f, cs in o['contracts'].items() if f.startswith(pre) for n, c in cs.items()}
both = [k for k in forge if k in ours and forge[k]]
same = [k for k in both if forge[k] == ours[k]]
print(f'forge contracts with code under {pre}: {len([k for k in forge if forge[k]])}, compared: {len(both)}, identical: {len(same)}')
for k in sorted(set(both) - set(same)): print('  differs:', k)
print('remappings embedded in forge metadata (min/max):', min(n_remaps, default=0), max(n_remaps, default=0))
