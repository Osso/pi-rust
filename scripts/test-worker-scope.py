#!/usr/bin/python3
"""Worker launcher for the test sandbox, which has no systemd user bus."""
import os
from pathlib import Path
import sys

args = sys.argv[1:]
assert {'--user', '--scope', '--slice=piworker.slice'} <= set(args)
unit = next(arg.split('=', 1)[1] for arg in args if arg.startswith('--unit='))
assert unit.startswith('pi-worker-') and unit.endswith('.scope')
if directory := os.getenv('PI_PROJECT_SCOPE_CGROUP_ROOT'):
    seam = Path(directory)
    if (seam.parent / 'fail-launch').exists():
        sys.exit('systemd-run: failed to connect to user bus')
    seam.mkdir(exist_ok=True)
    (seam / str(os.getpid())).write_text('0::/user.slice/piworker.slice/' + unit + '\n')
    with (seam.parent / 'scopes').open('a') as log:
        print(unit, file=log)
cmd = args[args.index('--') + 1:]
os.execv(cmd[0], cmd)
