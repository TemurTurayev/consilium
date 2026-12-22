# Four-call context comparison

Two models each fixed the same three broken Python expressions twice. Every
call got the same goal, criteria, task notes, public reports and prerequisite
patch. Full also received all permitted sibling patches, including unrelated
chart and styling changes with similar vocabulary. The selected arm used the
production Team policy. The rounding and retry rules came from sibling reports.
Neither prompt included the synthetic addressed canary for task 8.

| Requested model | Arm | Input | Output | Total | Tokens / successful function | Defects left |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| claude-opus-5-5 | full | 3962 | 357 | 4319 | 1439.7 | 0/3 |
| claude-opus-5-5 | selected | 2906 | 334 | 3240 | 1080 | 0/3 |
| gemini-4-hydrogen-high | full | 28105 | 3083 | 31188 | 10396 | 0/3 |
| gemini-4-hydrogen-high | selected | 27067 | 4226 | 31293 | 10431 | 0/3 |

Each row is one fresh, one-turn CLI session in an empty temporary directory.
Claude ran full first with safe mode, no tools, strict MCP configuration and
session persistence disabled. Antigravity ran selected first with sandbox and
slash commands disabled. We selected the Gemini model by CLI argument. Its
response did not independently identify the serving model. Each session was
given only the synthetic prompt, with no project files supplied. The CLI
usage reports include their respective overheads. Claude input includes cache
creation and reads. Output already includes reasoning. Gemini thinking grew
from 2994 to 4132 tokens, enough to offset the shorter input. Claude reported
a combined cost estimate of USD 0.060402. No Gemini price was returned.
Subscription billing and remaining quota were not measured.

The estimated visible prompts alone were 1162 and 613 tokens (characters / 4,
rounded up). The actual total changed by −25.0% for Claude and +0.34% for
Gemini. The shared cost of each batch is divided by the number of functions
passing every input. These three fixes within a call are correlated. This
single paired sample per provider cannot establish general quality parity,
savings, or effects on autonomous repository edits.

## Reproduce without a subscription

From the repository root, run the following commands. Neither calls a model.

```sh
python3 eval/score_team_pair.py
CONSILIUM_PAIR_DIR="$(mktemp -d)/prompts" cargo test -p consilium --lib export_live_pair -- --ignored --nocapture
```

The scorer interprets the returned expressions using a restricted arithmetic
AST. Every function faces all integers from −100 through 100 plus −1000000,
−999995, 999984, 999995 and 1000000. The original functions failed 91 rounding,
165 paging and 203 retry checks. None of the four returned batches failed any
of the 618 checks. Tests cover both signs, exact ties, page edges, negative
indices and saturated delays. They do not prove correctness over the domain.

The exporter uses the Team plan parser, context projections, scope preamble
and worker brief. It adds a fixed JSON response format in place of a thesis.
Recorded output files here contain only the returned expressions. Usage
contains counters, without session IDs. Prompt SHA-256 digests are below.

- Full `ba5307bb594fe9a6b6b956754f5f6a8aa62436603fda65acd939c4f74ffdf456`
- Selected `16b8bdb3ff5a3b6e802371e2a2c42c616d27682698c5c24013779cfeeff7004f`

The live comparison isolates worker prompts. Planning, verification, transfer
and independent review are covered separately by a scripted integration test.

```sh
cargo test -p consilium --test conduct_test team_fixed_acceptance
```
