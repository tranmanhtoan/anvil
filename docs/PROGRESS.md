# Anvil — Live Progress & Agent Handoff Log

> **Update this file at the end of every completed task or work session.**
> Any agent opening this repo on Windows, macOS, or Linux should read this file immediately after `AGENTS.md` to resume seamlessly.

---

## Current Snapshot
- **Last Updated:** 2026-12-11
- **Repository:** `https://github.com/tranmanhtoan/anvil` (Private, branch `main`)
- **Phase 1 MVP Progress:** **~95%** (Phase 1 code complete except the Rovo `http_sse` runner; real-model validation and packaging pending)
- **Overall 100x Roadmap Progress:** **~8–10%**
- **Verified Test Baseline:** `cargo test --workspace` → **115/115 passed, 0 failed, 0 warnings, `cargo clippy --workspace --all-targets` clean** (macOS, Rust 1.100.1)

---

## Milestone Status
| Milestone | Status | Completion | Key Artifacts |
| :--- | :--- | :---: | :--- |
| **M1:** Daemon Spine, SQLite Store, Worktree Shadow-Git, Adapters & Mock | **DONE** | 100% | `core-protocol`, `core-store`, `core-worktree`, `core-adapters`, `daemon`, `cli`, `adapters/*.adapter.toml` |
| **M2:** Host Broker, OS Sandbox, Kiro Spec DAG & 4 Live CLI Adapters | **IN PROGRESS** | 90% (M2.1–M2.4 done; Rovo runner left) | `core-broker` ✅, `core-sandbox` ✅, `core-spec` ✅, ACP/RPC/NDJSON runners ✅ |
| **M3:** Built-In Rust Local Harness (Layer A) & Tree-sitter Context | **DONE (code)** | 100% (live-model validation pending) | `core-context` ✅, `local-harness` ✅ |
| **M4:** Spec & Mission Control UI (React 19 Web + Tauri v2 Desktop) | **DONE (code)** | 100% (shell compiled, never launched here) | `apps/desktop`, `apps/desktop/src-tauri` |

---

## Exact Next Task to Pick Up
1. **Validate for real:** `local` on LM Studio/vLLM and bigger tasks, launch the Tauri shell (`cd apps/desktop && pnpm tauri dev`) and click through it, run kiro/claude/codex runners against the real CLIs.
1b. **Small gaps:** `anvild` sidecar bundling for `tauri build`, code signing.
2. **Validate `local` on a real model** (see M3.2 notes: the one live run did not finish), then **M4 Mission Control UI** (`apps/desktop`); or
3. **M2.3b remainder:** Rovo `http_sse` runner once its API is documented (waiting on the user / Atlassian docs).
3. Known M2.4 gap to close first if specs matter: upstream task changes are not merged into a dependent task's worktree (see notes).

M4 `apps/desktop` notes (React 19, Vite, Tailwind 4, Zustand, Vitest, Playwright; pnpm):
- Run: start the daemon (`anvil health` auto-starts it), then `cd apps/desktop && pnpm install && pnpm dev` → http://localhost:5173. The Vite dev proxy forwards `/v1` to `ANVIL_DAEMON_URL` (default `http://127.0.0.1:7700`) and adds the bearer token from `<ANVIL_DATA_DIR | default data dir>/daemon.token`, so the browser needs no token and no CORS origin. Without the proxy, store a token in `localStorage['anvil.token']`.
- `src/store.ts`: `applyFrame` is a pure reducer over AG-UI frames (unit-tested); `useStore` keeps projects, sessions, approvals, per-session events (deduped by `seq`) and reconnect handling (`EventSource` auto-reconnects; approvals and the open thread are refetched on reopen). Views: `Inbox` (oldest approval first; `j/k` move, `a` approve, `d` deny), `Specs` (wave columns, Run next wave / Run all waves, polls while a run is in flight and applies responses in request order), `Thread` (Conversation / Changes tabs; events, thinking collapsed, tool results collapsible, checkpoint chips that rewind after a confirm, Ctrl/Cmd+Enter to send), `Palette` (Ctrl/Cmd+K).
- Diff viewer: `GET /v1/sessions/{id}/diff` (`SessionDiffResponse { files, diff }`, built from `export_patch`: changes against the user's HEAD, untracked files included, 409 once the session was applied). `src/diff.ts` parses it into files/hunks/lines (tested). Click a line, shift-click to extend within the hunk, write a comment; it is sent as the next turn: ``Review comment on `path`, lines a-b (checkpoint abc1234):`` + quoted lines + the comment. Comments are not stored separately; the agent gets them as a normal prompt. The diff refetches when the session gets new events.
- Dock (`views/Dock.tsx`, `dock.ts`): time-machine slider over the session's checkpoints (start + end of each turn), "Rewind here" (confirm), "Fork…" (pick engine and goal; calls `POST /v1/sessions/{id}/fork` from the selected checkpoint, then pre-fills the new session's prompt box with the handoff text because the daemon stores the `HandoffPacket` but does not send it to the new agent), cost meter (spend, budget bar, turn count). Fork now emits `SESSION_CREATED`. Engine switching = fork onto another engine.
- Terminal: `GET /v1/sessions/{id}/terminal` (WebSocket; `crates/daemon/src/terminal.rs`) runs `$SHELL` (override `ANVIL_TERMINAL_SHELL`, `COMSPEC` on Windows) on a PTY (`portable-pty`) in the session's worktree. Binary frames = bytes in/out, text frames = JSON `{"type":"resize","cols","rows"}`. Needs the bearer token (header, or `?token=` since browsers cannot set WebSocket headers) and rejects a browser `Origin` outside the CORS allowlist (403). The shell is the user's own and is NOT sandboxed; agents never use it. Killed when the socket closes. The Vite dev proxy forwards the socket, adds the token and rewrites `Origin` to the daemon's. Unix-only Rust test (token, origin, cwd, resize via `stty size`, exit closes the socket); Playwright types into it.
- Tauri shell (`apps/desktop/src-tauri`, own Cargo project outside the workspace so the main CI needs no webview toolchain): `daemon_info` command attaches to `anvild` on 127.0.0.1:7700 or starts it (binary next to the app, else PATH; killed on exit only if the shell started it) and returns URL + token; the UI then uses absolute URLs (`setBase`). Approval requests raise a desktop notification (`tauri-plugin-notification`). CORS and the terminal Origin check already allow `tauri://localhost`. Placeholder icons are generated. Verified: `cargo check`/`build`/`clippy` pass, UI builds. NOT verified: running the window, notification permission flow, CSP against a real daemon, `tauri build` bundling (the `anvild` sidecar is not bundled yet), Windows/Linux.
- Daemon changes made for the UI: new AG-UI frame `SESSION_CREATED` (before this the UI only learned about new sessions on reload); `AppState::new` now makes `--data-dir` absolute (a relative one broke shadow-git with "must be run in a work tree"; found by the E2E run).
- Tests: `pnpm test` (Vitest, 16, Playwright 5), `pnpm e2e` (builds `anvild`, then Playwright on isolated ports: daemon 7790, scripted OpenAI-style model server 7791, Vite 5190, data in `apps/desktop/.e2e/`). The E2E runs the `local` engine through the real daemon against the scripted model: low tier write → Inbox badge → palette → `a` → turn finishes. CI has a `ui` job running typecheck, test, build and e2e on Linux.
- Token meter: `TurnOutput.usage` (`TokenUsage { input, output, cached }`, 0 for engines that do not report; only `local-harness` fills it, from OpenAI `usage` incl. `prompt_tokens_details.cached_tokens` or Anthropic `cache_read_input_tokens`) is stored in the `turn_complete` payload; the dock shows totals and the last turn's cache share. Ollama's OpenAI endpoint reports no cached count, so no cache % there.
- Not done: a `/handoff` command, a token prompt for non-proxy browser use, accessibility pass, visual design review. `cargo fmt --all -- --check` (part of CI `test`) already fails on ~390 hunks across the Rust code; nothing was reformatted.

M3.2 `local-harness` notes (crate `anvil-local-harness`, engine `local`, wired in `anvild` for `transport = "builtin_local"`):
- Config comes from env: `ANVIL_LOCAL_BASE_URL` (default `http://127.0.0.1:11434`), `ANVIL_LOCAL_MODEL` (default: first model the server lists), `ANVIL_LOCAL_WIRE` (`ollama` | `openai` | `anthropic`, inferred from the URL), `ANVIL_LOCAL_API_KEY`, `ANVIL_LOCAL_NUM_CTX`. OpenAI wire base ends in `/v1`; Anthropic wire uses the server root (`/v1/messages`).
- `wire.rs`: streaming SSE clients for OpenAI `/chat/completions` and Anthropic `/v1/messages`; chunk-safe `SseDecoder`; `Accumulator` joins text, reasoning (`reasoning_content`/`thinking`, folded into history as `<think>…</think>`) and fragmented tool-call arguments. Requests are deterministic JSON (tools sorted by name, history append-only), Ollama endpoints (`:11434`) get `options.num_ctx` = 65536 unless overridden.
- `hashline.rs`: `N#HH| code` (2 base32 chars of xxh3). `apply_edits` is all-or-nothing; stale/out-of-range anchors return the ±5-line fresh window; overlapping or backwards edits and malformed anchors are rejected; CRLF and missing trailing newline are preserved; pasted `N#HH| ` prefixes are tolerated.
- `prompt.rs`: system prompt (static) + repo map from `anvil-context` keyed by `(worktree, HEAD sha)` (cached, so it stays constant while edits are uncommitted) + sorted tools form the prefix; `git status --short` and the task go in the tail user message.
- `agent.rs`: loop of model call → repair → broker-authorized tool calls. Repairs malformed JSON (fences, trailing commas, text around the object, double encoding), lifts `<tool_call>` text blocks into structured calls, nudges up to 2× on tool-less answers, then accepts the answer as final (`stalled: true` on the last event). 30 model calls per turn max. Denied tools come back as `Denied: …` tool results, not errors. `<think>` stays in the history and is reported in `TextDelta.thinking`.
- Tools: `read_file`, `hashline_edit`, `write_file` (added; hashline cannot create files), `search_files` (regex over `.gitignore`-aware walk), `run_command` (sandboxed `sh -c`/`cmd /C`, network only at `high`, output through `trim_output`), `finish_task`. Commands are classified for the autonomy matrix (`ShellSafe` for plain reads and `git status|diff|log…`, `GitPush`, `Network`, else `ShellBuild`; any shell operator means `ShellBuild`).
- Tests (mock SSE server on both wires, 13-byte network chunks): read→edit→finish on OpenAI and Anthropic, request prefix (system, tools, history) identical across 5 turns, stale anchor, nudge then success, stall accepted after 2 nudges, `<think>` kept, JSON repair, unknown tool and path escape, read_only denial, low-tier approval suspend/resume, server error. `tests/live.rs` is an `#[ignore]` smoke test (`ANVIL_LIVE_LOCAL=1 cargo test -p anvil-local-harness --test live -- --ignored --nocapture`).
- **Validated on a real model (2026-12-12):** Ollama `qwen3:4b` (2.5 GB, thinking + tools) on a 16 GB Mac fixed a typo end to end (`read_file` → `hashline_edit` with the real anchor → `finish_task`, file correct) in ~3.5 min, through both the OpenAI-compatible endpoint (context stuck at 4096) and the native wire (context 32768). `qwen3.6` (23 GB) does not fit in 16 GB RAM; that explains the earlier 15-minute hang, it is not a harness bug.
- **Ollama findings:** its OpenAI-compatible `/v1/chat/completions` ignores `options.num_ctx`, and preloading with `/api/generate` does not stick (the next `/v1` request reloads at 4096). So the harness has a third wire, `WireKind::Ollama` (native `/api/chat`, NDJSON streaming, `options.num_ctx` honoured, tool results matched by `tool_name`, `prompt_eval_count`/`eval_count` as usage). It is the default when the URL has port 11434; `ANVIL_LOCAL_WIRE=openai|anthropic|ollama` overrides. Default `num_ctx` is 32768 (not the 65536 in PLAN: its KV cache would not fit next to a model on a 16 GB machine); set `ANVIL_LOCAL_NUM_CTX` to change it.
- Still unverified: LM Studio / vLLM / oMLX (OpenAI wire) and the Anthropic wire against a real server; bigger tasks (multi-file, test loops); behaviour when the history outgrows the context (no compaction).
- Not done: no session memory across turns (history is rebuilt per `run_turn`), no context compaction, no `PostToolUse` hooks, cost is always 0 (no BYOK pricing), no keyring-backed API keys (env only), no GBNF/guided JSON, no cascade/escalation after a stall (Phase 2).

M3.1 `core-context` notes:
- `anvil-context`: `build_repo_map(root, &RepoMapOptions)` → `RepoMap { text, tokens, files_total, files_shown }`. Walks with the `ignore` crate (honours `.gitignore` even outside a git repo, skips dotfiles), parses Rust, TS/TSX, JS/JSX, Python and Go with Tree-sitter, collects definitions (containers such as impl/trait/class/mod are descended one nesting level at a time; function-local items are skipped) and identifier references (3+ chars), links file A → file B when A references a name B defines, then ranks files with PageRank (damping 0.85, 50 fixed iterations, sorted inputs, so output is byte-identical between runs).
- Link weights: `sqrt(count)`, ×4 for distinctive names (snake_case, camelCase, 8+ chars), split across definers; names defined in more than 5 files create no edge. Test code (`tests/`, `*_test.go`, `*.test.ts`, `test_*.py`, Rust `mod tests`) is excluded. `focus` files get 80% of the teleport mass (their dependencies rise) and are omitted from the output.
- Rendering: files by rank, each with up to 12 definitions (most referenced elsewhere first, shown in source order), signatures joined over up to 4 lines and cut at `{`; stops at `token_budget` (default 1000, estimated as chars/4, no tokenizer dependency). On Anvil's own workspace the map is ~1000 tokens and lists core-protocol, core-broker, daemon and adapters first.
- `trim_output(raw, &TrimOptions)`: strips ANSI/`\r`, clips lines over 400 chars, collapses blank and consecutive repeated lines, drops stack-frame lines (`at ...`, `File "..."`, `12: path::fn`) already seen, caps at 200 lines keeping head and tail. Not wired into any adapter yet (M3.2 loop runner should call it on tool results).
- Not done: no commit-keyed caching of the map (needed by the KV-prefix stabilizer in M3.2), no Tree-sitter queries for constants/fields, no C/Java/other grammars, no symbol-level PageRank, `anvild` does not expose the map yet.

M2.4 `core-spec` notes:
- `anvil-spec`: `parse_tasks` (checkbox lines with an id: backticked `` `3.2` ``, bare `3.2`, or Kiro `2.`; `depends_on: [a, b]` or `[depends_on: a, b]` on the task line, and the same on a `#` heading applies to every task under it, never to the task itself), `waves` (layering; rejects duplicate ids, unknown deps, cycles), `ready`, `parse_requirements` (EARS `**REQ-x:**` clauses, `well_formed` flag), `scan(project_root)` → `ScanReport { specs, issues }`. A checkbox line without an id is a parse error naming the line.
- Daemon (`crates/daemon/src/specs.rs`): `POST /v1/specs/scan` (reads `.kiro/specs/`, writes one `spec_waves` row per task), `GET /v1/specs` (read-only), `POST /v1/specs/{id}/run-wave` (body: `project_id` or `root_path`, `engine_id`, `autonomy_tier` default medium, `all`). A ticked `[x]` checkbox counts as `done` unless the row is running/verifying. Ready tasks get one session each: sessions are created one by one (concurrent `git worktree add` on one repo is not safe), turns run in parallel. A failed task becomes `blocked` and is retried by the next call; `all` stops after a round with a failure. A second concurrent `run-wave` on the same spec gets 409. Task prompt = task title + one context line pointing at the spec folder.
- CLI: `anvil spec list`, `anvil spec run <spec> --engine <id> [--all] [--autonomy medium]` (uses the current folder's git top-level; `--engine` is required, no default).
- Known gaps: a dependent task's worktree starts from the user's HEAD and does not include upstream task changes (merge/"Refinery" is Phase 3); a daemon crash leaves rows `running`, the next `run-wave` re-runs them; no AG-UI frames for wave progress yet; `design.md` is only checked for existence; the real engines (kiro/claude/codex) were not run against `run-wave`.

M2.3b UX Level 1 notes:
- `anvil ask "<prompt>" [--engine X] [--new]` → `POST /v1/ask`: resolves the git top-level of the CWD, registers it as a project on first use, continues the newest non-applied session (or creates one), sends the turn. Without `--engine`, it picks the first `ready` engine in the order claude-code, codex, kiro, antigravity (never mock). New sessions get autonomy from the tier (1 low, 2–3 medium, 4 high).
- `anvil apply` → `POST /v1/sessions/{id}/apply`: `WorktreeManager::export_patch` (diff from the merge-base with the user's HEAD, untracked files via `git add -N`, no blobs written) then `apply_to_root` (`git apply`, working tree only, refuses if tracked files are dirty → 409) then `remove` (worktree + `anvil/<id>` branch + shadow store). Session becomes `done`; further turns/apply return 409. Verified live on Windows with `core.autocrlf=true`.
- `anvil rewind` undoes one step (pre-turn snapshot) per call, using `GET /v1/current?root=` + the event log. `anvil tier [1-4]` ↔ `GET/POST /v1/settings` (`settings` table, first `PRAGMA user_version` migration in `core-store`).
- CLI auto-starts a sibling `anvild` (`--adapters-dir <data_dir>/adapters`, log `<data_dir>/anvild.log`) when `/v1/health` does not answer on a loopback URL. Windows: `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` (not `DETACHED_PROCESS`, under which `kiro-cli acp` exits before `initialize`) and the CLI clears HANDLE_FLAG_INHERIT on its own stdio first, so the daemon does not hold the caller's pipes open.
- Default data dir for both binaries is now `anvil_protocol::default_data_dir()` (`%LOCALAPPDATA%\anvil`, `~/Library/Application Support/anvil`, `$XDG_DATA_HOME/anvil`); `--data-dir` / `ANVIL_DATA_DIR` override. Built-in manifests are embedded; `--adapters-dir` overlays them.
- Live check: real `kiro-cli` 2.19 completes `initialize` → `session/new` → `session/prompt` through Anvil; the prompt fails with "not signed in" until the user runs `kiro-cli login`.
- Known gaps: a failed `ask --new` becomes the "current" session, so `apply` then targets it; non-git folders are rejected (blueprint wants an isolated copy); `anvil/<id>` branches of sessions that are never applied stay in the user's repo (blueprint: switch `allocate` to `--detach`); help is not filtered by tier yet.

M2.3b preflight notes:
- `GET /v1/preflight` returns phase 1 (PATH lookup with PATHEXT on Windows, config-file existence only, `GET /v1/models` on ports 11434/1234/1337/8000/8080 with a 150 ms timeout) and pushes phase 2 (healthchecks) as an AG-UI `PREFLIGHT_UPDATED` frame. `?wait=true` returns phase 2 directly; `?root=` enables `./` project config checks. `anvil doctor` prints it.
- Config paths per adapter are a hardcoded table in `probe.rs` (`config_candidates`); move to a manifest `[probe]` section when community adapters need it.
- Fix: `windows_prefer_wsl` engines now run natively when the binary is on the Windows PATH (`use_wsl` in `core-adapters/src/lib.rs`, used by `spawn_external` and `health`). Before, Kiro was always started through `wsl.exe`, which fails when WSL has no distribution (the case on this dev box).

M2.3b security notes:
- `anvild` now requires `Authorization: Bearer <token>` on every route except `GET /v1/health` (and CORS preflights). The token lives in `<data_dir>/daemon.token`, created on first start (0600 on unix; on Windows it inherits the data dir ACL). `/v1/stream` also accepts `?token=` because browser `EventSource` cannot send headers.
- CORS allows only `http://127.0.0.1:<port>`, `http://localhost:<port>`, `tauri://localhost`, `http://tauri.localhost`, plus any `--cors-origin`. A UI dev server (e.g. Vite on 5173) must be passed with `--cors-origin http://localhost:5173`.
- CLI finds the token via `--token`, `ANVIL_TOKEN`, or `<--data-dir | ANVIL_DATA_DIR>/daemon.token` (default `.anvil-dev`, same as `anvild`). On 401 it prints a hint.
- Breaking change: any script calling `/v1/*` with curl must now send the token.
M2.3 Codex notes:
- `CodexAdapter` (`src/codex.rs`): `initialize` → `initialized` → `thread/start` → `turn/start` (cwd, `approvalPolicy: "untrusted"`, `sandboxPolicy` = `readOnly` at `read_only`, else `workspaceWrite` on the worktree with network only at `high`), then reads until `turn/completed`. `item/commandExecution/requestApproval` and `item/fileChange/requestApproval` go through `Broker::authorize`; file changes outside the worktree are declined first. `item/permissions/requestApproval` grants nothing.
- Shared JSON-RPC line peer and broker gate live in `src/rpc.rs` (used by ACP and Codex).
- Checked against the public app-server docs (method names, handshake, decisions, turn/start overrides). Not checked against a live `codex app-server`: `agentMessage.text`, `fileChange.changes[].path`, and the `"untrusted"` policy value. Run `codex app-server generate-json-schema` and compare before relying on it.
- Limits: new thread per turn (no memory; store thread id + `thread/resume` later), no `thread/fork`, `cost_usd` is 0.
M2.3 notes:
- `AcpAdapter` (kiro, antigravity): per `run_turn` it spawns the agent, does `initialize` → `session/new` → `session/prompt`, and answers `fs/read_text_file`, `fs/write_text_file` and `session/request_permission` itself. Each one goes through `SandboxPolicy::check_read/check_write` and `Broker::authorize` (so autonomy, hooks, approvals all apply). `terminal/*` is not offered (`terminal: false`). Unknown ACP tool kinds map to `shell_build`.
- `NdjsonAdapter` (claude-code) is observational only: `claude -p` cannot ask permission mid-turn, so tool calls are recorded but not gated. Use the CLI's own permission flags.
- Known limits: one agent process per turn (no memory across turns; use `session/load` or a process pool later), `native_session_id` is not stored, external CLIs run without filesystem confinement (they need their own config dirs), WSL mode does not translate worktree paths, `cost_usd` is 0 for ACP.
- `TurnInput` gained `autonomy_tier`. `GET /v1/adapters/health` runs each manifest healthcheck.
- Tests use `anvil-fake-agent` (a scripted bin in `core-adapters`), never real CLIs. Real kiro/claude have not been run against these runners; try them manually before relying on them.
M2.2 notes: `anvil_sandbox::SandboxedCommand::new(prog, SandboxPolicy).run()` wraps with seatbelt (macOS), bwrap (Linux, errors if missing; pass `Backend::None` to opt out) or job-object-only (Windows; `Backend::Wsl` for `windows_prefer_wsl` adapters). Process tree is killed on timeout and on future drop. Seatbelt/bwrap/WSL are verified only as generated argv/profile text on this Windows box; run `cargo test -p anvil-sandbox` on macOS/Linux to exercise them. `SandboxPolicy::check_write` is the path check the broker/harness must call before fs writes. Not yet wired into the broker or adapters (M2.3). WSL path translation is not done.

M2.1 notes for the next agent:
- `Broker::authorize(&ToolRequest)` = autonomy matrix → `PreToolUse` hooks (exit 2 blocks) → suspended approval (`approvals` table, `GET /v1/approvals`, `POST /v1/approvals/{id}/resolve`, AG-UI `APPROVAL_REQUESTED`/`APPROVAL_RESOLVED`). `git_push` needs approval even at `high`.
- `anvild` builds the broker with an empty `HookBus`; load per-project hooks with `HookBus::load(project_root)` when adapters start routing tool calls (M2.3).
- `POST /v1/sessions/{id}/turn` now returns 429 past 60 turns/min/session.
- `SecretStore` has only an in-memory impl; add the `keyring-rs` backend with the first BYOK adapter.
- Windows: `regex` was fetched via the corporate proxy; later builds work with `--offline`. `rustfmt`/`clippy` are not installed for the GNU toolchain here, so fmt/clippy were not run.

---
## Verified Milestone Log
- **Local engine on a real model (2026-12-12):** Ollama `qwen3:4b` fixed a typo through the harness; added the Ollama native wire (the OpenAI-compatible endpoint ignores `num_ctx`); 117 Rust tests green, `local` still unverified on non-Ollama servers.
- **Token usage + dock meter (2026-12-11):** `TurnOutput.usage`, harness captures tokens/cache hits on both wires, `turn_complete.usage`, dock meter; 19 Vitest, 5 Playwright, 116 Rust tests green.
- **M4 terminal + Tauri shell (2026-12-11):** PTY WebSocket endpoint with token/origin checks, xterm tab, Tauri v2 shell (compiled, not launched); +1 Rust test, +1 Playwright test.
- **M4 dock + fork (2026-12-11):** time-machine slider, cost meter, fork to another engine with handoff prefill; 16 Vitest + 4 Playwright, 115 Rust tests green.
- **M4 diff viewer (2026-12-11):** `GET /v1/sessions/{id}/diff`, `DiffView` with inline comment routing, diff parser tests; 13 Vitest + 3 Playwright tests, 115 Rust tests green.
- **M4 web UI slice (2026-12-11):** `apps/desktop` (Inbox, Spec waves, Thread, palette), `SESSION_CREATED` frame, absolute `--data-dir`; 8 Vitest + 3 Playwright tests green (E2E exercises the `local` engine through `anvild` against a scripted model server).
- **M3.2 `local-harness` (2026-12-11):** new crate `anvil-local-harness` (Hashline, KV-stable prompt, OpenAI + Anthropic streaming wires, repair, nudge loop, broker/sandbox-gated tools) wired into `anvild`; +28 tests (115 total, 1 ignored live test). Verified against a scripted SSE server only; a live Ollama run did not complete (see notes).
- **M3.1 `core-context` (2026-12-11):** new crate `anvil-context` (Tree-sitter extraction for 5 languages, file-level personalized PageRank, token-budgeted repo map, output trimmer); +18 tests (87 total). Anvil's own workspace map is byte-identical across runs and within the 1000-token budget.
- **M2.4 `core-spec` (2026-12-11):** new crate `anvil-spec`, `/v1/specs` scan/list/run-wave, `anvil spec list|run`, 3-task diamond E2E on `MockReplayAdapter` (wave order, separate sessions, persisted rows); +12 tests (69 total). First run on the macOS box: installed Rust via rustup; baseline was 57/57.
- **M2.3b UX Level 1 (2026-12-11):** `anvil ask/apply/rewind/tier`, `/v1/ask`, `/v1/current`, `/v1/sessions/{id}/apply`, `/v1/settings`, daemon auto-start, app-data default dir, embedded manifests, store migrations; +8 tests (57 total).
- **M2.3b preflight (2026-12-10):** 2-phase `PreflightScanner`, `GET /v1/preflight`, `anvil doctor`, native-first WSL fallback; +3 tests (49 total). Live run on the Windows box: antigravity + kiro `ready`, ~0.6 s.
- **M2.3b security (2026-12-10):** strict CORS + `daemon.token` bearer auth in `anvild`, token-aware CLI; +4 tests (46 total, includes the Rovo manifest test from the uncommitted `HttpSse` work).
- **M2.3 complete (2026-12-10):** Codex app-server runner + shared `rpc.rs` (ACP rewritten on it); +5 tests (42 total).
- **M2.3 partial (2026-12-10):** ACP stdio runner, NDJSON runner, adapter healthcheck endpoint, `SandboxedCommand::spawn`, `SandboxPolicy::check_read`; +9 tests (37 total). Codex RPC runner not done.
- **M2.2 (2026-12-10) — `core-sandbox` complete:** new crate `anvil-sandbox` (`SandboxPolicy` + `check_write`, Seatbelt profile + bwrap argv generators, WSL wrapper, Windows Job Object / unix process-group tree reaper, timeout + cancel kill). +8 tests (28 total).
- **M2.1 (2026-12-10) — `core-broker` complete:** new crate `anvil-broker` (autonomy matrix, Hook Bus with `.kiro/hooks/*.json` + `.anvil/hooks.toml`, exit-2 block, re-entrancy cap 3, fail-closed `Pre*` timeouts, sliding-window turn limiter, `SecretStore`); `approvals` table in `anvil-store`; approval endpoints + frames in `anvild`. +12 tests (20 total).
- **`ec42e28` (2026-12-09) — Milestone 1 Complete:**
  - Scaffolded 6 Rust crates (`anvil-protocol`, `anvil-store`, `anvil-worktree`, `anvil-adapters`, `anvil-daemon`, `anvil-cli`) + 6 `adapters/*.adapter.toml` + MIT License + GitHub Actions CI + `.gitattributes`.
  - Migrated clean repo out of OneDrive to `D:\VIBERCODE\anvil` and pushed to `https://github.com/tranmanhtoan/anvil`.
  - Key Windows bugs caught & fixed early:
    - Used 12-hex `Uuid::new_v4()` instead of `Uuid::now_v7()` prefix for worktree IDs to prevent same-millisecond branch name collisions.
    - Enforced `-c core.autocrlf=false` in `ShadowGit` for byte-exact cross-platform rollback.
    - Implemented `fork_from_shadow` with isolated `GIT_INDEX_FILE` + `git read-tree --reset -u <sha>` (avoids Windows `C:` SSH-URL parsing bug in `git fetch`).

---

## Machine & Environment Notes (Cross-Platform Sync)
- **Windows Dev Box (`D:\VIBERCODE\anvil`):**
  - Installed: Rust `1.100.1` (`stable-x86_64-pc-windows-gnu` + `stable-x86_64-pc-windows-msvc`), WinLibs MinGW-w64 GCC `16.2.0`, Node `v24.14.1`, `pnpm 12.26.0`, Git `2.51.0`, GitHub CLI `2.106.1`.
  - Run tests with GNU toolchain (no UAC/MSVC needed for Rust crates): `cargo +stable-x86_64-pc-windows-gnu test --workspace`.
  - On corporate network requiring proxy: set `$env:HTTP_PROXY="http://10.30.1.200:8888"` and `$env:HTTPS_PROXY="http://10.30.1.200:8888"` before `git push`/`git pull`/`cargo fetch`.
  - *Note for Milestone 4 (Tauri v2 `.exe` packaging):* Visual Studio 2022 C++ Build Tools (MSVC) will be needed on Windows for Tauri native packaging; the React 19 Web UI (`localhost`) runs immediately without MSVC.
- **macOS Dev Box (`~/dev/anvil`):**
  - Rust installed with rustup (`~/.cargo/bin`, not on the default PATH of non-login shells: `export PATH="$HOME/.cargo/bin:$PATH"`).
  - Clone: `git clone https://github.com/tranmanhtoan/anvil.git ~/dev/anvil && cd ~/dev/anvil && cargo test --workspace`.
  - Native Seatbelt (`sandbox-exec`), APFS CoW, and `oMLX`/Ollama work out of the box.
