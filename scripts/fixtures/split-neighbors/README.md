# Compare split routing policies offline

This contributor experiment uses fictional email to compare five ways of deciding
which conversations belong in a split inbox. A split is a group of conversations
selected by a rule, such as “requires my approval.” A criterion revision identifies
the version of that rule. A correction records whether a conversation belongs
under that version for a particular account.

Run the evaluator from the repository root with Python 3.10 or later. It reads
the fixture beside this guide and writes JSON to stdout using the standard library.
It runs offline without a Rail account.

```sh
python3 scripts/evaluate_split_neighbors.py
```

The [corrections fixture](relative-corrections.tsv) contains fictional messages,
invented labels and hand-authored scores. It has 26 earlier corrections and 34
held-out judgments across 21 later conversations. The script applies each
correction within its account, split and criterion revision. The latest correction
to a conversation in that scope supersedes the earlier one.

The report compares five policies on the same judgments. Three use a fixed score,
a same-sender vote or text similarity to earlier corrections. The remaining two
combine the fixed score and the text vote. They differ on whether two supporting
conversations can override a conflicting score. Compare `errors_decided` alongside
`coverage` to see how many mistakes each policy makes and how often it abstains.

These measurements apply only to the fictional scenarios in the fixture.
