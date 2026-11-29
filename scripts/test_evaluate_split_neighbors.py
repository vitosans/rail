import json
import subprocess
import sys
import unittest
from dataclasses import replace
from datetime import date
from pathlib import Path
from tempfile import TemporaryDirectory

from evaluate_split_neighbors import (
    Row,
    classify,
    combine,
    fixed_vote,
    memory_snapshot,
    relative_vote,
)


def words(text):
    return frozenset(text.split())


class SplitNeighborTests(unittest.TestCase):
    def test_fixed_score_cutoffs_are_strict(self):
        for score, expected in [
            (0.29, 0),
            (0.30, None),
            (0.50, None),
            (0.70, None),
            (0.71, 1),
        ]:
            with self.subTest(score=score):
                self.assertEqual(fixed_vote(score), expected)

    def test_empty_or_one_sided_memory_abstains(self):
        query = words("approve budget")
        for exemplars in [
            [],
            [("t1", 1, query), ("t2", 1, query)],
            [("t1", 0, query)],
        ]:
            with self.subTest(exemplars=exemplars):
                self.assertEqual(relative_vote(query, exemplars), (None, 0))

    def test_equal_support_on_opposite_sides_abstains(self):
        query = words("approve budget")
        exemplars = [("include", 1, query), ("exclude", 0, query)]
        for ordered in (exemplars, list(reversed(exemplars))):
            with self.subTest(order=ordered):
                self.assertEqual(relative_vote(query, ordered), (None, 0))

    def test_weak_relatedness_is_insufficient_even_with_clear_margin(self):
        query = words("alpha beta gamma delta epsilon zeta")
        exemplars = [
            ("t1", 1, words("alpha fox grass horse ice jump")),
            ("t2", 0, words("receipt paid")),
        ]
        self.assertEqual(relative_vote(query, exemplars), (None, 0))

    def test_second_neighbor_must_independently_clear_opposing_margin(self):
        query = words("a b c d")
        exemplars = [
            ("best", 1, query),
            ("borderline", 1, words("a b")),
            ("opposing", 0, words("a b c x y")),
        ]
        # Runner-up 2/sqrt(8) and opponent 3/sqrt(20) differ by only 0.036.
        self.assertEqual(relative_vote(query, exemplars), (1, 1))

    def test_two_distinct_negative_threads_can_outvote_a_positive(self):
        query = words("payment already settled")
        exemplars = [
            ("t1", 0, query),
            ("t2", 0, words("settled payment yesterday")),
            ("t3", 1, words("approve new quote")),
        ]
        self.assertEqual(relative_vote(query, exemplars), (0, 2))

    def test_fusion_preserves_single_votes_and_qualified_conflicts(self):
        for base, local, count, expected_strict, expected_override in [
            (None, None, 0, None, None),
            (1, None, 0, 1, 1),
            (0, None, 0, 0, 0),
            (None, 1, 1, 1, 1),
            (None, 0, 1, 0, 0),
            (1, 1, 2, 1, 1),
            (0, 0, 2, 0, 0),
            (1, 0, 1, None, None),
            (1, 0, 2, None, 0),
            (0, 1, 2, None, 1),
        ]:
            with self.subTest(base=base, local=local, count=count):
                self.assertEqual(combine(base, local, count, False), expected_strict)
                self.assertEqual(combine(base, local, count, True), expected_override)

    def test_scopes_and_revised_feedback_isolate_evidence(self):
        first = Row(
            "correction",
            date(2026, 1, 1),
            "work",
            "a",
            "notice",
            "bank",
            "action",
            "1",
            1,
            None,
            (),
            "check receipt",
        )
        query = replace(first, role="test", score=0.5, thread="c")
        opposite = replace(first, thread="b", sender="ops", text="approve budget")
        for changed_scope in [
            {"account": "club"},
            {"split": "finance"},
            {"revision": "2"},
        ]:
            foreign = [
                replace(first, **changed_scope),
                replace(opposite, label=0, **changed_scope),
            ]
            with self.subTest(changed_scope=changed_scope):
                votes, support = classify(query, memory_snapshot(foreign))
                self.assertEqual(
                    (votes["relative"], votes["sender"], support), (None, None, 0)
                )
        revised = replace(first, label=0, date=date(2026, 1, 2))
        votes, support = classify(query, memory_snapshot([first, opposite, revised]))
        self.assertEqual((votes["relative"], votes["sender"], support), (0, 0, 1))

    def test_cli_reports_chronological_holdout_and_consistent_decision_counts(self):
        script = Path(__file__).resolve().with_name("evaluate_split_neighbors.py")
        with TemporaryDirectory() as cwd:
            result = subprocess.run(
                [sys.executable, "-B", str(script)],
                cwd=cwd,
                check=True,
                capture_output=True,
            )
        report = json.loads(result.stdout)
        self.assertLess(report["last_correction_date"], report["first_test_date"])
        self.assertGreater(report["test_threads"], 1)
        self.assertGreater(len(report["cases"]), report["test_threads"])
        for arm, metric in report["overall"].items():
            with self.subTest(arm=arm):
                pairs = [(c["label"], c["votes"][arm]) for c in report["cases"]]
                correct = sum(label == vote for label, vote in pairs)
                wrong = sum(vote is not None and vote != label for label, vote in pairs)
                abstentions = sum(vote is None for _, vote in pairs)
                self.assertEqual(metric["n"], len(pairs))
                self.assertEqual(metric["errors_decided"], wrong)
                self.assertEqual(metric["tp"] + metric["tn"], correct)
                self.assertEqual(
                    metric["abstained_positive"] + metric["abstained_negative"],
                    abstentions,
                )


if __name__ == "__main__":
    unittest.main()
