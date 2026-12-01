"""Exercise scoped libtest arguments with a real merged test binary."""

from pathlib import Path
import subprocess
import tempfile
import unittest

from select_tests import list_names, select_args


FIXTURE = """
mod kept {
    #[test] fn match_one() { println!("visible test output"); }
    #[test] fn match_two() {}
    #[test] #[ignore] fn ignored_case() {}
    mod nested { #[test] fn match_one() {} }
}
mod not_kept { #[test] fn match_one() { panic!("unrelated test ran"); } }
"""


class SelectTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        directory = Path(cls.enterClassContext(tempfile.TemporaryDirectory()))
        source = directory / "merged.rs"
        source.write_text(FIXTURE)
        cls.binary = directory / "merged"
        subprocess.run(["rustc", "--test", source, "-o", cls.binary], check=True)
        cls.names = list_names([cls.binary])

    def run_libtest(self, *arguments):
        args = select_args(self.names, {"kept"}, arguments)
        return subprocess.check_output([self.binary, *args], text=True)

    def test_list_cannot_widen_scope(self):
        for args, expected in [
            ([], ["ignored_case", "match_one", "match_two", "nested::match_one"]),
            (["match", "--skip=nested::"], ["match_one", "match_two"]),
            (["--exact", "match_one"], ["match_one"]),
            (["--exact", "kept::nested::match_one"], ["nested::match_one"]),
            (["match_one", "--skip", "match_one"], []),
            (["--", "not_kept::match_one"], []),
            (["--ignored"], ["ignored_case"]),
        ]:
            with self.subTest(args=args):
                output = self.run_libtest("--list", "--format=terse", *args)
                self.assertEqual(output.splitlines(), [f"kept::{name}: test" for name in expected])

    def test_named_run_keeps_capture_and_thread_options(self):
        output = self.run_libtest("match_one", "--exact", "--nocapture", "--test-threads", "1")
        self.assertIn("visible test output", output)
        self.assertIn("1 passed; 0 failed", output)


if __name__ == "__main__":
    unittest.main()
