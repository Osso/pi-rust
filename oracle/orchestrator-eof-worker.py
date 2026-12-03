"""Real worker exit, followed by separate stdout and stderr EOF on inherited pipes."""
import json
import os
import signal
from pathlib import Path
import sys
import time


def wait_for(predicate):
    deadline = time.monotonic() + 10
    while not predicate():
        if time.monotonic() >= deadline:
            raise TimeoutError("orchestrator EOF fixture stalled")
        time.sleep(0.01)


if sys.argv[1:] == ['--dispose']:
    if os.fork():
        signal.pause()  # The transport will send SIGTERM to this process only.
    else:
        os.write(1, b'{"type":"ready"}\n')
        wait_for(Path('release-pipes').exists)
    os._exit(0)

answered = json.loads(sys.stdin.buffer.readline())
missing = json.loads(sys.stdin.buffer.readline())
assert [answered['id'], missing['id']] == ['a', 'b']
os.write(2, b'late diagnostic \xed\xa0')
worker = Path(f'/proc/{os.getpid()}')
if os.fork():
    os._exit(7)
wait_for(lambda: not worker.exists())
reply = {'type': 'response', 'id': answered['id'], 'command': answered['type'],
         'success': True, 'data': '中\u2028文'}
encoded = json.dumps(reply, ensure_ascii=False).encode()
split = encoded.index('中'.encode()) + 1
os.write(1, b'{"type":"draining"}\n' + encoded[:split])
wait_for(Path('release-stdout').exists)
os.write(1, encoded[split:])
os.close(1)
wait_for(Path('release-stderr').exists)
os.write(2, '中'.encode())
os._exit(0)
