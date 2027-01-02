import fcntl
import filecmp
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


class DeployTest(unittest.TestCase):
    def test_mac_replaces_the_launchd_target_without_changing_the_link(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            prefix = Path(tmp) / "private prefix"
            target = prefix / "share/pi/pi"
            target.parent.mkdir(parents=True)
            target.write_bytes(b"previous pi")
            link = prefix / "bin/pi"
            link.parent.mkdir()
            link.symlink_to("../share/pi/pi")
            original_link = link.lstat().st_ino
            for name, body in [("uname", "echo Darwin"), ("cargo", "exit 0")]:
                program = Path(tmp) / name
                program.write_text(f"#!/bin/sh\n{body}\n")
                program.chmod(0o755)
            script = Path(tmp) / "deploy.sh"
            script.write_bytes((ROOT / "deploy.sh").read_bytes())
            script.chmod(0o755)
            built = Path(tmp) / "target/release/pi"
            built.parent.mkdir(parents=True)
            built.write_bytes(b"new pi")
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"])
            with target.open("rb") as running:
                subprocess.run([script, prefix], env=env, check=True)
                self.assertEqual(running.read(), b"previous pi")
            self.assertEqual(link.lstat().st_ino, original_link)
            self.assertEqual(link.read_bytes(), b"new pi")
            self.assertTrue(os.access(link, os.X_OK))
            self.assertEqual(list(target.parent.iterdir()), [target])

    def test_replaces_only_pi_rust(self):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            prefix = Path(tmp) / "private prefix"
            bindir = prefix / "bin"
            bindir.mkdir(parents=True)
            default = bindir / "pi"
            default.write_bytes(b"default pi")
            installed = bindir / "pi-rust"
            installed.symlink_to(default)
            with default.open("rb") as original:
                subprocess.run([ROOT / "deploy.sh", prefix], cwd=tmp, check=True)
                self.assertTrue(os.path.samefile(original.fileno(), default))
                self.assertEqual(original.read(), b"default pi")
            compatible = prefix / "libexec/pi-rust/pi"
            self.assertTrue(compatible.samefile(installed))
            self.assertFalse(installed.is_symlink())
            self.assertTrue(os.access(installed, os.X_OK))
            self.assertEqual(set(bindir.iterdir()), {installed, default})
            with installed.open("rb") as before:
                subprocess.run([ROOT / "deploy.sh", prefix], cwd=tmp, check=True)
                self.assertFalse(os.path.samefile(before.fileno(), installed))
            self.assertTrue(filecmp.cmp(installed, ROOT / "target/release/pi", shallow=False))


class BrokerWaitTest(unittest.TestCase):
    rev = "0123456789abcdef0123456789abcdef01234567"

    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=ROOT)))
        self.home = root / "home"
        self.home.mkdir()
        self.bin = root / "bin"
        self.bin.mkdir()
        # Do not expose git, cargo, or broker staging commands to the script.
        for name in ("cat", "python3"):
            source = shutil.which(name)
            self.assertIsNotNone(source, f"{name} is required")
            (self.bin / name).symlink_to(source)
        self.stub("uname", "echo Linux")

    def stub(self, name, body):
        program = self.bin / name
        program.write_text(f"#!/bin/sh\n{body}\n")
        program.chmod(0o755)

    def run_deploy(self, *args):
        return subprocess.run(
            [ROOT / "deploy.sh", *args],
            cwd=self.home,
            env=dict(os.environ, HOME=str(self.home), PATH=str(self.bin)),
            capture_output=True,
            text=True,
            timeout=10,
        )

    def deploy_with_debug_cache(self, gigabytes, build_running=False):
        """Runs a broker deploy whose build fails, and returns whether the debug cache is left."""
        repo = self.home / "repo"
        cache = repo / "target/debug/incremental"
        cache.mkdir(parents=True)
        script = repo / "deploy.sh"
        shutil.copy(ROOT / "deploy.sh", script)
        for name in ("dirname", "cut", "date", "env", "flock", "rm"):
            (self.bin / name).symlink_to(shutil.which(name))
        self.stub("du", f"echo '{gigabytes * 1024 * 1024}\t'\"$2\"")
        self.stub("cargo", "exit 7")
        self.stub("git", "[ \"$1\" = status ] || echo rev")
        with (repo / "target/debug/.cargo-lock").open("w") as lock:
            if build_running:
                fcntl.flock(lock, fcntl.LOCK_EX)
            result = subprocess.run(
                [script, "--broker"],
                env=dict(os.environ, HOME=str(self.home), PATH=str(self.bin)),
                capture_output=True,
                text=True,
                timeout=10,
            )
        self.assertEqual(result.returncode, 7, result.stdout + result.stderr)
        return cache.exists()

    def test_deploy_deletes_a_debug_cache_above_15_gb(self):
        self.assertFalse(self.deploy_with_debug_cache(16))

    def test_deploy_keeps_a_debug_cache_of_15_gb(self):
        self.assertTrue(self.deploy_with_debug_cache(15))

    def test_deploy_keeps_the_debug_cache_of_a_running_build(self):
        self.assertTrue(self.deploy_with_debug_cache(16, build_running=True))

    def deploy_repository(self, build):
        """Runs a broker deploy of a real repository with one commit; `build` replaces cargo."""
        repo = self.home / "repo"
        repo.mkdir()
        shutil.copy(ROOT / "deploy.sh", repo / "deploy.sh")
        (repo / "source.rs").write_text("committed")
        git = ["git", "-C", repo, "-c", "user.name=t", "-c", "user.email=t@example.com"]
        for args in (["init", "-q"], ["add", "."], ["commit", "-qm", "first"]):
            subprocess.run([*git, *args], check=True)
        self.stub("cargo", build)
        return repo, lambda: subprocess.run(
            [repo / "deploy.sh", "--broker"],
            env=dict(os.environ, HOME=str(self.home), PATH=f"{self.bin}:{os.environ['PATH']}"),
            capture_output=True,
            text=True,
            timeout=10,
        )

    def test_deploy_refuses_uncommitted_source_before_the_build(self):
        repo, deploy = self.deploy_repository('touch "$HOME/built"')
        (repo / "source.rs").write_text("edited")
        result = deploy()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("source.rs", result.stderr)
        self.assertFalse((self.home / "built").exists())

    def test_deploy_refuses_source_that_changed_during_the_build(self):
        _, deploy = self.deploy_repository("echo edited > source.rs")
        result = deploy()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("changed during the build", result.stderr)
        self.assertFalse((self.home / ".deploy").exists())

    def test_wait_for_delayed_aso_receipt_without_submitting(self):
        broker = self.home / ".deploy-aso"
        broker.mkdir()
        binary = broker / "pi"
        binary.write_bytes(b"already staged")
        receipt = json.dumps(
            {"rev": self.rev, "status": "deployed", "startedAt": "2026-12-29T12:00:00Z"}
        ) + "\n"
        (self.home / "receipt").write_text(receipt)
        # Publish only when deploy.sh polls and sees that the receipt is absent.
        self.stub("sleep", 'cat "$HOME/receipt" > "$HOME/.deploy-aso/result.json"')

        result = self.run_deploy("--broker-aso", "--wait", self.rev)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(result.stdout, receipt)
        self.assertEqual(binary.read_bytes(), b"already staged")
        self.assertEqual(set(broker.iterdir()), {binary, broker / "result.json"})
        self.assertFalse((self.home / ".deploy").exists())

    def test_wait_reads_existing_receipt_without_modifying_it(self):
        broker = self.home / ".deploy"
        broker.mkdir()
        receipt = broker / "result.json"
        contents = json.dumps({"rev": self.rev, "status": "deployed"}) + "\n"
        receipt.write_text(contents)
        before = receipt.stat()

        result = self.run_deploy("--broker", "--wait", self.rev)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(result.stdout, contents)
        self.assertEqual(receipt.read_text(), contents)
        after = receipt.stat()
        self.assertEqual((after.st_ino, after.st_mtime_ns), (before.st_ino, before.st_mtime_ns))
        self.assertEqual(list(broker.iterdir()), [receipt])

    def test_wait_rejects_wrong_revision_or_failed_status(self):
        broker = self.home / ".deploy"
        broker.mkdir()
        for rev, status in ((self.rev[:-1] + "8", "deployed"), (self.rev, "failed")):
            with self.subTest(rev=rev, status=status):
                receipt = json.dumps({"rev": rev, "status": status}) + "\n"
                (broker / "result.json").write_text(receipt)
                result = self.run_deploy("--broker", "--wait", self.rev)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertEqual(result.stdout, receipt)

    def test_help_and_invalid_args_do_not_submit(self):
        help_result = self.run_deploy("--help")
        self.assertEqual(help_result.returncode, 0, help_result.stderr)
        self.assertIn("--broker [--wait REV] | --broker-aso [--wait REV]", help_result.stdout)
        for args in (
            ("--broker", "--wait"),
            ("--broker-aso", "--wait", self.rev[:12]),
            ("--broker", "--wait", "g" * 40),
            ("--broker-aso", "--wait", self.rev, "--extra"),
            ("--broker", "--other", self.rev),
            ("--wait", self.rev),
        ):
            with self.subTest(args=args):
                result = self.run_deploy(*args)
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("usage:", result.stderr)
        self.assertEqual(list(self.home.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
