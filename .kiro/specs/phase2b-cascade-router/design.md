# Phase 2b Verification-Driven Cascade Router — Technical Design
> Implements [`requirements.md`](requirements.md). `REQ-P2B-n.m` and `AC n` refer to that file. Section 16 lists review responses (empty until a review exists).

## 1. Overview and locked stack
A local engine drafts. A deterministic **gate** (the project's lint, typecheck and test commands, run through `core-sandbox` in the session worktree) judges the draft. One failure sends the trimmed trace back to the same local engine for a repair turn. After `threshold` failures (default 2) a pure policy function decides between escalating to the **oracle** engine, waiting for the user, or stopping. Escalation forks the session onto the oracle engine (Phase 2 `fork_core`), sends a compressed **escalation packet** (symbol-level AST diff plus failing trace) in the prompt, and gates the oracle's result. The `anvil__ask_oracle` MCP tool gives a running local turn the same oracle in advice-only form. Gate results are written onto the turn's `engine_task_stats` row, so Phase 2's router sees verified outcomes.

**Stack (locked on approval):** Rust 2024 / MSRV 1.85, `axum` routes in `anvil-daemon`, `rusqlite` migrations in `anvil-store`, `tokio` background task per run, `core-sandbox` for gate processes, `core-context` (tree-sitter `extract`, `trim_output`) for packet building, `sha2` for digests (already a workspace dependency), `toml` for `.anvil/gate.toml` (already used by `core-protocol`), `clap` CLI, React 19 + Vite web UI. **No new third-party dependency.** No new crate: the work spreads over existing crates with small modules (section 2).

## 2. Placement (files)
| Crate | New files | Modified files |
| :--- | :--- | :--- |
| `core-protocol` | `src/cascade.rs` (wire types: `GateConfig`, `GateStep`, `StepKind`, `GateResult`, `CascadeSettings`, `CascadeRunView`, `EscalationPacket`, `Verdict`, `SkipReason`, `CascadeStart`) | `lib.rs` (re-export), `events.rs` (`EventKind::Cascade`), `api.rs` (`SendTurnRequest.cascade: Option<CascadeToggle>`, `SendTurnResponse.cascade: Option<CascadeStart>`, `CreateSessionRequest` unchanged), `adapter.rs` (`TeamConfig.locality`, `AdapterManifest::is_local()`), `team.rs` (`EngineStats.gate_passed/gate_failed`, `#[serde(default)]`) |
| `core-store` | `src/migrations_p2b.rs`, `src/cascade.rs` (settings, gates, runs, gate runs, oracle calls), `src/cascade_tests.rs` | `lib.rs` (migration concat), `team.rs` (`engine_task_summary` gate-adjusted; `last_task_stat_id`, `set_task_gate`) |
| `core-context` | `src/astdiff.rs` (symbol diff of one file), `src/trace.rs` (failing trace), `src/packet.rs` (assemble and shrink) | `extract.rs` (`Definition.end_line`), `lib.rs` |
| `core-worktree` | none | `lib.rs` (`ShadowGit::show_file(sha, path) -> Option<Vec<u8>>`, `ShadowGit::diff_path(from, to, path)`) |
| `core-mcp` | `src/builtin.rs` (`Builtin` trait) | `gateway.rs` (`handle_with`), `lib.rs` |
| `core-adapters` | none (router stays pure) | `router.rs` doc only; `mock_ext.rs` unchanged |
| `daemon` | `src/cascade.rs` (mod + routes), `src/cascade/{policy,controller,gate_runner,gate_cfg,detect,oracle,ask_tool,settings}.rs`, `src/cascade/tests*.rs` | `lib.rs` (routes, `send_turn` wrapper, startup sweep), `turn.rs` (expose repair-turn entry), `mcp.rs` (`handle_with`, reserved name, advertise snapshot), `route.rs` (local-first `auto`), `team.rs` (stats view) |
| `cli` | `src/cascade.rs`, `src/cascade/format.rs` | `main.rs` (`Commands::Cascade`), `ask` printing |
| `apps/desktop` | `src/views/Cascade.tsx`, `src/views/cascade.ts` (helpers), `src/views/Cascade.test.tsx` | `api.ts`, `Shell.tsx` (nav entry), `store.ts` (frame handling) |
| docs | | `docs/architecture.md` (ADR-14 + schema + routes), `docs/PLAN.md`, `docs/PROGRESS.md`, `docs/adapter-spec.md` (`[team] locality`), `AGENTS.md` repo map |

Pure modules (no I/O, no clocks): `daemon/src/cascade/policy.rs`, `core-context/src/{astdiff,trace,packet}.rs`, `daemon/src/cascade/gate_cfg.rs` (validation), `daemon/src/cascade/detect.rs` (reads file presence through a `&dyn Fn(&str) -> Option<String>` file reader so it is testable with a map).

## 3. SQLite migrations (`core-store/src/migrations_p2b.rs`, entries 14–16)
`user_version` moves from 13 to 16. The Phase 2 list stays untouched; `lib.rs` concatenates `BASE + P2 + P2B`.
```sql
-- 14: gate verdict on a turn's statistics row, and the cascade tables
ALTER TABLE engine_task_stats ADD COLUMN gate TEXT CHECK (gate IN ('passed','failed'));
CREATE TABLE cascade_runs (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  project_id TEXT NOT NULL, engine_id TEXT NOT NULL, task_type TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('running','awaiting_escalation','finished')),
  verdict TEXT, reason TEXT, threshold INTEGER NOT NULL, gate_failures INTEGER NOT NULL DEFAULT 0,
  base_sha TEXT NOT NULL, oracle_engine TEXT, child_session_id TEXT,
  packet_json TEXT, packet_sha256 TEXT, packet_bytes INTEGER,
  started_at INTEGER NOT NULL, finished_at INTEGER);
CREATE UNIQUE INDEX idx_cascade_one_running ON cascade_runs(session_id) WHERE state = 'running';
CREATE INDEX idx_cascade_session ON cascade_runs(session_id, started_at);
CREATE TABLE cascade_gate_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT, run_id TEXT NOT NULL REFERENCES cascade_runs(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL, session_id TEXT NOT NULL, result TEXT NOT NULL CHECK (result IN ('passed','failed','error')),
  failed_step TEXT, exit_code INTEGER, timed_out INTEGER NOT NULL DEFAULT 0, duration_ms INTEGER NOT NULL,
  steps_json TEXT NOT NULL, trace_json TEXT, stats_row_id INTEGER, started_at INTEGER NOT NULL);
-- 15: egress audit (every escalation and every ask_oracle consultation)
CREATE TABLE cascade_oracle_calls (
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL CHECK (kind IN ('escalation','advice')),
  run_id TEXT REFERENCES cascade_runs(id) ON DELETE CASCADE, session_id TEXT NOT NULL,
  child_session_id TEXT, oracle_engine TEXT NOT NULL, vendor TEXT NOT NULL,
  locality TEXT NOT NULL CHECK (locality IN ('local','cloud')),
  consent TEXT NOT NULL CHECK (consent IN ('auto','manual_confirmed','tool_allow_cloud','local')),
  packet_sha256 TEXT NOT NULL, packet_bytes INTEGER NOT NULL, created_at INTEGER NOT NULL);
-- 16: adopted project gates (outside the repository)
CREATE TABLE project_gates (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  config_json TEXT NOT NULL, source TEXT NOT NULL CHECK (source IN ('file','detected','inline')),
  file_sha256 TEXT, adopted_at INTEGER NOT NULL);
```
`gate` is NULL for turns that never ran a gate, so every Phase 2 query keeps its meaning. `cascade_runs.verdict` is NULL while the run is not `finished`. `engine_task_stats.gate` stays NULL when a gate ends `error`. Verdict values: `passed`, `repaired`, `escalated_passed`, `escalated_failed`, `exhausted`, `gate_error`, `aborted`, `cancelled`, `superseded`. `reason` values: `no_oracle`, `oracle_unavailable`, `budget`, `daemon_restart`, `engine_error:<class>`, `gate_unavailable`. Settings live in the existing `settings` table under `cascade.*` keys (merge-on-`PUT`, the Phase 2 pattern in `core-store/src/team.rs`).

## 4. Gate discovery, configuration and trust (`daemon/src/cascade/{gate_cfg,detect}.rs`)
**Format.** The same shape in the API (JSON) and in `.anvil/gate.toml`:
```toml
version = 1            # required, must be 1
fail_fast = true       # optional, default true
[[step]]
name = "typecheck"     # 1-40 chars, [a-z0-9_-], unique in the gate
kind = "typecheck"     # lint | typecheck | test | custom
argv = ["cargo", "check", "--workspace", "--offline"]   # 1-32 entries, each 1-1024 chars, no NUL
cwd = "."              # optional, relative, no "..", no absolute, default "."
timeout_s = 600        # optional, 1-1800, default 300
```
Unknown fields are rejected (`deny_unknown_fields`). `argv[0]` must be a bare program name (no `/` or `\`) or a `./`-relative path inside the worktree; absolute paths and the interpreters `sh bash zsh dash fish cmd powershell pwsh` are rejected. This rejects the obvious shell escape; it is a lint, not the security boundary. The boundary is the sandbox (section 5) plus the trust rule below. Total timeout of a gate is capped at 3600 s (sum of step timeouts, checked at validation).

**What counts as deterministic** (REQ-P2B-2.2): direct exec, allowlisted environment, no network, wall-clock timeout, exit status as the only input to the verdict. Anvil does not parse test output to decide pass or fail. Flakiness is not detected (A1).

**Detection** is a pure function `detect(read: &dyn Fn(&str) -> Option<String>) -> Option<GateConfig>`. It checks file presence and reads manifests only. First match wins in this order: `Cargo.toml` (`clippy --workspace --all-targets --offline -- -D warnings` as lint, `check --workspace --offline` as typecheck, `test --workspace --offline` as test), `package.json` (each of the scripts `lint`, `typecheck`, `test` that exists becomes `npm run <script>` with the matching kind), `pyproject.toml` (`ruff check .` if `[tool.ruff]`, `mypy .` if `[tool.mypy]`, `pytest -q` if `[tool.pytest.ini_options]`), `go.mod` (`go vet ./...`, `go test ./...`). A monorepo with several manifests gets the first match only; the user edits the proposal before adopting. Detection never executes anything and never writes.

**Trust (REQ-P2B-1.3, 1.4).** `PUT /v1/projects/{id}/gate` (admin) validates and stores the config in `project_gates` with `source` and, for `file`, the file's SHA-256. The cascade controller reads only `project_gates`. `GET` computes `trust`: `none` when no row; `changed` when `source = file` and the current file hash differs; otherwise `trusted`. Rationale for the alternative that was rejected: running `.anvil/gate.toml` directly would make `git clone` + one local turn run attacker-chosen commands. The adopted-copy rule costs one extra CLI step (`anvil cascade gate adopt --from file|detect`).

## 5. Gate execution (`daemon/src/cascade/gate_runner.rs`)
`trait GateRunner: Send + Sync { async fn run(&self, cfg: &GateConfig, worktree: &Path, cancel: &CancellationToken) -> GateResult }`. `ProcessGateRunner` is the production impl; `ScriptedGateRunner` (in `test_support`) returns queued results and records calls, so the controller is tested with no processes.

`ProcessGateRunner` builds, per step, `SandboxedCommand::new(argv[0], policy).args(argv[1..])` with `SandboxPolicy { worktree_root: worktree, allow_network: false, timeout_ms: timeout_s*1000, .. }` and `.env_clear()`-equivalent (`SandboxedCommand` env starts empty; only `gate_env()` entries are added). `gate_env()` is a pure function: from the daemon's environment it copies `PATH`, `HOME`, `TMPDIR`/`TEMP`, `SystemRoot` (Windows), `RUSTUP_HOME`, `CARGO_HOME`, `LANG` is replaced by `LC_ALL=C`, plus `CI=1`. Nothing else (so `ANVIL_*`, bearer tokens and cloud keys never reach a gate). Toolchain read paths (`CARGO_HOME`, `RUSTUP_HOME`, `HOME/.cache`, a `node_modules` outside the worktree) are added as `readonly_paths`. A toolchain that must write there fails closed (A10).

Per step: spawn, wait with the timeout, capture combined output to a bounded buffer (1 MiB: first 512 KiB and last 512 KiB kept). Verdict: exit 0 → `passed`; non-zero or timeout → `failed`; `SandboxError::Spawn`, backend missing (`Backend::None` is **not** accepted for gates: if `detect_backend()` returns `None` the step is `error` with `gate_unavailable`) → `error`. A `failed` step builds a `FailingTrace` with `core-context::trace` (section 7). `fail_fast` and `skipped` follow REQ-P2B-2.4. A daemon-wide `tokio::sync::Semaphore(2)` bounds concurrent gates (REQ-P2B-2.6). Cancel calls `SandboxedChild::kill_tree`.

Shadow-Git hygiene (AC 39): the gate writes build output in the worktree. `ShadowGit::init` already writes `info/exclude` (`SHADOW_EXCLUDES`) and `git add -A` honors `.gitignore`. A task verifies with a test that an ignored `target/` file does not appear in `changed_files`. If the host project does not ignore its build dir, those files show up in the next snapshot and diff; the packet builder drops any path under `target/`, `node_modules/`, `dist/`, `build/`, `.venv/`, `__pycache__/` as `omitted_files` with reason `generated`.

## 6. Cascade controller (`daemon/src/cascade/{policy,controller,settings}.rs`)
**Start (`send_turn` wrapper in `lib.rs`).** After `execute_turn` returns `Ok(resp)`, `cascade::maybe_start(&state, &resp, &req, task_type, pre_sha)` evaluates REQ-P2B-3.1 in this order and returns `CascadeStart::Skipped(reason)` at the first miss: settings disabled → `disabled`; request toggle `off` → `turn_off`; `!manifest.is_local()` for `resp.session.engine_id` → `non_local_engine`; no `project_gates` row → `no_gate`; `changed_files(pre_sha, head)` empty → `no_changes`. A request `cascade: "on"` cannot enable a disabled setting (it can only tighten). Otherwise it inserts a `cascade_runs` row in state `running` (the partial unique index makes a second concurrent run impossible; a violation maps to 409), marks the turn's stats row via `last_task_stat_id(session_id)`, spawns `controller::run(state, run_id)` with `tokio::spawn`, registers a `CancellationToken` in `AppState.cascade_runs: Mutex<HashMap<String, CancellationToken>>`, and returns `CascadeStart::Started { run_id }`. `pre_sha` is the `shadow_sha` of the draft turn's `turn_start` event. The session is the one in `resp.session` (a Phase 2 failover child counts as the draft session).

**Policy (pure, `policy.rs`).**
```rust
pub enum Action { Repair, Escalate(ConsentMode), Await(AwaitReason), Exhaust(Reason) }
pub struct Facts { failures: u8, threshold: u8, escalation: Escalation, oracle: OracleChoice,
                   allow_cloud: bool, budget_left: Option<f64>, already_escalated: bool }
pub fn decide(f: &Facts) -> Action
```
`decide` is called after every failed gate: `failures < threshold` → `Repair`. At `failures == threshold` (and never once `already_escalated`): `OracleChoice::None` → `Exhaust(no_oracle)`; `Unavailable` → `Exhaust(oracle_unavailable)`; budget left `Some(x)` with `x <= 0` → `Exhaust(budget)`; oracle cloud and not `allow_cloud` → `Await(CloudNotAllowed)`; `escalation == manual` → `Await(Manual)`; else `Escalate(Auto)`. A failed gate after an escalation never calls `decide`; the run finishes `escalated_failed`.

**Loop (`controller.rs`).** Pseudocode for run `r` on session `s`:
1. `emit(gate_started)`; `gate_runner.run(...)` → `GateResult`; store `cascade_gate_runs`; `set_task_gate(stats_row, passed|failed)`; `emit(gate_finished)`.
2. `passed` → verdict `passed` when this is gate 1, `repaired` otherwise. `error` → verdict `gate_error`, `needs_attention` event. `failed` → `failures += 1`, `decide`.
3. `Repair`: `emit(repair_started)`, build the repair prompt (below), call `turn::execute_turn(state, s, prompt, Hop{ depth: u8::MAX, .. })` (depth at the cap so Phase 2 failover cannot trigger during a repair, REQ-P2B-3.8), the repair turn writes its own stats row, then loop to 1 with that row as the gate's target. An `Err` ends the run `aborted` with `engine_error:<class>`.
4. `Escalate(consent)` → section 8 `oracle::escalate`; `Await(why)` → state `awaiting_escalation`, packet stored, `needs_attention` event with `reason`; `Exhaust(reason)` → verdict `exhausted`, `needs_attention` event.
5. Every exit path writes `finished_at`, state `finished` (except `Await`), removes the cancel token, and appends the `finished` event. A cancelled token ends the run `cancelled` at the next checkpoint (between steps and turns) and kills a running gate.

**Repair prompt (tail-only, KV-safe).** A normal user message sent as the next turn: `The project gate failed at step "<name>" (<kind>). Fix the cause with minimal changes and do not edit the gate configuration.\n\n<trace.render()>`. The trace text is the already trimmed failing trace (section 7), capped at 4 KiB. Nothing is added to the system prompt, tool schemas or repo map, so the byte-0 prefix is unchanged (NFR-3, AC 38).

**Restart sweep and concurrency.** On startup `Store::abort_running_cascades()` sets `state='finished', verdict='aborted', reason='daemon_restart'` for rows still `running`. `send_turn` first calls `Store::supersede_awaiting(session_id)` (a user continuing the session abandons a waiting escalation: verdict `superseded`) and returns 409 when a `running` run exists for the session. Fork, apply and rewind routes are unchanged; rewinding a session with a `running` run returns 409 through the same check (one added line in `rewind_session`).

## 7. Packet: AST diff and failing trace (`core-context/src/{astdiff,trace,packet}.rs`)
**Wire shape (`EscalationPacket`, serialized with sorted keys and fixed order, no timestamps, no absolute paths):**
```json
{ "v": 1, "goal": "<original prompt, <=4000 chars>",
  "attempts": [{ "n": 1, "kind": "draft", "engine": "local" }, { "n": 2, "kind": "repair", "engine": "local" }],
  "diff": { "files": [
      { "path": "src/lib.rs", "status": "modified",
        "symbols": [
          { "change": "modified", "kind": "function", "name": "parse", "line": 42,
            "before": "fn parse(s: &str) -> Ast", "after": "fn parse(s: &str) -> Result<Ast, Error>" },
          { "change": "added", "kind": "function", "name": "helper", "line": 90, "after": "fn helper() -> u32" },
          { "change": "removed", "kind": "function", "name": "old", "line": 12, "before": "fn old()" } ],
        "hunks": ["@@ -42,6 +42,9 @@\n..."], "other_hunk": null },
      { "path": ".env", "status": "modified", "redacted": true } ],
    "omitted_files": [{ "path": "a.rs", "added": 3, "removed": 1, "reason": "limit" }] },
  "trace": { "step": "test", "kind": "test", "argv": ["cargo","test"], "exit_code": 101, "timed_out": false,
             "first_error_lines": ["error[E0308]: mismatched types"], "output": "<trimmed>" },
  "earlier_trace": { "...": "same shape, output <=40 lines" } }
```
**AST diff (`astdiff.rs`).** `file_diff(path, before: Option<&str>, after: Option<&str>, hunks_unified: &str) -> FileDiff`. For a supported language (`Lang::from_path`) and both sources ≤ 256 KiB and valid UTF-8, it runs `extract` on each side. `Definition` gains `end_line` (additive field set in `extract.rs`; existing tests keep passing). A definition's key is `(kind, name, occurrence_index_among_same_kind_and_name)`. A key present only in `after` is `added`; only in `before`, `removed`; in both it is `modified` when the signature differs or the SHA-256 of the line range text differs. Symbols are sorted by `(line, name)`. `hunks` are the unified-diff hunks from `ShadowGit::diff_path(base, head, path)` whose new-side range overlaps a `modified` symbol range (or old-side for the before range), each cut to 40 lines; hunks overlapping nothing join `other_hunk` (first 20 lines). For unsupported, binary, oversize or non-UTF-8 files: `symbols: null`, `other_hunk` = first 60 lines. A deleted or added file has symbols only (`added` or `removed` per definition) and no hunks. Renames appear as delete plus add (no rename detection; documented). Paths are sorted bytewise.

**Trace (`trace.rs`).** `build_trace(step, kind, argv, outcome, raw) -> FailingTrace`: strips ANSI, applies `trim_output` with `TrimOptions { max_lines: 120, max_line_chars: 300 }`, and picks up to 10 `first_error_lines` (first lines, in order, matching `(?i)\b(error|failed|panicked|assertion|traceback|exception)\b`, each cut to 200 chars). The `earlier_trace` uses `max_lines: 40` and no `first_error_lines`. English patterns only (known limit).

**Assembly and caps (`packet.rs`).** `assemble(inputs, max_bytes) -> Packet { json: String, sha256, bytes, steps_applied: Vec<Shrink> }`. Redaction first (REQ-P2B-5.4): a file where `is_secret_filename(basename)` becomes `{ path, status, redacted: true }`; any hunk or `other_hunk` for which `contains_secret(hunk)` is true is replaced by the fixed string `[redacted: secret pattern]`; a symbol signature that matches is replaced by the same string. Then the file list is cut to 24 (rest into `omitted_files`, sorted by changed line count descending then path). If serialized size exceeds `max_bytes`, apply in order and stop as soon as it fits: (1) drop `earlier_trace`; (2) cut every hunk to 20 lines; (3) drop `other_hunk` and `hunks` entirely (symbols stay); (4) move files from the end of the sorted list into `omitted_files` until it fits. If the packet still exceeds `max_bytes` after (4) with zero files, `output` of the trace is cut line by line from the middle. `steps_applied` is returned for tests and stored in the `finished` event. `sha256` is over the exact stored bytes.

**Prompt rendering.** The oracle child's first prompt is `handoff_preamble(<draft engine>, "gate_failed") + "```anvil-escalation-packet\n" + packet.json + "\n```\n\nThe local engine could not make the project gate pass after <N> gate runs. Fix the code so the gate passes. Change only what the failures require.\n\nTask:\n" + goal`. The preamble keeps Phase 2 mock directives (`fail[<ids>]:`) working in child sessions (Phase 2 design 3.5).

## 8. Oracle: selection, escalation and `ask_oracle` (`daemon/src/cascade/{oracle,ask_tool}.rs`)
**Selection (`oracle::choose`).** Reads `cascade.oracle_engine`. When set: the engine must exist, be in the roster, enabled, installed (`installed_cache`), and not `down` (`effective(health, now)`), otherwise `OracleChoice::Unavailable`. A local explicit oracle (for example a larger local model) is valid. When unset: `router::rank(task, inputs, roster_only = true, now)` over roster engines filtered to `!is_local()`, top entry or `OracleChoice::None`. The router input is the Phase 2 `RouteInput` list already built by `route.rs`. Locality is `manifest.is_local()` (A4).

**Escalation (`oracle::escalate(state, run, consent)`).** (1) Build the packet from `cascade_runs.base_sha` to `latest_shadow_sha(session)`; persist `packet_json`, `packet_sha256`, `packet_bytes` before any contact with the oracle, so `awaiting_escalation` runs can be reviewed. (2) `fork_core(state, &draft, oracle_engine, None, goal, dead_ends = trace summary lines, budget = child_budget)`. (3) Insert the `cascade_oracle_calls` row (`kind=escalation`, consent `auto` | `manual_confirmed` | `local`) **before** the oracle turn, so a crash still leaves the record. (4) `execute_turn(child, rendered_prompt, Hop{ depth: u8::MAX, .. })`. (5) Run the gate on the child worktree through the same controller step (stats row of the oracle turn gets the gate verdict); `passed` → `escalated_passed`, anything else → `escalated_failed`. The child session is marked in `cascade_oracle_calls.child_session_id`; the draft session is untouched and nothing is applied to the repository. Errors: fork failure → run `aborted` with `engine_error:fork`, original gate failure stays visible; oracle turn error → `aborted` with the error class; `needs_attention` event in both cases. The child budget is `min(remaining, oracle_budget_usd)`; unlimited sessions use `oracle_budget_usd`.

**Manual path.** `POST /v1/cascade/runs/{id}/escalate` (admin): 404 unknown run, 409 unless state is `awaiting_escalation`, 400 when the oracle is cloud and `confirm_send_off_machine != true`, then re-runs `decide` with `escalation = auto` and `allow_cloud = true` for this call only and calls `escalate` with consent `manual_confirmed` (or `local`). The run continues in a spawned task and the endpoint returns 202 with the run view.

**`ask_oracle` contract.** `core-mcp::Builtin` trait: `fn tools(&self, ctx: &CallContext) -> Vec<Value>` and `async fn call(&self, ctx: &CallContext, tool: &str, args: Value) -> Value`. `Gateway::handle_with(ctx, auth, &dyn Builtin, msg)` merges builtin tools into `tools/list` under the reserved prefix `anvil__` (sorted with upstream tools), and routes `tools/call` for `anvil__*` to `auth.authorize` (server `anvil`, tool `ask_oracle`, `read_only: Some(false)`) and then `builtin.call`. `handle` delegates with a `NoBuiltin`. `McpHub::add_server` rejects the name `anvil` with 400.
```json
{ "name": "ask_oracle",
  "description": "Ask the configured oracle engine for advice when the project gate keeps failing. Returns text only and never edits files.",
  "inputSchema": { "type": "object", "additionalProperties": false, "required": ["question"],
    "properties": {
      "question": { "type": "string", "minLength": 1, "maxLength": 4000 },
      "include_diff": { "type": "boolean", "default": true },
      "include_trace": { "type": "boolean", "default": true },
      "paths": { "type": "array", "maxItems": 8, "items": { "type": "string", "minLength": 1, "maxLength": 512 } } } },
  "annotations": { "readOnlyHint": false } }
```
The descriptor is a `const` string; two lists are byte-identical (AC 25). **Advertising and prefix stability:** `McpHub` keeps `advertise: Mutex<HashMap<session_id, bool>>`. `execute_turn` already computes `new_wave`; at a wave start `open_turn(.., new_wave)` stores `settings.enabled && !is_oracle_child(session)` for the session, and every other turn reuses the stored value. Toggling the setting mid-wave therefore never changes the tool list inside a wave; a call made while the setting is off returns the `disabled` error. `open_turn` must return a guard even when no upstream server is configured if the advertise flag is true (today it returns `None` when `servers` is empty; the condition becomes `servers.is_empty() && !advertise`). The per-turn struct gains `oracle_calls: AtomicU8`.

*Call flow (`ask_tool::call`)*: (1) validate arguments (section 11) → `isError` text `invalid_arguments: <field>: <rule>`; (2) `is_oracle_child(session)` → `denied: oracle sessions cannot call ask_oracle`; (3) settings disabled → `disabled`; (4) `oracle_calls.fetch_add` past `max_oracle_calls_per_turn` → `rate_limited`; (5) `oracle::choose` → `no_oracle` / `oracle_unavailable`; (6) cloud and `!allow_cloud` → `not_allowed_cloud`; (7) budget: caller has a limit and no budget left → `budget`; (8) read `paths` (canonicalize under the worktree, reject symlinks that leave it, reject secret names, ≤16 KiB each); (9) build the advice prompt: preamble, optional packet (`include_diff`, `include_trace`: packet built from the run's `base_sha` if a run exists for the session, else from the session's first checkpoint, trace from the latest stored gate failure if any), path files as fenced blocks, then `Question:`; (10) `fork_core` from the latest checkpoint with child budget `min(remaining, oracle_budget_usd)`, audit row (`kind=advice`, consent `tool_allow_cloud` or `local`), `execute_turn(child, prompt)`; (11) collect the final assistant text from the child's events, clip to 16 KiB; (12) `worktrees.remove(child)`; mark the child `Done`; add the child's `spent_usd` to the caller session (`Store::add_spend`, the same call `execute_turn` uses); (13) return `{ content: [{type:"text", text}] }`. The advice prompt starts with `ADVICE ONLY. Do not edit files. Answer in plain text, at most 400 words.` Because the oracle runs in its own fork that is deleted afterwards, the caller's worktree cannot change (the invariant is structural, section 12). Failure of steps 10–12 returns `isError` with `oracle_failed: <class>`; the fork is still removed.

**Who may call:** only a running turn holding a valid per-turn key on loopback (existing `/mcp/{key}` guard: loopback only, browser origins refused, key revoked at turn end), any engine, never an oracle child, limited per gateway turn key. Phase 2 sessions of cloud engines may call it too (no harm: the gate decides nothing there), but `advertise` is stored `false` for sessions whose engine is not local, so cloud engines do not see the tool.

## 9. Router feedback (`core-store/src/team.rs`, `daemon/src/route.rs`)
`engine_task_summary` becomes `SUM(outcome = 'done' AND COALESCE(gate,'') <> 'failed')` for `done` and `SUM(outcome = 'failed' OR gate = 'failed')` for `failed`. `router::rank` is unchanged and stays pure; its `reasons` text (`success 0.58 (7/10 test tasks)`) now reflects gate-adjusted counts, which satisfies AC 31 without touching scoring. A draft turn that fails the gate counts as a failure for the local engine even if the repair later passes (the repair turn is a separate row with its own verdict); this keeps first-try quality visible. The oracle turn row is marked like any other. `EngineStats` in `GET /v1/team/stats` gains `gate_passed` and `gate_failed` from `COUNT(gate = ...)` over the same 7-day window. Engine health is untouched: `team::record_outcome` is not called for gate results (REQ-P2B-7.2, AC 30).

**Local-first `auto`.** In `route.rs` session creation with `engine_id: "auto"`: when `settings.enabled`, rank `inputs` filtered to `is_local()`; if that ranking is non-empty use its top engine, else run the existing full ranking. `POST /v1/route/suggest` keeps returning the full ranking and adds `local_first: bool` to the response (default false; `serde(default)`) so the UI can show which list was used.

## 10. HTTP API (`daemon/src/cascade.rs`; all under bearer auth; mutations admin)
| Route | Behavior |
| :--- | :--- |
| `GET /v1/cascade/settings`, `PUT /v1/cascade/settings` | Merge patch; admin for `PUT`. Body fields as AC 2. |
| `GET /v1/projects/{id}/gate` | `{ active: GateConfig?, trust: "none"\|"trusted"\|"changed", detected: GateConfig?, file: GateConfig?, file_error: string? }`. A malformed `.anvil/gate.toml` gives `file: null` and `file_error`, never a 500. |
| `PUT /v1/projects/{id}/gate` | Body `{ source: "file"\|"detected"\|"inline", config: GateConfig }`; validates; for `file` the daemon re-reads the file and requires `config` to equal it (409 otherwise). Admin. `DELETE` clears the active gate (admin). |
| `POST /v1/sessions/{id}/gate` | Runs the active gate once on the session worktree (admin), returns the `GateResult`; 409 while a cascade run is `running`; 404 when no active gate. Does not touch stats or runs. |
| `GET /v1/cascade/runs?session_id=&limit=` | Newest first, limit 1–200 (default 50). |
| `GET /v1/cascade/runs/{id}?include=packet` | Run, gate runs, audit rows. Packet body only with `include=packet`. |
| `POST /v1/cascade/runs/{id}/escalate` | Section 8 manual path, admin. |
| `POST /v1/cascade/runs/{id}/cancel` | Cancels a `running` run (admin); 409 otherwise. |
| `GET /v1/cascade/oracle-calls?limit=` | The egress audit list (`cascade_oracle_calls`), newest first. |
`POST /v1/sessions/{id}/turn` response gains `cascade`: `{ "run_id": "..." }` or `{ "skipped": "<reason>" }`; the request gains optional `cascade: "on" | "off"`. Events: `EventKind::Cascade` (`"cascade"`) with payload `{ run_id, phase, seq?, result?, failed_step?, verdict?, reason?, needs_attention? }`. `viewer` tokens read; the existing Phase 2 scope check (`Principal`) guards mutations, with tests per route.

## 11. Input validation
| Input | Rule | On failure |
| :--- | :--- | :--- |
| Settings `threshold` | integer 1–5 | 400 `threshold must be 1-5` |
| `escalation` | `manual` \| `auto` | 400 |
| `allow_cloud`, `enabled` | boolean | 400 |
| `oracle_engine` | null or an installed adapter id | 400 unknown engine |
| `oracle_budget_usd` | number, `0 < x <= 100` | 400 |
| `max_packet_bytes` | 4096–131072 | 400 |
| `max_oracle_calls_per_turn` | 1–5 | 400 |
| Gate config | section 4 rules; body ≤ 64 KiB | 400 with field path; 413 above 64 KiB |
| `.anvil/gate.toml` | ≤ 64 KiB, TOML parse and the same rules | reported as `file_error`, never adopted |
| Turn `cascade` | `"on"` or `"off"` | 400 |
| `confirm_send_off_machine` | boolean, required `true` for a cloud oracle | 400 |
| `ask_oracle.question` | string 1–4000 chars after trim | `isError: invalid_arguments: question` |
| `ask_oracle.paths` | ≤ 8; each relative, ≤ 512 chars, no `..`, not absolute, inside worktree after canonicalize, regular file, ≤ 16 KiB, not secret-named, UTF-8 | `isError: invalid_arguments: paths[i]: <rule>` |
| `ask_oracle` booleans | boolean | `isError` |
| Unknown `ask_oracle` argument | rejected | `isError: invalid_arguments: unknown field <name>` |
| Run id, project id path params | existing id lookups | 404 |

## 12. Invariants and who enforces them
| Invariant | Owner and reason |
| :--- | :--- |
| Only user-adopted gates execute | `cascade::controller` reads `project_gates` only; adoption is `PUT` admin. The store owns the table, the daemon route owns the privilege check. |
| Gate processes are sandboxed, network off, worktree-rooted, fail-closed without a backend | `gate_runner` constructs the policy; `core-sandbox` enforces it. A unit test asserts the policy fields; the runner has no code path that spawns outside `SandboxedCommand`. |
| Gate environment is an allowlist | `gate_env()` is the single constructor, pure and tested. |
| Nothing leaves the machine without consent | `policy::decide` (pure, one place) for escalation; `ask_tool` step 6 for the tool. Both call `oracle::is_cloud` (one function). The audit row is written before the oracle turn. |
| At most one escalation per run, one running run per session | `decide` has `already_escalated`; SQLite partial unique index for the running run. |
| `ask_oracle` never changes the caller worktree and cannot recurse | The oracle works only in a forked worktree that is deleted; `is_oracle_child` is derived from `cascade_oracle_calls.child_session_id`, checked in `ask_tool` and at advertise time. |
| Packet has no secrets and fixed size | `core-context/packet.rs` owns redaction and caps; callers cannot bypass it because the oracle prompt is rendered only from `Packet`. |
| Gate failures never change engine health | `controller` never calls `team::record_outcome`; the stats row update is `set_task_gate` only. |
| Repository `.git`, index and working tree untouched | All work is in the session worktree and Shadow-Git; the escalation child is a Shadow-Git fork. Test AC 39. |
| KV prefix stable | Trace and repair text go in a tail user message; the tool descriptor is a constant advertised per wave. Test AC 38. |

## 13. Error handling
| Operation | Failure | Class | Caller receives | Log |
| :--- | :--- | :--- | :--- | :--- |
| Gate step spawn or backend missing | `SandboxError` | recoverable by the user | Run verdict `gate_error`, `needs_attention` event with the message; not counted | `warn` |
| Gate step timeout | wall clock | normal failure | `failed`, `timed_out: true`, counts as a failure | `info` |
| Gate output over 1 MiB | | normal | head and tail kept, marker line `[... N bytes omitted ...]` | none |
| Repair turn engine error | `ApiError` from `execute_turn` | fatal for the run | Verdict `aborted`, `reason = engine_error:<class>`, `needs_attention` | `warn` |
| Budget exceeded during a repair | `BudgetExceeded` | fatal for the run | `aborted`, `engine_error:budget`; no escalation | `info` |
| `fork_core` fails | `ApiError` | fatal for the run | `aborted`, `engine_error:fork`; packet stays stored | `warn` |
| Oracle turn engine error | | fatal for the run | `aborted`; child session `failed`; audit row stays | `warn` |
| Packet assembly error (bad UTF-8, shadow read error) | `WorktreeError` | recoverable: the file is listed as `omitted_files` with `reason: "unreadable"` | packet still built | `warn` |
| Packet still too large after all shrink steps | | recoverable | trace output cut from the middle | `info` |
| `.anvil/gate.toml` malformed | parse error | recoverable | `file_error` in `GET`; adoption of the file refused with 400 | none |
| `PUT gate` with `source=file` but file differs | race | recoverable | 409 `gate file changed; re-read` | none |
| Store write fails mid-run | `StoreError` | fatal for the run | Run left `running` is swept on restart; the task logs and drops the token | `error` |
| Restart with `running` runs | | recoverable | `aborted`, `daemon_restart` | `info` |
| `ask_oracle` validation, policy, budget, oracle failure | see call flow | recoverable | MCP result `isError: true` with text `<reason>: <detail>`; never a JSON-RPC error | `info` (`warn` for `oracle_failed`) |
| `ask_oracle` fork not removable | `WorktreeError` | recoverable | answer still returned; path logged for the next-start cleanup | `warn` |
| Escalate route on wrong state | | | 409 | none |
All user-visible messages use plain text and never include file contents or secrets.

## 14. Testability, edge cases and risks
**Unit (pure, no process):** `policy::decide` truth table; `gate_cfg` validation table; `detect` over a map-backed reader; `gate_env`; `astdiff`, `trace`, `packet` (golden JSON, determinism, redaction, shrink order); settings merge and validation; migration; summary SQL; `rank` golden with gate-adjusted counts.
**Integration (in-process daemon, `ScriptedGateRunner`, `MockReplayAdapter`):** controller flows for AC 9–19, 33, 34, 39; routes with the Phase 2 token fixtures; MCP flows through `Gateway::handle_with` and the `/mcp/{key}` endpoint. Test fixtures: `test_support` registers a mock engine with manifest `[team] locality = "local"` (A4) and another without it (cloud), and counts adapter invocations per engine for the consent assertions. Mock directives from Phase 2 (`write:`, `fail[...]:`) drive file changes and failures. A `ProcessGateRunner` test uses the `git` binary (`git --version` passes, `git bogus-subcommand` fails with a non-zero code, a missing program gives `error`); when the host has no sandbox backend the same test asserts `error` instead (fail-closed branch), so the test never silently skips.
**Edge cases:** the draft turn changes only ignored files → `no_changes`; a gate that modifies tracked files (formatters) → the changes stay in the worktree and appear in the next diff, documented; the user sends a turn while `awaiting_escalation` → `superseded`; `oracle_engine` equal to the draft session's engine is `Unavailable` (a self-escalation adds nothing); a session deleted mid-run → store `ON DELETE CASCADE` removes rows, the task exits on the next store error; `threshold = 1` with `repair` never used; a repo with no `target/` ignore (section 5); concurrent sessions on one project share the 2-gate semaphore; gate timeout during `cancel` races are resolved by the cancel token being checked first.
**Risks:** (1) Flaky gates cause needless escalation (A1) → mitigated by manual default and the audit view. (2) Toolchains that need `$HOME` writes fail closed (A10) → gate docs recommend offline flags; the `gate_error` path surfaces the message. (3) `Definition.end_line` touches Phase 2 extraction code → additive field with all construction sites updated in one task. (4) Cloud oracle sees a full worktree copy (A7) → consent text says so; scratch workspace is the follow-up. (5) The advertise snapshot lives in memory; after a daemon restart the first turn is a new wave anyway.

## 15. Delivery order
Wave 0 foundation (types, migrations, store), Wave 1 gate (config, detect, runner), Wave 2 packet (context crate), Wave 3 controller and policy, Wave 4 oracle and `ask_oracle`, Wave 5 router feedback, Wave 6 API, CLI, UI, Wave 7 docs and gate. See `tasks.md`.

## 16. Review responses
None yet (first draft).
