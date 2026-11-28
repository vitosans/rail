"""Replay fixed synthetic scores and explicit email corrections offline.

From the Rail root: python3 scripts/evaluate_split_neighbors.py
Stdout is a deterministic JSON report. No Rail service or model is invoked.

Action/1 covers a recipient's outstanding personal tasks. A studio member votes
on the committee budget while a club observer can ignore the same invitation.
Desk action/2 narrows its previous criterion to formal sign-off. Finance/1
covers actual obligations and transactions. Renewals/1 covers active renewals.
Missing thread/split judgments are unknown and contribute no labels or scores.

The sender arm takes a same-sender majority with ties abstaining. The lexical
arm compares binary word vectors with cosine similarity and requires examples
of both polarities within the same account, split and revision. It counts unique
supporting threads that clear both a fixed floor and an opposing-neighbor
margin. These constants are research assumptions without held-out calibration.
A missing vote passes through the other arm. A disagreement abstains unless
the two-thread policy has at least two qualifying threads for the local vote.

The report counts thread/split decisions. Positive recall includes abstained
positives in its denominator. Coverage counts decisions of either polarity.
Scenario tags can overlap. The first-versus-latest comparison measures how
many predictions change after replacing superseded corrections.
"""

import csv
import json
import math
import re
from collections import Counter, defaultdict
from dataclasses import dataclass, fields
from datetime import date
from pathlib import Path

FIXTURE = (
    Path(__file__).resolve().parent
    / "fixtures/split-neighbors/relative-corrections.tsv"
)
FLOOR = 0.20
MARGIN = 0.08
STOPWORDS = frozenset(
    [
        "a",
        "an",
        "and",
        "are",
        "as",
        "at",
        "be",
        "by",
        "for",
        "from",
        "in",
        "is",
        "it",
        "of",
        "on",
        "or",
        "our",
        "that",
        "the",
        "this",
        "to",
        "with",
        "your",
    ]
)
ARMS = ("fixed", "sender", "relative", "abstain_on_conflict", "two_thread_override")


def terms(text):
    return frozenset(re.findall(r"[^\W_]+", text.casefold())) - STOPWORDS


@dataclass(frozen=True)
class Row:
    role: str
    date: date
    account: str
    thread: str
    family: str
    sender: str
    split: str
    revision: str
    label: int
    score: float | None
    tags: tuple[str, ...]
    text: str

    @property
    def scope(self):
        return self.account, self.split, self.revision


def read_fixture(path):
    with path.open(encoding="utf-8", newline="") as source:
        rows = []
        columns = {field.name for field in fields(Row)}
        for record in csv.DictReader(source, delimiter="\t"):
            if record.keys() != columns:
                raise ValueError("Unexpected correction fixture columns")
            row = Row(
                role=record["role"],
                date=date.fromisoformat(record["date"]),
                account=record["account"],
                thread=record["thread"],
                family=record["family"],
                sender=record["sender"],
                split=record["split"],
                revision=record["revision"],
                label={"include": 1, "exclude": 0}[record["label"]],
                score=float(record["score"]) if record["score"] else None,
                tags=tuple(filter(None, record["tags"].split(","))),
                text=record["text"],
            )
            if row.role == "test":
                if row.score is None or not 0 <= row.score <= 1:
                    raise ValueError(f"Invalid synthetic score for {row.thread}")
            elif row.role != "correction" or row.score is not None:
                raise ValueError(f"Invalid correction or role for {row.thread}")
            rows.append(row)
    correction = sorted(
        (r for r in rows if r.role == "correction"), key=lambda r: r.date
    )
    test = [r for r in rows if r.role == "test"]
    if not correction or not test or correction[-1].date >= min(r.date for r in test):
        raise ValueError("Corrections must all predate the first held-out thread")
    for key in (
        lambda r: (r.account, r.thread),
        lambda r: r.family,
        lambda r: r.text.casefold(),
    ):
        if {key(r) for r in correction} & {key(r) for r in test}:
            raise ValueError(
                "Training/test leakage in thread, template family, or text"
            )
    if len({(r.scope, r.thread, r.date) for r in correction}) != len(correction):
        raise ValueError("Correction order ambiguous within a day")
    if len({(r.scope, r.thread) for r in test}) != len(test):
        raise ValueError("Duplicate held-out thread/criterion judgment")
    return correction, test


def fixed_vote(score):
    if score > 0.70:
        return 1
    if score < 0.30:
        return 0
    return None


def relative_vote(query, exemplars):
    """Return winning polarity and number of qualified, distinct supporting threads."""
    similarities = {0: {}, 1: {}}
    for thread, label, example in exemplars:
        overlap = len(query & example)
        similarity = overlap / math.sqrt(len(query) * len(example)) if overlap else 0.0
        bucket = similarities[label]
        bucket[thread] = max(similarity, bucket.get(thread, 0.0))
    if not all(similarities.values()):
        return None, 0
    best = [max(similarities[label].values()) for label in (0, 1)]
    winner = int(best[1] > best[0])
    cutoff = max(FLOOR, best[1 - winner] + MARGIN)
    support = sum(s >= cutoff for s in similarities[winner].values())
    return (winner, support) if support else (None, 0)


def combine(base, local, support, allow_override):
    if local is None:
        return base
    if base is None or base == local or (allow_override and support >= 2):
        return local
    return None


def memory_snapshot(corrections, keep_first=False):
    memory = defaultdict(dict)
    for r in corrections:
        if keep_first and r.thread in memory[r.scope]:
            continue
        memory[r.scope][r.thread] = r
    return memory


def classify(row, memory):
    history = memory.get(row.scope, {}).values()
    sender_labels = Counter(r.label for r in history if r.sender == row.sender)
    difference = sender_labels[1] - sender_labels[0]
    sender = int(difference > 0) if difference else None
    local, support = relative_vote(
        terms(row.text), [(r.thread, r.label, terms(r.text)) for r in history]
    )
    base = fixed_vote(row.score)
    votes = {
        "fixed": base,
        "sender": sender,
        "relative": local,
        "abstain_on_conflict": combine(base, local, support, False),
        "two_thread_override": combine(base, local, support, True),
    }
    return votes, support


def fraction(num, denom):
    return round(num / denom, 4) if denom else None


def metrics(cases, arm):
    counts = Counter((c["label"], c["votes"][arm]) for c in cases)
    tp, tn = counts[1, 1], counts[0, 0]
    fp, fn = counts[0, 1], counts[1, 0]
    ap, an = counts[1, None], counts[0, None]
    return {
        "n": len(cases),
        "tp": tp,
        "tn": tn,
        "fp": fp,
        "fn_decided": fn,
        "abstained_positive": ap,
        "abstained_negative": an,
        "errors_decided": fp + fn,
        "positive_precision": fraction(tp, tp + fp),
        "positive_recall_all": fraction(tp, tp + fn + ap),
        "coverage": fraction(tp + tn + fp + fn, len(cases)),
    }


def changes(cases, arm):
    events = Counter()
    for case in cases:
        base, proposed = case["votes"]["fixed"], case["votes"][arm]
        if base == proposed:
            continue
        if base is None:
            action = "fill"
        elif proposed is None:
            action = "withhold"
        else:
            action = "reverse"
        judged = base if action == "withhold" else proposed
        events[f"{action}_{'correct' if judged == case['label'] else 'wrong'}"] += 1
    return events


def aggregate(cases):
    return {arm: metrics(cases, arm) for arm in ARMS}


def classify_test_cases(test, current, initial):
    churn = Counter()
    cases = []
    for r in test:
        votes, support = classify(r, current)
        first_votes, _ = classify(r, initial)
        churn.update(arm for arm in ARMS if votes[arm] != first_votes[arm])
        cases.append(
            {
                "scope": "/".join(r.scope),
                "thread": r.thread,
                "family": r.family,
                "label": r.label,
                "synthetic_score": r.score,
                "tags": r.tags,
                "supporting_threads": support,
                "votes": votes,
            }
        )
    return cases, churn


def evaluate(corrections, test):
    current = memory_snapshot(corrections)
    initial = memory_snapshot(corrections, keep_first=True)
    cases, churn = classify_test_cases(test, current, initial)
    return {
        "description": "Hand-authored synthetic scores and labels; offline scenario replay.",
        "settings": {
            "fixed_lower_strict": 0.30,
            "fixed_upper_strict": 0.70,
            "cosine_floor": FLOOR,
            "minimum_margin": MARGIN,
        },
        "correction_events": len(corrections),
        "current_labeled_pairs": sum(map(len, current.values())),
        "revised_polarities_first_to_last": sum(
            initial[scope][thread].label != row.label
            for scope, rows in current.items()
            for thread, row in rows.items()
        ),
        "test_pairs_changed_first_vs_latest_label": {arm: churn[arm] for arm in ARMS},
        "last_correction_date": str(corrections[-1].date),
        "first_test_date": str(min(r.date for r in test)),
        "correction_threads": len({(r.account, r.thread) for r in corrections}),
        "test_threads": len({(r.account, r.thread) for r in test}),
        "correction_families": len({r.family for r in corrections}),
        "test_families": len({r.family for r in test}),
        "overall": aggregate(cases),
        "by_scope": {
            scope: aggregate([c for c in cases if c["scope"] == scope])
            for scope in sorted({c["scope"] for c in cases})
        },
        "by_tag": {
            tag: aggregate([c for c in cases if tag in c["tags"]])
            for tag in sorted({tag for c in cases for tag in c["tags"]})
        },
        "changes_from_fixed": {arm: changes(cases, arm) for arm in ARMS[1:]},
        "cases": cases,
    }


if __name__ == "__main__":
    print(json.dumps(evaluate(*read_fixture(FIXTURE)), indent=2, sort_keys=True))
