# AGENTS.md — Universal Agent Operating Manual for Anvil

> **Read this file first.** This repository (`anvil`) is designed so **any coding agent** (Claude Code, Codex, Antigravity, Kiro, Cursor, OpenCode, or a Local LLM) on **any machine** (Windows, macOS, Linux) can immediately understand the architecture, current progress, strict guardrails, and exact next tasks.

---

## 1. Project Identity & Mission
**Anvil** is an **MIT-licensed, zero-telemetry, local-first multi-agent coding workspace & orchestrator** built around a decoupled **Pure Rust Core Daemon (`anvild`)** and thin clients (**CLI `anvil`**, **Web UI**, **Tauri v2 Desktop**).

Anvil unifies heterogeneous coding agents behind one deterministic control plane:
- **Built-in Rust Local Harness** (Ollama v0.14+, LM Studio v0.4.1+, vLLM, SGLang, oMLX) with frontier-parity edit & KV-cache mechanics
- **AWS Kiro** (`kiro-cli acp --agent-engine=v3`) — plus generalizing Kiro's `.kiro/specs/` EARS Spec-Driven workflow to *every* engine
- **Google Antigravity** (`agy acp`)
- **OpenAI Codex** (`codex app-server` native RPC)
- **Anthropic Claude Code** (`claude -p stream-json` / ACP)
- **Mock Replay Engine** (`mock`) for deterministic zero-cost CI & E2E testing

---

## 2. Where to Look Next (Always Read Before Coding)
1. **`docs/PROGRESS.md`** — Current completion status, verified test baseline, and the **exact next unchecked task** to pick up.
2. **`docs/PLAN.md`** — Full phased implementation roadmap (Phase 1 M1–M4 + Phases 2–4) with crate targets, APIs, and Definition of Done (DoD).
3. **`docs/architecture.md`** — Locked ADRs (ADR-01..ADR-09), 4-plane system architecture, wire protocols, SQLite schema, Local Harness Layer A/B/C spec, and OS sandbox matrix.
4. **`docs/adapter-spec.md`** — Declarative `*.adapter.toml` plugin contract.
5. **`.kiro/specs/phase1-core/`** — Dogfooded Kiro-format `requirements.md` (EARS), `design.md`, and `tasks.md` for Phase 1.

---

## 3. Non-Negotiable Guardrails (MUST NEVER VIOLATE)

### Legal, Clean-Room & Vendor ToS
1. **Strict Clean-Room (MIT License):** NEVER copy, port, or derive source code, internal schemas, prompts, or UI assets from closed-source or source-available tools (such as ShanFlow / PolyForm Strict, Cursor, LightCode, etc.). Interoperate strictly via public open protocols (**ACP, MCP, AG-UI, OTLP**) and open file conventions (`.kiro/specs/`, OpenSpec, `AGENTS.md`).
2. **Hard Ban on Consumer OAuth Proxying / Account Rotation:** NEVER scrape, extract, proxy, or rotate consumer-plan OAuth credentials (Claude Pro/Max, Google Antigravity personal plans, etc.). External CLIs MUST run unmodified via their official front-door interfaces (`agy acp`, `kiro-cli acp`, `codex app-server`, `claude`). Built-in `local-harness` MUST only call local runtimes or official metered BYOK API keys stored in the OS keychain (`keyring-rs`).
3. **Absolute Zero-Telemetry:** NEVER add phone-home analytics, crash-report uploaders, or default external telemetry endpoints. OpenTelemetry (OTLP) exports ONLY locally or to an endpoint explicitly configured by the user.

### Architectural Invariants
4. **Never Scrape PTYs for Control:** Orchestration uses the 3-Tier Transport Hierarchy (`Native RPC > ACP stdio > Structured NDJSON`). Raw PTY is strictly an optional user-facing "Escape-Hatch Terminal" pane.
5. **Zero Git Pollution:** Never mutate the user's `.git` history or working tree silently. Every agent session runs in an isolated out-of-tree Git worktree (`<data_dir>/worktrees/<id>`), backed by an out-of-tree **Shadow-Git** store (`<data_dir>/shadows/<id>.git`) with `core.autocrlf=false` for byte-exact cross-platform rollback.
6. **KV-Cache Prefix Stability:** In `local-harness` and prompt builders, byte-0 static prefixes (`system prompt → alphabetically sorted tool schemas → base AST repo map`) MUST remain immutable within a Task Wave. Push all volatile state (`git status`, timestamps, `fileMatch` steering rules, error logs) to the **tail turn message**.
7. **Deterministic Testing First:** Every new feature in `crates/*` MUST include unit/integration tests that run offline with **\$0 API spend** (using `MockReplayAdapter` or mock HTTP/stdio fixtures). Never leave compiler warnings.

---

## 4. Repository Map
```text
anvil/
├── AGENTS.md                       # You are here (universal agent guide)
├── CLAUDE.md                       # Pointer to AGENTS.md for Claude Code
├── Cargo.toml                      # Rust workspace (edition 2024, MSRV 1.85)
├── LICENSE                         # MIT License
├── .gitattributes                  # Enforces LF across Windows/macOS/Linux
├── .kiro/specs/phase1-core/        # Dogfooded EARS requirements, design, tasks
├── .kiro/specs/phase2-team-intelligence/  # Phase 2 EARS requirements, design, tasks
├── adapters/                       # Built-in *.adapter.toml manifests
│   ├── antigravity.adapter.toml
│   ├── claude-code.adapter.toml
│   ├── codex.adapter.toml
│   ├── kiro.adapter.toml
│   ├── local.adapter.toml
│   └── mock.adapter.toml
├── docs/
│   ├── architecture.md             # Full ADRs & 4-plane technical design
│   ├── PLAN.md                     # Detailed executable milestone plan
│   ├── PROGRESS.md                 # Live checkpoint & handoff log
│   └── adapter-spec.md             # adapter.toml v1 specification
└── crates/
    ├── core-protocol/              # Canonical Event, Session, Spec, ACP/AG-UI types
    ├── core-store/                 # SQLite WAL durable store & Session DAG
    ├── core-worktree/              # Out-of-tree Git worktrees & Shadow-Git Time-Machine
    ├── core-adapters/              # adapter.toml loader, transport traits, MockReplayAdapter
    ├── daemon/                     # `anvild` Axum HTTP + AG-UI SSE server
    ├── core-broker/ core-sandbox/  # Hook Bus / autonomy gate, OS sandbox
    ├── core-context/               # Tree-sitter PageRank repo map, tool-output trimmer
    ├── local-harness/              # built-in local-LLM agent (Hashline, KV-stable prompt, wires)
    ├── core-spec/                  # .kiro/specs/ parser, wave DAG, pack/ (.anvilpack sign/verify/install/apply)
    └── cli/                        # `anvil` thin CLI client (+ team, knowledge, device, fleet, token, pack)
    # Phase 2 modules: core-adapters/{router,task_type,classify,mock_ext}.rs, core-broker/team.rs,
    # core-context/{audit,chunk,provenance,index,ledger}.rs, core-protocol/secrets.rs,
    # core-store/{team,knowledge,tokens,fleet,packs}.rs + migrations_p2.rs, local-harness/device/,
    # daemon/{team,failover,installed,knowledge,device,auth,tokens,ui,fleet,fleet_proxy,logs,packs*,route}.rs
apps/desktop/                       # React 19 + Vite web UI (pnpm dev / pnpm test / pnpm e2e)
    # Planned in M2-M4:
    # ├── core-broker/              # Hook Bus (exit-2), Autonomy, MCP Gateway, Keyring
    # ├── core-sandbox/             # OS Sandbox (Seatbelt, bwrap+Landlock, WSL2/JobObject)
    # └── ../apps/desktop/          # Tauri v2 + React 19 + Tailwind 4 + Zustand UI
```

---

## 5. Build, Test & Cross-Platform Dev Commands

### macOS & Linux
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Windows
- If **Visual Studio C++ Build Tools (MSVC)** are installed:
  ```powershell
  cargo test --workspace
  ```
- If using the **user-space GNU toolchain** (Rust `stable-x86_64-pc-windows-gnu` + WinLibs MinGW-w64 GCC, no UAC required):
  ```powershell
  cargo +stable-x86_64-pc-windows-gnu test --workspace
  ```
- *(Add `--offline` when testing without network after `cargo fetch`.)*

### Running `anvild` & `anvil` Locally
```bash
cargo run -p anvil-daemon -- --bind 127.0.0.1:7700 --data-dir .anvil-dev --adapters-dir adapters
cargo run -p anvil-cli -- --data-dir .anvil-dev health
cargo run -p anvil-cli -- --data-dir .anvil-dev adapters
# Without --data-dir both default to the per-user app-data dir (%LOCALAPPDATA%\anvil, ...),
# and `anvil` auto-starts a sibling `anvild` if none answers. The CLI reads the bearer token
# from <data-dir>/daemon.token, so both must point at the same data dir.
```

---

## 6. Agent Working Protocol (How to Contribute a Task Cleanly)
1. **Before coding:** Read `docs/PROGRESS.md` and `docs/PLAN.md` to pick the highest-priority unchecked `[ ]` task.
2. **Keep changes modular:** Match existing workspace crate boundaries; avoid giant monolith files (target cohesive modules <400 lines).
3. **Verify before committing:** Run `cargo test --workspace` (zero failures, zero compiler warnings).
4. **Update handoff state:** When finishing any milestone or sub-task, update:
   - Checkboxes in `docs/PLAN.md` and `.kiro/specs/phase1-core/tasks.md`
   - Current progress, test count, and "Next Task" in `docs/PROGRESS.md`
5. **Commit cleanly:** Use Conventional Commits (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`) and push to `origin/main` so work syncs seamlessly between Windows and macOS.
6. **Mark agent-authored commits:** End every commit message you write with the trailer `Assisted-by: <agent name> <agent@anvil.invalid>` (e.g. `Assisted-by: Kiro <agent@anvil.invalid>`). The knowledge index labels those lines AI-authored and keeps them out of retrieval by default.
