# consilium UI

A live web view of a `conduct` run — the council deliberating in real time over
the M3b WebSocket (`/ws/session`).

## Run it

In one terminal, start the backend:

```bash
cargo run -- serve            # listens on 127.0.0.1:7878 by default
```

In another, start the UI dev server:

```bash
cd ui
npm install
npm run dev                   # opens http://localhost:5173
```

Type a task, hit **Conduct**, and watch the events stream in. To point at a
different backend, copy `.env.example` to `.env` and edit `VITE_WS_URL`.

## How it's wired

- **Types are generated, not hand-written.** `src/protocol/*.ts` is produced by
  `ts-rs` from the Rust types in `core/src/event.rs` + `core/src/protocol.rs`.
  Run `cargo test` to regenerate them; they are committed so the UI builds without
  cargo. Never hand-edit those files.
- **The brain is a pure reducer.** `src/session/reducer.ts` folds every inbound
  frame into view state; `src/session/parseFrame.ts` parses the wire. Both are
  unit-tested (`npm run test`) with no browser or socket.
- **`useSession` is the only impure part** — it owns the `WebSocket` and
  dispatches parsed frames into the reducer.

## Scripts

| Command | What |
|---|---|
| `npm run dev` | dev server with HMR |
| `npm run build` | typecheck (`tsc -b`) + production build |
| `npm run test` | run the Vitest unit suite once |
| `npm run test:coverage` | unit suite + coverage report |

## Not yet (later slices)

Quota dashboard, the multi-agent Council view, past-runs history, WS reconnect,
and a Playwright E2E (needs a stub WS harness). Slice A is the one live Session
view, one happy path plus the error frames.

## Team experiment

Start the server in a trusted project and launch the UI as above. In Build, select
**Team experiment** and start a run. This sends `kind: "team"` over the existing
session socket. Ordinary conduct runs retain their scheduling policy. Live runs
use the configured provider CLIs and can spend subscription quota.

The group chat shows the plan, assignments, worker reports and operator notes.
Reply prefixes a note with a task number. Workers and judges receive global
constraints and notes addressed to their task. Log shows the complete live event
stream independently of model prompts. Received means the
engine drained the note at a checkpoint. Pause also takes effect at a checkpoint.
Request handoff sends `#N /handoff` while a draft is isolated. If received before
integration it discards that draft and prefers another available worker. A late
message cannot undo integrated edits. Checks are per task and usage is run-wide.

The first independent pair of a wave can run in detached worktrees on a clean
Git root with two workers. Patches are checked and applied in order. A conflict
or unavailable worktree falls back to sequential execution in the project.
Already applied changes remain for review on failure or cancellation. Worktrees
share Git metadata and are not security sandboxes.

Team runs save transcripts including open discussion points in
`~/.consilium/runs`. Routing uses first-pass standings from the last 90 days
for titles with shared words of four or more characters, provider health, local
five-hour token volume and catalog cost tiers. These are estimates. Equal scores
use config order. The worker report format allows a short thesis and one tagged
point. The short handoff summary has a 4096-byte tagged-point budget.
The quality safeguards below can exceed that budget.

Offline checks from the repository root use scripted adapters and temporary repos.

```sh
cargo test -p consilium --lib --test conduct_test --test server_test
cargo test -p consilium --lib paired_context_replay -- --nocapture
(cd ui && npm ci && npm test && npm run build)
```

### What agents receive

Team mode uses Git snapshots around each subtask. The judge sees that task's
edits, including rework. The worker receives the goal, user constraints, all
distinct applicable notes, decisions, checks, public reports, prerequisite
patches (including transitive dependencies), open issues and handoff evidence.
A discarded draft is marked as unapplied. A strict DAG-only report filter lost
an untagged rounding rule during testing and is disabled.

Risk and ambiguity signals, incomplete dependencies or reports, explicitly
referenced external files and handoffs broaden the patch selection. The chat
shows the reason. Conflicting explicit declarations such as
`RULE rounding=half_even` and `RULE rounding=half_up` halt the run for human
resolution. A halt after editing leaves changes in the workspace.

Address notes as `#2 text` or `#2: text`. Even expanded prompts exclude other
tasks' addressed notes and their derived records. A normalized quotation check
also withholds records copying another task's note. This is prompt routing,
not access control. Paraphrases, arbitrary natural-language contradictions and
undeclared links can escape detection. Agents can read shared project files.
Never put secrets in notes. Large snapshot diffs retain the existing 40 KiB
limit and a truncation marker. The operator log includes raw provider events
for this session only.

### Paired offline evaluation

The command above compares the same 11 conversion fixtures with full permitted
task evidence and the default policy. Both use the same privacy checks and
initial worker prompt. The baseline includes all permitted patches. Each fixture
contains two 40-line theme changes. Seven cases broaden context, including a
missing prerequisite, an external file reference and a handoff.

| Metric | Full | Default |
| --- | ---: | ---: |
| Estimated worker input tokens | 10,628 | 7,860 |
| Successful fixtures | 11/11 | 11/11 |
| Input tokens per success, rounded | 966 | 715 |
| Missing required facts | 0/33 | 0/33 |
| Failed boundary checks | 0/33 | 0/33 |

The estimator rounds each prompt's Unicode character count up to a multiple
of four and divides by four. A fixture interpreter selects behavior using three
literal instructions and runs conversion checks for scale, negative values
and half rounding. These checks are coupled to the supplied wording. They test
fact delivery and the fixture program, not live model quality. The 26% reduction
applies to these initial worker inputs only. It excludes planning, tools,
responses, retries and provider overhead. Scripted integration tests separately
inspect actual worker and judge requests and exercise handoff and conflict stops.

### Acceptance criteria and live comparison

Team planning asks for one to three concrete input/outcome pairs per task in
an optional `acceptance` array. The board displays the original criteria
separately from check results. Replacements, the conductor and the configured
reviewer receive the same criteria. No extra planning or judging call is added.
Older plans without the array keep their original task instructions. Criteria
are text only. Configured build and test commands are authoritative and a
failed check overrides a model's acceptance.

See the [four-call live comparison](../eval/team-pair/README.md) for executable
answers, token accounting and the limitations of this sample.
