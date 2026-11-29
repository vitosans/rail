# Synthetic contract fixtures

The conversations and addresses are fictional. The contract tests use scripted answers.

| File | Purpose | Consumer |
|---|---|---|
| [configured.toml](configured.toml) | Complete split configuration fragment with two definitions | Config parser/edit tests; combine with an existing synthetic account fixture |
| [request.json](request.json) | Structured conversation and two Noul questions | Request builder and local HTTP fixture |
| [response.json](response.json) | Scripted overlapping answers | Parser and pipeline tests only |
| [routing-cases.json](routing-cases.json) | Required resolver outputs, including exact boundaries | Domain tests and independent projection checks |

For routing cases merge `defaults` with each case's `input`; unspecified keys retain defaults. `eligible` means inbox/snooze eligibility for the single-account fixture, and `split_enabled` independently controls that split. In production, unconsented accounts make custom membership ineligible while their conversations still remain in Unsorted. Add that separate account-level query test rather than changing R15's meaning.

`removal_safe` is true only for an included result supported by a manual rule or complete current semantic input; it does not itself encode the split's remove-from-Unsorted preference. `unsorted` applies that preference separately. A current valid probability takes precedence over a transient retry error for the same input; the `error` fixture flag represents absence of a valid current prediction.

All JSON files must parse strictly. The request question keys must exactly equal the response answer keys and derive from the TOML UUIDs. The scripted response probabilities exercise routing boundaries. Review the expected decisions alongside any change to the contract.
