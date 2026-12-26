"""Tests for the unwrap audit logic (synthetic sources, no crate scan needed)."""

import tempfile
import unittest
from pathlib import Path

import unwrap_audit as ua


class MaskTests(unittest.TestCase):
    def test_comment_and_string_bodies_blanked(self):
        src = 'let a = ".unwrap()"; // .unwrap()\nlet b = r#".unwrap()"#;\n'
        masked = ua.mask_code(src)
        self.assertEqual(len(masked), len(src))
        self.assertNotIn(".unwrap()", masked)

    def test_block_comment_blanked(self):
        masked = ua.mask_code("/* .unwrap() */ x.unwrap();\n")
        self.assertEqual(masked, " " * 16 + "x.unwrap();\n")

    def test_lifetime_survives_char_literal_rule(self):
        src = "fn f<'a>(x: &'a T) -> &'a T { x }"
        self.assertEqual(ua.mask_code(src), src)

    def test_char_literal_blanked(self):
        masked = ua.mask_code("let c = '.';\n")
        self.assertNotIn(".", masked[9:12])


class SourceTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        (self.root / "crate" / "src").mkdir(parents=True)

    def tearDown(self):
        self._tmp.cleanup()

    def src(self, name: str, text: str) -> ua.Source:
        p = self.root / "crate" / "src" / name
        p.write_text(text, encoding="utf-8")
        return ua.Source(p, self.root, False)

    def test_cfg_test_mod_body_excluded(self):
        s = self.src(
            "a.rs",
            "fn real() { x.unwrap(); }\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            "    fn t() { y.unwrap(); y.unwrap(); }\n"
            "}\n",
        )
        self.assertEqual(s.unwrap_sites, [1])

    def test_tokio_test_attr_excluded(self):
        s = self.src(
            "b.rs",
            "#[tokio::test]\nasync fn t() { x.unwrap(); }\nfn real() { y.unwrap(); }\n",
        )
        self.assertEqual(s.unwrap_sites, [3])

    def test_doc_comment_mention_not_counted(self):
        s = self.src("c.rs", "/// calls `.unwrap()` on the stream\nfn f() { g.unwrap(); }\n")
        self.assertEqual(s.unwrap_sites, [2])

    def test_several_unwraps_on_one_line_all_counted(self):
        s = self.src("d.rs", "let z = a.unwrap().unwrap();\n")
        self.assertEqual(s.unwrap_sites, [1, 1])

    def test_expect_not_counted(self):
        s = self.src("e.rs", "let z = a.expect(\"x\");\n")
        self.assertEqual(s.unwrap_sites, [])

    def test_expect_sites_tracked_separately(self):
        s = self.src("f.rs", "let z = a.expect(\"x\");\nlet y = b.unwrap();\n")
        self.assertEqual(s.unwrap_sites, [2])
        self.assertEqual(s.expect_sites, [1])


class DiscoverTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.src_root = self.root / "crate" / "src"
        (self.src_root / "tests").mkdir(parents=True)

    def tearDown(self):
        self._tmp.cleanup()

    def write(self, rel: str, text: str) -> Path:
        p = self.src_root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
        return p

    def by_name(self):
        return {s.path.name: s for s in ua.discover(self.src_root, self.root)}

    def test_test_named_files_are_fully_excluded(self):
        self.write("flow_tests.rs", "fn t() { x.unwrap(); }\n")
        self.write("notes.txt", "ignored")  # not .rs, must not break the scan
        s = self.by_name()["flow_tests.rs"]
        self.assertEqual(s.test_lines, set(range(1, len(s.lines) + 1)))
        self.assertEqual(s.unwrap_sites, [])

    def test_under_tests_dir_excluded(self):
        self.write("tests/helper.rs", "fn t() { x.unwrap(); }\n")
        s = self.by_name()["helper.rs"]
        self.assertEqual(s.unwrap_sites, [])

    def test_cfg_test_mod_declaration_pulls_file_in(self):
        self.write("mod.rs", "#[cfg(test)]\nmod pulled;\nfn real() { y.unwrap(); }\n")
        self.write("pulled.rs", "fn t() { x.unwrap(); }\n")
        by = self.by_name()
        self.assertEqual(by["pulled.rs"].unwrap_sites, [])
        self.assertEqual(by["mod.rs"].unwrap_sites, [3])


class CensusTests(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.src_root = self.root / "crate" / "src"
        self.src_root.mkdir(parents=True)

    def tearDown(self):
        self._tmp.cleanup()

    def test_totals_and_sorting(self):
        (self.src_root / "big.rs").write_text("a.unwrap();\nb.unwrap();\n", encoding="utf-8")
        (self.src_root / "small.rs").write_text("a.unwrap();\n", encoding="utf-8")
        report = ua.census(self.src_root, self.root)
        self.assertEqual(report["total_unwraps"], 3)
        self.assertEqual(report["files_scanned"], 2)
        self.assertEqual([r["file"] for r in report["files"]], ["crate/src/big.rs", "crate/src/small.rs"])
        self.assertEqual(report["files"][0]["lines"], [1, 2])

    def test_census_counts_expects_separately(self):
        (self.src_root / "g.rs").write_text(
            "a.expect(\"x\");\nb.unwrap();\n", encoding="utf-8"
        )
        report = ua.census(self.src_root, self.root)
        self.assertEqual(report["total_unwraps"], 1)
        self.assertEqual(report["total_expects"], 1)
        self.assertEqual(report["files"][0]["expect_count"], 1)


if __name__ == "__main__":
    unittest.main()