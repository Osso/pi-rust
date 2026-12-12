"""Exercise the grammar generator without an installed highlight.js package."""

import json
from pathlib import Path
import subprocess
import tempfile
import unittest

GENERATOR = Path(__file__).resolve().with_name("hljs-grammar-gen.mjs")
GRAMMARS = GENERATOR.parents[1] / "crates/pi-coding-agent-base/src/utils/syntax_highlight/grammars.json"
SAMPLE = r"""
module.exports = () => {
  const shared = { begin: /\bif\b/, keywords: { keyword: 'if else' } };
  shared.contains = [shared];
  return { name: 'Sample', contains: [shared, shared] };
};
"""


def registration(name, file):
    return f"hljs.registerLanguage('{name}', require('./languages/{file}'));\n"


class GrammarGenerator(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.package = self.work / "highlight pkg"
        self.output = self.work / "grammars.json"
        lib = self.package / "lib"
        self.languages = lib / "languages"
        self.languages.mkdir(parents=True)
        (self.package / "package.json").write_text('{"name":"highlight.js","version":"10.7.3"}')
        (lib / "core.js").write_text("module.exports={SHEBANG(){return {}},END_SAME_AS_BEGIN(){return {}}};")
        (self.languages / "sample.js").write_text(SAMPLE)
        (self.languages / "r.js").write_text("module.exports=()=>({hook: mode => mode.beforeMatch});")
        (self.languages / "mathematica.js").write_text("module.exports=()=>({hook: m => SYSTEM_SYMBOLS_SET.has(m)});")
        self.index = lib / "index.js"
        self.keys = [lang["key"] for lang in json.loads(GRAMMARS.read_bytes())["languages"]]
        self.registrations = [registration(key, "sample") for key in self.keys]
        self.registrations.extend([registration("mathematica", "mathematica"), registration("r", "r")])
        self.index.write_text("".join(self.registrations))

    def generate(self, package):
        return subprocess.run(
            ["node", GENERATOR, package, self.output.name], cwd=self.work,
            capture_output=True, text=True, timeout=15,
        )

    def test_absolute_and_relative_paths_keep_the_complete_graph(self):
        for package in (self.package, self.package.name):
            with self.subTest(package=package):
                self.output.unlink(missing_ok=True)
                result = self.generate(package)
                self.assertEqual(result.returncode, 0, result.stderr)
                languages = json.loads(self.output.read_text())["languages"]
                self.assertEqual([lang["key"] for lang in languages], self.keys)
                defs = languages[0]["defs"]
                self.assertEqual(defs["0"]["contains"], [{"$ref": 1}, {"$ref": 1}])
                self.assertEqual(defs["1"]["contains"], [{"$ref": 1}])
                self.assertEqual(defs["1"]["begin"], {"$regex": r"\bif\b"})
                self.assertEqual(defs["1"]["keywords"], {"keyword": "if else"})

    def assert_rejected(self, diagnostic):
        previous = b'{"languages":[{"key":"previous"}]}\n'
        self.output.write_bytes(previous)
        result = self.generate(self.package)
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertIn(diagnostic, result.stderr)
        self.assertEqual(self.output.read_bytes(), previous)

    def test_empty_incomplete_or_duplicate_index_keeps_previous_output(self):
        for entries in ([], self.registrations[1:], [self.registrations[1], *self.registrations[1:]]):
            with self.subTest(first=entries[:2]):
                self.index.write_text("".join(entries))
                self.assert_rejected("189")

    def test_replacing_a_language_without_changing_the_count_is_rejected(self):
        self.index.write_text(self.index.read_text().replace("'rust'", "'rust-lost'"))
        self.assert_rejected("rust")

    def test_missing_module_is_not_an_approved_callback_omission(self):
        (self.languages / "r.js").unlink()
        self.assert_rejected("languages/r")

    def test_unexpected_callback_keeps_previous_output(self):
        (self.languages / "bad.js").write_text("module.exports=()=>({hook: x => x.unexpected});")
        self.index.write_text("".join(self.registrations) + registration("unexpected", "bad"))
        self.assert_rejected("unexpected")


if __name__ == "__main__":
    unittest.main()
