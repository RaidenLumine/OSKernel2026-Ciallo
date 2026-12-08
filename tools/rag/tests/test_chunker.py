import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import rag  # noqa: E402


class BraceTest(unittest.TestCase):
    def test_strings_and_comments_do_not_count(self):
        self.assertEqual(rag.brace_delta('let s = "}"; // }'), 0)
        self.assertEqual(rag.brace_delta("fn f() {"), 1)
        self.assertEqual(rag.brace_delta("}"), -1)
        self.assertEqual(rag.brace_delta("let c = '}';"), 0)


class RustChunkTest(unittest.TestCase):
    def test_doc_comment_stays_with_item(self):
        src = """\
/// Explains the pointer check.
/// Second line.
pub fn user_range(a: usize) -> bool {
    true
}

struct Other;
"""
        chunks = rag.chunk_rust("x.rs", src)
        fn = [c for c in chunks if c.symbol == "user_range"][0]
        self.assertIn("Explains the pointer check", fn.text)
        self.assertEqual(fn.kind, "fn")
        self.assertEqual(fn.start, 1)

    def test_large_function_is_split_at_char_boundary(self):
        body = "\n".join(f"    let x{i} = {i};" for i in range(800))
        src = "fn huge() {\n" + body + "\n}\n"
        chunks = rag.chunk_rust("x.rs", src)
        self.assertGreater(len(chunks), 1)
        for c in chunks:
            self.assertLessEqual(len(c.text), rag.MAX_CHUNK_CHARS)
            self.assertGreaterEqual(c.start, 1)
            self.assertLessEqual(c.start, c.end)

    def test_impl_keeps_symbol(self):
        src = """\
impl Foo for Bar {
    fn a(&self) {}
    fn b(&self) {}
}
"""
        chunks = rag.chunk_rust("x.rs", src)
        self.assertEqual(chunks[0].kind, "impl")
        self.assertEqual(chunks[0].symbol, "Foo for Bar")

    def test_method_chunks_start_at_the_line_they_cite(self):
        body = "\n".join(f"        let x{i} = {i};" for i in range(400))
        src = (
            "impl Foo {\n"
            "    fn a(&self) {\n"
            + body
            + "\n    }\n"
            "    fn b(&self) {}\n"
            "}\n"
        )
        lines = src.splitlines()
        chunks = rag.chunk_rust("x.rs", src)
        self.assertGreater(len(chunks), 2)
        for chunk in chunks:
            self.assertGreaterEqual(chunk.start, 1)
            self.assertGreaterEqual(chunk.end, chunk.start)
            self.assertEqual(chunk.text.splitlines()[0], lines[chunk.start - 1])


class MarkdownChunkTest(unittest.TestCase):
    def test_sections_and_line_numbers(self):
        src = "# A\n\nalpha\n\n## B\n\nbeta\n"
        chunks = rag.chunk_markdown("d.md", src)
        self.assertEqual([c.symbol for c in chunks], ["A", "B"])
        self.assertEqual(chunks[0].start, 1)
        self.assertEqual(chunks[1].start, 5)

    def test_long_section_splits_without_losing_text(self):
        src = "# A\n" + "\n".join(f"line {i}" for i in range(800)) + "\n"
        chunks = rag.chunk_markdown("d.md", src)
        self.assertGreater(len(chunks), 1)
        joined = "\n".join(c.text for c in chunks)
        self.assertIn("line 0", joined)
        self.assertIn("line 799", joined)


class FusionTest(unittest.TestCase):
    def test_rrf_prefers_items_in_both_lists(self):
        fused = rag.rrf_fuse([[1, 2], [2, 3]])
        self.assertGreater(fused[2], fused[1])
        self.assertGreater(fused[2], fused[3])


class DbTest(unittest.TestCase):
    def test_fts_and_symbol_lookup(self):
        with tempfile.TemporaryDirectory() as d:
            db = rag.RagDB(Path(d) / "t.db")
            db.init_schema()
            ids = db.insert_chunks(
                [
                    rag.Chunk("a.rs", 1, 3, "fn", "open_file", "fn open_file() { }"),
                    rag.Chunk("b.rs", 1, 3, "fn", "close_file", "fn close_file() { }"),
                ]
            )
            self.assertEqual(len(ids), 2)
            self.assertEqual(db.bm25("open_file"), [ids[0]])
            self.assertEqual(db.find_symbol("close_file")[0].path, "b.rs")
            db.conn.close()

    def test_search_kind_filters_before_ranking(self):
        with tempfile.TemporaryDirectory() as d:
            db = rag.RagDB(Path(d) / "t.db")
            db.init_schema()
            db.insert_chunks(
                [
                    rag.Chunk("a.rs", 1, 3, "fn", "open_file", "fn open_file() { }"),
                    rag.Chunk("doc.md", 1, 3, "doc", "Opening", "open_file is a call"),
                ]
            )
            results = rag.search(db, None, "open_file", "m", k=10, kind="doc")
            self.assertEqual([ch.path for _, _, ch in results], ["doc.md"])
            db.conn.close()


if __name__ == "__main__":
    unittest.main()
