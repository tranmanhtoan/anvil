> **Design-review findings:** HIGH 1 (baseline, dependency links, Rust timeout and per-project target) and NITs 4 and 5 are resolved in Wave 1 (design section 17). Still open: MEDIUM 2 and MEDIUM 3 (task 3.2). Original note: see `.agents/tasks/phase2b-cascade-router/design-review.md` (1 HIGH, 2 MEDIUM, 2 NIT). HIGH 1: gates in a bare worktree lack node_modules/.venv/target, so apply all three fixes (baseline gate run on HEAD with `gate_baseline_failing` skip; read-only symlink of dependency dirs or drop npm/Python detection in v1; Rust timeout 900s and per-project CARGO_TARGET_DIR). MEDIUM 2: stats row after failover (`FailoverOutcome::Done(Box<TurnDetail>)`). MEDIUM 3: gate-input files changed by the draft (`gate_inputs_changed`, never counted as verified success). NIT 4 canonicalize writable paths; NIT 5 Wave 1 depends_on. Update design.md and cover each with tests. The design loop ended with these open by user decision.

# Phase 2b Verification-Driven Cascade Router — Wave Task DAG
> Dependency-ordered tasks for [`requirements.md`](requirements.md) and [`design.md`](design.md). Pick one unchecked task at a time whose dependencies are ticked.
>
> **Rules for every task** (AGENTS.md sections 3 and 6): tests run offline at `$0` (no real engine, no network except in-process loopback); `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace --offline` pass with zero warnings before the box is ticked; new modules stay under about 400 lines; one Conventional Commit per task, ending with the trailer `Assisted-by: <agent name> <agent@anvil.invalid>`; update `docs/PROGRESS.md` when a wave finishes. No `pnpm build`, `vite build` or `tauri build`; UI checks use `pnpm typecheck` and `pnpm test` only. Do not push. Do not use the dev daemons on 127.0.0.1:7700 or 7701; tests bind `127.0.0.1:0`. `AC n` refers to `requirements.md`. No new third-party dependency is added.

## Wave 0 — Foundation
- [x] `0.1` Add wire types, manifest field and enum arm in `core-protocol`
  - Files: new `src/cascade.rs` (types listed in design section 2), `lib.rs`, `events.rs` (`EventKind::Cascade`, `as_str`, `parse`), `api.rs` (optional `cascade` on `SendTurnRequest` and `SendTurnResponse`, `#[serde(default, skip_serializing_if)]`), `adapter.rs` (`TeamConfig.locality: Option<Locality>`, `AdapterManifest::is_local()`), `daemon/src/failover.rs` (both locality checks call `is_local()`), `team.rs` (`gate_passed`, `gate_failed` with `serde(default)`). Fix every exhaustive `match` on `EventKind` (daemon, cli, `Thread.tsx`).
  - Tests: serde round trips; Phase 2 JSON without the new fields still deserializes; `is_local()` true for `builtin_local` and for `locality = "local"`, false otherwise; unknown key in `[team]` still rejected; `EventKind::Cascade` string mapping. A mock manifest with `locality = "local"` is local for failover and the Phase 2 failover tests pass unchanged (AC 49). Covers AC 40 (additive fields).
- [x] `0.2` Migrations 14–16 and store API [depends_on: 0.1]
  - Files: new `core-store/src/{migrations_p2b,cascade,cascade_tests}.rs`; `lib.rs` concat; `team.rs` (`insert_stat` returns the row id, `engine_task_summary` gate-adjusted, `set_task_gate(id, verdict)`, stats view counts). `cascade_oracle_calls` has no foreign keys and `withheld_files`. Store functions: settings get/merge with validation, `put_gate/get_gate/delete_gate`, `insert_run/update_run/get_run/list_runs`, `insert_gate_run`, `insert_oracle_call/list_oracle_calls`, `abort_running_cascades`, `supersede_awaiting`, `has_running_cascade`, `is_oracle_child`.
  - Tests: AC 1 (fresh and P2-upgrade reach 16, rows unchanged, `open` twice is a no-op); partial unique index rejects a second `running` run for one session; session delete cascades runs and gate runs but leaves `cascade_oracle_calls` rows (AC 47); `insert_stat` returns distinct ids and `set_task_gate` marks exactly that row (AC 44 store part); project delete cascades `project_gates`; settings defaults and merge keep omitted fields (AC 2, store part); summary counts a done+`gate=failed` row as failed (AC 30 part); `abort_running_cascades` and `supersede_awaiting` behavior (AC 33 part).
- [x] `0.3` Worktree and extraction additions [depends_on: 0.1]
  - Files: `core-worktree/src/lib.rs` (`show_file`, `diff_path`), `core-context/src/extract.rs` (`Definition.end_line`, set for every language), `core-mcp/src/builtin.rs` + `gateway.rs` (`Builtin`, `handle_with`; `handle` delegates), `daemon/src/mcp.rs` (reserved server name `anvil`).
  - Tests: `show_file` returns content at a sha and `None` for an absent path; `diff_path` returns only that path; all existing `extract` tests pass and a new test checks `end_line` for Rust, TS, Python, Go fixtures; `handle` output unchanged for existing gateway tests; `handle_with` merges and sorts builtin tools; adding server `anvil` returns 400 (AC 25 part).

- [x] `0.4` Sandbox additions [depends_on: none]
  - Files: `core-sandbox/src/run.rs` (`SandboxedCommand::clear_env`), `policy.rs` (`SandboxPolicy.writable_paths`, default empty), `wrap.rs` (Seatbelt allow before deny rules; bwrap `--bind` for existing paths only).
  - Tests: spawning `env` with `clear_env` prints exactly the variables given, and without it still inherits (AC 42 part); the Seatbelt profile and bwrap args golden strings with and without `writable_paths`; a write to a `writable_paths` entry succeeds and a write to a sibling path fails (real sandbox, cfg unix, skipped with printed reason when `Backend::detect()` is `Err`); all existing `core-sandbox` tests pass unchanged.

## Wave 1 — Gate (priority 1) [depends_on: 0.2, 0.3, 0.4]
- [x] `1.1` Gate config validation and detection (pure) [depends_on: 0.1]
  - Files: `daemon/src/cascade/{gate_cfg,detect}.rs`.
  - Tests: AC 3 (fixture readers for Cargo, package.json, pyproject, go.mod; first-match order; nothing executed, no file written), AC 4 (every rejected case, plus a valid config, unknown field, 64 KiB body cap).
- [x] `1.2` Gate environment and runner [depends_on: 1.1, 0.3, 0.4]
  - Files: `daemon/src/cascade/gate_runner.rs` (`GateRunner` with `runnable()`, `ProcessGateRunner` using `spawn()` with a bounded head/tail reader, own timeout and `kill_tree`, `gate_env`, per-run cache dir), `test_support` `ScriptedGateRunner`.
  - Tests: AC 6 (passed, failed with exit code, timeout within step timeout + 2 s, missing program `error`), AC 7 (`fail_fast` true and false, output cap head/tail), AC 8 (`gate_env` drops `ANVIL_TEST_SECRET` and a fake token variable; policy has `worktree_root` = worktree and `allow_network = false`; no backend gives `error`, never an unsandboxed run; `env` child output equals the allowlist), AC 42 (1 MiB cap with marker, partial output kept on timeout), AC 41 (real `cargo`, `go`, `npm` smoke fixtures, skipped only when the binary is absent with the reason printed, plus the denied-write control step), `runnable()` is `Err` for `Backend::None` and for `Backend::detect()` `Err` (asserted under `cfg(windows)` or by injecting the backend), semaphore limit of 2 (third gate waits), cancel kills the process tree. Basic process tests use the `git` binary; the no-backend branch is asserted explicitly.
- [x] `1.3` Gate routes: settings, project gate, trust, session gate run [depends_on: 1.1, 1.2]
  - Files: `daemon/src/cascade.rs` (mod, routes, `guard_no_running_cascade`), `cascade/settings.rs` (including `oracle_timeout_s`), `lib.rs` route registration; `GET gate` returns `runnable` and `runnable_reason`.
  - Tests: AC 2 (full `GET/PUT` incl. all 400 cases and viewer 403), AC 3 (`GET` shape, `active: null`), AC 4 (route-level 400 and 403), AC 5 (`none` → file shown but not active → adopt → `trusted` → file edit → `changed`, active unchanged; `source=file` with a differing body gives 409; malformed file gives `file_error`), `POST /v1/sessions/{id}/gate` 200/404/409 (`cascade running`, `gate_unavailable`) with `ScriptedGateRunner`; `runnable: false` reported with a reason for an unrunnable runner (AC 6 part).

## Wave 2 — Packet (priority 2) [depends_on: 0.3]
- [ ] `2.1` Failing trace builder [depends_on: 0.3]
  - Files: `core-context/src/trace.rs`.
  - Tests: AC 23 (≤120 lines, ≤300 chars per line, ANSI stripped, ≤10 `first_error_lines` in order, earlier trace ≤40 lines); non-English output yields no error lines but still trimmed output; empty output.
- [ ] `2.2` AST diff of one file [depends_on: 0.3]
  - Files: `core-context/src/astdiff.rs`.
  - Tests: AC 20 (added, removed, modified fixture; hunks only for the modified function; identical bytes on two builds); duplicate names in one file get distinct occurrence keys; unsupported, binary, oversize and non-UTF-8 files fall back to `other_hunk` with 60 lines; added and deleted files.
- [ ] `2.3` Packet assembly, redaction, caps [depends_on: 2.1, 2.2]
  - Files: `core-context/src/packet.rs`, `core-protocol/src/cascade.rs` (`EscalationPacket` serialization order).
  - Tests: AC 21 (24-file cap with `omitted_files`; shrink order checked through `steps_applied`; final size ≤ `max_bytes` for 4096 and 131072; SHA-256 equals the digest of the bytes), AC 22 (`.env` redacted; `AKIA` line replaced; secret strings absent from the JSON and the rendered prompt), generated-path omission (`target/`, `node_modules/`), determinism, golden JSON for one fixture, and AC 37 source scan for the three modules.

## Wave 3 — Cascade controller (priority 3) [depends_on: 1.3, 2.3, 0.2]
- [ ] `3.1` Policy (pure) [depends_on: 0.1]
  - Files: `daemon/src/cascade/policy.rs`.
  - Tests: truth table of `decide` over failures vs threshold 1–5, oracle none/unavailable/cloud/local, `allow_cloud`, `escalation`, budget, `already_escalated` (AC 13, 14, 16, 17, 18 policy parts); AC 37 source scan.
- [ ] `3.2` Controller: start rules, gate/repair loop, events, sweep [depends_on: 3.1, 1.3, 2.3]
  - Files: `daemon/src/cascade/controller.rs`, `lib.rs` (`send_turn` wrapper that inserts the run row before responding, startup sweep, `guard_no_running_cascade` on turn, rewind, apply, discard and fork-with-`from_sha`), `turn.rs` (`execute_turn_detailed` returning `TurnDetail { resp, stat_id, pre_sha }`; repair entry), `team.rs` (`record_outcome_row`; `record_outcome` wraps it), `test_support.rs` (mock local manifest, call counters).
  - Tests: AC 43 (concurrent starts, every guarded route returns 409 during a run, row exists before the response), AC 44 (gate verdict lands on the returned stat id, not a later row; no row for a user error), AC 9 (each skip reason including `oracle_session` and `gate_unavailable`, and `cascade: "on"` cannot enable a disabled setting), AC 10 (pass on first gate), AC 11 (repair prompt contains the trimmed trace; verdict `repaired`; one repair turn), AC 13 (thresholds 1, 2, 3 give 1, 2, 3 gate runs before escalation), AC 33 (409 while `running`, cancel kills the scripted process, restart sweep, `superseded`), AC 34 (event order and AG-UI frames, `needs_attention` on `gate_error`, `GET` shapes with viewer and 401), AC 38 (local-harness prompt prefix bytes identical with cascade on/off and with a failing-trace message), AC 39 (repo `git status`, `HEAD`, refs unchanged; ignored build output absent from `changed_files`).
- [ ] `3.3` Runs and audit routes [depends_on: 3.2]
  - Files: `daemon/src/cascade.rs` (`GET runs`, `GET run`, `cancel`, `GET oracle-calls`).
  - Tests: AC 24 (packet omitted unless `include=packet`), AC 34 (shapes, limits 1–200), `cancel` 409 on a finished run, viewer read allowed and cancel 403.

## Wave 4 — Oracle and `ask_oracle` (priority 4) [depends_on: 3.2, 0.3]
- [ ] `4.1` Oracle selection and escalation [depends_on: 3.2]
  - Files: `daemon/src/cascade/oracle.rs`.
  - Tests: AC 12 (child session, parent link, packet in the first prompt, third gate on the child worktree, both verdicts, no second escalation; the escalation snapshots the draft worktree first and the packet includes a post-turn formatter change), AC 45 (oracle timeout with a paused clock, cancel during the oracle turn, child `Failed`), AC 46 (secret-named files withheld in the child and listed in the audit row, kept in the draft), AC 47 (audit survives session delete), AC 14 (cloud, no consent: zero calls to the oracle adapter, packet stored, `needs_attention`), AC 16 (manual waits, auto+local escalates, auto+cloud+`allow_cloud` escalates, audit consent values), AC 17 (`no_oracle`, `oracle_unavailable` with a down engine, no substitution), AC 18 (budget exhausted, child budget `min(remaining, oracle_budget_usd)`), AC 19 (router order, id tie-break), `oracle_engine` equal to the draft engine is `Unavailable`; fork and oracle-turn errors give `aborted` with the stated reason.
- [ ] `4.2` Manual escalation route [depends_on: 4.1, 3.3]
  - Files: `daemon/src/cascade.rs`.
  - Tests: AC 15 (400 without confirmation for a cloud oracle, success with it and consent `manual_confirmed`, 403 viewer, 409 wrong state, 404 unknown run).
- [ ] `4.3` `ask_oracle` tool [depends_on: 4.1, 0.3]
  - Files: `daemon/src/cascade/ask_tool.rs`, `mcp.rs` (`handle_with` wiring, advertise snapshot, `open_turn(new_wave)`, `oracle_calls` counter, guard when only the builtin exists). The call flow snapshots the caller worktree before the fork, withholds secret files, and bounds the oracle turn by `oracle_timeout_s`.
  - Tests: AC 25 (exact schema, sorted position, byte-identical lists, absent when disabled, not listed for cloud-engine sessions, advertise stays constant inside a wave when the setting flips), AC 26 (every invalid argument and path case incl. symlink escape and secret name), AC 27 (`not_allowed_cloud` with zero adapter calls, oracle child denied, `rate_limited` at the third call, 404 for a revoked key), AC 46 (oracle sees a file the caller wrote earlier in the turn; secret files withheld), AC 45 (`oracle_failed: timeout`, fork removed), AC 28 (answer returned, caller worktree byte-identical even when the oracle writes files, fork removed, spend added, `budget` error), AC 29 (approval with category `mcp` and tool `anvil/ask_oracle` at a gated tier), audit row with kind `advice`.

- [ ] `4.4` Native `ask_oracle` tool in `local-harness` [depends_on: 4.3]
  - Files: `local-harness/src/tools.rs` (constant `ask_oracle` spec in `specs()`, `ToolEnv.oracle_url`, dispatch arm with loopback-only check, argument validation and `reqwest` call), `local-harness/src/adapter.rs` (pass `input.mcp_url`), `daemon/src/mcp.rs` and `turn.rs` (`mcp_url` is set for a local-engine session when the advertise flag is true).
  - Tests (loopback only, `127.0.0.1:0`): `specs()` contains `ask_oracle` with the exact schema and the prefix bytes are identical with and without a daemon URL (AC 48, AC 38); a hand-rolled `tokio::net::TcpListener` fake gateway returns text and `isError` and the tool maps them to ok and err; non-loopback URL, missing URL, and bad arguments return an error result with no connection made; an end-to-end daemon test where the mock-driven local adapter path is replaced by calling `ToolEnv::execute` against the real `/mcp/{key}` handler returns the oracle's answer.

## Wave 5 — Router feedback (priority 5) [depends_on: 3.2, 0.2]
- [ ] `5.1` Gate-adjusted stats and local-first `auto` [depends_on: 3.2]
  - Files: `core-store/src/team.rs`, `daemon/src/team.rs`, `daemon/src/route.rs`, `core-adapters/src/router.rs` (doc comment only).
  - Tests: AC 30 (row marked after a gate, summary adjusted, `gate_passed/gate_failed` in stats, health unchanged after three failing gates), AC 31 (`rank` golden with and without gate failures), AC 32 (local-first, fallback to cloud, disabled keeps Phase 2 behavior; `local_first` flag in `suggest`). Existing Phase 2 router tests pass unmodified.

## Wave 6 — CLI and UI (priority 6) [depends_on: 4.2, 4.3, 5.1]
- [ ] `6.1` CLI `anvil cascade` and `ask` hint [depends_on: 4.2, 5.1]
  - Files: `cli/src/cascade.rs`, `cli/src/cascade/format.rs`, `main.rs`. Subcommands: `settings [--set key=value ...]`, `gate show|detect|adopt --from file|detect|inline|run <session>`, `runs [--session]`, `show <run> [--packet]`, `escalate <run> [--confirm-send-off-machine]`, `cancel <run>`, `audit`. Output states plainly what a cloud escalation sends (a compressed diff and trace plus a copy of the session worktree) and refuses without the flag.
  - Tests: AC 35 and AC 50 (clap parsing for every subcommand; golden strings for runs, gate, settings, audit; `show` of an escalated run prints the child session id, changed files and `anvil apply <id>`; the consent text; refusal without the flag).
- [ ] `6.2` Cascade view in `apps/desktop` [depends_on: 4.2, 4.3]
  - Files: `src/views/Cascade.tsx`, `src/views/cascade.ts`, `src/api.ts`, `src/Shell.tsx`, `src/store.ts`, `Cascade.test.tsx`.
  - Tests: AC 36 and AC 50 (vitest with fixtures: settings, gate and trust badge, timeline, child session link with changed files and an apply button, cloud consent warning with the exact copy, audit list, `awaiting_escalation` confirm button disabled until the checkbox). Run only `pnpm typecheck` and `pnpm test`.

## Wave 7 — Docs and release gate [depends_on: 6.1, 6.2]
- [ ] `7.1` Update docs
  - Files: `docs/architecture.md` (ADR-14 cascade and consent, new tables, new routes, MCP builtin namespace), `docs/adapter-spec.md` (`[team] locality`), `docs/PLAN.md` (tick Phase 2b item 1), `docs/PROGRESS.md` (baseline, AC mapping, next task), `AGENTS.md` repo map (new modules).
  - Test: a documented grep confirming every route in design section 10 appears in `architecture.md`.
- [ ] `7.2` Full verification gate [depends_on: 7.1]
  - Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --offline`, `cd apps/desktop && pnpm typecheck && pnpm test`. Confirm every new file is under about 400 lines (`wc -l`), `cargo tree -i aws-lc-rs` is empty, AC 1–50 each map to at least one passing test (write the mapping in `docs/PROGRESS.md`), and `git status` shows no stray files. Do not run `pnpm build`, `vite build` or `tauri build`.

## Acceptance-criterion to test mapping
| AC | Task(s) | Test location (name prefix) |
| :-- | :-- | :-- |
| 1 | 0.2 | `core-store` `cascade_tests::migrations_reach_16` |
| 2 | 0.2, 1.3 | `core-store` `cascade_tests::settings_*`; `daemon` `cascade::tests::settings_api_*` |
| 3 | 1.1, 1.3 | `daemon` `cascade::detect::tests::*`; `cascade::tests::gate_get_detected` |
| 4 | 1.1, 1.3 | `daemon` `cascade::gate_cfg::tests::*`; `cascade::tests::gate_put_*` |
| 5 | 1.3 | `daemon` `cascade::tests::trust_*` |
| 6, 7, 8 | 1.2, 1.3 | `daemon` `cascade::gate_runner::tests::*`; `cascade::tests::runnable_*` |
| 9, 10, 11 | 3.2 | `daemon` `cascade::tests::skip_*`, `first_pass`, `repair_*` |
| 12 | 4.1 | `daemon` `cascade::tests::escalate_*` |
| 13 | 3.1, 3.2 | `daemon` `cascade::policy::tests::*`, `cascade::tests::threshold_*` |
| 14, 15, 16 | 3.1, 4.1, 4.2 | `daemon` `cascade::tests::consent_*` |
| 17, 18, 19 | 3.1, 4.1 | `daemon` `cascade::tests::oracle_*`, `budget_*` |
| 20, 21, 22, 23 | 2.1–2.3 | `core-context` `astdiff::tests`, `packet::tests`, `trace::tests` |
| 24 | 3.3, 4.1 | `daemon` `cascade::tests::audit_*` |
| 25, 26, 27, 28, 29 | 0.3, 4.3 | `core-mcp` `builtin_tests`; `daemon` `cascade::ask_tool::tests::*` |
| 30, 31, 32 | 0.2, 5.1 | `core-store` `cascade_tests::summary_*`; `daemon` `route::tests::local_first_*`; `core-adapters` `router::tests::gate_adjusted_golden` |
| 33, 34 | 0.2, 3.2, 3.3 | `daemon` `cascade::tests::lifecycle_*`, `events_*` |
| 35 | 6.1 | `cli` `cascade::tests::*` |
| 36 | 6.2 | `apps/desktop` `Cascade.test.tsx` |
| 37 | 2.3, 3.1 | source-scan tests in `core-context` and `daemon` |
| 38 | 3.2, 4.4 | `local-harness` `prompt::tests::prefix_stable_with_cascade_message` |
| 39 | 3.2 | `daemon` `cascade::tests::no_git_pollution` |
| 40 | 7.2 | workspace fmt, clippy, test run; `wc -l` check |
| 41, 42 | 0.4, 1.2 | `core-sandbox` `tests::clear_env_*`, `writable_paths_*`; `daemon` `cascade::gate_runner::tests::smoke_*`, `output_cap_*` |
| 43, 44 | 0.2, 3.2 | `core-store` `cascade_tests::stat_id_*`; `daemon` `cascade::tests::guard_*`, `stat_row_*` |
| 45, 46, 47 | 0.2, 4.1, 4.3 | `daemon` `cascade::tests::oracle_timeout_*`, `withhold_*`; `core-store` `cascade_tests::audit_survives_session_delete` |
| 48 | 4.4 | `local-harness` `tools::tests::ask_oracle_*`, `prompt::tests::prefix_stable_with_ask_oracle` |
| 49 | 0.1 | `daemon` `failover::tests::is_local_*` |
| 50 | 6.1, 6.2 | `cli` `cascade::tests::show_escalated_*`; `apps/desktop` `Cascade.test.tsx` |
