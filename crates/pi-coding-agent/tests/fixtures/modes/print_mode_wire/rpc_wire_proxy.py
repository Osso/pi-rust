# Preserve stdin and stderr while logging the native server's exact response bytes.
import os
import signal
import subprocess
import sys

child = subprocess.Popen([os.environ["PI_NATIVE_MODE_HARNESS"]], stdout=subprocess.PIPE)


def stop(signum, frame):
    child.terminate()


signal.signal(signal.SIGTERM, stop)
try:
    with open(os.environ["PI_RPC_WIRE_LOG"], "wb", buffering=0) as log:
        for line in child.stdout:
            log.write(line)
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
finally:
    if child.poll() is None:
        child.terminate()
    child.wait()
