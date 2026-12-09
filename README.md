# Anvil

**Open-source, local-first multi-agent coding workspace & orchestrator (MIT, Zero-Telemetry).**

Anvil decouples a lightweight **Pure Rust Core Daemon (`anvild`)** from thin UI shells (CLI/TUI, Web, Tauri v2 Desktop) to unify **Local LLMs (Ollama / LM Studio / vLLM / oMLX)**, **AWS Kiro (ACP v3)**, **Google Antigravity (`agy acp`)**, **OpenAI Codex (`app-server`)**, and **Anthropic Claude Code** under one deterministic control plane.

## Core Design Principles
- **MIT License & Zero-Telemetry:** No phone-home analytics; OTLP spans stay local or go only to a user-configured endpoint.
- **Universal 3-Tier Adapter Contract (`adapter.toml`):** `Native RPC > ACP > NDJSON` with community-extensible out-of-process JSON-RPC adapters.
- **Zero Git Pollution:** Out-of-tree SQLite durable EventStream, pre-warmed Git Worktree pool, and bidirectional Shadow-Git Time-Machine snapshots.
- **Kiro Spec-Driven Everywhere:** Native `.kiro/specs/` and `AGENTS.md` compatibility across every engine.

## Workspace Layout (Milestone 1)
- `crates/core-protocol` — Canonical events, sessions, AG-UI deltas, handoff packets, and `adapter.toml` schema.
- `crates/core-store` — SQLite WAL durable workflow store, EventStream log, Session DAG, and budget ledger.
- `crates/core-worktree` — Pre-warmed Git worktree pool, local port allocator, and Shadow-Git Time-Machine.
- `crates/core-adapters` — Declarative `adapter.toml` registry + `MockReplayAdapter` (deterministic zero-cost testing).
- `crates/daemon` — `anvild` HTTP/SSE AG-UI server & session orchestrator.
- `crates/cli` — `anvil` CLI client talking to `anvild`.
- `adapters/` — Built-in declarative adapter manifests (`kiro`, `antigravity`, `codex`, `claude-code`, `local`, `mock`).

## Quick Start
```bash
cargo test --workspace
cargo run -p anvil-daemon -- --port 7700
cargo run -p anvil-cli -- health
```
