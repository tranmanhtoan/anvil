# Anvil — Master Implementation Plan & Executable Roadmap

> **How any agent should use this file:**
> Pick the next unchecked `[ ]` task in order, read the target crate & acceptance criteria, implement cleanly with zero compiler warnings and deterministic offline tests, then mark `[x]` here and update `docs/PROGRESS.md`.

---

## Phase 1: The 10x Spine & Daily-Driver MVP (4 Milestones)

### Milestone 1: Core Daemon, SQLite Store, Worktree Shadow-Git, Adapters Registry & Mock Engine — **[COMPLETED 100%]**
- [x] **M1.1** Scaffold MIT Clean-Room Cargo workspace (`Cargo.toml`, `LICENSE`, `.gitignore`, `.gitattributes`, `.github/workflows/ci.yml`, `README.md`).
- [x] **M1.2** Create `crates/core-protocol` (`AdapterManifest`, `Project`, `Session`, `AutonomyTier`, `HandoffPacket`, `SessionEvent`, `AgUiFrame`, HTTP API DTOs).
- [x] **M1.3** Create `crates/core-store` (SQLite WAL durable store, Session DAG, EventStream log, `spec_waves`, budget tracking) + persistence tests.
- [x] **M1.4** Create `crates/core-worktree` (out-of-tree Git worktree allocation, byte-exact `ShadowGit` snapshot/restore/diff with `core.autocrlf=false`, `fork_from_shadow` using isolated `GIT_INDEX_FILE`) + unit tests.
- [x] **M1.5** Create `adapters/*.adapter.toml` (6 built-in manifests: `kiro`, `antigravity`, `codex`, `claude-code`, `local`, `mock`) and `crates/core-adapters` (`AdapterRegistry`, `EngineAdapter` trait, `MockReplayAdapter` with path-traversal guard).
- [x] **M1.6** Create `crates/daemon` (`anvild` Axum HTTP + AG-UI SSE `/v1/stream`, health/adapters/state/projects/sessions/turn/rewind/fork, budget circuit-breaker) + full HTTP E2E test.
- [x] **M1.7** Create `crates/cli` (`anvil` CLI client) and migrate clean repo to `D:\VIBERCODE\anvil` synced with GitHub Private Repo (`origin/main`).
- **Verification Gate (PASSED):** `cargo test --workspace` → **8/8 passed, 0 warnings**.

---

### Milestone 2: Host Broker, OS Sandbox, Kiro Spec DAG & 4 Live External Adapters — **[M2.1–M2.4 done; Rovo `http_sse` runner pending]**

#### M2.1 — `crates/core-broker`: Security Choke Point, Hook Bus & Approval Inbox — **[DONE]**
- [x] Add `crates/core-broker` to workspace `Cargo.toml`.
- [x] Implement **Graded Autonomy Policy Evaluator** (`read_only` | `low` | `medium` | `high`) mapping tool categories (`fs_read`, `fs_write`, `shell_safe`, `shell_build`, `git_push`, `network`) to `Allow | RequireApproval | Deny`.
- [x] Implement **Approval Inbox Store** (`approvals` table in `core-store` + REST endpoints `GET /v1/approvals` and `POST /v1/approvals/{id}/resolve` + AG-UI `ApprovalRequested`/`ApprovalResolved` frames + async oneshot suspension so running turns wait cleanly for human approval).
- [x] Implement **Universal Hook Bus** parsing `.kiro/hooks/*.json` (v1 schema) and `.anvil/hooks.toml`:
  - Triggers: `PreToolUse`, `PostToolUse`, `PostFileSave`, `PreTaskExec`, `PostTaskExec`, `AgentStop`.
  - Regex `matcher` on tool name / file path.
  - Shell `command` runner: exit `0` returns `stdout` for tail context injection; **exit `2` hard-blocks** execution with `stderr` returned to the agent; enforce `max_reentrancy_depth = 3` and timeout caps.
- [x] Implement **Turn Rate-Limiter** (e.g., max configurable turns/min per session) + **BYOK Secret Store** wrapper (`keyring-rs`, never logging plaintext keys). *(Done: `SecretStore` trait + redacted in-memory impl; OS-keychain `keyring-rs` backend deferred to first live BYOK adapter.)*
- [x] **DoD Tests:** Unit tests verifying exit-2 hook blocks a tool call, exit-0 injects stdout, re-entrancy cap triggers at depth 3, and `low` autonomy pauses a shell command until approved via HTTP API.

#### M2.2 — `crates/core-sandbox`: Cross-Platform Process Isolation — **[DONE]**
- [x] Add `crates/core-sandbox` to workspace `Cargo.toml`.
- [x] Define `SandboxPolicy` (`worktree_root`, `readonly_paths`, `deny_paths` defaulting to `~/.ssh`, `~/.aws`, `~/.gnupg`, `allow_network`, `timeout_ms`) and `SandboxedCommand` builder.
- [x] Implement OS backends behind `#[cfg(target_os = ...)]`:
  - **macOS:** `sandbox-exec` (Seatbelt SBPL generated profile confining writes to `worktree_root` and denying `~/.ssh`, `~/.aws`).
  - **Linux:** `bwrap` (Bubblewrap) bind-mounting `worktree_root` RW and system libs RO + `--unshare-net` when `allow_network = false`.
  - **Windows:** Win32 **Job Object** (`KILL_ON_JOB_CLOSE`) for guaranteed process-tree reaping + optional **WSL2 Bridge** runner (`wsl.exe -e ...`) when an adapter sets `windows_prefer_wsl = true` (e.g., `kiro-cli`) or when Linux sandbox parity is requested.
- [x] **DoD Tests:** Verify spawned child process trees are cleanly killed on cancel/timeout and `SandboxPolicy` rejects writes outside `worktree_root`.

#### M2.3 — Live 3-Tier External Subprocess Adapters (`crates/core-adapters`) — **[DONE]**
- [x] Implement **Tier 2 — ACP Stdio Runner (`src/acp.rs`)** speaking JSON-RPC 2.0 NDJSON over child `stdin`/`stdout` (handshake `initialize`, `session/new`, `session/prompt`, handling client-mediated `fs/read_text_file`, `fs/write_text_file`, `terminal/create`, `session/request_permission` routed through `core-broker`!).
  - Wire **`kiro`** (`kiro-cli acp --agent-engine=v3`, auto-WSL2 bridge on Windows when `windows_prefer_wsl = true`) and **`antigravity`** (`agy acp`).
- [x] Implement **Tier 1 — Native RPC Runner (`src/codex.rs`)** for **`codex`** (`codex app-server` JSON-RPC 2.0 threads/turns/approvals). *(Fork not wired yet.)*
- [x] Implement **Tier 3 — Structured NDJSON Runner (`src/ndjson.rs`)** for **`claude-code`** (`claude -p --output-format stream-json --input-format stream-json`, parsing assistant/tool/result NDJSON lines with strict stdout framing & stderr diagnostic capture).
- [x] Implement **Adapter Healthcheck Endpoint** (`GET /v1/adapters/health`) running each manifest's `[healthcheck]` command with timeout so UI/CLI shows which engines are installed & signed in.
- [x] **DoD Tests:** Fake stdio subprocess test scripts (no live API spend!) verifying ACP handshake + `fs/write_text_file` mediated through Hook Bus, NDJSON stream parsing with partial chunks, and process-tree cleanup on cancellation.

#### M2.3b — Localhost Security, Rovo `http_sse` & UX Level 1 (from `docs/harness-survey-and-product-blueprint.md` §7.1)
- [x] Replace `CorsLayer::permissive()` with a strict origin allowlist (loopback on the bind port + Tauri, extra via `--cors-origin`) and require a bearer token from `<data_dir>/daemon.token` (0600 on unix) on every route except `GET /v1/health`; `/v1/stream` also accepts `?token=`. CLI reads `--token` / `ANVIL_TOKEN` / `<data-dir>/daemon.token`.
- [ ] `http_sse` runner (`crates/core-adapters/src/http_sse.rs`) for Atlassian Rovo Dev (`acli rovodev serve`).
- [x] `PreflightScanner` 2-phase (`probe.rs`): phase 1 no-subprocess scan (PATH, config files, local LLM ports), phase 2 background `health::check_all`; `GET /v1/preflight`; `anvil doctor`. *(Blueprint §5.2 groups A–C. D `ContextImporter` and E stack/LSP detection not done.)*
- [x] UX Level 1 CLI: `anvil ask`, `anvil apply` (+ `POST /v1/sessions/{id}/apply`, `WorktreeManager::remove`), `anvil rewind`, `anvil tier <1|2|3|4>`; CLI auto-starts `anvild`; default data dir = per-user app-data; built-in manifests embedded (`include_str!`); `settings` table via `PRAGMA user_version` migrations.
#### M2.4 — `crates/core-spec`: Kiro `.kiro/specs/` Parser & Wave DAG Runner — **[DONE]**
- [x] Add `crates/core-spec` to workspace `Cargo.toml`.
- [x] Parse `.kiro/specs/<feature>/` (`requirements.md` EARS clauses `WHEN ... THE SYSTEM SHALL ...`, `design.md`, and `tasks.md` checkboxes + dependency annotations `depends_on: [1.1, 1.2]`) into a validated DAG (detect cycles!).
- [x] Implement **Wave Scheduler** in `anvild` (`POST /v1/specs/scan`, `GET /v1/specs`, `POST /v1/specs/{id}/run-wave`): dispatches independent tasks in parallel across isolated worktrees to any assigned engine (`local`, `kiro`, `antigravity`, `claude-code`, `codex`, `mock`), blocks dependent waves until upstream tasks complete.
- [x] Add `anvil spec list` and `anvil spec run` commands in `crates/cli`.
- [x] **DoD Tests:** Run a 3-task diamond DAG (Wave 1: 2 parallel tasks → Wave 2: 1 dependent task) using `MockReplayAdapter` and verify parallel execution + dependency ordering + clean SQLite persistence.

---

### Milestone 3: Built-In Rust Local Harness — Layer A (`crates/local-harness` + `crates/core-context`) — **[M3.1, M3.2 done]**

#### M3.1 — `crates/core-context`: Tree-sitter AST PageRank Repo Map & Output Trimmer — **[DONE]**
- [x] Add `crates/core-context` with `tree-sitter` grammars (Rust, TypeScript/JS, Python, Go).
- [x] Extract top-level definitions (functions, structs, traits, classes, exports) & cross-file identifier references → run Personalized PageRank biased toward active/changed files → render deterministic ~1,000-token structural Repo Map.
- [x] Implement RTK-style **Tool-Output Trimmer** (deduplicates repeated compiler/test stack frames and caps huge grep/diff outputs before appending to history).
- [x] **DoD Tests:** Run repo-map generator on Anvil's own workspace (`D:\VIBERCODE\anvil`) and verify deterministic byte-identical output across repeated runs within the token budget.

#### M3.2 — `crates/local-harness`: Hashline Edit, Byte-0 KV Stabilizer & Wire Clients — **[DONE; validated on Ollama qwen3:4b, see PROGRESS]**
- [x] Add `crates/local-harness` implementing `EngineAdapter` for `transport = "builtin_local"`.
- [x] Implement **Hashline Engine (`src/hashline.rs`)**:
  - `read_file` returns `<line_num>#<2-char-base32-xxhash3>| <code>`.
  - `hashline_edit` accepts `{ path, edits: [{ start_anchor, end_anchor, new_content }] }`; rejects stale anchors without corrupting disk and returns a fresh ±5-line window.
- [x] Implement **Byte-0 KV-Prefix Stabilizer (`src/prompt.rs`)**:
  - Guarantees identical byte-0 prefix (`[Static System Prompt] + [Alphabetically Sorted Tool JSON] + [Commit-Keyed AST Repo Map]`) across every turn in a Task Wave.
  - Injects volatile state (`git status`, `fileMatch` steering, errors) strictly into the tail user/tool message.
  - Auto-sets `options.num_ctx = 65536` for Ollama endpoints unless overridden.
- [x] Implement **Dual Wire Streaming Client (`src/wire.rs`)**:
  - OpenAI `/v1/chat/completions` (Ollama, LM Studio, vLLM, SGLang, OpenRouter, custom endpoints).
  - Anthropic `/v1/messages` (Ollama v0.14+, LM Studio v0.4.1+, oMLX, BYOK Anthropic API).
- [x] Implement **Prose-Stall Auto-Nudge & Tool-Call Repair (`src/loop_runner.rs`)**:
  - Preserves `<think>...</think>` reasoning blocks across tool turns (Qwen3-Coder, DeepSeek, GLM, Kimi).
  - Strips markdown fences / repairs trailing commas in malformed tool JSON.
  - Auto-nudges up to 2× when the model outputs prose intent without calling any tool or `finish_task`.
  - Routes all tool executions (`read_file`, `hashline_edit`, `run_command`, `search_files`) through `core-broker` (Hooks + Sandbox + Autonomy)!
- [x] **DoD Tests:** Local mock HTTP server test suite proving: (1) byte-0 prefix is 100% byte-identical across turns 1..5, (2) stale Hashline edit is cleanly rejected, (3) prose stall triggers auto-nudge and succeeds on retry, (4) multi-turn read → hashline_edit → finish modifies file cleanly in worktree.

---

### Milestone 4: Mission Control UI — Web + Tauri v2 Desktop (`apps/desktop`) — **[DONE (code); Tauri shell built but not launched/bundled here]**
- [x] Scaffold `apps/desktop` with `pnpm` + React 19 + TypeScript + Vite + Tailwind CSS 4 + Zustand + `@xterm/xterm` (runs immediately as a browser Web App against `anvild` on `http://127.0.0.1:7700` AND wraps cleanly in Tauri v2!).
- [x] Build AG-UI SSE client store (`useAnvilStore`) consuming `/v1/stream` (`STATE_SNAPSHOT`, live `SESSION_EVENT`, `APPROVAL_REQUESTED`).
- [x] Implement the 5 *(done: 1 Attention Inbox, 2 Spec Wave board, 3 Session thread, 4 Diff viewer with inline comment routing, Cmd/Ctrl+K palette; view 5 dock with time-machine slider, rewind, fork to another engine and cost meter. PTY terminal tab. token/KV-cache meter. Left: `/handoff` command)* **Spec & Mission Control Hybrid** views:
  1. **Attention Inbox** (priority-sorted approvals, stall alerts, budget warnings, keyboard shortcuts `Cmd/Ctrl+K`, `A` approve, `D` deny).
  2. **Spec Wave DAG View** (visualizing `.kiro/specs/` tasks, engine picker per wave, 1-click wave launch).
  3. **Focused Session Thread** (streaming tool calls, thinking blocks, `/handoff`, `/fork`, engine switcher).
  4. **Unified Diff Viewer with Inline Comment Routing** (click any diff line → attaches `{ file, line_range, shadow_sha, comment }` straight into the active session).
  5. **Bottom Dock** (Shadow-Git Time-Machine slider with 1-click rewind/fork + Escape-Hatch PTY terminal + Cost/KV-Cache meter).
- [x] Wrap with Tauri v2 (`src-tauri/`) auto-spawning/attaching to `anvild` + OS native notifications.
- [x] **DoD Tests:** *(Playwright suite covers spec waves, turn, diff comment, checkpoint rewind, approval via palette and `a`; Tauri not wrapped)*  Playwright E2E test driving the UI against `anvild` + `mock` engine across full Spec → Session → Approval → Diff Comment → Time-Machine Rewind flow.

---

## Phase 2: Team Intelligence (spec `.kiro/specs/phase2-team-intelligence/`)
Detailed task DAG with tests: [`tasks.md`](../.kiro/specs/phase2-team-intelligence/tasks.md). Architecture: ADR-10..ADR-13 in [`architecture.md`](architecture.md).
- [x] **Wave 0 Foundation:** migrations, shared protocol types, secrets list, turn/fork refactor, engine-scoped mock directives.
- [x] **Wave 1 Team Roster + Quota-Aware Failover:** roster roles, health state machine, failover chain, `anvil team`.
- [x] **Wave 2 Knowledge Audit + Provenance:** chunking, secret and AI-authored filters, ledger, audit report, `anvil knowledge`.
- [x] **Wave 3 Device Tiering:** device probe, model fallback chain, `GET /v1/device`, `anvil device`.
- [x] **Wave 4 Remote Fleet + phone access:** TLS/bind policy, scoped tokens, static UI, fleet proxy, mobile layout.
- [x] **Wave 5 Brain Pack:** signed `.anvilpack` export/import/apply, skills, `anvil pack`.
- [x] **Wave 6 Capability Router:** `POST /v1/route/suggest`, `engine_id: auto`, `anvil team route`.
- [x] **Wave 7 Docs and release gate:** docs (7.1) and full verification gate (7.2) done (488 Rust, 46 Vitest, 11 Playwright; AC mapping in PROGRESS.md).

## Phase 2b: Verification & Local-Frontier Synergy (Post-MVP)
- [ ] **Verification-Driven Cascade Router + `ask_oracle` MCP tool:** Local drafts first → deterministic lint/typecheck/test gate → auto-escalate to Frontier (with compressed AST diff + failing trace) only on 2× gate failure.
- [ ] **Live LSP `PostEdit` Diagnostics & Shared SCIP Call Graph** in `core-context` + interactive Codemaps.
- [ ] **Wave-Pinned Lazy `POWER.md` Capability Bundles** & **`AMP_TOOLBOX` Executable Script Bridge** (`.anvil/toolbox/*.{sh,py,ts}`).
- [ ] **Delimiter-Scoped GBNF / `guided_json`** + optional 7B Fast-Apply merge model in `local-harness`.
- [ ] **OTLP Local Dashboard** (KV-cache hit %, token burn, pass-rate by engine).

## Phase 3: Safe High-Concurrency & Autonomous Verification
- [ ] **Spec-Derived Property-Based Testing (PBT)** (adversarial model translates EARS invariants into `proptest`/`fast-check`/`hypothesis` with shrinking).
- [ ] **Empirical Runtime Instrumentation Debug Mode** (hypotheses → tagged `// @anvil-probe:<id>` logs → repro trace → minimal fix → AST probe cleanup gate).
- [ ] **Playwright MCP Anti-Potemkin Browser QA Gate** (accessibility-tree UI verification + console/network checks).
- [ ] **AST-Symbol Conflict Radar & Autonomous "Refinery" Merge Queue** + **Witness Stall Watchdog** (diff-hash cycle detection).
- [ ] **Tier-1/2 Sandboxes** (`apple/container`, Sysbox, E2B / Fly Sprites / Daytona / Modal) + **Host Egress Secrets-Injection Proxy**.

## Phase 4: Autonomous Software Factory & Ecosystem
- [ ] **Local Best-of-N Speculative Racing** (fork 2–4 cheap local attempts on CoW snapshots, auto-grade with Blueprint gates, surface cleanest passing diff).
- [ ] **Private Per-Repo Harbor Eval Flywheel** (auto-curate flake-filtered evals from merged PRs to empirically calibrate the Cascade Router).
- [ ] **Encrypted QR Mobile Companion** (approve inbox items & review diffs over Tailscale / encrypted relay) + **Linear / GitHub / Sentry / Telegram Fleet Triggers**.
- [ ] **OpenAI Responses / UHP Compatible HTTP Endpoint** on `anvild` + **Community Adapter Marketplace**.
