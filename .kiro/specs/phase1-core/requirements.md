# Phase 1 Core — EARS Requirements Specification

## 1. Zero-Pollution Worktree & Time-Machine
- **REQ-1.1:** WHEN a user starts a new agent session on a Git project, THE SYSTEM SHALL allocate an isolated Git worktree and paired Shadow-Git store strictly outside the user's repository.
- **REQ-1.2:** WHEN an agent executes a turn, THE SYSTEM SHALL capture immutable pre-turn and post-turn Shadow-Git snapshots with `core.autocrlf=false` so file states are preserved byte-for-byte across Windows, macOS, and Linux.
- **REQ-1.3:** WHEN a user rewinds a session to any historical `shadow_sha`, THE SYSTEM SHALL restore the worktree to that exact checkpoint and record a non-destructive restore commit so roll-forward remains possible.
- **REQ-1.4:** WHEN a user forks a session onto a different engine, THE SYSTEM SHALL clone the exact Shadow-Git checkpoint into a sibling worktree without mutating the source session and attach a structured `HandoffPacket` containing `goal`, `files`, `diff_summary`, `invariants`, and `dead_ends`.

## 2. Host Broker, Hooks, Autonomy & Compliance
- **REQ-2.1:** WHEN an adapter requests a file write, shell command, or network action exceeding the session's `AutonomyTier`, THE SYSTEM SHALL suspend tool execution and emit an `ApprovalRequested` event to the Attention Inbox until resolved.
- **REQ-2.2:** WHEN a `PreToolUse` hook exits with code `2`, THE SYSTEM SHALL hard-block the tool call and return the hook's stderr message to the agent.
- **REQ-2.3:** WHEN a session reaches its configured `budget_limit_usd` or per-minute turn rate cap, THE SYSTEM SHALL refuse further model turns and mark the session `needs_attention`.
- **REQ-2.4:** THE SYSTEM SHALL NEVER extract, proxy, or rotate consumer-plan OAuth tokens; external CLIs MUST run unmodified through official front-door transports (`Native RPC`, `ACP`, `NDJSON`), and telemetry MUST remain disabled by default.

## 3. Built-In Local LLM Frontier-Parity Harness (Layer A)
- **REQ-3.1:** WHEN the Local Harness reads a file, THE SYSTEM SHALL annotate each line with a content-hashed anchor (`<line>#<2-char-hash>| <code>`).
- **REQ-3.2:** WHEN a `hashline_edit` anchor does not match the current file content on disk, THE SYSTEM SHALL reject the edit without modifying the file and return a refreshed ±5-line context window.
- **REQ-3.3:** WHILE executing multiple turns within a single Task Wave, THE SYSTEM SHALL keep byte 0 through the end of `[System Prompt + Sorted Tool Schemas + AST Repo Map]` byte-identical to preserve KV-cache hits, pushing volatile state to the tail turn message.
- **REQ-3.4:** WHEN a local model outputs prose intent without a tool call or finish signal, THE SYSTEM SHALL automatically nudge the model up to 2 times before escalating.

## 4. Kiro Spec-Driven Multi-Engine Waves & Mission Control UI
- **REQ-4.1:** WHEN a project contains `.kiro/specs/<feature>/tasks.md`, THE SYSTEM SHALL parse task dependencies into an acyclic Wave DAG and execute independent tasks in parallel across isolated worktrees on any configured engine.
- **REQ-4.2:** WHEN a client connects to `GET /v1/stream`, THE SYSTEM SHALL transmit an initial `STATE_SNAPSHOT` followed by real-time AG-UI events for session turns, approvals, and status transitions.
