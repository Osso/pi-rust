import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import named_test


class SelectTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        suite = Path(temp.name, "suite.rs")
        suite.write_text('#[path = "main_process.rs"]\npub mod main_process;\nmod shared;\n')
        other = Path(temp.name, "other.rs")
        other.write_text("mod shared;\nmod part_1;\n")
        self.targets = [("app", "suite", suite), ("lib-a", "other", other)]

    def select(self, name):
        return named_test.select(name, self.targets)

    def test_a_module_selects_the_suite_that_contains_it(self):
        expected = ["-p", "app", "--test", "suite", "main_process::part_1::terminal_"]
        self.assertEqual(self.select("main_process::part_1::terminal_"), expected)

    def test_a_program_name_is_not_part_of_the_filter(self):
        self.assertEqual(self.select("other::part_1"), ["-p", "lib-a", "--test", "other", "part_1"])
        self.assertEqual(self.select("other"), ["-p", "lib-a", "--test", "other"])

    def test_the_package_resolves_a_module_in_two_programs(self):
        with self.assertRaisesRegex(named_test.SelectionError, "app/suite, lib-a/other"):
            self.select("shared::case")
        self.assertEqual(self.select("lib-a/shared::case"), ["-p", "lib-a", "--test", "other", "shared::case"])

    def test_an_unknown_module_is_an_error(self):
        with self.assertRaisesRegex(named_test.SelectionError, "main_proces: none"):
            self.select("main_proces::x")

    def test_unit_tests_need_a_package_and_a_filter(self):
        self.assertEqual(self.select("app/lib::parse"), ["-p", "app", "--lib", "parse"])
        for name in ("lib::parse", "app/lib"):
            with self.assertRaises(named_test.SelectionError):
                self.select(name)


class SuggestTest(unittest.TestCase):
    LISTING = "core::grants::closing_a_child_revokes: test\ncore::part_1::opens_a_file: test\n\n2 tests, 0 benchmarks\n"

    def test_a_missing_module_is_found_by_the_test_name(self):
        self.assertEqual(named_test.suggest("core::closing_a_child", self.LISTING), ["core::grants::closing_a_child_revokes"])

    def test_a_misspelled_name_finds_the_close_test(self):
        self.assertEqual(named_test.suggest("core::open_a_file", self.LISTING), ["core::part_1::opens_a_file"])

    def test_an_unrelated_name_finds_nothing(self):
        self.assertEqual(named_test.suggest("core::zzz", self.LISTING), [])


if __name__ == "__main__":
    unittest.main()
