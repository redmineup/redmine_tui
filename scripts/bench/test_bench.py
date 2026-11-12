"""Checks of the benchmark helpers that need no Server. Run: python3 -I -m unittest discover -s scripts/bench"""
import json, os, sys, unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench


class Tokenizer(unittest.TestCase):
    def test_known_values(self):
        # independent worked examples of heuristic-v1, counted by hand
        self.assertEqual(bench.tokens(""), 0)
        self.assertEqual(bench.tokens("hello world"), 2 + 2)  # ceil(5/4) twice, one plain space is free
        self.assertEqual(bench.tokens('{"id":12345}'), 1 + 1 + 1 + 1 + 1 + 2 + 1)  # { " id " : 12345 }
        self.assertEqual(bench.tokens("a\n\nb"), 1 + 1 + 1)  # a, one whitespace run, b

    def test_is_deterministic_and_grows_with_content(self):
        t = '{"a":[1,2,3]}'
        self.assertEqual(bench.tokens(t), bench.tokens(t))
        self.assertLess(bench.tokens(t), bench.tokens(t + t))


class Extraction(unittest.TestCase):
    RAW = json.dumps({"issues": [{"id": 1, "subject": "A", "status": {"name": "New"}},
                                 {"id": 4, "subject": "B", "status": {"name": "Closed"}}]})
    COMPACT = '@schema issues/v1\n@fields id,subject,status.name\n[1,"A","New"]\n[4,"B","Closed"]\n@page returned=2 total=2'

    def test_raw_cli_json_and_compact_agree(self):
        cli = json.dumps({"data": [{"id": 1, "subject": "A", "status": {"name": "New"}},
                                   {"id": 4, "subject": "B", "status": {"name": "Closed"}}]})
        want = {1: ("A", "New"), 4: ("B", "Closed")}
        for out in (self.RAW, cli, self.COMPACT):
            self.assertEqual(bench.issue_rows(out), want)

    def test_a_truncated_answer_is_not_a_success(self):
        short = '@fields id,subject,status.name\n[1,"A","New"]'
        self.assertNotEqual(bench.issue_rows(short), bench.issue_rows(self.RAW))
        self.assertFalse(bench.has_all("note number 7", ["note number 6", "note number 7"]))


if __name__ == "__main__":
    unittest.main()
