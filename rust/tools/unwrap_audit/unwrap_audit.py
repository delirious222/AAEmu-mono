#!/usr/bin/env python3
"""Unwrap-policy audit: count `.unwrap()` calls in NON-TEST code of a crate's sources.

HANDOFF.md Phase 4 prioritises the unwrap burndown (policy per AGENTS.md: *no* `unwrap()` on
network or DB input); the audit doc (`rust/docs/unwrap-audit.txt`) is built on the census this
script produces, so the numbers are reproducible instead of eyeballed.

Counted: occurrences of ``.unwrap()`` under the scanned ``src/`` tree, excluding test code:
  * files named ``*_tests.rs`` / ``test_support.rs`` / ``tests.rs`` or living under a ``tests/``
    directory, and files pulled in by ``#[cfg(test)] mod x;`` declarations;
  * inside any file, the item following ``#[cfg(test)]`` / ``#[test]`` / ``#[tokio::test]`` /
    ``#[async_std::test]`` (brace matched);
  * comments and string/char literals are blanked first, so doc mentions do not count.

The masking and test-region logic follows ``tools/opcode_coverage/sc_usage.py`` (same heuristics;
its known limitations apply here too: no macro expansion, attribute macros not understood).
``.expect(...)`` is not counted by default (same panic class); ``--expect`` adds an exact census
of it — the audit doc uses that for the follow-up burndown decision.

Usage (pure text analysis: no cargo, no network, no data files):
    python3 rust/tools/unwrap_audit/unwrap_audit.py             # per-file table, worst first
    python3 rust/tools/unwrap_audit/unwrap_audit.py --top 30    # only the worst 30 files
    python3 rust/tools/unwrap_audit/unwrap_audit.py --json      # machine-readable census
    python3 rust/tools/unwrap_audit/unwrap_audit.py --expect    # also count .expect(...) sites
    python3 rust/tools/unwrap_audit/unwrap_audit.py --file <path>
        list every non-test ``.unwrap()`` line of one file (with text) and exit
    python3 rust/tools/unwrap_audit/unwrap_audit.py --src rust/crates/aaemu-login/src
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]  # <repo>/rust/tools/unwrap_audit -> <repo>
GAME_SRC = REPO / "rust" / "crates" / "aaemu-game" / "src"

# Same attributes sc_usage.py treats as test-code markers.
TEST_ATTR_RE = re.compile(r"#\[(cfg\(test\)|test|tokio::test[^\]]*|async_std::test[^\]]*)\]")
CFG_TEST_MOD_RE = re.compile(r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*mod\s+(\w+)\s*;")
UNWRAP_RE = re.compile(r"\.unwrap\s*\(\s*\)")
EXPECT_RE = re.compile(r"\.expect\s*\(")


def mask_code(text: str) -> str:
    """Blank out comments and string/char literal bodies (newlines are preserved).

    Borrowed from ``tools/opcode_coverage/sc_usage.py`` (same function, same behaviour): the
    result has exactly the same length and line structure as ``text`` so offsets and line
    numbers stay comparable; anything that disappears was inside a comment or a literal.
    """
    out = list(text)
    i, n = 0, len(text)

    def blank(a: int, b: int) -> None:
        for k in range(a, min(b, n)):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = text[i]
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif c == "/" and i + 1 < n and text[i + 1] == "*":
            j = text.find("*/", i + 2)
            j = n if j < 0 else j + 2
            blank(i, j)
            i = j
        elif (c == "r" or (c == "b" and i + 1 < n and text[i + 1] == "r")):
            # raw string: r"..." / r#"..."# / br#"..."#
            k = i + 1 if c == "r" else i + 2
            hashes = 0
            while k < n and text[k] == "#":
                hashes += 1
                k += 1
            if k < n and text[k] == '"':
                close = '"' + "#" * hashes
                j = text.find(close, k + 1)
                j = n if j < 0 else j + len(close)
                blank(i, j)
                i = j
            else:
                i += 1
        elif c == '"':
            j = i + 1
            while j < n:
                if text[j] == "\\":
                    j += 2
                    continue
                if text[j] == '"':
                    j += 1
                    break
                j += 1
            blank(i, j)
            i = j
        elif c == "'":
            # char literal vs lifetime
            if text[i + 1 : i + 2] == "\\":
                j = i + 2
                while j < n and text[j] != "'":
                    j += 2 if text[j] == "\\" else 1
                j = min(j + 1, n)
                blank(i, j)
                i = j
            elif text[i + 2 : i + 3] == "'" and text[i + 1] != "'":
                blank(i, i + 3)
                i += 3
            else:
                i += 1  # lifetime
        else:
            i += 1
    return "".join(out)


def line_index(text: str) -> list[int]:
    """Offset of the start of every line (index 0 == line 1)."""
    starts, pos = [0], 0
    while True:
        pos = text.find("\n", pos)
        if pos < 0:
            break
        pos += 1
        starts.append(pos)
    return starts


def line_of(starts: list[int], offset: int) -> int:
    lo, hi = 0, len(starts) - 1
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if starts[mid] <= offset:
            lo = mid
        else:
            hi = mid - 1
    return lo + 1


class Source:
    """One Rust file with its masked text, test-line set and non-test ``.unwrap()`` lines."""

    def __init__(self, path: Path, repo: Path, test_only: bool, text: str | None = None):
        self.path = path
        self.rel = str(path.relative_to(repo)).replace("\\", "/")
        self.text = path.read_text(encoding="utf-8", errors="replace") if text is None else text
        self.masked = mask_code(self.text)
        self.starts = line_index(self.text)
        self.lines = self.text.splitlines()
        self.test_lines: set[int] = set()
        if test_only:
            self.test_lines.update(range(1, len(self.lines) + 1))
        self._find_test_regions()
        self.unwrap_sites = self._find_calls(UNWRAP_RE)
        self.expect_sites = self._find_calls(EXPECT_RE)

    def _find_test_regions(self) -> None:
        """Brace match the item that follows a ``#[cfg(test)]`` / ``#[test]`` attribute."""
        for m in TEST_ATTR_RE.finditer(self.masked):
            i, depth = m.end(), 0
            end = None
            limit = min(len(self.masked), m.end() + 4000)
            while i < limit:
                ch = self.masked[i]
                if ch in "([<":
                    depth += 1
                elif ch in ")]>":
                    depth -= 1
                elif ch == "{" and depth <= 0:
                    j, d = i, 0
                    while j < len(self.masked):
                        if self.masked[j] == "{":
                            d += 1
                        elif self.masked[j] == "}":
                            d -= 1
                            if d == 0:
                                break
                        j += 1
                    end = j
                    break
                elif ch == ";" and depth <= 0:
                    end = i  # e.g. `#[cfg(test)] mod tests;`
                    break
                elif ch == "}" and depth <= 0:
                    break  # attribute with no block after it
                i += 1
            if end is None:
                continue
            first = line_of(self.starts, m.start())
            last = line_of(self.starts, end)
            self.test_lines.update(range(first, last + 1))

    def _find_calls(self, pattern: re.Pattern) -> list[int]:
        out = []
        for m in pattern.finditer(self.masked):
            ln = line_of(self.starts, m.start())
            if ln not in self.test_lines:
                out.append(ln)
        return out


def discover(src_root: Path, repo: Path | None = None) -> list[Source]:
    """Read every ``.rs`` file under ``src_root``, flagging test-only files (sc_usage rules)."""
    repo = repo or REPO
    paths = sorted(src_root.rglob("*.rs"))
    texts: dict[str, str] = {}
    for p in paths:
        texts[str(p)] = p.read_text(encoding="utf-8", errors="replace")
    test_only: set[str] = set()
    for p in paths:
        name = p.name
        if name.endswith("_tests.rs") or name in ("test_support.rs", "tests.rs"):
            test_only.add(str(p))
        if "tests" in p.relative_to(src_root).parts[:-1]:
            test_only.add(str(p))
    # `#[cfg(test)] mod x;` declarations pull further files into the test build
    for p in paths:
        for m in CFG_TEST_MOD_RE.finditer(mask_code(texts[str(p)])):
            mod = m.group(1)
            for cand in (p.parent / f"{mod}.rs", p.parent / mod / "mod.rs"):
                if cand.exists():
                    test_only.add(str(cand))
    return [Source(p, repo, str(p) in test_only, texts[str(p)]) for p in paths]


def census(src_root: Path, repo: Path | None = None) -> dict:
    sources = discover(src_root, repo)
    rows = [
        {
            "file": s.rel,
            "count": len(s.unwrap_sites),
            "lines": s.unwrap_sites,
            "expect_count": len(s.expect_sites),
        }
        for s in sources
        if s.unwrap_sites or s.expect_sites
    ]
    rows.sort(key=lambda r: (-r["count"], -r["expect_count"], r["file"]))
    return {
        "src": str(Path(src_root).relative_to(repo or REPO)).replace("\\", "/"),
        "files_scanned": len(sources),
        "files_with_unwraps": sum(1 for r in rows if r["count"]),
        "total_unwraps": sum(r["count"] for r in rows),
        "files_with_expects": sum(1 for r in rows if r["expect_count"]),
        "total_expects": sum(r["expect_count"] for r in rows),
        "files": rows,
    }


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Census of non-test .unwrap() calls (unwrap-policy audit)."
    )
    ap.add_argument(
        "--src", default=str(GAME_SRC), help="source directory to scan (default: game crate src/)"
    )
    ap.add_argument("--top", type=int, default=0, help="print only the N worst files (0 = all)")
    ap.add_argument("--json", action="store_true", help="machine-readable census on stdout")
    ap.add_argument(
        "--file",
        help="list every non-test .unwrap() line (with text) of one file and exit",
    )
    ap.add_argument(
        "--expect",
        action="store_true",
        help="also count .expect(...) sites (same test exclusion) and show both columns",
    )
    args = ap.parse_args(argv)

    src_root = Path(args.src).resolve()
    if not src_root.is_dir():
        print(f"unwrap audit: not a directory: {src_root}", file=sys.stderr)
        return 1

    if args.file:
        target = Path(args.file)
        if not target.is_absolute():
            target = REPO / target
        if not target.is_file():
            print(f"unwrap audit: not a file: {target}", file=sys.stderr)
            return 1
        sources = discover(target.parent, REPO)
        match = next((s for s in sources if s.path == target), None)
        if match is None:
            print(f"unwrap audit: {target} is not under a scanned source tree", file=sys.stderr)
            return 1
        for ln in match.unwrap_sites:
            print(f"{ln}: {match.lines[ln - 1].strip()}")
        print(f"{len(match.unwrap_sites)} non-test .unwrap() call site(s) in {match.rel}")
        return 0

    report = census(src_root)
    if args.json:
        print(json.dumps(report, indent=2))
        return 0

    print(f"unwrap audit: {report['src']}")
    if args.expect:
        print(
            f"{report['files_scanned']} files scanned, {report['files_with_unwraps']} with non-test "
            f".unwrap() ({report['total_unwraps']} total), {report['files_with_expects']} with "
            f"non-test .expect() ({report['total_expects']} total)"
        )
    else:
        print(
            f"{report['files_scanned']} files scanned, {report['files_with_unwraps']} with non-test "
            f".unwrap() calls, {report['total_unwraps']} total"
        )
    rows = report["files"]
    if not args.expect:
        rows = [r for r in rows if r["count"]]
    if args.top:
        rows = rows[: args.top]
    for row in rows:
        if args.expect:
            print(f"{row['count']:5d} {row['expect_count']:5d}  {row['file']}")
        else:
            print(f"{row['count']:5d}  {row['file']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())