# For each repo@commit: is the commit reachable from the default branch, a tag, some other branch, or nothing?
import json, os, subprocess, sys
base = sys.argv[1]; files = sys.argv[2:]
pk = {}
for f in files: pk.update(json.load(open(f)))
def git(d, *a): return subprocess.run(['git', '-C', d, *a], capture_output=True, text=True)
out = {}
for key in sorted(pk):
    repo, sha = key.rsplit('@', 1)
    d = os.path.join(base, repo.replace('/', '__'))
    url = f'https://github.com/{repo}'
    if not os.path.exists(d):
        subprocess.run(['git', 'init', '-q', '--bare', d])
        git(d, 'remote', 'add', 'origin', url)
        r = git(d, 'fetch', '-q', '--filter=tree:0', '--tags', 'origin', '+refs/heads/*:refs/remotes/origin/*')
        if r.returncode: out[key] = 'FETCH FAILED: ' + r.stderr.strip()[-200:]; print(key, out[key], flush=True); continue
    head = git(d, 'ls-remote', '--symref', 'origin', 'HEAD').stdout.split('\n')[0].split()[1].removeprefix('refs/heads/')
    if git(d, 'cat-file', '-e', sha + '^{commit}').returncode:
        # not in any branch/tag history: try fetching it directly (fork network / dangling)
        r = git(d, 'fetch', '-q', '--filter=tree:0', 'origin', sha)
        res = 'NOT ON ANY BRANCH OR TAG (' + ('fetchable by SHA: fork network or deleted branch' if r.returncode == 0 else 'not fetchable') + ')'
    elif git(d, 'merge-base', '--is-ancestor', sha, f'refs/remotes/origin/{head}').returncode == 0:
        res = f'default branch ({head})'
    else:
        tags = git(d, 'tag', '--contains', sha).stdout.split()
        brs = [b.strip().removeprefix('origin/') for b in git(d, 'branch', '-r', '--contains', sha).stdout.splitlines()]
        res = ('tag ' + tags[0] if tags else '') + (' | ' if tags and brs else '') + ('branch ' + ','.join(brs[:3]) if brs else '')
        res = res or '??'
    out[key] = res; print(f'{repo}  {sha[:12]}  ->  {res}', flush=True)
json.dump(out, open(os.path.join(base, 'reach.json'), 'w'), indent=1)
