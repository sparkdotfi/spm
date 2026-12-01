# Compile a materialized spm tree with solc --standard-json, no remappings, no include paths.
#   compile.py <solc> <tree> [evm_version] [optimizer_runs]
# Writes <tree>/solc-output.json and prints errors plus a remappings check over all metadata.
import glob, json, os, subprocess, sys
solc, tree = sys.argv[1], os.path.realpath(sys.argv[2])
evm = sys.argv[3] if len(sys.argv) > 3 else 'cancun'; runs = int(sys.argv[4]) if len(sys.argv) > 4 else 200
sources = {os.path.relpath(f, tree): {'content': open(f, encoding='utf-8', errors='surrogateescape').read()}
           for f in glob.glob(os.path.join(tree, '**', '*.sol'), recursive=True)}
inp = {'language': 'Solidity', 'sources': sources, 'settings': {
    'optimizer': {'enabled': True, 'runs': runs}, 'evmVersion': evm,
    'outputSelection': {'*': {'*': ['evm.deployedBytecode.object', 'metadata']}}}}
r = subprocess.run([solc, '--standard-json'], input=json.dumps(inp), capture_output=True, text=True)
o = json.loads(r.stdout)
json.dump(o, open(os.path.join(tree, 'solc-output.json'), 'w'))
errs = [e for e in o.get('errors', []) if e['severity'] == 'error']
print(f'sources={len(sources)} errors={len(errs)} warnings={sum(e["severity"] == "warning" for e in o.get("errors", []))}')
for e in errs[:40]: print('---', e['formattedMessage'].strip()[:1500])
remaps = {tuple(json.loads(c['metadata'])['settings'].get('remappings', [])) for f in o.get('contracts', {}).values() for c in f.values() if c.get('metadata')}
print('distinct metadata remappings arrays:', remaps)
