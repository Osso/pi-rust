"""Behavioral fixtures for re-pin selection, statuses and validation."""
import importlib.util
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

spec = importlib.util.spec_from_file_location("inventory", Path(__file__).with_name("source-inventory.py"))
inventory = importlib.util.module_from_spec(spec)
spec.loader.exec_module(inventory)


class InventoryTests(unittest.TestCase):
    def test_selection_and_line_counts(self):
        files = {
            "packages/a/src/a.ts": b"a\nb", "packages/a/src/data.json": b"{}\n",
            "packages/a/examples/overlay-test.ts": b"x\n",
            "packages/a/test/a.ts": b"ignored", "packages/a/src/a.test.ts": b"ignored",
            "packages/a/package.json": b"{}", "packages/a/readme.md": b"doc",
        }
        expected, excluded = inventory.select_sources(files)
        self.assertEqual(expected, {"a/src/a.ts": 2, "a/src/data.json": 1, "a/examples/overlay-test.ts": 1})
        self.assertEqual(excluded["test"], 2)
        with self.assertRaisesRegex(ValueError, "Unclassified"):
            inventory.select_sources({"packages/a/foo.xyz": b"x"})

    def test_checkout_and_classification_require_exact_git_inputs(self):
        with TemporaryDirectory() as directory:
            repo = Path(directory)
            inventory.git(repo, "init", "-q")
            module = repo / "packages/a/src/source.ts"
            module.parent.mkdir(parents=True)
            other = repo / "README.md"
            other.write_text("old documentation\n")

            def commit_source(value):
                module.write_text(value)
                inventory.git(repo, "add", "packages", "README.md")
                inventory.git(repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                              "commit", "-qm", "fixture")
                return inventory.git(repo, "rev-parse", "HEAD").decode().strip()

            previous = commit_source("export const value = 1;\n")
            pinned = commit_source("export const value = 2;\n")
            tree = inventory.git(repo, "rev-parse", "HEAD^{tree}").decode().strip()
            lock = {"commit": pinned, "tree": tree}
            changes = [["M", ["packages/a/src/source.ts"]]]
            inventory.verify_checkout(repo, lock)
            inventory.verify_classification(repo, previous, pinned, changes)
            with self.assertRaisesRegex(AssertionError, "Classification differs"):
                inventory.verify_classification(repo, previous, pinned, [])
            with self.assertRaisesRegex(AssertionError, "tree mismatch"):
                inventory.verify_checkout(repo, {**lock, "tree": "0" * len(tree)})
            other.write_text("mutated outside packages\n")
            with self.assertRaisesRegex(AssertionError, "not clean"):
                inventory.verify_checkout(repo, lock)

    def test_repin_preserves_only_unchanged_and_records_removed(self):
        old = {name: [name, "1", "0", "done", "`crates/a.rs`", "proof"]
               for name in ["a/same.ts", "a/change.ts", "a/old.ts", "a/gone.ts"]}
        changes = [["M", ["packages/a/change.ts"]], ["R", ["packages/a/old.ts", "packages/a/new.ts"]],
                   ["D", ["packages/a/gone.ts"]], ["A", ["packages/a/add.ts"]]]
        expected = {"a/same.ts": 1, "a/change.ts": 2, "a/new.ts": 2, "a/add.ts": 2}
        rows, removed = inventory.repin_rows(old, expected, changes, "258073c32abc")
        rows = {row[0]: row for row in rows}
        self.assertEqual(rows["a/same.ts"], old["a/same.ts"])
        for name in ["a/change.ts", "a/new.ts"]:
            self.assertEqual(rows[name][3], "todo")
            self.assertIn("re-pin 258073c32 delta; old status: done", rows[name][5])
            self.assertEqual(rows[name][4], "`crates/a.rs`")
        self.assertIn("old path: `a/old.ts`", rows["a/new.ts"][5])
        self.assertEqual(rows["a/add.ts"][3:], ["todo", "—", "new on master"])
        self.assertEqual(removed, [["a/gone.ts", "done", "`crates/a.rs`"]])
        prior = [["b/older.ts", "gap", "—"]]
        text = inventory.render(list(rows.values()), removed + prior)
        inventory.validate(text, expected)
        self.assertEqual(inventory.parse_removed(text), removed + prior)
        for mutated in [text.replace("| 2 |", "| 9 |", 1),
                        text.replace("| done |", "| invalid |", 1),
                        text.replace("4 unique files", "5 unique files"),
                        text.replace("`done` 1", "`done` 8"),
                        text.replace("## Removed by re-pin", "| `a/same.ts` | 1 | 0 | done | — | duplicate |\n\n## Removed by re-pin")]:
            with self.assertRaises((AssertionError, ValueError)):
                inventory.validate(mutated, expected)


if __name__ == "__main__":
    unittest.main()
