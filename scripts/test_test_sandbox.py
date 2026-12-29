"""Behavioral regressions for the mandatory test-process boundary."""

import contextlib
import importlib.util
import json
import os
from pathlib import Path
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
GUARD = ROOT / "scripts/test-sandbox.py"
SPEC = importlib.util.spec_from_file_location("test_sandbox", GUARD)
SANDBOX = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SANDBOX)


class SandboxTests(unittest.TestCase):
    def setUp(self):
        # These tests launch their own outer guards, never reuse a caller's proof.
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.env = {**os.environ, "TMPDIR": str(self.tmp)}
        for key in ("PI_TEST_SANDBOX_DIR", SANDBOX.NESTED_MARKER, SANDBOX.GOLDEN_BLESS_ENV):
            self.env.pop(key, None)

    def run_guard(self, command, *, status=0, **overrides):
        result = subprocess.run(
            [sys.executable, str(GUARD), "--", *command],
            cwd=ROOT, capture_output=True, text=True, timeout=60, env={**self.env, **overrides},
        )
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        return result.stdout

    def write_guard_log(self, status, **overrides):
        probe = (
            "import pathlib, sys; "
            "pathlib.Path.home().joinpath('log').write_text(sys.argv[1]); "
            "sys.exit(int(sys.argv[1]))"
        )
        self.run_guard(["/usr/bin/python3", "-c", probe, str(status)], status=status, **overrides)

    def test_failed_guard_preserves_automatic_state(self):
        self.write_guard_log(37)
        [state] = self.tmp.iterdir()
        self.assertTrue(state.name.startswith("pi-test-"))
        self.assertEqual((state / "home/log").read_text(), "37")

    def test_explicit_proof_survives_success_and_failure(self):
        for status in (0, 37):
            proof = self.tmp / f"proof-{status}"
            self.write_guard_log(status, PI_TEST_SANDBOX_DIR=str(proof))
            self.assertEqual((proof / "home/log").read_text(), str(status))
        self.assertEqual(sorted(item.name for item in self.tmp.iterdir()), ["proof-0", "proof-37"])

    def test_only_blessing_makes_the_golden_directory_writable(self):
        probe = (
            "import pathlib, sys\n"
            "for target in sys.argv[1:]:\n"
            "    path = pathlib.Path(target) / '.sandbox-write-probe'\n"
            "    try:\n"
            "        path.write_text('x'); path.unlink(); print('writable')\n"
            "    except OSError:\n"
            "        print('read-only')\n"
        )
        targets = [str(SANDBOX.GOLDEN_DIRECTORY), str(ROOT / "scripts")]
        plain = self.run_guard(["/usr/bin/python3", "-c", probe, *targets])
        self.assertEqual(plain.split(), ["read-only", "read-only"])
        blessing = self.run_guard(
            ["/usr/bin/python3", "-c", probe, *targets],
            **{SANDBOX.GOLDEN_BLESS_ENV: "1"},
        )
        self.assertEqual(blessing.split(), ["writable", "read-only"])

    def test_selected_node_directory_is_first_on_guard_path(self):
        with tempfile.TemporaryDirectory(dir=Path.home()) as directory:
            node = Path(directory) / "bin/node"
            node.parent.mkdir()
            node.write_text("#!/bin/sh\necho pinned-node\n")
            node.chmod(0o755)
            probe = "import subprocess; print(subprocess.check_output(['node'], text=True).strip())"
            output = self.run_guard(
                ["/usr/bin/python3", "-c", probe],
                PI_TEST_NODE_DIR=directory,
            )
            self.assertEqual(output.strip(), "pinned-node")

    def test_selected_node_directory_without_node_fails_explicitly(self):
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                [sys.executable, str(GUARD), "--", "/usr/bin/true"],
                cwd=ROOT, capture_output=True, text=True, timeout=60,
                env={**self.env, "PI_TEST_NODE_DIR": directory},
            )
            self.assertEqual(result.returncode, 1)
            self.assertIn("PI_TEST_NODE_DIR has no bin/node", result.stderr)

    def test_children_see_only_their_own_cgroup_root(self):
        probe = "from pathlib import Path; print(Path('/proc/self/cgroup').read_text(), end='')"
        output = self.run_guard(["/usr/bin/python3", "-c", probe])
        self.assertIn("0::/", output.splitlines())

    def test_device_entropy_and_getrandom_survive_nested_guards(self):
        probe = (
            "import os; "
            "assert len(os.getrandom(32)) == 32; "
            "assert len(open('/dev/urandom', 'rb').read(32)) == 32; "
            "assert len(open('/dev/random', 'rb').read(32)) == 32; "
            "assert open('/dev/zero', 'rb').read(8) == bytes(8)"
        )
        command = ["/usr/bin/python3", "-c", probe]
        self.run_guard(command)
        self.run_guard(["/usr/bin/python3", str(GUARD), "--", *command])

    def test_outer_guard_keeps_test_temp_files_out_of_a_non_tmp_host_tmpdir(self):
        probe = (
            "import json,os,tempfile; "
            "tempfile.NamedTemporaryFile(prefix='leak-', delete=False).close(); "
            "print(json.dumps({'tmp': tempfile.gettempdir(), 'state': os.environ['HOME']}))"
        )
        nested_probe = "import tempfile; print(tempfile.gettempdir())"
        with tempfile.TemporaryDirectory(dir="/var/tmp") as host_tmp:
            seen = json.loads(self.run_guard(["/usr/bin/python3", "-c", probe], TMPDIR=host_tmp).splitlines()[-1])
            state = Path(seen["state"]).parent
            self.assertEqual(Path(seen["tmp"]), state / "tmp")
            self.assertEqual(state.parent, Path(host_tmp))
            self.assertEqual(list(Path(host_tmp).iterdir()), [], "successful guard left host files")
            # A nested guard shares the outer guard's private TMPDIR, never the host one.
            outer = self.run_guard(
                ["/usr/bin/python3", str(GUARD), "--", "/usr/bin/python3", "-c", nested_probe], TMPDIR=host_tmp
            ).splitlines()[-1]
            self.assertTrue(Path(outer).is_relative_to(Path(host_tmp)), outer)
            self.assertNotEqual(Path(outer), Path(host_tmp))
            self.assertEqual(Path(outer).name, "tmp")

    def test_empty_tmpdir_uses_system_default_for_automatic_state(self):
        probe = "import pathlib; print(pathlib.Path.home().parent)"
        state = Path(self.run_guard(["/usr/bin/python3", "-c", probe], TMPDIR="").splitlines()[-1])
        self.assertEqual(state.parent, Path("/tmp"))
        self.assertFalse(state.exists())

    def test_installed_pyrun_launcher_starts_inside_guard(self):
        executable = shutil.which("pyrun-jsonl")
        self.assertIsNotNone(executable, "pyrun-jsonl is required for real-runner proof")
        self.run_guard([executable, "--help"])

    def test_guard_launches_pyrun_from_a_visible_path_symlink(self):
        executable = shutil.which("pyrun-jsonl")
        self.assertIsNotNone(executable, "pyrun-jsonl is required for real-runner proof")
        # The repository bind already exposes this symlink inside the guard.
        with tempfile.TemporaryDirectory(dir=ROOT / "target") as directory:
            (Path(directory) / "pyrun-jsonl").symlink_to(Path(executable).resolve(strict=True))
            output = self.run_guard(
                ["pyrun-jsonl", "--help"],
                PATH=os.pathsep.join((directory, self.env["PATH"])),
            )
        self.assertIn("usage: pyrun-jsonl", output)

    def test_installed_standalone_python_starts_with_hash_randomization(self):
        executable = shutil.which("pyrun-jsonl")
        self.assertIsNotNone(executable, "pyrun-jsonl is required for real-runner proof")
        # Binding the installed launcher into a parent guard dereferences its
        # symlink. Its shebang still names the actual standalone interpreter.
        shebang = Path(executable).read_text().splitlines()[0]
        self.assertTrue(shebang.startswith("#!/"), "pyrun-jsonl must name its interpreter")
        python = Path(shebang.removeprefix("#!"))
        self.run_guard([str(python), "-c", "import os; assert len(os.urandom(32)) == 32; print(hash('entropy'))"])

    def test_ripgrep_is_available_without_exposing_other_host_tools(self):
        probe = (
            "import pathlib,subprocess,tempfile; "
            "directory=pathlib.Path(tempfile.mkdtemp()); "
            "fixture=directory/'search.txt'; fixture.write_text('needle\\n'); "
            "result=subprocess.run(['rg','needle',str(fixture)],capture_output=True,text=True,check=True); "
            "assert result.stdout == 'needle\\n'; "
            "assert not pathlib.Path('/home/osso/.cargo/bin/cargo').exists(); "
            "assert not pathlib.Path('/home/osso/.config/pi').exists()"
        )
        self.run_guard(["/usr/bin/python3", "-c", probe])

    def test_fd_is_available_without_exposing_other_host_tools(self):
        probe = (
            "import pathlib,subprocess,tempfile; "
            "directory=pathlib.Path(tempfile.mkdtemp()); "
            "(directory/'needle.txt').write_text('fixture'); "
            "result=subprocess.run(['fd','--type','f','needle',str(directory)],capture_output=True,text=True,check=True); "
            "assert result.stdout.strip() == str(directory/'needle.txt'); "
            "assert not pathlib.Path('/home/osso/.cargo/bin/cargo').exists(); "
            "assert not pathlib.Path('/home/osso/.config/pi').exists()"
        )
        self.run_guard(["/usr/bin/python3", "-c", probe])

    def test_host_state_hidden_and_network_is_loopback_only(self):
        probe = (
            "import json,os,pathlib,subprocess; "
            "assert not pathlib.Path('/home/osso/.config/pi').exists(); "
            "assert not pathlib.Path('/root/.config/pi').exists(); "
            "assert os.environ['HOME'] != '/home/osso'; "
            "links=json.loads(subprocess.check_output(['/usr/bin/ip','-j','link'])); "
            "assert [link['ifname'] for link in links] == ['lo']; "
            "assert 'UP' in links[0]['flags']; "
            "assert json.loads(subprocess.check_output(['/usr/bin/ip','-j','route'])) == []"
        )
        self.run_guard(["/usr/bin/python3", "-c", probe])

    def test_guard_and_payload_stop_when_launcher_dies_without_signaling(self):
        # The runner and its test use separate process groups, as in nextest.
        launcher = (
            "import subprocess, sys; "
            "guard = subprocess.Popen(sys.argv[1:], process_group=0); "
            "print(guard.pid, flush=True); guard.wait()"
        )
        payload = "import os, time; print(os.getpid(), flush=True); time.sleep(30)"
        with tempfile.TemporaryDirectory() as directory:
            env = {**self.env, "TMPDIR": directory}
            command = [
                sys.executable, "-c", launcher, sys.executable, str(GUARD),
                "--", "/usr/bin/python3", "-c", payload,
            ]
            with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, bufsize=0) as runner:
                guard = None
                try:
                    self.assertTrue(select.select([runner.stdout], [], [], 10)[0], "no guard")
                    guard = int(runner.stdout.readline())
                    self.assertTrue(select.select([runner.stdout], [], [], 10)[0], "no payload")
                    payload_pid = int(runner.stdout.readline())
                    with (
                        os.fdopen(os.pidfd_open(guard), "rb") as guard_fd,
                        os.fdopen(os.pidfd_open(payload_pid), "rb") as payload_fd,
                    ):
                        runner.kill()
                        runner.wait(timeout=5)
                        for name, fd in [("guard", guard_fd), ("payload", payload_fd)]:
                            self.assertTrue(select.select([fd], [], [], 3)[0], f"{name} survived runner exit")
                    guard = None
                finally:
                    runner.kill()
                    if guard is not None:
                        with contextlib.suppress(ProcessLookupError):
                            os.killpg(guard, signal.SIGKILL)


if __name__ == "__main__":
    unittest.main()
