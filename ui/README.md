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
Reply prefixes a note with a task number. The conductor sees operator notes and
each worker receives the latest relevant note at dispatch. Received means the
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
point. Forwarding distinct tagged points is capped at 4096 bytes per run.

Offline checks from the repository root use scripted adapters and temporary repos.

```sh
cargo test -p consilium --lib --test conduct_test --test server_test
cargo test -p consilium --test conduct_test team_routes -- --nocapture
(cd ui && npm ci && npm test && npm run build)
```
