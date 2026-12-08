import sys
import unittest
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))

import rag  # noqa: E402


class FakeEmbedder:
    def __init__(self, status):
        self.status = status
        self.calls = 0
        self.sizes = []

    def _request_batch(self, batch):
        self.calls += 1
        self.sizes.append(len(batch))
        raise rag.EmbeddingError("fake refusal", status=self.status)


class SplitThenOk:
    def __init__(self):
        self.calls = 0
        self.sizes = []

    def _request_batch(self, batch):
        self.calls += 1
        self.sizes.append(len(batch))
        if len(batch) > 1:
            raise rag.EmbeddingError("too many inputs", status=400)
        return np.asarray([[1.0, 2.0]], dtype=np.float32)


def make_multi(models=("m",), batch_size=8, token_budget=6000, fake=None):
    me = rag.MultiEmbedder(
        base_url="http://127.0.0.1:1",
        api_key="x",
        models=list(models),
        batch_size=batch_size,
        workers=1,
        token_budget=token_budget,
    )
    if fake is not None:
        me.embedders[models[0]] = fake
    return me


class BatchPlanTest(unittest.TestCase):
    def test_token_budget_splits_before_chunk_count(self):
        me = make_multi(batch_size=10, token_budget=1500)
        texts = ["a" * 4000, "b" * 4000, "c" * 400]
        batches = list(me._batches(texts))
        self.assertEqual([(start, len(batch)) for start, batch in batches], [(0, 1), (1, 2)])

    def test_batch_size_caps_chunks(self):
        me = make_multi(batch_size=3, token_budget=100000)
        texts = ["x" * 10] * 7
        sizes = [len(batch) for _, batch in me._batches(texts)]
        self.assertEqual(sizes, [3, 3, 1])


class SplitPolicyTest(unittest.TestCase):
    def test_400_is_split_until_one_chunk(self):
        fake = SplitThenOk()
        me = make_multi(fake=fake)
        results = me._one(0, ["a", "b", "c", "d"])
        self.assertEqual(len(results), 4)
        self.assertEqual([r.start for r in results], [0, 1, 2, 3])
        self.assertEqual(fake.sizes, [4, 2, 1, 1, 2, 1, 1])

    def test_403_is_not_split(self):
        fake = FakeEmbedder(403)
        me = make_multi(fake=fake)
        with self.assertRaises(rag.EmbeddingError):
            me._one(0, ["a", "b", "c", "d"])
        self.assertEqual(fake.calls, 1)

    def test_400_on_one_chunk_is_terminal(self):
        fake = FakeEmbedder(400)
        me = make_multi(fake=fake)
        with self.assertRaises(rag.EmbeddingError):
            me._one(0, ["only"])
        self.assertEqual(fake.calls, 1)


class PathTest(unittest.TestCase):
    def test_default_index_is_a_build_product(self):
        path = str(rag.DEFAULT_DB).replace("\\", "/")
        self.assertTrue(path.endswith("target/rag/index.db"), path)

    def test_dims_flag_is_gone(self):
        import contextlib
        import io

        parser = rag.build_parser()
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                parser.parse_args(["search", "x", "--dims", "1024"])


if __name__ == "__main__":
    unittest.main()
