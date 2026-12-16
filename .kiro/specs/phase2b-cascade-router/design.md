# Phase 2b Verification-Driven Cascade Router — Technical Design
> Implements [`requirements.md`](requirements.md). `REQ-P2B-n.m` and `AC n` refer to that file. Section 16 lists the responses to the design review.

## 1. Overview and locked stack
A local engine drafts. A deterministic **gate** (the project's lint, typecheck and test commands, run through `core-sandbox` in the session worktree) judges the draft. One failure sends the trimmed trace back to the same local engine for a repair turn. After `threshold` failures (default 2) a pure policy function decides between escalating to the **oracle** engine, waiting for the user, or stopping. Escalation forks the session onto the oracle engine (Phase 2 `fork_core`), sends a compressed **escalation packet** (symbol-level AST diff plus failing trace) in the prompt, and gates the oracle's result. The `anvil__ask_oracle` MCP tool gives a running local turn the same oracle in advice-only form. Gate results are written onto the turn's `engine_task_stats` row, so Phase 2's router sees verified outcomes.

**Stack (locked on approval):** Rust 2024 / MSRV 1.85, `axum` routes in `anvil-daemon`, `rusqlite` migrations in `anvil-store`, `tokio` background task per run, `core-sandbox` for gate processes (extended in this phase, section 5), `reqwest` (already a `local-harness` dependency) for the loopback call of the native `ask_oracle` tool, `core-context` (tree-sitter `extract`, `trim_output`) for packet building, `sha2` for digests (already a workspace dependency), `toml` for `.anvil/gate.toml` (already used by `core-protocol`), `clap` CLI, React 19 + Vite web UI. **No new third-party dependency.** No new crate: the work spreads over existing crates with small modules (section 2).

## 2. Placement (files)
| Crate | New files | Modified files |
| :--- | :--- | :--- |
| `core-protocol` | `src/cascade.rs` (wire types: `GateConfig`, `GateStep`, `StepKind`, `GateResult`, `CascadeSettings`, `CascadeRunView`, `EscalationPacket`, `Verdict`, `SkipReason`, `CascadeStart`) | `lib.rs` (re-export), `events.rs` (`EventKind::Cascade`), `api.rs` (`SendTurnRequest.cascade: Option<CascadeToggle>`, `SendTurnResponse.cascade: Option<CascadeStart>`, `CreateSessionRequest` unchanged), `adapter.rs` (`TeamConfig.locality`, `AdapterManifest::is_local()`), `team.rs` (`EngineStats.gate_passed/gate_failed`, `#[serde(default)]`) |
| `core-store` | `src/migrations_p2b.rs`, `src/cascade.rs` (settings, gates, runs, gate runs, oracle calls), `src/cascade_tests.rs` | `lib.rs` (migration concat), `team.rs` (`insert_stat` returns the new row id; `engine_task_summary` gate-adjusted; `set_task_gate(id, verdict)`) |
| `core-context` | `src/astdiff.rs` (symbol diff of one file), `src/trace.rs` (failing trace), `src/packet.rs` (assemble and shrink) | `extract.rs` (`Definition.end_line`), `lib.rs` |
| `core-worktree` | none | `lib.rs` (`ShadowGit::show_file(sha, path) -> Option<Vec<u8>>`, `ShadowGit::diff_path(from, to, path)`) |
| `core-mcp` | `src/builtin.rs` (`Builtin` trait) | `gateway.rs` (`handle_with`), `lib.rs` |
| `core-sandbox` | none | `run.rs` (`SandboxedCommand::clear_env`, `spawn()` honors `policy.writable_paths` through the policy), `policy.rs` (`SandboxPolicy.writable_paths: Vec<PathBuf>`, default empty), `wrap.rs` (Seatbelt `allow file-write*` and bwrap `--bind` for each existing writable path) |
| `local-harness` | none | `tools.rs` (constant `ask_oracle` spec in `specs()`, `ToolEnv.oracle_url`, dispatch arm), `adapter.rs` (pass `TurnInput.mcp_url` into `ToolEnv`) |
| `core-adapters` | none (router stays pure) | `router.rs` doc only; `mock_ext.rs` unchanged |
| `daemon` | `src/cascade.rs` (mod + routes), `src/cascade/{policy,controller,gate_runner,gate_cfg,detect,oracle,ask_tool,settings}.rs`, `src/cascade/tests*.rs` | `lib.rs` (routes, `send_turn` wrapper, startup sweep), `turn.rs` (`execute_turn_detailed` returning the stats row id and pre-turn sha; repair-turn entry), `failover.rs` (`is_local` through `AdapterManifest::is_local()`), `mcp.rs` (`handle_with`, reserved name, advertise snapshot), `route.rs` (local-first `auto`), `team.rs` (stats view) |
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
  steps_json TEXT NOT NULL, trace_json TEXT, stats_row_id INTEGER, gate_inputs_changed INTEGER NOT NULL DEFAULT 0,  -- the row the verdict was written to
  started_at INTEGER NOT NULL);
-- 15: egress audit (every escalation and every ask_oracle consultation)
CREATE TABLE cascade_oracle_calls (
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL CHECK (kind IN ('escalation','advice')),
  run_id TEXT, session_id TEXT NOT NULL,   -- plain TEXT, no foreign keys: the egress audit outlives runs and sessions
  child_session_id TEXT, withheld_files TEXT NOT NULL DEFAULT '[]', oracle_engine TEXT NOT NULL, vendor TEXT NOT NULL,
  locality TEXT NOT NULL CHECK (locality IN ('local','cloud')),
  consent TEXT NOT NULL CHECK (consent IN ('auto','manual_confirmed','tool_allow_cloud','local')),
  packet_sha256 TEXT NOT NULL, packet_bytes INTEGER NOT NULL, created_at INTEGER NOT NULL);
-- 16: adopted project gates (outside the repository)
CREATE TABLE project_gates (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  config_json TEXT NOT NULL, source TEXT NOT NULL CHECK (source IN ('file','detected','inline')),
  file_sha256 TEXT, adopted_at INTEGER NOT NULL,
  baseline TEXT CHECK (baseline IN ('passed','failed','error')), baseline_failed_step TEXT);  -- review 1a; cleared by every adoption
```
`gate` is NULL for turns that never ran a gate, so every Phase 2 query keeps its meaning. `cascade_runs.verdict` is NULL while the run is not `finished`. `engine_task_stats.gate` stays NULL when a gate ends `error`. Verdict values: `passed`, `repaired`, `escalated_passed`, `escalated_failed`, `exhausted`, `gate_error`, `aborted`, `cancelled`, `superseded`. `reason` values: `no_oracle`, `oracle_unavailable`, `oracle_timeout`, `budget`, `daemon_restart`, `engine_error:<class>`, `gate_unavailable`. Skip reasons (never stored, returned in the turn response): `disabled`, `turn_off`, `non_local_engine`, `oracle_session`, `no_gate`, `gate_unavailable`, `gate_baseline_failing`, `no_changes`. `settings` gains `cascade.oracle_timeout_s`. Settings live in the existing `settings` table under `cascade.*` keys (merge-on-`PUT`, the Phase 2 pattern in `core-store/src/team.rs`).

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

## 5. Gate execution (`daemon/src/cascade/gate_runner.rs`, `core-sandbox`)
`trait GateRunner: Send + Sync { fn runnable(&self) -> Result<(), String>; async fn run(&self, cfg: &GateConfig, worktree: &Path, cancel: &CancellationToken) -> GateResult }`. `ProcessGateRunner` is the production impl; `ScriptedGateRunner` (in `test_support`) returns queued results and records calls, so the controller is tested with no processes (and on Windows).

**Platform support (decision, A11).** `runnable()` calls `Backend::detect()`: `Ok(Seatbelt)` and `Ok(Bwrap)` are runnable; `Err(BackendUnavailable)` (Linux without `bwrap`) and `Ok(Backend::None)` (Windows and other platforms) give `Err(reason)`. `Backend::Wsl` is never selected: it only prefixes `wsl.exe -e` and applies no policy. Windows gates are therefore unsupported in v1 (the same Linux sandbox tests can run later under WSL2 with a real bwrap). `GET /v1/projects/{id}/gate` returns `runnable` and `runnable_reason`; `maybe_start` skips with `gate_unavailable`; a direct `run` on an unrunnable host returns `error` with `gate_unavailable` and spawns nothing.

**`core-sandbox` changes (additive, Phase 1/2 callers unchanged).** (a) `SandboxedCommand::clear_env(self) -> Self` sets a flag; `launch()` calls `cmd.env_clear()` before `.envs(self.env)` when it is set. The default stays "inherit", so the local-harness bash tool and adapters behave as before. (b) `SandboxPolicy.writable_paths: Vec<PathBuf>` (default empty). Seatbelt emits `(allow file-write* (subpath "<p>"))` for each entry before the `deny_paths` rules, so a deny still wins. Bwrap emits `--bind p p` for each entry that exists on the host and skips entries that do not (the same `exists()` filter `deny_paths` already uses). `readonly_paths` is not used for gates (it grants nothing on either backend). (c) No change to `run()`; the gate does not use it.

**Process execution.** `ProcessGateRunner` uses `SandboxedCommand::spawn()`, not `run()` (which has two unbounded buffers, returns empty output on timeout and has no kill handle). Per step it: builds `SandboxPolicy { worktree_root: worktree, allow_network: false, writable_paths: [cache_dir, cargo entries], timeout_ms: timeout_s*1000, .. }`; calls `SandboxedCommand::new(argv[0], policy).args(argv[1..]).backend(detected).clear_env()` plus `gate_env(..)` entries; spawns; drops `child.stdin`; reads stdout and stderr concurrently in two tasks that append to one `Bounded` buffer (first 512 KiB kept, then a rolling last 512 KiB, with a marker `[... N bytes omitted ...]` between); waits under `tokio::time::timeout(timeout_s)` raced against `cancel.cancelled()`. On timeout or cancel it calls `SandboxedChild::kill_tree()`, waits up to 2 s for the readers to finish, and keeps the partial output in the trace. Verdict: exit 0 → `passed`; non-zero or timeout → `failed`; `SandboxError::Spawn` or an unrunnable host → `error`. A `failed` step builds a `FailingTrace` with `core-context::trace` (section 7). `fail_fast` and `skipped` follow REQ-P2B-2.4. A daemon-wide `tokio::sync::Semaphore(2)` bounds concurrent gates (REQ-P2B-2.6).

**Gate environment and caches (`gate_env`, pure).** The environment is built from nothing: `PATH`, `HOME`, `SystemRoot` (Windows only, kept for completeness), `RUSTUP_HOME`, `CARGO_HOME` (copied from the daemon environment when set), `CI=1`, `LC_ALL=C`, `TMPDIR=<cache_dir>/tmp` and the cache redirections `GOCACHE=<cache_dir>/go` (`GOMODCACHE` is left alone and must already be warm), `npm_config_cache=<cache_dir>/npm`, `XDG_CACHE_HOME=<cache_dir>/xdg`, `PIP_CACHE_DIR=<cache_dir>/pip`, `PYTHONDONTWRITEBYTECODE=1`, `CARGO_TARGET_DIR=<worktree>/target` unless the project sets it. `cache_dir` is a fresh `std::env::temp_dir()/anvil-gate-<run>-<seq>` created before the step and removed after it; it is the only added writable root besides the worktree. Nothing else is copied, so `ANVIL_*`, bearer tokens and cloud keys never reach a gate.
**Cargo.** `cargo --offline` needs the registry and takes a lock at `$CARGO_HOME/.package-cache`. With `CARGO_HOME` unset the runner resolves `~/.cargo`; for every one of `registry`, `git` and `.package-cache` that exists there it adds the path to `writable_paths`. Rationale and limit: a copy of the registry per run costs seconds and hundreds of MB; the writable entries are content-addressed download caches that an offline build only reads or extracts into, so the exposure is "a gate step could corrupt the shared crate cache", which the user accepted by adopting the gate. Credentials in `CARGO_HOME/credentials.toml` stay unwritable and the file is not exposed through any allowlist entry. A cold registry means `cargo` fails offline and the gate ends `failed` with the cargo message in the trace, which the repair loop cannot fix; the detected-gate help text says to run `cargo fetch` once.
**Dependency directories (review 1b).** A `git worktree` holds tracked files only, so `node_modules` and `.venv` are absent. Decision: before a gate runs, `ProcessGateRunner` symlinks the project root's `node_modules` and `.venv` into the worktree when the project has them and the worktree does not, and removes the links when the run ends (so they never reach an exported patch). The sandbox allows writes only under the worktree and the cache roots, and a write through a link resolves outside them, so the links are read-only. `SHADOW_EXCLUDES` lists `node_modules` and `.venv` without a trailing slash so a symlink is excluded from Shadow-Git too (a test checks `changed_files`). npm and Python detection stay in v1.
**Cargo target and timeout (review 1c).** `CARGO_TARGET_DIR` is `<data_dir>/gate-target/<project_id>` (shared by all worktrees of the project, writable, canonicalized), and detected Rust steps default to `timeout_s = 900`, so only the first gate of a project pays the cold build.
**Baseline (review 1a).** `PUT /v1/projects/{id}/gate` stores the gate and runs it once in a throwaway worktree of the project HEAD in a background task (`allocate`, run, `remove`); `POST /v1/projects/{id}/gate/baseline` repeats it and waits. The result (`passed`, `failed` or `error`, plus the failed step) is stored with the gate and shown by `GET`; a result for a gate replaced during the run is dropped. `maybe_start` skips with `gate_baseline_failing` unless `baseline = passed`. A baseline on an unrunnable host is `error`.
**Writable paths (review NIT 4).** Every `writable_paths` entry (cache dir, target dir, the Cargo entries) is canonicalized by the runner before the policy is built, because macOS temp paths are symlinks and Seatbelt matches resolved paths. `SandboxedCommand::cwd` lets a step run in its `cwd` while the policy root stays the worktree.
**Go and npm.** `go vet` and `go test` need a warm module cache under the default `GOPATH` (read-only access is allowed on both backends) and write only `GOCACHE`. `npm run <script>` needs an installed `node_modules` (inside the worktree, so the copy the session worktree has) and writes only `npm_config_cache` and the worktree. Pip and ruff write only `PIP_CACHE_DIR` and `XDG_CACHE_HOME`. This is the documented list; a toolchain outside it fails closed (A10), which the gate result reports as `failed` with the tool's own message.

**Real-toolchain smoke tests (task 1.2, AC 41).** A test module with a dependency-free `cargo` crate (`cargo check --offline` passes; a type-error variant fails), a one-file `go` module (`go vet ./...`) and a `package.json` with `"lint": "node -e \"process.exit(0)\""` runs each through `ProcessGateRunner` with the real binary. The test skips only when `which` cannot find the binary and prints `skipped: <bin> not installed`; it asserts that each fixture passes, and that a control step `touch $HOME/anvil-gate-denied` (argv through `env`/`touch`, no shell) fails under the same policy, which proves the write confinement is active and the passing runs needed no other writes.

Shadow-Git hygiene (AC 39): the gate writes build output in the worktree. `ShadowGit::init` already writes `info/exclude` (`SHADOW_EXCLUDES`, which contains `target/`, `node_modules/`, `dist/`, `.venv/`, `__pycache__/`) and `git add -A` honors `.gitignore`. A task verifies with a test that an ignored `target/` file does not appear in `changed_files`. If the host project does not ignore another build dir (for example `build/`), those files show up in the next snapshot and diff; the packet builder drops any path under `target/`, `node_modules/`, `dist/`, `build/`, `.venv/`, `__pycache__/` as `omitted_files` with reason `generated`.

## 6. Cascade controller (`daemon/src/cascade/{policy,controller,settings}.rs`)
**Start (`send_turn` wrapper in `lib.rs`).** After `execute_turn` returns `Ok(resp)`, `cascade::maybe_start(&state, &resp, &req, task_type, pre_sha)` evaluates REQ-P2B-3.1 in this order and returns `CascadeStart::Skipped(reason)` at the first miss: settings disabled → `disabled`; request toggle `off` → `turn_off`; `!manifest.is_local()` for `resp.session.engine_id` → `non_local_engine`; `is_oracle_child(session)` → `oracle_session`; no `project_gates` row → `no_gate`; `runner.runnable()` is `Err` → `gate_unavailable`; `changed_files(pre_sha, head)` empty → `no_changes`; the stored baseline is not `passed` → `gate_baseline_failing` (checked right after `gate_unavailable`). A request `cascade: "on"` cannot enable a disabled setting (it can only tighten). Otherwise it inserts a `cascade_runs` row in state `running` (the partial unique index makes a second concurrent run impossible; a violation maps to 409), carries the draft turn's stats row id (`TurnDetail.stat_id`, below) into the controller, spawns `controller::run(state, run_id)` with `tokio::spawn`, registers a `CancellationToken` in `AppState.cascade_runs: Mutex<HashMap<String, CancellationToken>>`, and returns `CascadeStart::Started { run_id }`. `maybe_start` runs inside the `send_turn` HTTP handler before the response is returned, so the `running` row exists before any other request can see the session as idle (REQ-P2B-3.12). `pre_sha` is `TurnDetail.pre_sha`, the checkpoint taken before the draft turn. The session is the one in `resp.session` (a Phase 2 failover child counts as the draft session).

**Policy (pure, `policy.rs`).**
```rust
pub enum Action { Repair, Escalate(ConsentMode), Await(AwaitReason), Exhaust(Reason) }
pub struct Facts { failures: u8, threshold: u8, escalation: Escalation, oracle: OracleChoice,
                   allow_cloud: bool, budget_left: Option<f64>, already_escalated: bool }
pub fn decide(f: &Facts) -> Action
```
`decide` is called after every failed gate: `failures < threshold` → `Repair`. At `failures == threshold` (and never once `already_escalated`): `OracleChoice::None` → `Exhaust(no_oracle)`; `Unavailable` → `Exhaust(oracle_unavailable)`; budget left `Some(x)` with `x <= 0` → `Exhaust(budget)`; oracle cloud and not `allow_cloud` → `Await(CloudNotAllowed)`; `escalation == manual` → `Await(Manual)`; else `Escalate(Auto)`. A failed gate after an escalation never calls `decide`; the run finishes `escalated_failed`.

**Loop (`controller.rs`).** Pseudocode for run `r` on session `s`:
1. `emit(gate_started)`; snapshot the worktree (`ShadowGit::snapshot("cascade-gate")`) so the diff base and the gate input are fixed; `gate_runner.run(...)` → `GateResult`; store `cascade_gate_runs` with `stats_row_id`; `set_task_gate(stats_row_id, passed|failed)` when the id is `Some` (when `None`, log `warn` and skip); `emit(gate_finished)`.
2. `passed` → verdict `passed` when this is gate 1, `repaired` otherwise. `error` → verdict `gate_error`, `needs_attention` event. `failed` → `failures += 1`, `decide`.
3. `Repair`: `emit(repair_started)`, build the repair prompt (below), call `turn::execute_turn(state, s, prompt, Hop{ depth: u8::MAX, .. })` (depth at the cap so Phase 2 failover cannot trigger during a repair, REQ-P2B-3.8), `execute_turn_detailed` returns the repair turn's own `stat_id`, and the loop goes to 1 with that id as the gate's target. An `Err` ends the run `aborted` with `engine_error:<class>`.
4. `Escalate(consent)` → section 8 `oracle::escalate`; `Await(why)` → state `awaiting_escalation`, packet stored, `needs_attention` event with `reason`; `Exhaust(reason)` → verdict `exhausted`, `needs_attention` event.
5. Every exit path writes `finished_at`, state `finished` (except `Await`), removes the cancel token, and appends the `finished` event. A cancelled token ends the run `cancelled` at the next checkpoint (between steps and turns) and kills a running gate.

**Stats row identity (REQ-P2B-7.1).** `core-store::insert_stat` returns `StoreResult<i64>` (`last_insert_rowid`). `daemon::team::record_outcome_row(..) -> (Option<HealthStatus>, Option<i64>)` holds the body; `record_outcome` stays as a wrapper returning `.0`, so Phase 2 callers and tests are unchanged. The id is `None` for `UserError` outcomes (no row inserted) and for store errors (already logged `warn`). `turn::execute_turn_detailed(state, session, prompt, hop) -> Result<TurnDetail { resp, stat_id, pre_sha }, TurnError>` is the existing body of `execute_turn`, which becomes a wrapper returning `.resp`. After a Phase 2 failover the `stat_id` is the final successful turn's. There is no after-the-fact lookup by session.

**Repair prompt (tail-only, KV-safe).** A normal user message sent as the next turn: `The project gate failed at step "<name>" (<kind>). Fix the cause with minimal changes and do not edit the gate configuration.\n\n<trace.render()>`. The trace text is the already trimmed failing trace (section 7), capped at 4 KiB. Nothing is added to the system prompt, tool schemas or repo map, so the byte-0 prefix is unchanged (NFR-3, AC 38).

**Restart sweep and concurrency.** On startup `Store::abort_running_cascades()` sets `state='finished', verdict='aborted', reason='daemon_restart'` for rows still `running`. `send_turn` first calls `Store::supersede_awaiting(session_id)` (a user continuing the session abandons a waiting escalation: verdict `superseded`) and returns 409 `cascade running` when a `running` run exists for the session. The same `guard_no_running_cascade(state, session_id)` helper (one function in `cascade/mod`) is the first line of `rewind_session`, `ux::apply_session`, `ux::discard_session`, `fork_session` when `from_sha` is set, and `POST /v1/sessions/{id}/gate`, so a gate process never loses its directory (REQ-P2B-3.12). The check and the run-row insert are one SQLite statement path (the partial unique index decides races). Oracle child sessions are guarded only through their own runs.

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

**Escalation (`oracle::escalate(state, run, consent)`).** (1) Take a fresh checkpoint `snap = open_shadow(draft).snapshot("cascade-escalate")` (a gate may have changed files, for example a formatter, after the last post-turn snapshot), then build the packet from `cascade_runs.base_sha` to `snap`; persist `packet_json`, `packet_sha256`, `packet_bytes` before any contact with the oracle, so `awaiting_escalation` runs can be reviewed. (2) `fork_core(state, &draft, oracle_engine, Some(snap), goal, dead_ends = trace summary lines, budget = child_budget)`, then `withhold_secrets(child_worktree)`: walk the child worktree (skipping `.git`), delete each regular file for which `is_secret_filename(basename)` is true, and return the sorted relative paths (a failed delete is fatal for the run: `aborted`, `engine_error:withhold`, nothing sent). (3) Insert the `cascade_oracle_calls` row (`kind=escalation`, consent `auto` | `manual_confirmed` | `local`, `withheld_files`) **before** the oracle turn, so a crash still leaves the record. (4) `oracle::bounded_turn(child, rendered_prompt)`: `tokio::select!` over `execute_turn(child, prompt, Hop{ depth: u8::MAX, .. })`, `tokio::time::timeout(oracle_timeout_s)` and the run's cancel token. On timeout the future is dropped, the helper sets the child session `Failed` through the store, and the run ends `aborted` with `oracle_timeout`; on cancel the same happens with verdict `cancelled`. Dropping the future kills the adapter's process tree through the adapter's existing drop guard. (5) Run the gate on the child worktree through the same controller step (stats row of the oracle turn gets the gate verdict); `passed` → `escalated_passed`, anything else → `escalated_failed`. The child session is marked in `cascade_oracle_calls.child_session_id`; the draft session is untouched and nothing is applied to the repository. Errors: fork failure → run `aborted` with `engine_error:fork`, original gate failure stays visible; oracle turn error → `aborted` with the error class; `needs_attention` event in both cases. The child budget is `min(remaining, oracle_budget_usd)`; unlimited sessions use `oracle_budget_usd`.

**Manual path.** `POST /v1/cascade/runs/{id}/escalate` (admin): 404 unknown run, 409 unless state is `awaiting_escalation`, 400 when the oracle is cloud and `confirm_send_off_machine != true`, then re-runs `decide` with `escalation = auto` and `allow_cloud = true` for this call only and calls `escalate` with consent `manual_confirmed` (or `local`). The run continues in a spawned task and the endpoint returns 202 with the run view.

**`ask_oracle` contract.** `core-mcp::Builtin` trait: `fn tools(&self, ctx: &CallContext) -> Vec<Value>` and `async fn call(&self, ctx: &CallContext, tool: &str, args: Value) -> Value`. `Gateway::handle_with(ctx, auth, &dyn Builtin, msg)` merges builtin tools into `tools/list` under the reserved prefix `anvil__` (sorted with upstream tools), and routes `tools/call` for `anvil__*` to `auth.authorize` (server `anvil`, tool `ask_oracle`, `read_only: Some(false)`) and then `builtin.call`. `handle` delegates with a `NoBuiltin`. `McpHub::add_server` rejects the name `anvil` with 400.

**Native tool for the built-in `local` engine (decision).** `LocalAdapter` ignores `TurnInput.mcp_url` and has a static tool list in `tools::specs()` that feeds the KV-stable prefix. Two options: (a) add `ask_oracle` to `specs()` only while cascade is on, which changes the prefix bytes between modes and violates NFR-3; (b) add it permanently with a constant schema. **Chosen: (b).** `tools::specs()` always contains `ask_oracle` (same fields and limits as the MCP schema; `description` is a constant string), so the prefix is identical with cascade on or off (the one-time prefix change when this phase ships is a cache miss, not an invariant break). `ToolEnv` gains `oracle_url: Option<String>`, set by `LocalAdapter::run_turn` from `input.mcp_url`. The dispatch arm: (1) `oracle_url` is `None` → error result `ask_oracle is unavailable: cascade is disabled or no gateway for this turn`; (2) parse the URL and require host `127.0.0.1`, `::1` or `localhost` and scheme `http`, otherwise error result (no connection); (3) validate the arguments locally with the same rules as the gateway (so bad calls cost no round trip); (4) `reqwest` POST of the JSON-RPC `tools/call` for `anvil__ask_oracle` with a client timeout of 3700 s (above the maximum `oracle_timeout_s`; the daemon is the authority on the real deadline); (5) map `isError` to `ToolResult::err`, else `ToolResult::ok(text)`. Authorization stays in the daemon (`Authorizer`, REQ-P2B-6.6); the harness does not authorize it a second time. Other MCP-capable engines (codex, ACP, ndjson adapters, and mock engines with `locality = "local"`) see the tool through `tools/list`. The daemon sets `TurnInput.mcp_url` for a local-engine session whenever the advertise flag is true, even with no upstream MCP server.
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
The descriptor is a `const` string; two lists are byte-identical (AC 25). **Advertising and prefix stability:** `McpHub` keeps `advertise: Mutex<HashMap<session_id, bool>>` (this affects the `tools/list` seen by MCP-capable engines; the built-in `local` engine has the native tool regardless). `execute_turn` already computes `new_wave`; at a wave start `open_turn(.., new_wave)` stores `settings.enabled && !is_oracle_child(session)` for the session, and every other turn reuses the stored value. Toggling the setting mid-wave therefore never changes the tool list inside a wave; a call made while the setting is off returns the `disabled` error. `open_turn` must return a guard even when no upstream server is configured if the advertise flag is true (today it returns `None` when `servers` is empty; the condition becomes `servers.is_empty() && !advertise`). The per-turn struct gains `oracle_calls: AtomicU8`.

*Call flow (`ask_tool::call`)*: (1) validate arguments (section 11) → `isError` text `invalid_arguments: <field>: <rule>`; (2) `is_oracle_child(session)` → `denied: oracle sessions cannot call ask_oracle`; (3) settings disabled → `disabled`; (4) `oracle_calls.fetch_add` past `max_oracle_calls_per_turn` → `rate_limited`; (5) `oracle::choose` → `no_oracle` / `oracle_unavailable`; (6) cloud and `!allow_cloud` → `not_allowed_cloud`; (7) budget: caller has a limit and no budget left → `budget`; (8) read `paths` (canonicalize under the worktree, reject symlinks that leave it, reject secret names, ≤16 KiB each); (9) build the advice prompt: preamble, optional packet (`include_diff`, `include_trace`: packet built from the run's `base_sha` if a run exists for the session, else from the session's first checkpoint, trace from the latest stored gate failure if any), path files as fenced blocks, then `Question:`; (10) `snap = open_shadow(caller).snapshot("ask-oracle")` (the pre-turn checkpoint would miss the caller's edits from this turn), `fork_core(.., Some(snap), ..)` with child budget `min(remaining, oracle_budget_usd)`, `withhold_secrets(child_worktree)`, audit row (`kind=advice`, consent `tool_allow_cloud` or `local`, `withheld_files`) inserted before the turn, then `bounded_turn(child, prompt)` with `oracle_timeout_s` (expiry returns `oracle_failed: timeout`); (11) collect the final assistant text from the child's events, clip to 16 KiB; (12) `worktrees.remove(child)`; mark the child `Done`; add the child's `spent_usd` to the caller session (`Store::add_spend`, the same call `execute_turn` uses); (13) return `{ content: [{type:"text", text}] }`. The advice prompt starts with `ADVICE ONLY. Do not edit files. Answer in plain text, at most 400 words.` Because the oracle runs in its own fork that is deleted afterwards, the caller's worktree cannot change (the invariant is structural, section 12). Failure of steps 10–12 returns `isError` with `oracle_failed: <class>`; the fork is still removed and a timed-out or failed child is marked `Failed`. The snapshot in step 10 is a Shadow-Git commit in the out-of-tree store and does not touch the user's repository.

**Who may call:** only a running turn holding a valid per-turn key on loopback (existing `/mcp/{key}` guard: loopback only, browser origins refused, key revoked at turn end), any engine, never an oracle child, limited per gateway turn key. Phase 2 sessions of cloud engines may call it too (no harm: the gate decides nothing there), but `advertise` is stored `false` for sessions whose engine is not local, so cloud engines do not see the tool. Any session that is not an oracle child may call it through its own gateway key; the built-in `local` engine reaches the same handler through its native tool (above).

**One definition of local.** `AdapterManifest::is_local()` (`transport == BuiltinLocal` or `[team] locality = "local"`) is the only locality test. `daemon/src/failover.rs` replaces both `manifest.transport == TransportKind::BuiltinLocal` checks (`is_local` and the `is_local:` field of the roster input, lines ~31 and ~57) with it. The default is identical for every shipped manifest, so the Phase 2 failover tests pass unchanged (AC 49).

## 9. Router feedback (`core-store/src/team.rs`, `daemon/src/route.rs`)
`engine_task_summary` becomes `SUM(outcome = 'done' AND COALESCE(gate,'') <> 'failed')` for `done` and `SUM(outcome = 'failed' OR gate = 'failed')` for `failed`. `router::rank` is unchanged and stays pure; its `reasons` text (`success 0.58 (7/10 test tasks)`) now reflects gate-adjusted counts, which satisfies AC 31 without touching scoring. A draft turn that fails the gate counts as a failure for the local engine even if the repair later passes (the repair turn is a separate row with its own verdict); this keeps first-try quality visible. The oracle turn row is marked like any other. `EngineStats` in `GET /v1/team/stats` gains `gate_passed` and `gate_failed` from `COUNT(gate = ...)` over the same 7-day window. Engine health is untouched: `team::record_outcome` is not called for gate results (REQ-P2B-7.2, AC 30).

**Local-first `auto`.** In `route.rs` session creation with `engine_id: "auto"`: when `settings.enabled`, rank `inputs` filtered to `is_local()`; if that ranking is non-empty use its top engine, else run the existing full ranking. `POST /v1/route/suggest` keeps returning the full ranking and adds `local_first: bool` to the response (default false; `serde(default)`) so the UI can show which list was used.

## 10. HTTP API (`daemon/src/cascade.rs`; all under bearer auth; mutations admin)
| Route | Behavior |
| :--- | :--- |
| `GET /v1/cascade/settings`, `PUT /v1/cascade/settings` | Merge patch; admin for `PUT`. Body fields as AC 2 (including `oracle_timeout_s`). |
| `GET /v1/projects/{id}/gate` | `{ active: GateConfig?, runnable: bool, runnable_reason: string?, trust: "none"\|"trusted"\|"changed", detected: GateConfig?, file: GateConfig?, file_error: string? }`. A malformed `.anvil/gate.toml` gives `file: null` and `file_error`, never a 500. |
| `PUT /v1/projects/{id}/gate` | Body `{ source: "file"\|"detected"\|"inline", config: GateConfig }`; validates; for `file` the daemon re-reads the file and requires `config` to equal it (409 otherwise). Admin. `DELETE` clears the active gate (admin). |
| `POST /v1/sessions/{id}/gate` | Runs the active gate once on the session worktree (admin), returns the `GateResult`; 409 `cascade running` while a run is `running`; 409 `gate_unavailable` when not runnable; 404 when no active gate. Does not touch stats or runs. |
| `GET /v1/cascade/runs?session_id=&limit=` | Newest first, limit 1–200 (default 50). |
| `GET /v1/cascade/runs/{id}?include=packet` | Run, gate runs, audit rows, and for an escalated run `child`: `{ session_id, changed_files[], apply: "anvil apply <id>" }` (changed files from `ShadowGit::changed_files(child base, head)`). Packet body only with `include=packet`. |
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
| `oracle_timeout_s` | integer 30–3600 | 400 |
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
| Nothing is deleted from the user's tree, and secret files are not readable by the oracle | `oracle::withhold_secrets` runs on the fork only, before the oracle turn, and its result is stored in the audit row; if it fails nothing is sent. |
| Egress audit is permanent | `cascade_oracle_calls` has no foreign keys and no delete path in the store API; a test deletes the session and counts rows (AC 47). |
| A session directory is never removed under a running gate | `guard_no_running_cascade` on every mutating session route (REQ-P2B-3.12); the partial unique index serializes starts. |
| Gate env is cleared, not filtered | `SandboxedCommand::clear_env` is the only way the runner builds a command; the env test compares the child's `env` output with the allowlist (AC 8). |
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
| Oracle turn timeout (`oracle_timeout_s`) or cancel | wall clock / token | fatal for the run | `aborted` with `oracle_timeout` (or `cancelled`); child session `Failed`; audit row kept; `ask_oracle` returns `oracle_failed: timeout` | `warn` |
| Secret-file withholding fails (delete error) | `io::Error` | fatal for the run or call | nothing is sent; run `aborted` with `engine_error:withhold`; `ask_oracle` returns `oracle_failed: withhold` | `warn` |
| Gate runner unrunnable host | Windows or no bwrap | recoverable | cascade skipped with `gate_unavailable`; `POST .../gate` returns 409 `gate_unavailable` | none |
| Stats row id missing for a draft turn | user error or store error | recoverable | no gate mark on any row; run continues | `warn` |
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
**Smoke (real toolchain, task 1.2):** `cargo`, `go` and `npm` fixtures through the sandbox (AC 41), skipped with a printed reason when the binary is absent, and a control step that must be denied a write outside the sandbox roots. **Edge cases:** a user turn on an oracle child session never starts a cascade (`oracle_session`); the draft turn changes only ignored files → `no_changes`; a gate that modifies tracked files (formatters) → the changes stay in the worktree and appear in the next diff, documented; the user sends a turn while `awaiting_escalation` → `superseded`; `oracle_engine` equal to the draft session's engine is `Unavailable` (a self-escalation adds nothing); a session deleted mid-run → store `ON DELETE CASCADE` removes rows, the task exits on the next store error; `threshold = 1` with `repair` never used; a repo with no `target/` ignore (section 5); concurrent sessions on one project share the 2-gate semaphore; gate timeout during `cancel` races are resolved by the cancel token being checked first.
**Risks:** (1) Flaky gates cause needless escalation (A1) → mitigated by manual default and the audit view. (2) Toolchains that need `$HOME` writes fail closed (A10) → gate docs recommend offline flags; the `gate_error` path surfaces the message. (3) `Definition.end_line` touches Phase 2 extraction code → additive field with all construction sites updated in one task. (4) Cloud oracle sees a full worktree copy (A7) → consent text says so; scratch workspace is the follow-up. (5) The advertise snapshot lives in memory; after a daemon restart the first turn is a new wave anyway.

## 15. Delivery order
Wave 0 foundation (types, migrations, store), Wave 1 gate (config, detect, runner), Wave 2 packet (context crate), Wave 3 controller and policy, Wave 4 oracle and `ask_oracle`, Wave 5 router feedback, Wave 6 API, CLI, UI, Wave 7 docs and gate. See `tasks.md`.

## 16. Review responses
Review: `.agents/tasks/phase2b-cascade-router/design-review.md` (verdict CHANGES_REQUESTED, 17 findings). All are addressed; none is backlogged or ignored.
| # | Response |
| :-- | :--- |
| 1 | Accepted. `SandboxedCommand::clear_env` added (opt-in), `core-sandbox` is in the file table, task 1.2 adds the `env` comparison test (AC 8, AC 42). Section 5, section 12. |
| 2 | Accepted. `ProcessGateRunner` uses `spawn()` with one bounded head/tail buffer, its own timeout and `kill_tree`, and keeps partial output on timeout (REQ-P2B-2.5, AC 42). Section 5. |
| 3 | Decision (b): Windows and Linux without `bwrap` are unsupported for gates in v1. `Backend::detect()` is used with both `Err` and `Backend::None` handled; `Wsl` is rejected because it applies no policy. `runnable`/`runnable_reason`, skip reason `gate_unavailable`, A11, REQ-P2B-2.7, AC 6. The scripted runner keeps the controller tests running on Windows. |
| 4 | Accepted with a different mechanism than the review's first option: per-run cache directory plus `SandboxPolicy.writable_paths` (both backends), with `CARGO_HOME` registry, git and lock entries writable. `readonly_paths` is no longer used. Real-toolchain smoke tests added (AC 41, NFR-6). Section 5. |
| 5 | Accepted (recommended option): a native `ask_oracle` tool with a constant schema is always in `tools::specs()`; it calls the gateway on the loopback `mcp_url`. `local-harness` files and task 4.4 added. Prefix bytes are identical with cascade on or off (AC 48). Section 8. |
| 6 | Accepted. `failover.rs` uses `AdapterManifest::is_local()` (AC 49). Section 8 and file table. |
| 7 | Accepted. `insert_stat` returns the row id, `record_outcome_row` and `execute_turn_detailed` carry it to the controller; no lookup by session; missing id is logged and skipped (AC 44). Section 6. |
| 8 | Accepted. `ask_oracle` and escalation both snapshot the caller worktree right before the fork and fork from that sha (AC 46, AC 28 amended). Sections 6 and 8. |
| 9 | Accepted. `withhold_secrets` deletes secret-named files from the fork before any oracle turn and records them in the audit row (REQ-P2B-5.6, AC 46). Limit stated in A7: secrets with ordinary file names are not detected. |
| 10 | Accepted. `oracle_timeout_s` (30–3600, default 600), `bounded_turn` with timeout and cancel, child marked `Failed`, reasons `oracle_timeout` (REQ-P2B-3.11, 6.8, AC 2, AC 45). |
| 11 | Accepted. Guarded routes are listed (turn, rewind, apply, discard, fork with `from_sha`, session gate run) and the run row is inserted inside the `send_turn` handler (REQ-P2B-3.12, AC 43). |
| 12 | Accepted. `cascade_oracle_calls` has no foreign keys; `local` consent added to REQ-P2B-4.5; audit survives deletion (AC 47). |
| 13 | Accepted. Run view, CLI `show` and UI print the child session, changed files and apply command (REQ-P2B-8.3, 8.4, AC 50). The apply itself reuses the existing route. |
| 14 | Accepted by removal: `readonly_paths` for toolchain dirs is gone (section 5). |
| 15 | Accepted. `superseded` is in REQ-P2B-3.10 and consent `local` in REQ-P2B-4.5. |
| 16 | Accepted. REQ-P2B-6.1 reworded to "every turn of a wave whose first turn saw the setting enabled". |
| 17 | Accepted. Skip reason `oracle_session` in REQ-P2B-3.1, AC 9 and `maybe_start`. |

## 17. Review responses (revision 2)
Review: `.agents/tasks/phase2b-cascade-router/design-review.md` (CHANGES_REQUESTED, 1 HIGH, 2 MEDIUM, 2 NIT).
| # | Response |
| :-- | :--- |
| 1 | Accepted, all three parts. (a) Baseline run on the project HEAD at adoption, skip reason `gate_baseline_failing` (REQ-P2B-2.8, section 5). (b) Read-only symlinks of `node_modules` and `.venv`, removed after the run, excluded from Shadow-Git (section 5). (c) Per-project `CARGO_TARGET_DIR` and a 900 s default for detected Rust steps (section 5, `detect.rs`). Implemented in Wave 1. |
| 2 | Accepted. `FailoverOutcome::Done(Box<TurnDetail>)` so the verdict lands on the final turn's stats row and `base_sha` comes from the failover child's shadow. Implemented in task 3.2 (not Wave 1). |
| 3 | Accepted. `gate_inputs_changed` on `cascade_gate_runs`; such a pass leaves `engine_task_stats.gate` NULL (REQ-P2B-7.1, A5). Column added in migration 14 of Wave 0; the logic lands in task 3.2. |
| 4 | Accepted. The runner canonicalizes every writable path (section 5). |
| 5 | Accepted. `tasks.md` Wave 1 header now lists `0.2, 0.3, 0.4`. |
