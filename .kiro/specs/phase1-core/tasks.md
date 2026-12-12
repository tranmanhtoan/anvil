# Phase 1 Core — Wave Task DAG

> Dependency-ordered tasks synchronized with `docs/PLAN.md`.

## Wave 1 — Foundation Spine (Milestone 1) [DONE]
- [x] `1.1` Scaffold MIT Cargo workspace, `.gitattributes`, CI, and `adapters/*.adapter.toml`
- [x] `1.2` Implement `anvil-protocol` and `anvil-store` (SQLite WAL + Session DAG)
- [x] `1.3` Implement `anvil-worktree` (Worktree allocation + byte-exact Shadow-Git Time-Machine + Fork)
- [x] `1.4` Implement `anvil-adapters` (`AdapterRegistry` + `MockReplayAdapter`)
- [x] `1.5` Implement `anvil-daemon` (`anvild` AG-UI SSE + REST API) and `anvil-cli` (`anvil`)

## Wave 2 — Security Broker & Sandbox (Milestone 2A) [depends_on: 1.5]
- [x] `2.1` Implement `crates/core-broker` (Graded Autonomy Gate, Approval Inbox API, Universal Hook Bus exit-2, Rate Limiter, `keyring-rs`)
- [x] `2.2` Implement `crates/core-sandbox` (macOS Seatbelt, Linux `bwrap`+Landlock, Windows Job Objects + WSL2 Bridge)

## Wave 3 — Live Adapters, Specs & Local Harness (Milestones 2B & 3 — Parallelizable) [depends_on: 2.1, 2.2]
- [x] `3.1` Implement live ACP Stdio (`kiro`, `antigravity`), Native RPC (`codex`), and NDJSON (`claude-code`) runners in `crates/core-adapters`
- [x] `3.2` Implement `crates/core-spec` (`.kiro/specs/` EARS parser + Wave DAG scheduler)
- [x] `3.3` Implement `crates/core-context` (Tree-sitter AST PageRank Repo Map + RTK tool-output trimmer)
- [x] `3.4` Implement `crates/local-harness` (Hashline edit, Byte-0 KV-Prefix Stabilizer, Ollama/LM Studio/vLLM/oMLX dual wire client, Prose-Stall Auto-Nudge)

## Wave 4 — Spec & Mission Control UI (Milestone 4) [depends_on: 3.1, 3.2, 3.4]
- [ ] `4.1` (in progress: Inbox, Spec DAG, Thread, Diff Viewer, palette, Playwright done; Time-Machine slider, PTY, cost meter left) Build React 19 + Tailwind 4 + Zustand Web UI (`apps/desktop`) connected to `anvild` AG-UI SSE (Inbox, Spec DAG, Thread, Inline Diff Viewer, Time-Machine Slider, Escape-Hatch PTY)
- [ ] `4.2` Wrap Web UI in Tauri v2 (`src-tauri/`) with auto-daemon lifecycle, OS notifications, and Playwright E2E suite against `mock` engine
