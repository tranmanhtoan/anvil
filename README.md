# Anvil

**Open-source, local-first multi-agent coding workspace & orchestrator (MIT License, Zero-Telemetry).**

Anvil decouples a lightweight **Pure Rust Core Daemon (`anvild`)** from thin clients (**CLI `anvil`**, **Web UI**, **Tauri v2 Desktop**) to unify **Built-in Local LLMs (Ollama / LM Studio / vLLM / oMLX)**, **AWS Kiro (ACP v3)**, **Google Antigravity (`agy acp`)**, **OpenAI Codex (`app-server`)**, **Anthropic Claude Code**, and **Atlassian Rovo Dev (Jira, `acli rovodev serve`)** under one deterministic control plane.

## Documentation & Agent Onboarding
> **Using an AI coding agent on this repo?** Point it to [`AGENTS.md`](./AGENTS.md) (or [`CLAUDE.md`](./CLAUDE.md)).

- **[`AGENTS.md`](./AGENTS.md)** — Universal agent operating manual, guardrails, and build/test commands.
- **[`docs/PROGRESS.md`](./docs/PROGRESS.md)** — Live completion status, verified tests, and the exact next task to pick up.
- **[`docs/PLAN.md`](./docs/PLAN.md)** — Detailed phased roadmap (Phase 1 M1–M4 through Phase 4 100x Software Factory).
- **[`docs/architecture.md`](./docs/architecture.md)** — Locked ADRs, 4-plane system architecture, Local Harness & OS Sandbox specs.
- **[`docs/adapter-spec.md`](./docs/adapter-spec.md)** — Declarative `*.adapter.toml` v1 plugin contract.
- **[`docs/harness-survey-and-product-blueprint.md`](./docs/harness-survey-and-product-blueprint.md)** — 31-harness competitive survey, lightweight & zero-config design, and 4-tier progressive UX blueprint.
- **[`.kiro/specs/phase1-core/`](./.kiro/specs/phase1-core/)** — Dogfooded Kiro EARS requirements, correctness properties, and Wave Task DAG.

## Core Design Principles
- **MIT License & Zero-Telemetry:** No phone-home analytics; OTLP spans stay local or go only to a user-configured endpoint.
- **Front-Door Auth Only:** Runs official CLIs unmodified (`agy acp`, `kiro-cli acp`, `codex app-server`, `claude`) and BYOK/local models — strictly bans OAuth scraping or account rotation.
- **Universal 3-Tier Adapter Contract (`adapter.toml`):** `Native RPC > ACP > NDJSON` with community-extensible out-of-process plugins.
- **Zero Git Pollution:** Out-of-tree SQLite WAL durable EventStream, isolated Git Worktrees, and byte-exact Shadow-Git Time-Machine snapshots.
- **Kiro Spec-Driven Everywhere + Local Frontier Parity:** Native `.kiro/specs/` Wave DAG across all engines + Rust Local Harness (Hashline edits, Byte-0 KV-Prefix Stabilizer, Tree-sitter AST Map).

## Quick Start (macOS / Linux / Windows)
```bash
# macOS / Linux / Windows (MSVC)
cargo test --workspace

# Windows (user-space GNU toolchain, no MSVC required)
cargo +stable-x86_64-pc-windows-gnu test --workspace

# Run daemon & CLI
cargo run -p anvil-daemon -- --bind 127.0.0.1:7700
cargo run -p anvil-cli -- health
cargo run -p anvil-cli -- adapters
```
