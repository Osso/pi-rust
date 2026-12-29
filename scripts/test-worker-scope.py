#!/usr/bin/python3
"""Worker launcher for the test sandbox, which has no systemd user bus."""
import os
from pathlib import Path
import sys

args = sys.argv[1:]
assert {'--user', '--scope'} <= set(args)
slice_name = next(arg.split('=', 1)[1] for arg in args if arg.startswith('--slice='))
unit = next(arg.split('=', 1)[1] for arg in args if arg.startswith('--unit='))
assert unit.startswith('pi-worker-') and unit.endswith('.scope')
worker_id = unit.removeprefix('pi-worker-').removesuffix('.scope').replace('-', '')
assert slice_name in ('piworker.slice', f'piworker-{worker_id}.slice')
if directory := os.getenv('PI_PROJECT_SCOPE_CGROUP_ROOT'):
    seam = Path(directory)
    if (seam.parent / 'fail-launch').exists():
        sys.exit('systemd-run: failed to connect to user bus')
    seam.mkdir(exist_ok=True)
    child = '' if slice_name == 'piworker.slice' else slice_name + '/'
    (seam / str(os.getpid())).write_text('0::/user.slice/piworker.slice/' + child + unit + '\n')
    with (seam.parent / 'scopes').open('a') as log:
        print(slice_name if child else unit, file=log)
cmd = args[args.index('--') + 1:]
os.execv(cmd[0], cmd)
