# Phase 2 Team Intelligence — EARS Requirements Specification

> Builds on Phase 1 (`.kiro/specs/phase1-core/`). Inspired by the *idea* of a mobile "AI team" app; no code, schema, prompt or asset is copied from any closed-source tool (AGENTS.md guardrail 1). All six features keep the Phase 1 guardrails: zero telemetry, front-door CLIs only, no PTY control, zero git pollution, KV-prefix stability, offline `$0` tests, zero warnings.

## Summary

Phase 2 turns Anvil from "run one engine per session" into a **team**: engines have roles and local track records, failover keeps work moving when one engine is out of quota, the knowledge index is auditable and AI-output-aware, local models adapt to the device, several `anvild` instances can be operated from one (mobile-friendly) UI, expertise travels as signed Brain Packs, and a router picks the best engine per task from local history.

Priority order: (1) Team Roster + Failover, (2) Knowledge Audit + Provenance, (3) Device Tiering, (4) Remote Fleet + mobile layout, (5) Brain Pack, (6) Capability Router.

## Assumptions (the design review should challenge these)

- **A1** One roster entry per engine id. "Same plan" is approximated by a `vendor` string on the adapter manifest (defaults to the engine id). Failover never targets an engine with the same `vendor` as the failing one. Anvil never sees or compares credentials.
- **A2** "Rolling 7-day stats" are computed from per-turn rows by query, not from running counters.
- **A3** Quota/rate-limit detection uses engine-reported quota windows (`QuotaWindow.used_percent >= 100`) and error-text patterns. Patterns are best-effort and configurable.
- **A4** AI-authored detection is evidence-based (git trailers/known agent identities plus an Anvil apply ledger). Lines with no evidence are labeled human. This is not a forensic guarantee.
- **A5** The mobile layout is the existing React web UI made responsive. No native mobile app, no pixel/screen streaming.
- **A6** Remote instances are operated through the local `anvild`, which proxies to them. There is no third-party relay.
- **A7** The OS keychain (`keyring-rs`) is still not wired (see `core-broker/src/secrets.rs`). Secrets that Phase 2 must store (fleet tokens, pack signing key) use owner-only files like `daemon.token`.
- **A8** Failover default mode is `auto`, limited to enabled roster engines (an engine not in the roster is never a failover target), within the session budget. Moving work from a local-model engine to a cloud engine is a separate consent (`failover.allow_local_to_cloud`, default off).
- **A9** Task classification and failure classification use English keywords and error text. Prompts in other languages fall to task type `other`; this is a known limit, and users can add error patterns per manifest.
- **A10** The mobile UI is served by `anvild` itself (`--ui-dir`) over the same origin as the API. A phone with a `viewer` token gets a monitor-only UI (Assistant tab, approvals and rollback disabled); approving, rejecting, rolling back or asking from a phone requires an `admin` token.
- **A11** Image content transport to engines is not part of Phase 2. A turn or session can only declare `has_image` so that the task is labeled and routed as `multimodal`.

## 1. Team Roster + Quota-Aware Failover (REQ-P2-1.x)

- **REQ-P2-1.1:** THE SYSTEM SHALL let the user assign each engine one role: `lead`, `deputy`, `multimodal`, or `member`, with at most one `lead`, and persist the roster in the local SQLite store.
- **REQ-P2-1.2:** WHEN a turn finishes (success or failure), except one that fails with a user-attributable error (budget exceeded, unsafe path, sandbox denial, unknown engine), THE SYSTEM SHALL record `engine_id`, `task_type`, outcome, latency in ms, and cost in USD, and SHALL expose per engine the tasks done, tasks failed, mean and p95 latency, and total cost over the trailing 7 days.
- **REQ-P2-1.3:** THE SYSTEM SHALL maintain a health status per engine: `healthy`, `degraded`, `down`, or `probation`, derived from consecutive failures and quota windows.
- **REQ-P2-1.4:** WHEN a turn fails with an error classified as quota-exhausted or rate-limited, OR an engine reports a quota window at 100% used, THE SYSTEM SHALL mark the engine `down` until the window's reset time (or a bounded backoff when no reset time is known).
- **REQ-P2-1.5:** WHEN an engine has 3 consecutive failed turns (default, configurable 2–10), THE SYSTEM SHALL mark it `down` with a backoff cooldown.
- **REQ-P2-1.6:** WHEN an engine becomes `down` during a session's turn and failover mode is `auto`, THE SYSTEM SHALL fork the session onto a different eligible engine from the last Shadow-Git checkpoint, attach a `HandoffPacket`, and re-run the failed prompt once on the new session.
- **REQ-P2-1.7:** THE SYSTEM SHALL only fail over to an engine whose `vendor` differs from the failing engine's (two local-runtime engines are exempt from this check because they use no account) and that is enabled, in the roster, not `down`, and installed. WHEN the failing engine is a local-model engine, THE SYSTEM SHALL fail over only to another local-model engine unless the setting `failover.allow_local_to_cloud` is `true` (default `false`). IF no such engine exists, THEN THE SYSTEM SHALL leave the session status `failed`, return the original error, and append an `error` event whose payload has `needs_attention: true` and the reason.
- **REQ-P2-1.8:** THE SYSTEM SHALL NEVER store, read, switch, or rotate account credentials, and SHALL NEVER fail over between two accounts of the same vendor plan.
- **REQ-P2-1.9:** THE SYSTEM SHALL limit failover to 1 hop per user turn by default (configurable up to 3), SHALL never select an engine (or a vendor) already tried within the same user turn, and SHALL refuse failover when the session has no remaining budget; the child session's budget limit is the parent's remaining budget.
- **REQ-P2-1.10:** THE SYSTEM SHALL expose roster, stats, health, failover history and failover settings through `/v1/team/*` and the `anvil team` CLI.
- **REQ-P2-1.11:** WHEN a down engine's cooldown ends, THE SYSTEM SHALL report it as `probation`; the next successful turn returns it to `healthy`, the next failure returns it to `down` with a doubled cooldown (cap 1 hour). WHEN a turn succeeds but the engine reports an exhausted quota window, THE SYSTEM SHALL keep the turn successful and mark the engine `down` until the window's reset time.
- **REQ-P2-1.12:** WHEN a failover is attempted and the fork or the nested turn fails, THE SYSTEM SHALL return the original error of the first engine, add a `failover_attempt` object (`to_engine`, `error`) to the error body, and leave the child session `failed`.

## 2. Knowledge Audit Report + Provenance Labels (REQ-P2-2.x)

- **REQ-P2-2.1:** WHEN a repository index run executes, THE SYSTEM SHALL split indexable files into chunks and produce an audit report with `chunks_total`, `kept`, `duplicates_removed`, `too_short_removed`, `data_file_removed`, `secret_removed`, and `ai_authored_excluded`.
- **REQ-P2-2.2:** THE SYSTEM SHALL assign every chunk exactly one outcome, so that `chunks_total = kept + duplicates_removed + too_short_removed + data_file_removed + secret_removed + ai_authored_excluded` holds for every report.
- **REQ-P2-2.3:** THE SYSTEM SHALL label every chunk `human` or `ai` using git metadata (commit trailers and agent identities via read-only `git blame`) and Anvil session metadata (an apply ledger of line hashes), and SHALL record the evidence basis per chunk.
- **REQ-P2-2.4:** WHILE retrieval is requested without the explicit `include_ai=true` option, THE SYSTEM SHALL exclude `ai` chunks from results. IF `include_ai=true` is requested and the latest run was indexed without `include_ai`, THEN THE SYSTEM SHALL answer 409 and tell the caller to re-index with `include_ai=true`.
- **REQ-P2-2.5:** WHEN chunks that survive the data-file, too-short and secret rules have identical normalized content, THE SYSTEM SHALL keep one canonical chunk (the first `human` chunk in path/line order, else the first chunk) and count the others as duplicates. A chunk removed by another rule is never a duplicate canonical.
- **REQ-P2-2.6:** THE SYSTEM SHALL expose the latest and historical reports through `GET /v1/projects/{id}/knowledge/audit` and `anvil knowledge audit`.
- **REQ-P2-2.7:** THE SYSTEM SHALL index without modifying the user's working tree, index, refs, or `.git` (read-only git commands only) and SHALL honor `.gitignore`.
- **REQ-P2-2.8:** THE SYSTEM SHALL make the same input produce the same report (deterministic ordering and hashing).
- **REQ-P2-2.9:** THE SYSTEM SHALL never store text of, nor return in search or packs, a file whose name marks it as a secret store (`.env*`, `*.pem`, `*.key`, `id_rsa*`, `*.p12`, `*.keystore`, `.npmrc`, `.netrc`, `credentials*`) or a chunk whose text matches a documented secret pattern; each such chunk is counted as `secret_removed`.
- **REQ-P2-2.10:** THE SYSTEM SHALL label a line as AI-authored by the Anvil ledger only when the line has at least 12 non-whitespace characters and an alphanumeric, and SHALL accept ledger evidence for a chunk only when at least 3 of its lines match, so that boilerplate such as `}` never makes human code `ai`. Git evidence SHALL rely on the trailer's email address or the commit author/committer email, never on a name substring.

## 3. Device Tiering for Local Harness (REQ-P2-3.x)

- **REQ-P2-3.1:** THE SYSTEM SHALL probe total and available RAM, GPU VRAM (or unified memory), battery state, and thermal state, and SHALL report each value that cannot be read as `unknown` instead of failing.
- **REQ-P2-3.2:** THE SYSTEM SHALL map the snapshot to a device tier (`lite`, `standard`, `pro`, `max`) by effective model memory, and SHALL recommend local models for that tier from an editable catalog.
- **REQ-P2-3.3:** THE SYSTEM SHALL support a user-configurable ordered fallback chain of models, each with optional conditions (minimum battery %, maximum thermal level, minimum free memory).
- **REQ-P2-3.4:** WHEN the device is discharging below a chain entry's battery threshold or is at or above its thermal limit, THE SYSTEM SHALL select the next chain entry whose conditions hold, at the next turn boundary.
- **REQ-P2-3.5:** WHEN conditions recover, THE SYSTEM SHALL upgrade only after they have held for 120 s (configurable), measured per device and independent of any session, and only at a new Task Wave boundary (the first turn of a session, a spec-wave task, or a turn that sets `new_wave: true`), to avoid flapping.
- **REQ-P2-3.6:** WHEN the model changes, THE SYSTEM SHALL leave the prompt prefix bytes unchanged (Phase 1 P4) and record the switch and its reason as an event.
- **REQ-P2-3.7:** THE SYSTEM SHALL make all probing go through a trait so tests supply fixed snapshots, and SHALL NOT send any probe data off the machine.

## 4. Remote Fleet + Mobile Layout (REQ-P2-4.x)

- **REQ-P2-4.1:** THE SYSTEM SHALL let the user register remote `anvild` instances (name, base URL, token) and list them with reachability, version, resource status, and running sessions.
- **REQ-P2-4.2:** THE SYSTEM SHALL, for a registered instance and an `admin` token, let the user approve or reject pending Hook Bus gates (approvals), view a session diff, roll a session back to a Shadow-Git checkpoint, and follow a log stream.
- **REQ-P2-4.3:** THE SYSTEM SHALL authenticate every remote call with a bearer token and SHALL support TLS (server certificate and key on `anvild`; optional private CA on the client entry).
- **REQ-P2-4.4:** WHEN `anvild` is asked to bind a non-loopback address without TLS and without the explicit `--allow-insecure-remote` flag, THE SYSTEM SHALL refuse to start.
- **REQ-P2-4.5:** THE SYSTEM SHALL support multiple API tokens per instance with scope `admin` or `viewer`, where `viewer` tokens can only call an explicit allowlist of read-only routes (never approve, rollback, apply, mutate, spawn engine binaries, or read connector/MCP configuration); tokens are stored hashed and shown in full only once at creation.
- **REQ-P2-4.6:** THE SYSTEM SHALL contact only the registered instance URLs. It SHALL NOT use any third-party relay and SHALL NOT stream screen pixels or terminal frames of the host desktop.
- **REQ-P2-4.7:** THE SYSTEM SHALL keep fleet instance tokens (the tokens the local `anvild` stores for remote instances) out of API responses, logs, and browser storage. The browser's own credential for the `anvild` it talks to is held in `sessionStorage` by default and in `localStorage` only when the user ticks "remember on this device".
- **REQ-P2-4.8:** WHEN the viewport is narrower than 768 px, THE SYSTEM SHALL show a bottom tab bar with `Today`, `Assistant`, `Tasks`, `Knowledge`, `More`, each reachable with one tap and with touch targets of at least 44 px. WHEN the credential is a `viewer` token, THE SYSTEM SHALL render the tabs read-only and show the Assistant tab and every approve, reject and rollback control disabled.

- **REQ-P2-4.9:** WHEN started with `--ui-dir <dir>`, THE SYSTEM SHALL serve the built web UI same-origin with a single-page-app fallback, with no authentication on static files only. Browser streams that cannot send headers (`/v1/stream`, `/v1/logs/stream`) SHALL accept `?token=` for admin or viewer tokens on `GET` only. The MCP base URL SHALL come from `--public-url` or the bind address with scheme chosen by TLS state, and `/mcp/*` SHALL answer only loopback peers.
- **REQ-P2-4.10:** THE SYSTEM SHALL read fleet SSE streams in the UI with `fetch` and an `Authorization` header, never with a token in a URL.

## 5. Brain Pack `.anvilpack` (REQ-P2-5.x)

- **REQ-P2-5.1:** THE SYSTEM SHALL export a `.anvilpack` containing selected steering files, `.kiro/specs/` specs, skills, a human-authored, secret-free knowledge index (`knowledge/index.jsonl`), `AGENTS.md`, and adapter config, with a manifest listing each file's SHA-256. On import, the knowledge index is validated line by line and made searchable per pack; it is never merged into a project's index runs.
- **REQ-P2-5.2:** THE SYSTEM SHALL sign the manifest with Ed25519 and SHALL verify the signature and every file hash before installing anything.
- **REQ-P2-5.3:** IF a pack is unsigned, has a bad signature, a hash mismatch, an extra or missing file, an unsafe path, or exceeds size limits, THEN THE SYSTEM SHALL reject it and write nothing.
- **REQ-P2-5.4:** THE SYSTEM SHALL install packs only from signers the user has trusted, via an explicit trust command or flag.
- **REQ-P2-5.5:** THE SYSTEM SHALL let the user enable or disable each skill in an installed pack. A session snapshots the enabled skills when it is created; the task sessions of one spec wave all inherit the snapshot taken when the wave started, so a toggle never changes the prompt of a session that exists or of a later task in the same wave.
- **REQ-P2-5.6:** THE SYSTEM SHALL keep pack contents in the formats Anvil already reads (`AGENTS.md`, `.kiro/steering/*.md`, `.kiro/specs/<f>/{requirements,design,tasks}.md`) plus skills that follow the `SKILL.md` front-matter convention (`name:` and `description:` keys, Markdown body; the Anvil skill parser is new in Phase 2), so a pack unpacked by hand is a valid project layout.
- **REQ-P2-5.7:** THE SYSTEM SHALL install into the Anvil data dir and SHALL write into a user repository only through the explicit command `anvil pack apply <pack> --project <id>`, with a fixed destination mapping, all-or-nothing, and never overwriting a differing file without `--force`. Import never writes into any repository.
- **REQ-P2-5.8:** THE SYSTEM SHALL exclude secrets (`env` values, tokens, keys, secret-named files, chunks matching secret patterns) and AI-authored knowledge chunks from exports.
- **REQ-P2-5.9:** THE SYSTEM SHALL store adapter manifests from a pack as inactive templates and load one only after the user explicitly enables it, and SHALL reject enabling a pack adapter whose id matches an existing adapter.
- **REQ-P2-5.10:** THE SYSTEM SHALL reject an archive that has a repeated path, a case-folding duplicate, an entry outside `pack.toml`, `pack.sig` and `files/`, or any non-regular entry (symlink, hardlink, device, PAX global header), and SHALL add a signer to the trust list only in the same transaction that records a fully verified install.

## 6. Capability Router (REQ-P2-6.x)

- **REQ-P2-6.1:** THE SYSTEM SHALL classify a task into a type (`code`, `refactor`, `debug`, `test`, `review`, `docs`, `research`, `multimodal`, `other`) with a deterministic, offline classifier.
- **REQ-P2-6.2:** WHEN a session is created with `engine_id: "auto"`, THE SYSTEM SHALL pick an engine by scoring each eligible engine from smoothed local success rate for that task type, latency, cost, role, and health, using the optional `route_prompt` and `route_has_image` fields of the create request; WHEN `route_prompt` is absent, THE SYSTEM SHALL use task type `other`.
- **REQ-P2-6.3:** THE SYSTEM SHALL start the per-task-type success estimate from a role prior (no history) and move that estimate toward observed outcomes as samples accumulate, using only data in the local SQLite store. The term coefficients (0.7 success, 0.15 speed, 0.15 thrift) are fixed constants.
- **REQ-P2-6.4:** THE SYSTEM SHALL return a ranked list with a per-engine explanation, through `POST /v1/route/suggest` and `anvil team route`.
- **REQ-P2-6.5:** THE SYSTEM SHALL never override an explicitly named engine and SHALL never route to a `down` engine or to an engine lacking a required capability. The capability flag `capabilities.multimodal` (optional, default false) is read from the adapter manifest.
- **REQ-P2-6.6:** THE SYSTEM SHALL let the user reset router history and SHALL never transmit it.
- **REQ-P2-6.7:** THE SYSTEM SHALL format each ranking explanation in a fixed, documented format so that outputs are stable and testable.

## Non-Functional Requirements

- **NFR-1 Privacy:** No new network destination other than user-registered fleet URLs and the user's local model runtime. No telemetry.
- **NFR-2 Offline tests:** Every task has tests that run with `$0` spend, using `MockReplayAdapter`, fake probes, temp git repos, and in-process HTTP servers.
- **NFR-3 Performance:** Roster/health/stat endpoints answer in under 50 ms with 10 000 stat rows. Indexing a 5 000-file repo completes in under 60 s on a laptop, never blocks the daemon's async runtime (runs in `spawn_blocking`), and holds the store lock only per batch of 500 chunks, so other store calls answer in under 50 ms while an index run inserts.
- **NFR-4 Compatibility:** DB migrations are append-only; an existing Phase 1 `anvil.db` opens and upgrades without data loss. New adapter manifest fields are optional (`schema_version` stays 1).
- **NFR-5 Hygiene:** `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`, `cargo test --workspace` clean; modules under about 400 lines.
- **NFR-6 Security:** Viewer/admin tokens hashed at rest in `anvild`, constant-time comparison, no secret in logs; pack extraction is path-traversal, duplicate-entry and decompression-bomb safe; the fleet proxy normalizes paths before matching.

## Acceptance Criteria

1. A fresh `anvil.db` and a Phase 1 `anvil.db` both reach `user_version = 13` after `Store::open`, and the Phase 1 rows are unchanged.
2. `PUT /v1/team/roster/{engine}` with role `lead` when another engine is already `lead` returns 409 (re-sending `lead` for the current lead returns 200); with an unknown engine returns 404; with an unknown role returns 400.
3. After 3 consecutive failing mock turns on engine `mock-a`, `GET /v1/team/engines` shows `mock-a` `down` with a `cooldown_until`, and `consecutive_failures = 3`. A turn that fails with a user-attributable error (for example `fail:budget exceeded`) leaves `tasks_failed` and the health unchanged.
4. A mock turn whose error text matches a quota pattern marks the engine `down` after the first failure (no 3-strike wait).
5. With roster `mock-a` (lead), `mock-b` (deputy, different vendor), failover `auto` and the prompt `fail[mock-a]:insufficient_quota`, a quota failure on `mock-a` produces a child session on `mock-b` whose parent is the original session, whose `HandoffPacket.shadow_sha` is the last checkpoint, and whose worktree matches that checkpoint byte for byte; the failed prompt runs once on the child; the response has a `failover` object. The original session stays `failed`.
6. With `mock-a` and `mock-b` sharing the same `vendor`, the same failure produces no failover and the response is the original error. With no eligible engine, the session status stays `failed` (not `needs_attention`), the response is the original error, and an `error` event with `needs_attention: true` exists.
7. With the prompt `fail[mock-a,mock-b]:insufficient_quota`, a second quota failure on the child in the same turn does not trigger another hop at the default `max_depth = 1`. With `max_depth = 3`, roster `mock-a`, `mock-b`, `mock-c` (all different vendors) and `mock-a` and `mock-b` failing, the third hop goes to `mock-c`, never back to `mock-a`. When the nested turn fails, the HTTP error body is the original error of `mock-a` with a `failover_attempt` object naming `mock-b` and its error, and the child session is `failed`.
8. `GET /v1/team/engines` returns, per engine, tasks done, failed, mean latency, p95 latency and cost for the last 7 days, and rows older than 7 days do not change those numbers.
9. After a failover scenario run with unique marker values in `ANVIL_LOCAL_API_KEY` and `ANTHROPIC_API_KEY` (`anvil-marker-<uuid>`), no marker appears in any text column of any table, in any event payload, or in the captured log output.
10. For a fixture repo with 3 human files, 1 AI-committed file (trailer `Co-authored-by: Claude <noreply@anthropic.com>`), 1 duplicate file, 1 tiny file, 1 `.json` data file, and 1 `.env` file, the audit report fields equal the hand-computed numbers (including `secret_removed`), no `.env` text exists in any table, and the sum identity holds. A commit with `Co-authored-by: Claude Dupont <claude@example.org>` is labeled `human`.
11. A chunk consisting of at least 3 qualifying lines (12 or more non-whitespace characters each) added through `POST /v1/sessions/{id}/apply` is labeled `ai` in the next index run even though it was never committed; a human file full of `}` and `end` lines is not labeled `ai` after an apply that added identical lines elsewhere in that file.
12. After indexing with `include_ai=true`, `GET .../knowledge/search?q=...` returns no `ai` chunk, while `...&include_ai=true` returns them labeled `ai`. After indexing without `include_ai`, `search?include_ai=true` returns 409.
13. `git status --porcelain`, `git rev-parse HEAD` and `git for-each-ref` of the fixture repo are identical before and after indexing.
14. With a fake probe reporting 8 GiB RAM, no GPU, `device tier` is `lite`; with 64 GiB unified memory it is `max`; with every field unknown it is `lite` and no error is returned.
15. A fallback chain whose last entry has a condition is rejected with 400 (the last entry must always be selectable); an empty chain is rejected with 400.
16. With a fake probe at 15% discharging and chain `[big{min_battery:20}, small]`, the selected model is `small` at the next turn. When the service observes 80% charging at fake time `t0` and again at `t0+120 s`, a turn with `new_wave=true` (including the first turn of a brand-new session) selects `big`; a turn at `t0+60 s`, or with `new_wave=false` at `t0+120 s`, stays `small`; a flap back to 15% at `t0+90 s` restarts the hold.
17. The local-harness prompt prefix bytes of turn 1 and turn 3 are equal even when the model switched between them.
18. Starting `anvild --bind 0.0.0.0:7700` without TLS flags exits non-zero with a message naming `--allow-insecure-remote`.
19. A `viewer` token gets 200 on `GET /v1/sessions`, `GET /v1/logs/stream`, `GET /v1/projects`, `GET /v1/specs`, `GET /v1/current` and `GET /v1/adapters` (the last without any `env` value), and 403 on `POST /v1/ask`, on `POST /v1/approvals/{id}/resolve`, `POST /v1/sessions/{id}/rewind`, `POST /v1/sessions/{id}/apply`, `GET /v1/mcp`, `GET /v1/preflight`, `GET /v1/adapters/health`, and `GET /v1/auth/tokens`.
20. Through `/v1/fleet/{id}/proxy/...` against a second in-process `anvild`, a test approves a pending approval, reads a diff, rewinds a session, and receives log lines; a path outside the allowlist returns 403 and the remote token never appears in any response body.
21. Playwright at 390×844 shows the five bottom tabs with the labels above; at 1280×800 the tab bar is absent; each tab navigates to its view. With a `viewer` token every tab renders and the Assistant tab and approve, reject and rollback controls are disabled; with an `admin` token they are enabled.
22. `anvil pack export` then `anvil pack import --trust <fingerprint>` on a clean data dir reproduces the exported files byte for byte; flipping one byte in any file, deleting `pack.sig`, adding an unlisted file, or using a `../` path each cause rejection and leave the data dir unchanged.
23. Disabling a skill with `anvil pack skill off <pack> <skill>` removes it from the next session's skill list and not from a running wave.
24. An exported pack contains no AI-authored knowledge chunk and no value of any `env` variable, and its unpacked layout is accepted by `core-spec` scanning. After import, a pack's adapter is not present in `GET /v1/adapters` until `anvil pack adapter enable` is run, and enabling one whose id equals a built-in is rejected.
25. For a stats fixture where engine B has 9/10 successes on `test` tasks and engine A has 2/10, `POST /v1/route/suggest` for a test-writing prompt ranks B first with an explanation; with no history it follows priors and roles; a prompt with `has_image: true` only ranks engines with the `multimodal` role or `capabilities.multimodal = true`. Each `reasons` entry matches the documented format (for example `success 0.83 (9/10 test tasks)` for a role prior of 0.65).
26. `engine_id: "auto"` (with `route_prompt`) creates a session on the top-ranked engine; without `route_prompt` it ranks for task type `other`; `auto` is resolved before the unknown-engine check; an explicit `engine_id` is used untouched. The router source module contains no network or HTTP client reference (static source-scan test).
27. `cargo test --workspace` passes offline with zero warnings, and `cargo clippy --workspace --all-targets -- -D warnings` is clean.

28. `anvild --ui-dir <dir>` serves `index.html` for `GET /` and for an unknown non-API path, still answers `GET /v1/sessions` with 401 without a token, and answers `GET /v1/logs/stream?token=<viewer>` with 200, `POST /v1/logs/stream?token=<viewer>` with 403, and `POST /v1/sessions/{id}/rewind?token=<viewer>` with 401 (query tokens work only on the two stream routes, GET only).
29. `anvild --bind 0.0.0.0:7700 --public-url https://h:7700` sets the MCP base URL to that value; without `--public-url` and with bind `0.0.0.0:7700` the MCP base URL is `http://127.0.0.1:7700`. `/mcp/{key}` with an unknown key is rejected, and a request from a non-loopback peer gets 404.
30. Sent as raw request lines (a raw socket or hyper client; an HTTP client library normalizes these paths away), `POST /v1/fleet/{id}/proxy/v1/sessions/x/%2e%2e/auth/tokens`, `.../v1//sessions`, `.../v1/sessions/a%2Fb/diff`, and `.../v1/sessions/./diff` each return 403 with zero requests seen by the remote (after a legal request is shown to be counted). A 3xx from the remote is never followed and returns 502. A forwarded request never carries the inbound `token` query parameter, and only `level`, `limit`, `since` query parameters pass.
31. With a pack archive that has a tampered file and `--trust <fingerprint>`, `trusted_keys` stays empty and the data dir is unchanged. An archive with a repeated entry path, a case-folding duplicate, a top-level entry other than `pack.toml`, `pack.sig`, `files/`, or a PAX global header is rejected.
32. A pack whose `knowledge/index.jsonl` contains a line with `"provenance":"ai"`, a secret pattern, an absolute path, or a line over 16 KiB is rejected; a valid index is searchable at `GET /v1/packs/{name}/{version}/knowledge/search` and never appears in a project's `knowledge/audit`.
33. `anvil pack apply <pack> --project <id>` maps `AGENTS.md`→`AGENTS.md`, `.kiro/steering/*` and `.kiro/specs/*`→same path, `skills/<n>/SKILL.md`→`.kiro/skills/<n>/SKILL.md`, never writes `knowledge/` or `adapters/`; if any target differs it returns 409 listing the differing files and writes nothing; with `--force` all files are written via temp file and rename; `git` HEAD and index are unchanged.
34. A local-engine failure with a roster containing only cloud engines produces no failover by default and the original error; after `PUT /v1/team/settings {"allow_local_to_cloud":true}` it fails over.
35. Classifier negatives: `port 4291`, `file401.rs`, `disk quota exceeded` classify `Transient`; `HTTP 429`, `rate limit exceeded`, `insufficient_quota`, `HTTP 401 unauthorized` classify `RateLimited`, `RateLimited`, `Quota`, `AuthRequired`. Task type negatives: a prompt containing only the words `latest`, `docker`, `address`, or `inspect` as its trigger-like word does not classify as `test`, `docs`, `code`, or `test` respectively (it classifies as `other`).
36. A stored engine health `down` with an expired `cooldown_until` reports `probation`; one success returns `healthy`; one failure returns `down` with a doubled cooldown; a successful turn with a quota window at 100% and `resets_at` in the future leaves the turn successful and the engine `down` until that time.
37. Indexing a 50 000-chunk fixture while a concurrent `GET /v1/team/engines` runs: each concurrent call answers in under 50 ms (median of 20 calls).
38. Adapter manifests without `[team]`, `vendor`, or `capabilities.multimodal` still load (old binaries ignore the new keys); a manifest with an unknown key inside `[team]` is rejected, while an unknown top-level key is still ignored as in Phase 1.

## Out of Scope

- Rotating, pooling, or sharing credentials; scraping any vendor's login or quota page; parsing vendor-private quota APIs. Only engine-reported quota windows and error text are used.
- A native iOS/Android app, push notification relays, screen/pixel streaming, Tailscale or tunnel management, and any hosted Anvil service.
- A public pack registry or marketplace, and pack auto-update. Packs move as files.
- LLM-based task classification, online learning that leaves the machine, cross-device sync of stats.
- Downloading or installing local models, and detecting which models a runtime has installed.
- Statistical detection of AI text (classifiers or watermark detection); only metadata evidence is used.
- Embeddings and vector retrieval; Phase 2 retrieval is SQLite FTS5 keyword search.
- Keychain integration (`keyring-rs`) for the new secrets.
