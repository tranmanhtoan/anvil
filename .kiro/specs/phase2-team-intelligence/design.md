# Phase 2 Team Intelligence — Technical Design

Requirements: [`requirements.md`](requirements.md). Baseline: [`docs/architecture.md`](../../../docs/architecture.md) and Phase 1 invariants P1–P7 (still binding).

## 1. Overview

Phase 2 adds six features on the existing Rust workspace, with no new crate and no new process. The decision to add no crate follows from the existing boundaries: pure policy goes in the crate that already owns that concern, persistence goes in `core-store`, orchestration goes in `daemon`, and the CLI stays a thin HTTP client (as in Phase 1). Every new Rust module stays under about 400 lines; `daemon/src/lib.rs` (1 881 lines) and `core-store/src/lib.rs` (757 lines) are not extended except for one-line `mod`/`route` additions.

**Technology stack (locked on approval).** Rust 2024 / MSRV 1.85, axum 0.8, rusqlite 0.34 (bundled SQLite, FTS5), tokio, reqwest 0.12 (rustls), React 19 + Vite + Zustand + Tailwind 4 (existing). New dependencies, all MIT/Apache-2.0, added to `[workspace.dependencies]`: `sha2` 0.10, `ed25519-dalek` 2 (features `std`, `rand_core`), `rand_core` 0.6 (feature `getrandom`, provides `OsRng`), `base64` 0.22, `tar` 0.4, `flate2` 1 (`rust_backend`), `sysinfo` 0.33, `axum-server` 0.7 (`tls-rustls`), `rustls` 0.23 (feature `ring`, default features off), `tower-http` 0.6 (the existing workspace entry gains feature `fs`; it serves the UI), `regex` 1, `xxhash-rust` (xxh3; already in `local-harness`); dev-only: `rcgen` 0.13 for TLS tests. Crate dependency edges added: `core-protocol` gains `regex`; `core-context` gains `sha2`, `xxhash-rust`, `regex`, and `core-protocol`; `core-spec` gains `core-protocol` (for `AdapterManifest::from_toml_str`), `toml`, `sha2`, `ed25519-dalek`, `rand_core`, `base64`, `tar`, `flate2`; `core-adapters` gains `regex`; `core-store` gains `sha2`; `daemon` gains `axum-server`, `rustls`, `tower-http`, `sysinfo`, `sha2`. Each dependency is added to a crate only in the task that first uses it. Decision (spec-review finding 7): every new dependency is centralized in `[workspace.dependencies]` and consumed as `dep.workspace = true`; the existing per-crate pins (`regex` in core-broker and local-harness, `xxhash-rust` in local-harness, `sha2` in core-mcp) stay as they are. Because cargo warns about unused workspace dependencies (zero-warning rule), an entry is added to the root manifest by the first task that consumes it, together with the per-crate edge (task 0.1 added `axum-server`, `rustls`, `rcgen` and the `fs` feature; `regex` arrived with task 0.6).

*TLS provider.* `axum-server` and `reqwest` can pull two rustls crypto providers (`ring` and `aws-lc-rs`). rustls 0.23 panics at `ClientConfig::builder()` when two providers are compiled in and no process default is installed. Decision: the provider is `ring`. Workspace features are set so that `aws-lc-rs` is not built (`cargo tree -i aws-lc-rs` must print nothing), and `daemon/src/main.rs` calls `rustls::crypto::ring::default_provider().install_default()` first thing, ignoring the "already installed" error. Task 0.1 contains a compile-and-run spike: one test binary that starts an `axum-server` TLS listener with an `rcgen` certificate and queries it with a `reqwest` client. If it fails, the implementer stops and records it in `docs/PROGRESS.md`; the design does not allow a silent swap.

**Cross-cutting decisions.**

1. *Pure core, thin shell.* Policy code (health state machine, deputy choice, router scoring, tier mapping, fallback selection, chunk audit, pack verification) is pure: it takes the clock, probe results and git output as arguments. All of it is unit tested without I/O.
2. *Time is injected.* Policy functions take `now: i64` (unix seconds). Only daemon glue calls `SystemTime`.
3. *Wire types live in `core-protocol`* (new `team.rs`, `knowledge.rs`, `device.rs`, `fleet.rs`, `pack.rs`), so CLI, daemon and tests share one definition. All new JSON fields on existing responses are additive and `skip_serializing_if = "Option::is_none"`.
4. *Errors map to the existing `ApiError`* (`BadRequest` 400, `Forbidden` 403, `NotFound` 404, `Conflict` 409, `Internal` 500). `StoreError::NotFound` already maps to 404.
5. *No secrets in the DB or logs.* Fleet tokens and the pack signing key use owner-only (`0600`) files, as `daemon.token` does (keychain is not wired; see A7).

## 2. SQLite migrations (`crates/core-store`)

`MIGRATIONS` currently has one entry (`user_version` 1). Append 12 entries, never edit shipped ones; the end state is `user_version = 13`. Each entry runs inside the existing `BEGIN; … COMMIT;` wrapper. To keep `lib.rs` small, the SQL strings live in `crates/core-store/src/migrations_p2.rs` as `pub(crate) const P2: [&str; 12]`, and `lib.rs` builds the migration list with `[BASE.as_slice(), P2.as_slice()].concat()` (a `LazyLock<Vec<&str>>`). The existing test `migrations_run_once_and_settings_persist` is updated to compare with `MIGRATIONS.len()` of the combined list.

```sql
-- 2 team_roster
CREATE TABLE team_roster (engine_id TEXT PRIMARY KEY,
  role TEXT NOT NULL CHECK (role IN ('lead','deputy','multimodal','member')),
  enabled INTEGER NOT NULL DEFAULT 1, priority INTEGER NOT NULL DEFAULT 100,
  created_at INTEGER NOT NULL);
CREATE UNIQUE INDEX idx_roster_one_lead ON team_roster(role) WHERE role = 'lead';
-- 3 engine_health  (probation is derived at read time, never stored)
CREATE TABLE engine_health (engine_id TEXT PRIMARY KEY,
  status TEXT NOT NULL DEFAULT 'healthy' CHECK (status IN ('healthy','degraded','down')),
  consecutive_failures INTEGER NOT NULL DEFAULT 0, cooldown_until INTEGER,
  down_count INTEGER NOT NULL DEFAULT 0, last_error_class TEXT, updated_at INTEGER NOT NULL);
-- 4 engine_task_stats
CREATE TABLE engine_task_stats (id INTEGER PRIMARY KEY AUTOINCREMENT, engine_id TEXT NOT NULL,
  session_id TEXT, task_type TEXT NOT NULL, outcome TEXT NOT NULL CHECK (outcome IN ('done','failed')),
  latency_ms INTEGER NOT NULL, cost_usd REAL NOT NULL DEFAULT 0, finished_at INTEGER NOT NULL);
CREATE INDEX idx_stats_engine_time ON engine_task_stats(engine_id, finished_at);
CREATE INDEX idx_stats_engine_type ON engine_task_stats(engine_id, task_type, finished_at);
-- 5 failovers
CREATE TABLE failovers (id INTEGER PRIMARY KEY AUTOINCREMENT,
  from_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  to_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  from_engine TEXT NOT NULL, to_engine TEXT NOT NULL, reason TEXT NOT NULL, created_at INTEGER NOT NULL);
-- 6 knowledge_runs
CREATE TABLE knowledge_runs (id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  state TEXT NOT NULL CHECK (state IN ('running','done','failed')), error TEXT,
  started_at INTEGER NOT NULL, finished_at INTEGER, head_commit TEXT, git_available INTEGER NOT NULL DEFAULT 0,
  include_ai INTEGER NOT NULL DEFAULT 0, files_scanned INTEGER NOT NULL DEFAULT 0, files_skipped INTEGER NOT NULL DEFAULT 0,
  chunks_total INTEGER NOT NULL DEFAULT 0, kept INTEGER NOT NULL DEFAULT 0,
  duplicates_removed INTEGER NOT NULL DEFAULT 0, too_short_removed INTEGER NOT NULL DEFAULT 0,
  data_file_removed INTEGER NOT NULL DEFAULT 0, secret_removed INTEGER NOT NULL DEFAULT 0,
  ai_authored_excluded INTEGER NOT NULL DEFAULT 0,
  ai_authored_total INTEGER NOT NULL DEFAULT 0, human_total INTEGER NOT NULL DEFAULT 0, -- counts of all non-secret chunks by provenance label, independent of outcome; human_total + ai_authored_total = chunks_total - secret_removed
  basis_json TEXT NOT NULL DEFAULT '{}', params_json TEXT NOT NULL DEFAULT '{}');
CREATE INDEX idx_kruns_project ON knowledge_runs(project_id, started_at);
-- 7 knowledge_chunks (+ external-content FTS5; text is stored once, in knowledge_chunks)
CREATE TABLE knowledge_chunks (id INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id TEXT NOT NULL REFERENCES knowledge_runs(id) ON DELETE CASCADE,
  path TEXT NOT NULL, start_line INTEGER NOT NULL, end_line INTEGER NOT NULL, content_hash TEXT NOT NULL,
  provenance TEXT NOT NULL CHECK (provenance IN ('human','ai')),
  basis TEXT NOT NULL CHECK (basis IN ('ledger','git','mixed','none')),
  outcome TEXT NOT NULL CHECK (outcome IN ('kept','duplicate','too_short','data_file','secret_removed','ai_excluded')),
  text TEXT);  -- non-NULL only when outcome = 'kept'
CREATE INDEX idx_kchunks_run ON knowledge_chunks(run_id, outcome);
CREATE VIRTUAL TABLE knowledge_fts USING fts5(text, content='knowledge_chunks', content_rowid='id');
CREATE TRIGGER knowledge_chunks_ad AFTER DELETE ON knowledge_chunks WHEN old.outcome = 'kept'
BEGIN INSERT INTO knowledge_fts(knowledge_fts, rowid, text) VALUES ('delete', old.id, old.text); END;
-- 8 ai_line_ledger  (line_hash = xxh3_64(trimmed line) cast `as i64`; SQLite INTEGER is signed)
CREATE TABLE ai_line_ledger (project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  path TEXT NOT NULL, line_hash INTEGER NOT NULL, session_id TEXT, engine_id TEXT, applied_at INTEGER NOT NULL,
  PRIMARY KEY (project_id, path, line_hash));
-- 9 api_tokens
CREATE TABLE api_tokens (id TEXT PRIMARY KEY, label TEXT NOT NULL, token_sha256 TEXT NOT NULL UNIQUE,
  scope TEXT NOT NULL CHECK (scope IN ('admin','viewer')), created_at INTEGER NOT NULL, last_used_at INTEGER, revoked_at INTEGER);
-- 10 fleet_instances
CREATE TABLE fleet_instances (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, base_url TEXT NOT NULL,
  ca_pem TEXT, allow_plain_http INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
-- 11 brain_packs
CREATE TABLE brain_packs (name TEXT NOT NULL, version TEXT NOT NULL, signer_fingerprint TEXT NOT NULL,
  manifest_sha256 TEXT NOT NULL, install_path TEXT NOT NULL, installed_at INTEGER NOT NULL, PRIMARY KEY (name, version));
-- 12 pack_skills
CREATE TABLE pack_skills (pack_name TEXT NOT NULL, pack_version TEXT NOT NULL, skill TEXT NOT NULL,
  enabled INTEGER NOT NULL, PRIMARY KEY (pack_name, pack_version, skill),
  FOREIGN KEY (pack_name, pack_version) REFERENCES brain_packs(name, version) ON DELETE CASCADE);
-- 13 trusted_keys
CREATE TABLE trusted_keys (fingerprint TEXT PRIMARY KEY, public_key_b64 TEXT NOT NULL, label TEXT NOT NULL, added_at INTEGER NOT NULL);
```

`engine_health` and `engine_task_stats` deliberately have no foreign key to an engines table: engines come from manifests, not the DB. Store modules: `core-store/src/team.rs`, `knowledge.rs`, `tokens.rs`, `fleet.rs`, `packs.rs`, each an `impl Store` block (the `Store` fields stay private to the crate, so these are sibling modules; they reach the connection through the crate-private `Store::with_conn(|c| ...)` helper added in task 0.2). FTS rows for kept chunks are written with `INSERT INTO knowledge_fts(rowid, text) SELECT id, text FROM knowledge_chunks WHERE id BETWEEN ? AND ? AND outcome = 'kept'` and removed by an `AFTER DELETE` trigger on `knowledge_chunks` so every delete path is covered (prune, a failed run's cleanup, `ON DELETE CASCADE` from `knowledge_runs` and from `projects` via `ux::delete_project`): `CREATE TRIGGER knowledge_chunks_ad AFTER DELETE ON knowledge_chunks WHEN old.outcome = 'kept' BEGIN INSERT INTO knowledge_fts(knowledge_fts, rowid, text) VALUES ('delete', old.id, old.text); END;` (migration 7; `PRAGMA foreign_keys=ON` is already set on the connection so cascades fire the trigger). Retention: `Store::prune_retention(now)` deletes `engine_task_stats` older than 30 days and keeps only the 5 newest `knowledge_runs` per project (the trigger removes their FTS rows); the daemon calls it at startup and every 24 h. `ai_line_ledger` is capped at 200 000 rows per project (oldest `applied_at` deleted first on insert).

## 3. Feature 1 — Team Roster + Quota-Aware Failover

### 3.1 Placement

| Concern | Location |
| :--- | :--- |
| Wire types (`TeamRole`, `HealthStatus`, `FailureClass`, `RosterEntry`, `EngineView`, `EngineStats`, `FailoverInfo`, `TaskType`) | `core-protocol/src/team.rs` |
| `vendor` manifest field, `AdapterManifest::vendor()` (defaults to `id`), `capabilities.multimodal` (optional bool, default false), `[team]` table (`TeamConfig`, `deny_unknown_fields`) | `core-protocol/src/adapter.rs`, built-in `adapters/*.toml` (kiro `aws`, antigravity `google`, codex `openai`, claude-code `anthropic`, local `local`) |
| Failure classifier and quota-window check | `core-adapters/src/classify.rs` |
| Task-type classifier (shared with feature 6) | `core-adapters/src/task_type.rs` |
| Mock failure/quota directives for tests (engine-scoped, see 3.5) | `core-adapters/src/mock_ext.rs`, called from `MockReplayAdapter::run_turn`; the shared `strip_handoff_preamble` lives in `core-protocol/src/preamble.rs` |
| Health state machine and deputy choice (pure) | `core-broker/src/team.rs` |
| Persistence | `core-store/src/team.rs` |
| Orchestration, routes | `daemon/src/team.rs`, `daemon/src/turn.rs`, `daemon/src/fork.rs` |
| CLI | `cli/src/team.rs` |

### 3.2 Failure classification

`classify(err: &AdapterError, extra: &[Regex]) -> FailureClass` with variants `Quota`, `RateLimited`, `AuthRequired`, `Transient`, `UserError`. All patterns are case-insensitive regexes compiled once (`LazyLock`) with word boundaries, never bare substrings. Rules are evaluated in this order; the first match wins. The message is `Execution(msg)`'s text, or `err.to_string()` for other variants.

| # | Condition | Class |
| :-- | :--- | :--- |
| 0 | variant `UnknownEngine` or `NotYetImplemented` | `UserError` |
| 1 | message matches `\b(unsafe path\|budget (exceeded\|exhausted\|limit)\|sandbox (denied\|violation))\b` | `UserError` |
| 2 | message matches any `extra` pattern (manifest `[team] quota_patterns`, compiled as regexes; an invalid regex is skipped with a `warn` at manifest load) | `Quota` |
| 3 | message matches `\bdisk quota\b\|\bEDQUOT\b` | `Transient` (stops further quota matching) |
| 4 | `\b(insufficient_quota\|usage limit\|credit balance)\b` or `\b(quota\|plan limit) (exceeded\|exhausted\|reached)\b` or `\b(plan\|monthly\|weekly\|daily\|usage\|api) quota\b` | `Quota` |
| 5 | `\brate[ _-]?limit(ed\|s)?\b` or `\btoo many requests\b` or `\boverloaded(_error)?\b` or `\b(http\|status\|status code\|error\|code)[ :=]+429\b` | `RateLimited` |
| 6 | `\b(not logged in\|unauthenticated\|login required\|authentication required\|please (log\|sign) ?in)\b` or `\b(http\|status\|status code\|error\|code)[ :=]+401\b` | `AuthRequired` |
| 7 | anything else, including `Io`, timeouts and process exit | `Transient` |

(In the markdown table `\|` stands for the regex alternation bar.) A bare number never matches: `port 4291`, `file401.rs` and `listen on port 429` stay `Transient`. `UserError` is not recorded in stats and causes no failover and no health change. Known limit (A9): messages in languages other than English are `Transient` unless the user adds a pattern. `quota_reset_at(windows: &[QuotaWindow]) -> Option<i64>` returns the latest `resets_at` among windows with `used_percent >= 100`, or `None` when no window is exhausted or none has a reset time.

### 3.3 Health state machine (`core-broker/src/team.rs`, pure)

State: `EngineHealth { status: Healthy|Degraded|Down, consecutive_failures, cooldown_until: Option<i64>, down_count, last_error_class }`. Only these three values are stored (the DB CHECK has no `probation`). `effective(h, now) -> HealthStatus` returns `Probation` when the stored status is `Down` and `cooldown_until <= now`, else the stored status. Policy: `fail_threshold` (default 3), `base_cooldown_s` 60, `max_cooldown_s` 3600. All functions take `now: i64` and compute `eff = effective(h, now)` first, so an expired `Down` row is handled as probation inside every function.

- `on_success(h, now)`: if `eff == Probation`, `down_count = 0`. Always: status `Healthy`, `consecutive_failures = 0`, `cooldown_until = None`.
- `on_failure(h, class, now, reset_at, policy)`: `UserError` returns the state unchanged. `AuthRequired`: `down`, `cooldown_until = now + max_cooldown_s`. `Quota` and `RateLimited`: `down`, `cooldown_until = reset_at` when it is `Some(r)` with `r > now`, else the backoff below. `Transient` when `eff == Probation`: `down` with the backoff. Other `Transient`: `consecutive_failures += 1`; 1 failure keeps `Healthy`, a count of 2 (when below the threshold) gives `Degraded`, a count at or above `fail_threshold` gives `down` with the backoff. Backoff = `min(base_cooldown_s * 2^min(down_count, 20), max_cooldown_s)` computed with the old `down_count`. Every transition to `down` then increments `down_count` (order is: compute the cooldown, then increment). `last_error_class` is set on every non-`UserError` failure.
- `mark_down_until(h, reset_at, now)`: no-op when `reset_at <= now`; else status `Down`, `cooldown_until = reset_at`, `down_count += 1`, `consecutive_failures` unchanged. Used when a turn succeeded but its quota windows are exhausted.
- `reset(h)` (admin) returns the default healthy state.

Concurrency: `Store::update_health(engine, f)` runs `BEGIN IMMEDIATE`, reads the row (default healthy), applies the pure function, writes the row, commits, so two concurrent turns cannot lose an update. The pure functions are unit-tested with an explicit `now`; the transaction is integration-tested with 8 threads.

### 3.4 Deputy choice (`core-broker/src/team.rs`, pure)

`pick_failover(candidates: &[Candidate], tried: &Tried, task: TaskType, settings: &FailoverSettings, now) -> Option<String>` where `Candidate = {engine_id, vendor, role, enabled, priority, installed, is_local, health}`, `Tried = {engines: Vec<String>, vendors: Vec<String>}` (the failing engine is the last element of both) and `FailoverSettings.allow_local_to_cloud: bool`. Eligible: `enabled`, `installed`, `engine_id` not in `tried.engines`, `vendor` not in `tried.vendors` unless both the candidate and the failing engine have `is_local` (local runtimes use no account), `effective(health, now) != Down`, role `!= multimodal` unless `task == Multimodal`, and, when the failing engine `is_local` and `allow_local_to_cloud` is false, `is_local == true`. Order by role rank (`deputy` < `lead` < `member` < `multimodal`), then `priority` ascending, then `engine_id`; the first is returned. Only roster engines are candidates. `is_local` is `transport == builtin_local` in the manifest. `installed` comes from `AppState.installed_cache` (`daemon/src/installed.rs`, an `Arc<RwLock<HashMap<String,bool>>>`). Rule (spec-review finding 4): the cache is warmed at startup and refreshed by a background task every 60 s, using the same healthcheck probe as `GET /v1/adapters/health` (`check_health`); a failover or `GET /v1/team/engines` only reads the cache and never blocks on a probe; an engine absent from the cache (cold cache before the first refresh, or an unknown id) counts as `installed = false`. Tests call `refresh_installed(&state)` to fill it; one test asserts the cold-cache case yields no failover.

### 3.5 Failover flow (`daemon/src/turn.rs`, `fork.rs`, `team.rs`)

`send_turn` (lib.rs, lines ~481-646) is split: its body after input checks moves unchanged into `turn::execute_turn(state, session, prompt, hop: Hop) -> Result<SendTurnResponse, TurnError>`, where `Hop { depth: u8, origin_session_id: String, tried_engines: Vec<String>, tried_vendors: Vec<String> }` and `TurnError { api: ApiError, failover_attempt: Option<FailoverAttempt{to_engine, error}> }`. `send_turn` calls it with `depth 0` and converts `TurnError` into the HTTP error body `{"error": <original>, "failover_attempt"?: {...}}` (the extra field is additive). This move is a pure refactor and is covered by the existing Phase 1 daemon tests. `fork_session`'s body (lib.rs ~647-745) moves to `fork::fork_core(state, source, target_engine, from_sha, goal, dead_ends, budget_limit) -> ForkResult`; `fork_session` becomes a wrapper using the same `fork_from_shadow`, `HandoffPacket` and `Handoff` event as today.

After an adapter call, `execute_turn` always calls `team::record_outcome(state, &session, task_type, outcome, latency_ms, cost, quota)`: (1) skips `UserError`; (2) inserts one `engine_task_stats` row; (3) runs `Store::update_health` with `on_success`/`on_failure` and, on success with exhausted windows, `mark_down_until(quota_reset_at(..))`; (4) logs `info` on every status transition (`engine=... from=... to=... class=...`); (5) returns the new effective status. Stats-write errors are logged at `warn` and never fail the turn. `task_type` is `classify_task(prompt, has_image)`, where `has_image` comes from the optional `SendTurnRequest.has_image` (additive; it only labels the task, see A11).

On `Err(e)` the existing error event and `Failed` session status are written first (unchanged). Let `class = classify(e)`. Failover is attempted only when

`class != UserError && (class in {Quota, RateLimited, AuthRequired} || effective(health) == Down)`, `hop.depth < max_depth` (setting `team.failover.max_depth`, default 1, range 1-3), and `failover_mode == "auto"`.

Steps:
1. Compute `remaining = limit - spent` when the session has a limit; if `remaining <= 0`, skip failover (log `info`, return the original error).
2. Build `Tried` from `hop.tried_engines` plus the current engine and call `pick_failover`. `None`: append an `Error` event `{"message":"no eligible failover engine","reason":...,"needs_attention":true}`; the session status stays `Failed` (it is not set to `NeedsAttention`, which belongs to approval gates); return the original error.
3. `fork_core(...)` from `latest_shadow_sha`, goal = the original prompt, `dead_ends = ["engine <id> unavailable: <class>"]`, child budget = `remaining`, autonomy tier inherited.
4. Insert a `failovers` row, emit a `Handoff` event on the child and the AG-UI `SessionStatusChanged`.
5. Re-run the prompt on the child via `execute_turn(child, preamble + prompt, Hop{depth+1, tried_engines += [from], tried_vendors += [vendor]})`, where `preamble = "[handoff] engine <from> hit <class>. Continue the task below from the checkpoint.\n\n"` and `prompt` is always the user's original prompt (never a previous preamble, so a hop adds exactly one preamble). The pure function `core_protocol::preamble::strip_handoff_preamble(&str) -> &str` removes a leading `[handoff] ` line up to and including the first blank line (`\n\n`) and returns the input unchanged otherwise; `execute_turn` uses it before `classify_task` and before stats labeling, and the mock adapter uses it to find its directive (below). The nested call records its own stats and health, and may itself fail over while `depth + 1 < max_depth`.
6. Nested success: return its `SendTurnResponse` with `failover: Some(FailoverInfo{from_engine, to_engine, reason, from_session_id, to_session_id})`.
7. Fork failure or nested failure at the last hop: return the **original** error of the first engine as `TurnError { api: original, failover_attempt: Some({to_engine, error}) }`, log `warn`, and leave the child session `failed`. The parent stays `failed`. (Fork failure has no `to_engine` attempt row, so `failover_attempt.error` carries the fork error and `to_engine` the chosen engine.)

**Engine-scoped mock directives (test seam).** `MockReplayAdapter` is `pub struct MockReplayAdapter { engine_id: String }` with `MockReplayAdapter::new(engine_id: impl Into<String>)`; `Default` is `new("mock")` so existing tests compile; `id()` returns the engine id; the daemon builds it as `MockReplayAdapter::new(manifest.id.clone())` (spec-review finding 2, resolved in task 0.5). `mock_ext::parse_directive(prompt, engine_id) -> Option<Directive>` first calls `strip_handoff_preamble(prompt)`, then reads the first whitespace-delimited token of the remainder. Grammar: `fail[<id>(,<id>)*]:<message>` and `quota[<id>(,<id>)*]:<percent>` fire only when the running engine id is in the bracket list; the unscoped forms `fail:<message>` and `quota:<percent>` fire on every engine but, being first-token-only, are recognized only when the prompt had no handoff preamble to strip, so an unscoped directive never fires on a failover child. Because the child receives the same original prompt after the preamble, `fail[mock-a]:insufficient_quota` fails only `mock-a` (the child `mock-b` echoes: AC 5) and `fail[mock-a,mock-b]:insufficient_quota` fails both (AC 7). The message after `:` runs to the end of the first line.

With the default `max_depth = 1` exactly one hop is possible per user turn, so a child's own quota failure returns its error with no second hop (AC 7). With `max_depth = 3` and engines A, B, C, a chain A, B, then C is possible, and A is never selected again because `tried_engines` and `tried_vendors` grow with each hop. A failover never touches credentials: it only chooses another registered engine id, and each engine authenticates through its own unmodified CLI.

A quota hit by a *successful* turn (windows exhausted) forks nothing; it marks the engine `down` so the next `auto` route and the next failover avoid it.

### 3.6 API

All JSON, bearer-authenticated, `admin` for writes.

- `GET /v1/team/engines` → `[{"engine_id","display_name","vendor","installed","role":"lead"|null,"enabled":true,"priority":100,"health":{"status","consecutive_failures","cooldown_until","last_error_class"},"stats7d":{"done","failed","mean_latency_ms","p95_latency_ms","cost_usd"}}]`
- `PUT /v1/team/roster/{engine}` body `{"role","enabled"?,"priority"?}` → `RosterEntry`. 404 unknown engine (not in registry), 400 bad role or `priority` outside 0–1000, 409 only when a *different* engine already holds `lead` (re-PUT of `lead` on the engine that already is lead is a normal 200; checked in a transaction; the unique index is the backstop).
- `DELETE /v1/team/roster/{engine}` → 204 (404 if absent).
- `POST /v1/team/engines/{engine}/reset-health` → 200 `EngineView`.
- `GET /v1/team/failovers?limit=50` (limit 1–200) → `[FailoverRecord]`.
- `GET|PUT /v1/team/settings` → `{"failover_mode":"auto"|"off","fail_threshold":3,"max_depth":1,"allow_local_to_cloud":false}`; `PUT` is a merge (spec-review finding 6): absent keys keep the stored value, unknown keys give 400, the response is the full merged object; validation: mode in set, threshold 2–10, depth 1–3, boolean for the last, else 400, and a rejected body changes nothing. The body is parsed from raw bytes so every malformed body is a 400 (not axum's 422).
- `SendTurnResponse` gains optional `failover`.
- New `EventKind::Failover` (`"failover"`) is appended to the enum; `as_str`/`parse` and the UI thread switch gain one arm each.

Stats math (`Store::engine_stats(engine, since)`): `done`/`failed` counts, `mean` via `AVG`, `p95` nearest-rank over `ORDER BY latency_ms` fetched in Rust (rows for one engine in 7 days are bounded by retention), `cost` via `SUM`. Empty windows return zeros, never null.

CLI (`cli/src/team.rs`, clap subcommand `team`, `--json` global flag already exists as pattern in `level1.rs`): `anvil team list`, `team set <engine> <role> [--priority N] [--disable]`, `team remove <engine>`, `team failovers [--limit N]`, `team settings [--mode auto|off] [--threshold N] [--max-depth N]`, `team reset <engine>`, `team route "<prompt>"` (feature 6).

### 3.7 Edge cases

Session `Done` or `Running` at failover time: failover only starts from a session just set `failed`, so `Running` cannot occur; a concurrent second turn on the same session is already rejected by existing status checks. A session with no checkpoint: `fork_core` returns `BadRequest` ("no shadow checkpoint"); handled as a failed failover (original error returned with `failover_attempt`). Two sessions failing on the same engine at once: each performs its own failover; health updates serialize through the transaction. Engine removed from the roster mid-flight: candidate list is read once per failover. All engines same vendor: no failover (AC 6).

## 4. Feature 2 — Knowledge Audit + Provenance (`core-context`)

`core-context` stays storage-free and dependency-light (adds `sha2`, `xxhash-rust`, `regex`). New modules: `chunk.rs`, `provenance.rs` (trait + git implementation), `audit.rs`, `index.rs`. Persistence and routes are in `core-store/src/knowledge.rs` and `daemon/src/knowledge.rs`; CLI in `cli/src/knowledge.rs`.

### 4.1 Pipeline (`index::run_index(root, opts, prov: &dyn ProvenanceSource) -> IndexOutput`)

1. Walk with `ignore::WalkBuilder` with `.require_git(false)` (so `.gitignore` is honored in non-git projects too, matching `git_available=false`): `.gitignore` honored, `.hidden(false)` (hidden files and directories are included so `.kiro/` and `.github/` are indexed), `.git` excluded explicitly, symlinks not followed, sorted by relative path with `/` separators. Binary files (NUL in the first 8 KiB) and files over 1 MiB each become one synthetic chunk (no text) and increment `files_skipped`.
2. *Secret filter (file level).* A file whose name matches `.env*`, `*.pem`, `*.key`, `id_rsa*`, `*.p12`, `*.keystore`, `.npmrc`, `.netrc`, or `credentials*` is never read into the store: it is chunked in memory (or a synthetic chunk for binaries) and every chunk gets outcome `secret_removed` with no text. *Secret filter (chunk level):* a chunk whose text matches any of `AKIA[0-9A-Z]{16}`, `-----BEGIN [A-Z ]*PRIVATE KEY-----`, `ghp_[A-Za-z0-9]{36}`, `sk-[A-Za-z0-9]{20,}` also gets `secret_removed` (patterns in one const list in `core-protocol/src/secrets.rs`; user additions are not supported in Phase 2).
3. *Data-file test* (file level): extension in a single const list (`json, jsonl, ndjson, csv, tsv, lock, svg, map, min.js, min.css, parquet, sqlite, xml`), or average line length over 300, or (at least 20 lines and over half of lines contain only digits and punctuation). The file is still chunked so that the removed count is in chunks.
4. *Chunking:* split on blank lines into paragraphs, then greedily merge adjacent paragraphs until adding the next would exceed `max_chunk_chars` (default 1 500); a single paragraph over the limit is split at line boundaries. Each chunk records `start_line`, `end_line` (1-based, inclusive) and `text`. Stored text is capped at 4 000 chars.
5. *Content hash:* SHA-256 hex of the text with each whitespace run collapsed to one space and trimmed.
6. *Too short:* normalized length under `min_chunk_chars` (default 80).
7. *Provenance* per chunk (4.2).
8. *Dedupe among survivors only.* Consider only chunks that are not `secret_removed`, `data_file` or `too_short`. Group by content hash; canonical = the first `human` member in path/line order, else the first member in path/line order; every other member is `duplicate`. A removed chunk is never a canonical, so no content is lost to a duplicate of a removed chunk.
9. *Outcome precedence* (exactly one per chunk): `secret_removed` → `data_file` → `too_short` → `duplicate` → `ai_excluded` (only when `include_ai == false` and the chunk is `ai`) → `kept`. Steps 6 and 8 are consistent with this order by construction. The identity in REQ-P2-2.2 is asserted in `audit::build_report` (returns `Err` on violation, which the daemon treats as an internal failure rather than shipping a wrong report).
10. Output is deterministic: chunks are produced and numbered in sorted path/line order.

### 4.2 Detecting AI-authored chunks

A line is AI-authored if either signal fires; a chunk is `ai` when at least `ai_line_ratio` (default 0.5) of its non-blank lines are AI-authored. Chunks with no non-blank lines are `too_short` first, so the denominator is never zero. Constants live in `provenance.rs`: `LEDGER_MIN_NONWS = 12`, `LEDGER_MIN_LINES = 3`, `AI_LINE_RATIO = 0.5`.

- **Session ledger (`ledger`).** `ux::apply_session` records, after a successful apply, `xxh3_64(line.trim()) as i64` for every added (`+`) line of the applied diff that has at least `LEDGER_MIN_NONWS` non-whitespace characters and contains an alphanumeric, keyed by project and relative path, into `ai_line_ledger`. `apply_session` is the only code path that copies agent changes into the user's tree (review finding 8, verified by grep): the sole caller of `WorktreeManager::apply_to_root` is `ux::apply_session`; `rewind_session` restores the shadow store inside the session's own worktree, and spec-wave tasks run as ordinary sessions whose changes reach the user's tree only through `apply_session`. Any future tree writer must call `ledger::qualifying_line_hashes` too. Trivial lines (`}`, `end`, `import os`, `return nil`) are never recorded. When indexing, a line is a ledger hit only if its trimmed hash is in the ledger for that path, and ledger evidence counts for a chunk only if the chunk has at least `LEDGER_MIN_LINES` ledger hits; otherwise the chunk's ledger evidence is discarded. A failed ledger write is logged at `warn` and never fails the apply; those lines then read as human (A4). Renamed files lose ledger hits (accepted).
- **Git metadata (`git`).** `GitProvenance` runs read-only commands via `std::process::Command` in the project root: `git blame --line-porcelain -w -- <path>` per tracked file (skipped for files over 5 000 lines; those use the file's last commit for all lines), then `git show -s --format=%ae%x1f%ce%x1f%B <sha>` once per distinct commit (cached). Lines that blame reports with the all-zero SHA (`0000000000000000000000000000000000000000`, uncommitted or staged edits) are treated as "no commit evidence": `git show` is never called for that SHA and such lines count as human unless the ledger says otherwise. A commit is AI-authored when (a) its author or committer email matches the agent-email regex, or (b) its message has a trailer line matching `(?im)^(co-authored-by|generated-by|assisted-by):\s*[^<\n]*<([^>\n]+)>\s*$` whose captured email matches the agent-email regex. Bare names never count, so `Co-authored-by: Claude Dupont <claude@example.org>` is human. The agent-email regex (case-insensitive, whole-string): `^(agent@anvil\.invalid|noreply@anthropic\.com|codex@openai\.com|noreply@openai\.com|aider@aider\.chat|[0-9]*\+?(copilot|claude|codex)[a-z0-9-]*(\[bot\])?@users\.noreply\.github\.com)$`. `agent@anvil.invalid` is a vendor-neutral marker (the `.invalid` TLD never delivers mail) that AGENTS.md asks contributing agents to put in an `Assisted-by:` trailer. Extra regexes for emails come from `<data_dir>/provenance.toml` (`agent_email_patterns`); invalid regexes are skipped with a `warn`. Anvil does not write any trailer: Anvil never commits (AGENTS.md guardrail 5), so there is no `Anvil-Session` rule. `GIT_OPTIONAL_LOCKS=0` is set so git does not refresh the index.
- **No evidence means `human`, `basis = none`.** Untracked files, a missing `git` binary or a non-git project (`git_available=false`) fall back to the ledger only.
- `basis` per chunk: `ledger` (only ledger lines), `git` (only commit lines), `mixed`, `none`.

`ProvenanceSource` is a trait returning, per path, `Vec<Option<LineEvidence>>`; tests inject a fake and use real temp git repos for the `GitProvenance` test.

### 4.3 Retrieval

`GET /v1/projects/{id}/knowledge/search?q=&limit=&include_ai=`: `q` required, 1-200 chars, tokenized on non-alphanumerics and rewritten to an FTS5 AND query of quoted prefix terms (user input never reaches FTS5 syntax; empty token list gives 400). `limit` 1-50 (default 10). `include_ai` default `false`. Only chunks of the latest `done` run are searched, and only chunks with `outcome = 'kept'` have FTS rows. When `include_ai=false` the SQL joins `knowledge_chunks` and requires `provenance = 'human'` (second, independent layer). When `include_ai=true` and the latest run has `include_ai = 0`, the answer is 409 `{"error":"latest run excluded AI chunks; re-run index with include_ai=true"}`, because AI chunks of such a run have no text. Results: `[{path,start_line,end_line,provenance,score,snippet}]` with a 300-char snippet.

### 4.4 API

- `POST /v1/projects/{id}/knowledge/index` body `{"include_ai"?:bool,"min_chunk_chars"?:20-2000,"max_chunk_chars"?:200-8000}` → 202 `{"run_id"}`; the work runs in `tokio::task::spawn_blocking`. 409 if a run is `running` for the project; 404 unknown project; 400 on out-of-range params or `min >= max`. On startup, runs left `running` are marked `failed` with `error="daemon restarted"`.
- **Batching.** The `Store` is `Arc<Mutex<Connection>>`, so a single large transaction would block health writes, turns and `team/engines`. The run row is inserted as `running`; chunks are then inserted in batches of 500, one short transaction each (the lock is released between batches); the final batch updates the report columns and `state='done'` in the same transaction. A failed run deletes its chunks.
- `GET /v1/projects/{id}/knowledge/audit[?run_id=]` (`ai_authored_total` and `human_total` count every non-secret chunk by its provenance label whatever its outcome, so `ai_authored_excluded <= ai_authored_total`, and the two totals sum to `chunks_total - secret_removed`; secret chunks carry no label) → latest (or specified) report: `{run_id,state,started_at,finished_at,head_commit,git_available,files_scanned,files_skipped,chunks_total,kept,duplicates_removed,too_short_removed,data_file_removed,secret_removed,ai_authored_excluded,ai_authored_total,human_total,basis:{ledger,git,mixed,none},params}`; 404 when no run exists.
- `GET /v1/projects/{id}/knowledge/runs` → last 5 reports.
- CLI: `anvil knowledge index [--project <id>] [--include-ai]`, `anvil knowledge audit [--project] [--run <id>] [--json]`, `anvil knowledge search "<q>" [--include-ai]`. Default human output is a fixed-width table of the report fields.

Failure handling: a path that cannot be read is skipped, counted in `files_skipped`, and logged at `debug`; a `git` spawn failure sets `git_available=false` and continues; a store error fails the run (`state=failed`, `error` set, logged at `warn`); a panic in the blocking task is caught via `JoinError` and recorded the same way. Indexing never changes the working tree, index, refs or config (AC 13).

## 5. Feature 3 — Device Tiering (`local-harness`)

New directory `crates/local-harness/src/device/` with `mod.rs`, `probe.rs`, `tier.rs`, `chain.rs`, plus `crates/local-harness/data/model-catalog.toml` (compiled in with `include_str!`; a user file `<data_dir>/model-catalog.toml` replaces it when it parses). Catalog rows are data (`tier`, `model` tag, `approx_gb`, `notes`); the shipped rows are examples reviewed at implementation time and are not a quality claim. Wire types are in `core-protocol/src/device.rs`; the daemon route is `daemon/src/device.rs`; the CLI is `cli/src/device.rs`.

**Probe.** `trait DeviceProbe: Send + Sync { fn snapshot(&self) -> DeviceSnapshot }`. `DeviceSnapshot { ram_total_mb, ram_available_mb, gpu: Option<Gpu{name, vram_total_mb, vram_free_mb: Option, unified: bool}>, battery: Option<Battery{percent, charging}>, thermal: Option<Thermal{Nominal|Fair|Serious|Critical}> }`, every scalar an `Option`. `SystemProbe` uses `sysinfo` for RAM; NVIDIA via `nvidia-smi --query-gpu=name,memory.total,memory.free --format=csv,noheader,nounits`; Apple Silicon detected by `std::env::consts::{OS,ARCH} == ("macos","aarch64")` (unified memory); battery from `pmset -g batt` (macOS), `/sys/class/power_supply/BAT*/{capacity,status}` (Linux), PowerShell `Get-CimInstance Win32_Battery` (Windows); thermal from `pmset -g therm` on macOS (`CPU_Speed_Limit` 100 → Nominal, ≥80 Fair, ≥50 Serious, else Critical; when the command succeeds and prints no `CPU_Speed_Limit` line, which is what it does when nothing is throttled and typically includes "No thermal warning level has been recorded", the result is `Nominal`; a failed command or unparseable output gives `None`) and the hottest `/sys/class/thermal/thermal_zone*/temp` on Linux (<70 °C Nominal, <80 Fair, <90 Serious, else Critical); none on Windows. Every external command has a 2-second timeout and `stdin` null; any error yields `None` for that field, logged at `debug`. `FakeProbe(DeviceSnapshot)` is public for tests and for the daemon's integration tests (`ANVIL_DEVICE_FAKE=<path to json>` is honored only in debug builds, `cfg(debug_assertions)`).

**Tier.** Effective model memory in MiB: discrete GPU → `vram_total_mb`; unified → `ram_total_mb * 3 / 4`; else `ram_total_mb / 2`; all unknown → 0. Tier: `< 8192` lite, `< 16384` standard, `< 40960` pro, else max. Recommendations: catalog rows whose `tier` is at or below the device tier, best first.

**Fallback chain.** `Vec<ChainEntry{model, min_battery_pct?: 0-100, max_thermal?, min_free_mem_mb?}>` stored as JSON in settings key `device.fallback_chain`. Validation (400 on failure): 1-8 entries, unique `model` strings of 1-128 chars, the last entry has no condition (so something is always selectable).

An entry *holds* when each condition that is set holds against known data. Unknown data never blocks an entry (graceful degradation); `min_battery_pct` applies only when the battery is known and discharging.

**State is per device, not per session.** One `DeviceService` owns `SelState { current_index: usize, upgrade_candidate: Option<usize>, upgrade_ok_since: Option<i64> }`, because the hold timer measures the device and a brand-new session must be able to upgrade at once if the device has been fine for 120 s. Per-session state is only `last_model_used` (`HashMap<session_id, String>`), used to decide whether a `model_switch` event is written.

- `observe(snapshot, now)`: compute `best` = index of the first holding entry. If `best < current_index`: when `upgrade_candidate != Some(best)`, set `upgrade_candidate = Some(best)` and `upgrade_ok_since = Some(now)`; otherwise keep them. If `best >= current_index`: clear both. `observe` runs on every probe: a background tick in the daemon (`tokio::time::interval(15 s)`), and at the start of every `select` call. So a flap (conditions fail, then recover) clears the candidate and restarts the hold.
- `select(snapshot, chain, now, new_wave) -> Selection{model, reason, changed}`: first `observe`. *Downgrade:* if the current entry no longer holds, `current_index` becomes the first holding entry with an index **greater than** `current_index` (it always exists because the last entry has no condition); it never moves to a lower index, so a downgrade can never act as an upgrade and skip the hold. `best` (the first holding entry in the whole chain) is used only by `observe` for the upgrade candidate. *Upgrade:* if `new_wave && upgrade_candidate.is_some() && now - upgrade_ok_since >= upgrade_hold_s` (setting `device.upgrade_hold_s`, 0-3600, default 120), `current_index = candidate`, clear candidate. Otherwise the model stays.
- `new_wave` is true when (a) the session has no previous `TurnComplete` event (first turn of any session, which also covers every spec-wave task because each task is its own session; the `TurnComplete` event written at worktree creation carries a `phase` field and does not count), or (b) the request sets `new_wave: true` (new optional field on `SendTurnRequest`; the UI sets it on "start new wave"). A long chat session therefore never upgrades mid-conversation unless the user asks, and always upgrades at its next wave boundary once the device recovered.

**Integration.** `AppState` gains `device: Arc<DeviceService>` (probe `Arc<dyn DeviceProbe>`, chain loader, `Mutex<SelState>`, per-session map, clock). `resolve_adapter` is replaced for the local engine by `resolve_adapter_for(&Session, new_wave)`, which calls `DeviceService::select` and sets `LocalConfig.model` for that turn. When no chain is configured the behavior is exactly Phase 1 (env model). A change of the model for a session appends one event of the new kind `EventKind::ModelSwitch` (`"model_switch"`, next to `Failover`) with payload `{"from","to","reason"}` and logs at `info`. Prompt prefix: the model name is not part of `StablePrefix::new(&map, tools)`, so P4 holds; a unit test asserts prefix equality across a switch (AC 17). A switch invalidates the server's KV cache for that turn; this is expected and documented.

API: `GET /v1/device` (`probe_ok` is false when the probe returned no data at all; the route still answers 200) → `{"snapshot","tier","recommended":[…],"chain":[…]|null,"probe_ok":bool}`; `PUT /v1/device/chain` (admin) body = chain, 400 on validation. CLI `anvil device [--json]`, `anvil device chain set <file.json>`.

## 6. Feature 4 — Remote Fleet + Mobile Layout

### 6.1 Server hardening and phone access (`daemon`)

- **TLS.** `main.rs` gains `--tls-cert <pem>` and `--tls-key <pem>` (both or neither, else exit 2). With both, serve via `axum_server::bind_rustls` (crypto provider `ring`, section 1). Without TLS, a non-loopback `--bind` requires `--allow-insecure-remote`; otherwise exit non-zero with `refusing to bind <addr> without TLS; pass --tls-cert/--tls-key or --allow-insecure-remote` (AC 18). Unreadable or invalid PEM exits non-zero naming the file (fatal at startup, logged at `error`). The decision is a pure function `bind_policy(addr, tls, allow_insecure) -> Result<Scheme, String>`.
- **UI delivery.** `--ui-dir <dir>` (default: unset, same as Phase 1). When set, the router gets a fallback service (`tower_http::services::ServeDir` with `not_found_service` returning `index.html`) for `GET` requests whose path does not start with `/v1` or `/mcp`. Registration order matters because `Router::layer` wraps only routes and fallbacks registered before it: the fallback (`daemon/src/ui.rs`) is attached *after* `.layer(require_token)`, so static files never see the token check and never carry a `MatchedPath`; a test asserts `GET /` without a token returns 200 (spec-review finding 9). `ServeDir` refuses `..` and encoded separators, and `/v1*`, `/mcp*` and non-`GET`/`HEAD` requests reaching the fallback get 404, never `index.html`. Without `--ui-dir` no fallback is attached and unknown paths keep the Phase 1 401. Static files are the only unauthenticated content. The built UI (`apps/desktop/dist`) is therefore same-origin with the API, so a phone opening `https://<host>:7700/` needs no CORS change (`auth::default_origins` stays loopback and Tauri only).
- **Principals and token lookup.** `daemon.token` stays the root `admin` token. The middleware resolves a `Principal` extension through one function `resolve_principal(headers, query, path, method)`: constant-time match with the root token (`constant_time_eq` in `auth.rs` becomes `pub(crate)` and is reused) gives `Admin`; else `sha256(token)` looked up in `api_tokens` (not revoked; `last_used_at` updated at most once per minute) gives its scope; else 401 (existing response). Tokens come from `Authorization: Bearer`. The `?token=` fallback is accepted only on the paths `/v1/stream`, `/v1/logs/stream` and the existing `/terminal` route (any method, so the gate below decides), and goes through the same lookup, so viewer tokens work there. On any other path a query token is ignored (so it yields 401). A `POST /v1/logs/stream?token=<viewer>` is authenticated as `Viewer` and rejected 403 by the gate below.
- **Viewer gate is an allowlist, not a deny list.** The gate matches on axum's `MatchedPath` (the route pattern such as `/v1/sessions/{id}/diff`, never the raw URI) plus the method. `Viewer` may call only these `GET`/`HEAD` patterns: `/v1/health`, `/v1/resources`, `/v1/state`, `/v1/stream`, `/v1/logs/stream`, `/v1/sessions`, `/v1/sessions/{id}/events`, `/v1/sessions/{id}/diff`, `/v1/approvals`, `/v1/projects`, `/v1/specs`, `/v1/current`, `/v1/adapters`, `/v1/team/engines`, `/v1/team/failovers`, `/v1/device`, `/v1/projects/{id}/knowledge/audit`, `/v1/projects/{id}/knowledge/runs`, `/v1/projects/{id}/knowledge/search`. (There is no `GET /v1/sessions/{id}` route in the daemon, so none is listed.) `/v1/projects`, `/v1/specs`, `/v1/current` and `/v1/adapters` are included because the Today, Tasks and More tabs read them; task 4.1 adds a test that `GET /v1/adapters` returns manifests without any `env` value or secret (it must expose `env_keys` names at most), and that no allowlisted response contains a token or key. Every other route, including `GET /v1/preflight`, `GET /v1/adapters/health` (both spawn engine binaries), `GET /v1/mcp` (server URLs), `/terminal`, `/v1/auth/tokens`, `/v1/fleet/*`, `/v1/packs*`, `POST /v1/ask`, and every non-GET method, returns 403. Write handlers need no per-route change.
- **Route classification table (replaces "enumerate the router").** axum 0.8 exposes no API to list routes, so `daemon/src/auth.rs` holds `pub(crate) const ROUTES: &[(&str /* pattern */, RouteClass)]` with `RouteClass = ViewerOk | AdminOnly | Public` (`Public` is only `/mcp/{key}`, `/.well-known/{*rest}` and the static UI fallback). The middleware looks the `MatchedPath` up in this table and treats a missing entry as `AdminOnly` (deny by default). A unit test reads every `crates/daemon/src/*.rs` file with `std::fs`, extracts each `.route("<literal>"` path (including multi-line `.route(\n "<literal>"` calls) with a regex, and fails when a literal is absent from `ROUTES` or when `ROUTES` lists a pattern that no source file registers. The viewer allowlist above is derived from the `ViewerOk` rows and is not repeated in code.
- **What a `viewer` token can and cannot do on a phone.** A `viewer` token gives a monitor-only UI: Today, Tasks, Knowledge and More render read-only data; the Assistant tab and the approve, reject and rollback buttons are rendered disabled with the text "needs an admin token". Approving or rejecting a gate, rolling back, applying, or asking from a phone requires an `admin` token. REQ-P2-4.2 and the fleet routes (`/v1/fleet/*`, admin only) therefore need an `admin` token on whichever device runs the UI; the login screen offers both options and explains this.
- **MCP gateway.** `main.rs` currently sets `state.mcp.set_base_url(format!("http://{}", args.bind))`, which is wrong for `0.0.0.0` and for TLS. New flag `--public-url <url>` overrides it; the default is `<scheme>://<host>:<port>` with scheme from `bind_policy` and host the bind IP, or `127.0.0.1` when the bind IP is unspecified (`0.0.0.0`, `::`). `/mcp/{key}` stays authenticated by its existing per-turn random key, sits outside the bearer middleware as today, and additionally answers 404 unless the peer address is loopback, so a non-loopback bind does not expose it to the network (spec-review finding 1). The handler reads `Option<ConnectInfo<SocketAddr>>` from the request extensions and calls the pure `auth::is_loopback_peer(Option<SocketAddr>, trust_unknown) -> bool` (IPv4-mapped IPv6 is canonicalized first). `None` counts as loopback only when `AppState.trust_unknown_peer` is set; it defaults to `cfg!(test)` for in-process unit-test servers that use plain `axum::serve`, and `main.rs` forces it to `false`. `main.rs` serves with `into_make_service_with_connect_info::<SocketAddr>()` on both the plain `axum::serve` path and the `axum_server::bind_rustls` path; integration tests in `crates/daemon/tests/` do the same. Tests: unknown key rejected; a valid key from a loopback peer (real connect info) passes the guard; a simulated non-loopback peer (`MockConnectInfo(192.0.2.10)`) gets 404 with a valid key; no connect info with the flag off fails closed (404).
- `POST /v1/auth/tokens {"label":1-64 chars,"scope"}` → 201 `{"id","token","scope"}` (token = 2 UUIDv4 simple hex, same generator as the root token, returned once); `GET /v1/auth/tokens` → list without secrets; `DELETE /v1/auth/tokens/{id}` → 204 (idempotent revoke). CLI: `anvil token create|list|revoke`. The recommended phone credential is a `viewer` token.
- `GET /v1/resources` → `{version, uptime_s, cpu_percent?, mem_total_mb?, mem_available_mb?, running_sessions, pending_approvals, device_tier}` (CPU via `sysinfo`, nullable; `device_tier` from `DeviceService`, so this route needs task 3.4).
- `GET /v1/logs/stream?level=info|warn|error` (SSE). `daemon/src/logs.rs` adds a `tracing_subscriber::Layer` writing formatted lines into a 2 000-line ring buffer and a `broadcast` channel; the SSE handler sends the ring tail first, then live lines, one JSON object per event `{ts,level,target,message}`. Redaction is applied when the line is formatted: fields named `token|authorization|secret|key|password` become `[redacted]`, and any run of 32 or more hex characters in the message becomes `[redacted]`. A slow SSE client that lags the channel is dropped (`Lagged` ends the stream).

### 6.2 Fleet proxy

The local `anvild` (the one the UI is connected to) stores instances and proxies, so fleet tokens never reach JavaScript and CORS is a non-issue (A6).

- Storage: instance rows in `fleet_instances`; tokens in `<data_dir>/fleet-tokens.json` (`{id: token}`, mode `0600`, written atomically via temp file + rename). Tokens are never serialized into any response or log line.
- `POST /v1/fleet/instances {"name","base_url","token","ca_pem"?,"allow_plain_http"?}` (admin) → 201 `{"id","name","base_url"}`. Validation: `name` 1-64 chars unique (409 duplicate); `base_url` parses as `https://host[:port]` with no path, query or userinfo, or `http://` only when the host is loopback or `allow_plain_http` is true (else 400); `token` 16-256 visible ASCII chars; `ca_pem` at most 16 KiB and must parse as a PEM certificate (400). `GET /v1/fleet/instances` → list; `DELETE /v1/fleet/instances/{id}` → 204 and deletes the token entry.
- `GET /v1/fleet/instances/{id}/status` → `{reachable, latency_ms, version?, resources?, sessions?:[{id,engine_id,status}], pending_approvals?, error?}` built from `GET /v1/health`, `/v1/resources`, `/v1/sessions` on the remote with a 5 s connect and 10 s total timeout; an unreachable remote returns 200 with `reachable=false` and the error string, logged at `info`.
- `ANY /v1/fleet/{id}/proxy/{*path}` forwards only allowlisted requests; anything else gets 403 before any network I/O. **Raw URI input.** The proxy handler does not use the `Path<String>` extractor (axum percent-decodes it before the handler sees it). It takes `axum::extract::OriginalUri` (or the raw `Request`), reads `uri().path()` and `uri().query()` exactly as received, and strips the literal prefix `/v1/fleet/<id>/proxy` to obtain `raw_path` (a request whose path does not start with that literal prefix is 403). **Path normalization** (pure function `fleet::normalize(raw_path, raw_query) -> Result<(String, Vec<(String,String)>), Reject>`, so step 1 sees every escape and `%252e` is decoded exactly once to `%2e`, which then fails the "still contains `%`" rule):
  1. Reject (403) if the raw path contains `%2f`, `%5c`, `%00` (any case) or any `\`.
  2. Percent-decode exactly once; invalid escapes or invalid UTF-8 → 403. Reject if the decoded path still contains `%`, `..`, `//`, `\`, NUL, or ends with `/`, or does not start with `/v1/`.
  3. Split on `/`; match each segment against the allowlist pattern, where a literal matches exactly and `*` matches exactly one non-empty segment `[A-Za-z0-9_-]+` (so `.` and `..` can never match).
  4. Query: parse once; keep only `level` (`info|warn|error`), `limit` (digits, at most 200) and `since` (digits); everything else, including the local daemon's `token`, is dropped; an invalid value for a kept key → 400.
  5. The outgoing URL is `base_url + normalized path + filtered query`; the inbound path string is never forwarded.
  Allowlist (method, pattern): `GET /v1/health`, `/v1/resources`, `/v1/state`, `/v1/stream`, `/v1/sessions`, `/v1/sessions/*/events`, `/v1/sessions/*/diff`, `/v1/approvals`, `/v1/team/engines`, `/v1/projects/*/knowledge/audit`, `/v1/logs/stream`; `POST /v1/approvals/*/resolve`, `POST /v1/sessions/*/rewind`. Forwarding sets `Authorization: Bearer <stored token>` and drops the inbound `Authorization`, `Cookie` and `Host` headers; the body is limited to 64 KiB for POST and 8 MiB for non-stream responses (larger → 502); SSE responses stream through (`reqwest` `bytes_stream` → axum `Body::from_stream`) and end when either side closes. The reqwest client for an instance uses rustls with `ca_pem` as an additional root when given and is built with `.redirect(reqwest::redirect::Policy::none())`; a 3xx answer from the remote is not followed and is returned as 502 `{"error":"remote redirected"}`, so a registered or compromised remote cannot steer the proxy to another URL (REQ-P2-4.6). Remote 401/403 pass through with the remote status. Transport errors → 502 with `{"error":"remote unreachable"}`. Live updates use `GET /v1/stream` through the proxy; the UI falls back to polling `/v1/sessions` every 5 s if that fails.
- The local principal must be `Admin` for any `/v1/fleet/*` route (not on the viewer allowlist).
- CLI: `anvil fleet add|list|remove|status` (thin wrappers over the routes above).

### 6.3 Web UI (`apps/desktop/src`)

`views/Fleet.tsx` (instance list, status cards, drill-in to sessions, approvals with approve/reject buttons, diff via the existing `DiffView`, rollback with a checkpoint picker via the existing `dock.ts` helpers, live log panel); `api.ts` gains typed `fleet*` functions with an optional `instanceId` that prefixes `/v1/fleet/{id}/proxy`; the Zustand `store.ts` gains `fleet` state. `mobile/BottomTabs.tsx` and `mobile/useIsMobile.ts` (`matchMedia('(max-width: 767px)')`). At `max-width: 767px` the sidebar is replaced by a fixed bottom nav with five tabs mapped to existing views: **Today** (Inbox + running sessions), **Assistant** (Ask/Thread), **Tasks** (Specs wave DAG), **Knowledge** (audit report + search, new `views/Knowledge.tsx`), **More** (Team, Fleet, Device, Connections, tokens). Tabs are `<button role="tab">` in a `role="tablist"` nav, `min-height: 44px`, `padding-bottom: env(safe-area-inset-bottom)`; the active tab carries `aria-selected`. New views `views/Team.tsx` and `views/Device.tsx` are reached from More and on desktop from the sidebar. No screen or terminal-pixel streaming is added; the escape-hatch PTY stays an admin-only desktop feature.

*Credentials in the browser.* `api.ts` currently keeps the `anvild` bearer token in `localStorage` (`anvil.token`). Phase 2 changes this: the token is held in `sessionStorage` by default and moved to `localStorage` only when the user ticks "remember on this device" (the setting is stored as a flag next to it). Fleet instance tokens are never in the browser at all (REQ-P2-4.7). The login screen on a phone explains the two credentials: a `viewer` token gives a monitor-only UI (Assistant, approvals and rollback disabled), an `admin` token is needed to approve, reject, roll back or ask. The UI reads the scope from a new `GET /v1/auth/whoami` route (`{"scope":"admin"|"viewer"}`, allowed for both scopes and listed `ViewerOk` in `ROUTES`) and disables write controls for `viewer`.

*Streams.* Browsers cannot set headers on `EventSource`. For the local daemon, the existing AG-UI stream and the logs stream may use `?token=` (section 6.1). For fleet streams through the proxy, the UI reads SSE with `fetch` plus `response.body.getReader()` and an `Authorization` header (`api.ts: readSse(url, onEvent, signal)`), so no token is ever in a URL; a vitest covers the line-framing reader (split chunks, multi-line `data:`, abort). The proxy forwards no `status` query (section 6.2, step 4), so the Fleet view reads `GET /v1/approvals` and keeps the pending ones itself.

## 7. Feature 5 — Brain Pack `.anvilpack` (`core-spec/src/pack/`)

`core-spec` gains `pack/{manifest,archive,sign,verify,install,apply}.rs` (each under 400 lines) and the dependency edges listed in section 1. Shared secret rules (`is_secret_filename`, `contains_secret`, the pattern list of 4.1) live in `core-protocol/src/secrets.rs` (adds `regex` to `core-protocol`; `core-context` and `core-spec` depend on `core-protocol`) so that indexing and export use the same list. The daemon exposes the operations (`daemon/src/packs.rs`) so the desktop and remote UIs work; the CLI uploads and downloads bodies.

**Container.** A gzip-compressed tar. Entries: `pack.toml`, `pack.sig`, and files under `files/`. Layout inside `files/` mirrors repo conventions: `AGENTS.md`, `.kiro/steering/*.md`, `.kiro/specs/<feature>/{requirements,design,tasks}.md`, `skills/<name>/SKILL.md`, `knowledge/index.jsonl`, `adapters/*.adapter.toml`. Unpacking by hand yields a valid project layout (REQ-P2-5.6).

**Manifest (`pack.toml`).** `format = 1`, `name` (`^[a-z0-9][a-z0-9-]{0,63}$`), `version` (`^\d+\.\d+\.\d+$`), `description` (at most 500 chars), `created_at` (RFC 3339), `signer = "ed25519:<base64 32-byte public key>"`, `[[files]]` entries `{path, sha256, size, kind}` with kind in `agents|steering|spec|skill|knowledge|adapter`, and `[[skills]]` entries `{name, path, default_enabled}`.

**Signature scheme.** Ed25519 over the byte string `b"anvilpack-v1\n" || <exact bytes of pack.toml as shipped>`. `pack.sig` holds the base64 of the 64-byte signature. There is no canonicalization step: the signature covers the shipped bytes, and the manifest commits to every file through SHA-256. Fingerprint = lowercase hex SHA-256 of the 32-byte public key (64 chars); trust is by full fingerprint. The signing key comes from `SigningKey::generate(&mut OsRng)` (`rand_core` with `getrandom`), stored at `<data_dir>/keys/pack-signing.key`, mode `0600`, created with `create_new` (never overwritten). UUIDs are not used for key material. Key storage is behind `trait KeyStore` with a file implementation and an in-memory test implementation.

**Import verification order** (fail closed; nothing touches disk or DB until step 7):
1. Body at most 64 MiB (413 otherwise).
2. Read the archive into memory with limits: at most 2 000 entries, each at most 8 MiB, total uncompressed at most 128 MiB via `Read::take` (400 `pack too large` otherwise). Entry checks, each a distinct 400: the entry type must be regular file (directory entries are skipped, nothing else is accepted: symlink, hardlink, device, fifo and PAX global header `g` are rejected; the `tar` crate resolves GNU long-name and PAX `x` path overrides, which are accepted only as path overrides); every path is relative, free of `..`, `\`, drive letters and NUL; the first path component must be `pack.toml`, `pack.sig` or `files` (any other top-level name is rejected); a repeated path and two paths equal after Unicode-lowercasing are rejected.
3. Both `pack.toml` and `pack.sig` must exist (400 `unsigned pack`); parse the manifest (400 on schema errors).
4. Verify the Ed25519 signature with the key in `signer` (400 `bad signature`).
5. The signer fingerprint must be in `trusted_keys`, or the request carries `trust_fingerprint` equal to it (CLI `--trust <fp>`); otherwise 403 `untrusted signer <fp>`. A matching `trust_fingerprint` is only *held* as `pending_trust`; **nothing is written yet**.
6. The archive's files under `files/` must equal the manifest list exactly (no extras, none missing), every size and SHA-256 must match, every manifest path passes the path rules and lies in the allowed prefixes above (400 with the offending path).
7. Content validation and commit. Extract to `<data_dir>/packs/.staging-<uuid>/`; validate: `tasks.md` through `parse_tasks`; adapter files through `AdapterManifest::from_toml_str`; each `SKILL.md` has a `name:` front-matter value equal to the manifest skill name; `knowledge/index.jsonl` as described below. Then, in one DB transaction: insert `trusted_keys` when `pending_trust` is set, insert `brain_packs` and `pack_skills` (default from `default_enabled`); on commit success `rename` the staging dir to `<data_dir>/packs/<name>/<version>/`; if the rename fails, roll back the transaction. Any failure removes the staging directory and leaves the DB and `trusted_keys` unchanged. An existing `(name, version)` → 409 before extraction.

**Knowledge index in a pack (`knowledge/index.jsonl`).** One JSON object per line `{path,start_line,end_line,provenance,text}`. Import validation (reject the whole pack with 400 and the line number): file at most 8 MiB, at most 20 000 lines, each line at most 16 KiB, `provenance == "human"`, `path` relative with the path rules, `text` free of the secret patterns. The file is stored at `<data_dir>/packs/<name>/<version>/files/knowledge/index.jsonl` and searched with `GET /v1/packs/{name}/{version}/knowledge/search?q=&limit=` (same `q` and `limit` rules as 4.3; AND of lowercase token prefixes evaluated by streaming the file, no new table). It is never merged into a project's `knowledge_runs`, so it never changes an audit report.

**Adapters in packs are templates.** A pack's `adapters/*.adapter.toml` can name binaries to execute, so they are never loaded automatically. They are stored but inactive until `anvil pack adapter enable <pack> <adapter-id> --yes` (the command prints the binary command first); enabling copies the file to `<data_dir>/user-adapters/`, which the daemon loads in addition to `--adapters-dir` at the next start (`AdapterRegistry` gets a second directory argument; the response says "restart anvild to load it"); an adapter whose `id` matches a built-in or existing adapter is rejected with 409. The CLI calls `POST /v1/packs/{name}/{version}/adapters/{id}/enable {"confirm":bool}`; without `confirm` the route copies nothing and returns the command it would run. `AdapterRegistry::with_user_dir` skips unparsable files and never replaces an existing id.

**Export.** `POST /v1/packs/export {"name","version","description","include":["agents","steering","specs","skills","knowledge","adapters"],"project_id"?}` assembles files from the project root (read-only) and the skills directory `<data_dir>/skills/<name>/SKILL.md`. It rejects (400 naming the file) any file for which `is_secret_filename` is true and any adapter file with an env assignment value (only `env_keys` names are permitted); `knowledge` exports chunks of the project's latest `done` run with `outcome = 'kept'` and `provenance = 'human'` (400 when `knowledge` is included but no run exists); chunk text is re-checked with `contains_secret`. It signs and returns the archive (`application/octet-stream`). 400 when `include` is empty or name/version are invalid; 400 `no signing key; run anvil pack keygen` when absent.

**Skill source and format.** The `SKILL.md` convention is new to Anvil (no existing component reads it). The skill parser is `core-spec/src/pack/skill.rs`: a file starts with a `---` front-matter block holding `name:` (matches `^[a-z0-9][a-z0-9-]{0,63}$` and equals the directory name) and `description:` (1-200 chars, single line), followed by a Markdown body of at most 32 KiB; anything else is rejected. Skills are authored by the user placing `<data_dir>/skills/<name>/SKILL.md` files, or with `anvil pack skill add <dir>` (validates and copies the directory into `<data_dir>/skills/<name>/`; refuses to overwrite without `--force`). `anvil pack export --include skills` reads that directory. The destination `.kiro/skills/<n>/SKILL.md` used by `pack apply` is a convention for future use: no external engine auto-loads it in Phase 2, and the spec does not claim they do.

**Skills and activation.** Skill toggles: `PUT /v1/packs/{name}/{version}/skills/{skill} {"enabled":bool}` (404 unknown). Effects apply at session creation: the daemon snapshots enabled skills (name + one-line description from front matter, sorted by name) into `<data_dir>/session-skills/<session_id>.json` (also when empty) and passes them to `LocalConfig.pack_skills`. **Wave rule (review finding 5):** `run-wave` takes one snapshot when the wave starts and every task session of that wave (all rounds) is created with it, so a toggle between task 1 and task 2 changes nothing inside the wave; only sessions created outside a wave read the live set. Forked and failover child sessions inherit the source session's snapshot. A test hook runs between rounds to toggle a skill and asserts byte-equal prefixes, which the prompt builder renders in the `StablePrefix` system text. `StablePrefix::new` gains a parameter: `StablePrefix::new(repo_map: &str, tools: Vec<ToolSpec>, pack_skills: &[SkillSummary])` (`SkillSummary{name, description}`; the one existing caller passes `&[]` until task 5.7 wires it). With an empty slice the output bytes are identical to Phase 1 (a golden test pins this). With skills, a block `\n\n# Skills\n- <name>: <description>\n...` (sorted by name, one line each, LF endings) is appended to `system` after the repository-map section, and the tool schemas stay a separate alphabetically sorted list, so the prefix is fixed for the wave (P4) and the byte order stays system, tools, then volatile tail. External engines read skills only after `anvil pack apply`.

**Apply to a repo.** `POST /v1/packs/{name}/{version}/apply {"project_id","force"?:bool}` (CLI `anvil pack apply <pack> --project <id> [--force]`; the command's existence is the explicit consent, so there is no extra write flag). Destination mapping, relative to the project root:

| Pack file | Destination |
| :--- | :--- |
| `AGENTS.md` | `AGENTS.md` |
| `.kiro/steering/*.md` | same path |
| `.kiro/specs/<f>/*.md` | same path |
| `skills/<n>/SKILL.md` | `.kiro/skills/<n>/SKILL.md` |
| `knowledge/*`, `adapters/*` | never written |

All-or-nothing: (1) preflight every destination; a destination that exists with different bytes and no `force` makes the call fail with 409 `{"error":"files differ","differing":[...]}` and nothing is written; (2) write every file to a temp name in its destination directory; (3) back up each overwritten file inside `<data_dir>/packs/.apply-<uuid>/`, then rename temps into place; any error restores the backups and removes new files. It never runs `git`, so the user's HEAD and index are untouched (they see the files as ordinary working-tree changes).

Other routes: `GET /v1/packs`, `DELETE /v1/packs/{name}/{version}` (removes install dir and rows; 404), `POST /v1/packs/inspect` (verify only, returns the manifest and signer status without installing and without any trust change), `GET|POST /v1/packs/trust` and `DELETE /v1/packs/trust/{fingerprint}`. CLI: `anvil pack keygen|export|inspect|trust|import|list|skill on|off|apply|remove|adapter enable`.

## 8. Feature 6 — Capability Router (`core-adapters/src/{task_type,router}.rs`)

**Task classifier** `classify_task(prompt, has_image: bool) -> TaskType` in `core-adapters/src/task_type.rs` (one location). Ordered word-boundary regexes over the prompt, case-insensitive, first match wins, except for one pre-check: before rule 4, when the prompt starts (after trimming) with a build verb `implement|add|create|build|write` and contains none of `fix|fixes|bug|bugs|crash|crashes|panic|failing|fails|stack trace`, it is `code`, so "Implement error handling for the parser" is `code` while "fix the error in the parser" stays `debug`; non-ASCII-only prompts fall to `other` (A9):

| # | Condition | Type |
| :-- | :--- | :--- |
| 1 | `has_image` | `multimodal` |
| 2 | `\b(refactor(ing)?\|rename\|restructure\|clean ?up)\b` | `refactor` |
| 3 | `\b(tests?\|testing\|specs?\|coverage\|assert(ion)?s?)\b` | `test` |
| 3a | pre-check above (starts with a build verb, no failure word) | `code` |
| 4 | `\b(fix(es)?\|bugs?\|errors?\|crash(es)?\|stack ?trace\|panic\|failing\|fails)\b` | `debug` |
| 5 | `\b(review\|audit\|critique)\b` | `review` |
| 6 | `\b(docs?\|documentation\|readme\|comments?\|explain)\b` | `docs` |
| 7 | `\b(research\|compare\|investigate\|find out)\b` | `research` |
| 8 | `\b(implement\|add\|create\|build\|write)\b` | `code` |
| 9 | otherwise | `other` |

So `latest`, `docker`, `address`, `inspect` match nothing. The same function labels `engine_task_stats.task_type` in feature 1.

**Capability flag and image input.** The manifest gains `capabilities.multimodal` (optional bool, default false; set to `true` in the shipped `claude-code` and `antigravity` manifests, to be reviewed by the implementer against each CLI's documentation). `has_image` has three sources: `POST /v1/route/suggest.has_image`, `CreateSessionRequest.route_has_image` (auto routing only), and `SendTurnRequest.has_image` (additive, optional; labels the stats row `multimodal`). No image bytes are transported (A11).

**Scoring** `rank(task, engines: &[RouteInput], now) -> Vec<RankedEngine>`. For each eligible engine, with `s` successes and `f` failures in the last 30 days for this `task_type` (`n = s + f`) and prior `p` (role prior: `lead` 0.75, `deputy` 0.65, `member` 0.6, `multimodal` 0.6 for `multimodal` tasks else 0.4; 0.5 for a non-roster engine):

`success = (s + 4p) / (n + 4)` (a Beta prior worth 4 pseudo-samples: the *success estimate* moves from the prior toward observed outcomes as `n` grows),
`speed = 1 - min(mean_latency_ms / 300000, 1)` (0.5 when `n == 0`),
`thrift = 1 - min(mean_cost_usd / 1.0, 1)` (1.0 when no cost data),
`score = 0.7*success + 0.15*speed + 0.15*thrift`, multiplied by `0.5` while `probation`.

The coefficients `0.7/0.15/0.15` are fixed constants in one `const` block and are not configurable. "Weights moving toward outcomes" in REQ-P2-6.3 refers to the success estimate only. Eligibility: not `down`, installed, and for `multimodal` tasks role `multimodal` or `capabilities.multimodal`; non-roster engines are eligible unless `router.roster_only` (setting, default true). Ties break by `engine_id`. A roster entry with `enabled = false` is not eligible. `rank(task, engines, roster_only, now)` takes the setting as an argument; the daemon reads `router.roster_only` from the `settings` table (`daemon/src/route.rs`), and any value but `false` means roster only. `anvil team stats --reset` calls `DELETE /v1/team/stats`; `POST /v1/route/suggest` is admin only (the viewer gate allows GET routes only).

**`reasons` format** (fixed; values rounded with Rust `{:.2}` unless stated, in this order, each only when applicable):

| Reason | Format |
| :--- | :--- |
| success, `n > 0` | `success {success:.2} ({s}/{n} {task} tasks)` e.g. `success 0.83 (9/10 test tasks)` for prior 0.65 |
| success, `n == 0` | `success {success:.2} (prior {p:.2}, role {role})`, role `none` for non-roster |
| speed | `speed {speed:.2} (mean {ms} ms)` or `speed 0.50 (no data)` |
| thrift | `thrift {thrift:.2} (mean ${cost:.4})` or `thrift 1.00 (no cost data)` |
| probation | `health probation x0.5` |

The displayed `success` is the smoothed value (9 of 10 with prior 0.65 gives `(9+2.6)/14 = 0.83`); the counts in parentheses are always the raw counts.

**API.** `POST /v1/route/suggest {"prompt":1-20000 chars,"has_image"?:bool}` → `{"task_type","ranked":[{"engine_id","score","reasons":[...]}]}` (400 on empty or oversize prompt; 200 with `ranked: []` when none is eligible). `POST /v1/sessions` accepts `engine_id: "auto"` plus optional `route_prompt` (at most 20 000 chars) and `route_has_image`. `"auto"` is resolved *before* the existing `adapters.get(engine_id)` check in `create_session`: the daemon ranks, and uses the first result, or returns 409 `no eligible engine` when empty; a missing `route_prompt` means task type `other` (and `route_has_image` still applies). The chosen engine id is stored on the session as normal, so nothing downstream changes. An explicit engine id is never altered (REQ-P2-6.5). `DELETE /v1/team/stats` (admin) wipes `engine_task_stats` (REQ-P2-6.6). The router reads only SQLite; nothing leaves the machine. A deterministic source-scan test asserts that `router.rs` and `task_type.rs` contain none of `reqwest`, `hyper`, `std::net`, `tokio::net`, `TcpStream`, `UdpSocket`, and that `rank` takes only plain data.

## 9. Invariants and who enforces them

| Invariant | Owner | Why there |
| :--- | :--- | :--- |
| At most one `lead` | SQLite unique partial index; handler pre-checks for a friendly 409 | Concurrent writers cannot violate a DB constraint |
| Never fail over within a vendor, never to an already-tried engine, never local to cloud without consent | `core-broker::pick_failover` (pure, takes `Tried` and settings) | One place, unit-tested; the daemon only accepts its result |
| Failover hops at most `max_depth`, budget not exceeded | `daemon::turn` (`Hop` passed down, remaining budget computed before fork) | Needs session and budget state |
| Chunk outcome sum identity | `core-context::audit::build_report` returns `Err` on violation | The producer asserts its own output |
| AI chunks absent from default retrieval | SQL in `Store::search_knowledge` and index-time exclusion | Two independent layers |
| No secret text in the index or in packs | `core-protocol::secrets` used by `core-context` (index time) and `core-spec` (export and import validation) | One rule list for both |
| Index never writes to the repo | `GitProvenance` issues only read commands (allowlist `blame`, `show`, `rev-parse`, `log`); tests compare repo state | Single module owns all git calls |
| Prefix bytes stable across model switch | `local-harness::prompt` (`StablePrefix` has no model input) | P4 owner |
| Device upgrade hysteresis | `DeviceService` (one `SelState` per device) | Hold timer measures the machine, not a session |
| Viewer reaches only allowlisted GET routes | `daemon::auth` middleware on `MatchedPath` plus the `ROUTES` table and a source-scan test (unclassified route = `AdminOnly`) | One choke point; new routes fail the test until classified |
| Fleet tokens never leave the daemon; fleet paths are normalized before matching | `daemon::fleet` (private token module, `normalize` pure function) | Type-level absence and one tested parser |
| Pack installs only verified content; trust is written only with a successful install | `core-spec::pack::install` consumes a `VerifiedPack` that only `verify` can construct; trust insert in the install transaction | Compile-time ordering of checks |
| Pack adapters not auto-loaded | `AdapterRegistry` loads only `--adapters-dir` and `<data_dir>/user-adapters/` | Structural |
| Repo writes only through `pack apply` | `core-spec::pack::apply` is the only function with a repo write path | AGENTS.md guardrail 5 |

## 10. Error handling summary

| Operation | Failure | Class | Caller receives | Log |
| :--- | :--- | :--- | :--- | :--- |
| Roster `PUT` | unknown engine / role / second lead | recoverable | 404 / 400 / 409, JSON `{error}` | none |
| Stats or health write | SQLite error | recoverable (turn unaffected) | turn result unchanged | `warn` |
| Turn error classified `UserError` | n/a | recoverable | original error | none |
| Failover: no candidate | n/a | recoverable | original error; session stays `failed`; `error` event with `needs_attention: true` | `info` |
| Failover: fork or nested turn fails | n/a | recoverable | original error plus `failover_attempt`; child `failed` | `warn` |
| Index: unreadable file | recoverable | counted in `files_skipped` | `debug` |
| Index: git missing | recoverable | report `git_available=false` | `info` |
| Index: invariant violation / store error | fatal for the run | run `state=failed`, `error` text | `warn` |
| Search `include_ai=true` on a run without AI text | recoverable | 409 with re-index hint | none |
| Probe field unavailable | recoverable | field `null` | `debug` |
| Chain invalid | recoverable | 400 with reason | none |
| Fleet remote unreachable | recoverable | status `reachable=false`; proxy 502 | `info` |
| Fleet path not allowlisted or not normalizable | recoverable | 403 | `warn` (rejected path only, no token) |
| TLS cert unreadable, insecure remote bind | fatal | process exit non-zero, message | `error` |
| Viewer token on a non-allowlisted route or method | recoverable | 403 | `warn` (route, token id) |
| Pack signature/hash/path/size/duplicate/type/knowledge failure | recoverable | 400/403/413, nothing written, trust not stored | `warn` (pack name, reason) |
| Pack staging rename or DB insert fails | recoverable | 500, staging removed, transaction rolled back | `error` |
| Pack apply: differing file without `force` | recoverable | 409 with list; nothing written | none |
| Pack apply: write error midway | recoverable | 500, backups restored | `error` |
| Export without signing key | recoverable | 400 | none |
| Router with no eligible engine | recoverable | `ranked: []`, or 409 on `auto` | none |

## 11. Input validation summary

| Input | Required | Type / limits | On failure |
| :--- | :--- | :--- | :--- |
| `role` | yes | one of 4 values | 400 |
| `priority` | no | int 0-1000, default 100 | 400 |
| `failover` settings | no | mode `auto\|off`; threshold 2-10; depth 1-3; `allow_local_to_cloud` bool | 400 |
| `limit` (list endpoints) | no | int 1-200 (search 1-50) | 400 |
| knowledge `q` | yes | 1-200 chars, must contain an alphanumeric | 400 |
| index params | no | `min` 20-2000, `max` 200-8000, `min < max` | 400 |
| chain | yes | 1-8 entries; last has no condition; battery 0-100 | 400 |
| `new_wave`, `has_image` on turn | no | bool | 400 |
| fleet `base_url` | yes | see 6.2 | 400 |
| fleet `token` | yes | 16-256 visible ASCII | 400 |
| fleet proxy path and query | yes | see 6.2 `normalize` | 403 / 400 |
| API token `label` | yes | 1-64 chars | 400 |
| `--public-url` | no | absolute `http(s)` URL without path | exit 2 |
| pack name / version | yes | regexes in section 7 | 400 |
| pack upload | yes | at most 64 MiB, limits in section 7 | 400 / 413 |
| pack apply `project_id` | yes | existing project | 404 |
| `route/suggest.prompt` | yes | 1-20 000 chars | 400 |
| session `route_prompt` | no | at most 20 000 chars; absent means task `other` | 400 |

## 12. Testability

Unit (no I/O): failure classifier (positive and negative table), health state machine and `pick_failover` (table-driven, fake clock), stats math, chunker, dedupe, outcome precedence and identity, AI-ratio and ledger thresholds, agent-email regex, secret rules, tier mapping, chain selection with hysteresis (fake clock, device-wide state), router scoring and reasons format, task classifier negatives, manifest parse, signature and hash verification, archive entry checks, path-safety, token hashing, `fleet::normalize`, viewer allowlist, `bind_policy`.

Integration (offline, in-process, `$0`): daemon tests extend the existing daemon test style (`tempfile` data dirs, in-process server, `reqwest`) with two or three manifests of `transport = "mock"` written into a temp adapters dir (`mock-a`, `mock-b`, `mock-c`, plus one with a shared `vendor`, one with `transport = "builtin_local"`). `MockReplayAdapter` gains engine-scoped directives `fail[<engine-id>,...]:<message>` and `quota[<engine-id>,...]:<percent>` (plus unscoped first-token forms) so quota and failure paths are driven by prompts, including on a failover child (3.5). Knowledge tests build temp git repos with `git commit --author` and trailer messages. Fleet tests start a second `anvild` router on `127.0.0.1:0` in the same test. TLS is tested with a certificate generated at test time using `rcgen`. Device tests use `FakeProbe` and a fake clock. Pack tests use an in-memory `KeyStore` and temp dirs. UI: vitest for store, `useIsMobile`, `readSse`, and the storage choice; Playwright (existing config, `mock` engine, daemon started with `--ui-dir`) for the 390x844 and 1280x800 layouts and a fleet flow against two local daemons.

Not unit-testable and covered manually in `docs/PROGRESS.md` notes: `SystemProbe` on real hardware, real engine quota messages (patterns are best-effort), and real-device mobile Safari/Chrome behavior.

## 13. Delivery order and risks

Order follows the requirements priority (1→6), after a foundation wave (migrations, protocol types, dependency additions, `send_turn` split). Features 2, 3 and 5 are independent of each other once the foundation exists; feature 6 depends on 1 (stats) and the classifier; feature 4 depends on the token/auth work only. Risks: (a) quota error text varies by vendor, mitigated by configurable patterns and by also using structured quota windows; (b) `git blame` cost on large repos, mitigated by the 5 000-line fallback and `spawn_blocking`; (c) `axum-server` compatibility (section 1); (d) the shipped model catalog ages quickly, mitigated by being a user-replaceable data file.

## 14. Review responses

First review (`spec-review.json`, 36 findings: 2 HIGH, 28 MEDIUM, 6 NIT). All were addressed; none was backlogged or ignored.

| # | Finding | Response (where) |
| :-- | :--- | :--- |
| 1 | Phone cannot reach UI or streams | Addressed: `--ui-dir` same-origin serving, query token on two GET stream routes through one `Principal` lookup, `--public-url`, `/mcp` loopback-peer only plus unknown-key test (6.1; REQ-P2-4.9; AC 28, 29) |
| 2 | Hysteresis keyed per session | Addressed: one `SelState` per device, `observe` on every probe and tick, `new_wave` definition incl. explicit flag, AC 16 rewritten (5) |
| 3 | Nested vs original error | Addressed: original error returned, `failover_attempt` attached, child stays `failed` (3.5 step 7; REQ-P2-1.12; AC 7) |
| 4 | Bounce back to tried engine | Addressed: `Hop.tried_engines/tried_vendors`, `pick_failover(.., tried, ..)` (3.4, 3.5; AC 7) |
| 5 | Trigger fires on `UserError` | Addressed: trigger excludes `UserError` (3.5) |
| 6 | `failed` vs `needs_attention` | Addressed: status stays `Failed`, `error` event with `needs_attention: true` (3.5 step 2; REQ-P2-1.7; AC 6) |
| 7 | Local to cloud failover | Addressed: `allow_local_to_cloud` default false, `Candidate.is_local` (3.4, 3.6; REQ-P2-1.7; AC 34) |
| 8 | Health state machine gaps | Addressed: stored vs derived probation, `now` on all functions, backoff-then-increment order, `mark_down_until` (3.3; AC 36) |
| 9 | Substring classifier misfires | Addressed: word-boundary regex tables for failures and tasks, negative tests, language limit A9 (3.2, 8; AC 35) |
| 10 | No multimodal flag or image input | Addressed: `capabilities.multimodal`, `has_image` on suggest, session create and turn, A11 (8; task 0.3) |
| 11 | `auto` without prompt | Addressed: resolved before the adapter check, `route_prompt` optional, absent means `other`, `route_has_image` (8; AC 26) |
| 12 | Unknown manifest keys | Addressed: ignored today; `deny_unknown_fields` only on `TeamConfig`; both tested (3.1; task 0.3; AC 38) |
| 13 | Dedupe vs precedence | Addressed: dedupe only among survivors, removed chunks never canonical (4.1 step 8; REQ-P2-2.5) |
| 14 | Ledger marks trivial lines | Addressed: 12-char and alphanumeric rule, 3-line chunk minimum, `as i64` (4.2; REQ-P2-2.10; AC 11) |
| 15 | Trailer regex flags humans | Addressed: email-based matching, bare names removed, no `Anvil-Session` rule (4.2; AC 10) |
| 16 | Secrets in index and packs | Addressed: `hidden(false)` stated, secret filenames and content patterns, `secret_removed` outcome in schema, report and identity (4.1; REQ-P2-2.1, 2.2, 2.9, 5.8; AC 10) |
| 17 | `index.jsonl` on import | Addressed: option (b), validated, stored per pack, searchable, never merged (7; REQ-P2-5.1; AC 32) |
| 18 | `include_ai` depends on run | Addressed: 409 when latest run excluded AI (4.3; REQ-P2-2.4; AC 12) |
| 19 | Mutex held by whole insert | Addressed: batches of 500, short transactions, concurrency test (4.4; NFR-3; AC 37) |
| 20 | Trust written early | Addressed: `pending_trust` committed in the install transaction (7; REQ-P2-5.10; AC 31) |
| 21 | Archive checks incomplete | Addressed: duplicate, case-fold, top-level, entry-type and PAX rules (7 step 2; REQ-P2-5.10; AC 31) |
| 22 | `pack apply` mapping | Addressed: mapping table, preflight 409, backups and rename (7; REQ-P2-5.7; AC 33) |
| 23 | Proxy path handling | Addressed: `fleet::normalize` rules, query allowlist, `GET /v1/stream` allowed (6.2; AC 30) |
| 24 | TLS provider feasibility | Addressed: provider `ring`, install at startup, spike in task 0.1 (1) |
| 25 | Viewer gate gaps | Addressed: allowlist of GET routes with enumeration test (6.1; REQ-P2-4.5; AC 19) |
| 26 | Browser storage claim | Addressed: REQ-P2-4.7 narrowed, `sessionStorage` default, remember opt-in (6.3) |
| 27 | Missing deps and ordering | Addressed: dependency edges in section 1, task 0.1 and 4.x `depends_on`, `constant_time_eq` `pub(crate)` (1, 6.1; tasks) |
| 28 | AC 9 garbled | Addressed: unique marker values, assert absence (AC 9; task 1.9) |
| 29 | Weights wording, reasons format | Addressed: REQ-P2-6.3 clarified, REQ-P2-6.7 and reasons table (8) |
| 30 | SSE through proxy | Addressed: `fetch` reader with `Authorization`, vitest (6.3; REQ-P2-4.10) |
| 31 | `classify_task` location | Addressed: `core-adapters/src/task_type.rs` everywhere (3.1, 8) |
| 32 | `prune_stats` name | Addressed: `Store::prune_retention` (2) |
| 33 | Signing key entropy | Addressed: `OsRng`, UUIDs only for tokens (7) |
| 34 | FTS stores text twice | Addressed: external-content FTS5 (2) |
| 35 | Redundant `--write-to-repo` | Addressed: flag dropped; `pack apply` is the explicit consent; REQ-P2-5.7 reworded (7) |
| 36 | Non-deterministic router test | Addressed: static source-scan test (8; AC 26) |

## 15. Second review responses

Second review (`spec-review.json`, 16 findings: 1 HIGH, 7 MEDIUM, 8 NIT). All were addressed; none was backlogged or ignored.

| # | Finding | Response (where) |
| :-- | :--- | :--- |
| 1 | Mock directives cannot drive AC 5/7 | Addressed: engine-scoped `fail[ids]:`/`quota[ids]:`, shared `strip_handoff_preamble`, unscoped form first-token-only (3.5; task 0.5; AC 5, 7) |
| 2 | Downgrade can upgrade | Addressed: downgrade picks first holding index greater than current; `best` only for upgrade candidates; new unit test (5; task 3.3) |
| 3 | Viewer allowlist wrong; phone approvals need admin | Addressed: removed `/v1/sessions/{id}`, added projects/specs/current/adapters, `whoami`, viewer is monitor-only, approvals need admin (6.1, 6.3; REQ-P2-4.2, 4.8; A10; AC 19, 21) |
| 4 | Router enumeration infeasible | Addressed: `ROUTES` table in `auth.rs`, `MatchedPath` matching, source-scan test, deny by default (6.1; task 4.1) |
| 5 | Fleet raw path and test client | Addressed: `OriginalUri`, raw-socket traversal tests with a non-vacuous counter (6.2; task 4.6; AC 30) |
| 6 | Fleet redirect policy | Addressed: `Policy::none()`, 3xx becomes 502, test (6.2; task 4.6) |
| 7 | `SKILL.md` format, source, prefix change | Addressed: requirement reworded, new parser, `<data_dir>/skills`, `skill add`, `StablePrefix::new` gains `pack_skills` with a golden test, `.kiro/skills` marked a convention (7; REQ-P2-5.6; task 5.7) |
| 8 | FTS cleanup on cascades | Addressed: `AFTER DELETE` trigger on `knowledge_chunks` plus integrity-check test (2; task 2.4) |
| 9 | Undefined totals | Addressed: defined in schema comment and API text, tested (2, 4.4; task 2.1) |
| 10 | Blame zero SHA | Addressed: treated as no evidence, no `git show` (4.2; task 2.2) |
| 11 | `require_git(false)` | Addressed (4.1; task 2.3) |
| 12 | Lead 409 same engine | Addressed (3.6; REQ AC 2; task 1.6) |
| 13 | `adapter_health` not existing | Addressed: new `AppState.installed_cache` (3.4; task 1.7) |
| 14 | Requirement id order | Addressed: 1.12 after 1.11, 5.10 after 5.9 (requirements.md) |
| 15 | `pmset` with no throttling | Addressed: missing line on success is `Nominal` (5; task 3.1) |
| 16 | Classifier precedence | Addressed: build-verb pre-check, example in tests (8; task 0.6) |
