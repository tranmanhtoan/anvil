# Anvil — Clean-Room Technical Architecture & ADRs

> **Status:** Locked Baseline (Phase 1 Active)
> **License:** MIT | **Telemetry:** Zero-Telemetry (local/user-configured OTLP only)

---

## 1. Architectural Decision Records (ADRs)

| ID | Decision Area | Locked Decision | Rationale |
| :--- | :--- | :--- | :--- |
| **ADR-01** | Product Positioning & License | **MIT Open Source Developer Platform** + **Zero-Telemetry** | Maximizes global developer & enterprise trust; completely open for community adapters and forks. |
| **ADR-02** | Core Tech Stack | **Pure Rust Core Daemon (`anvild`)** + **Tauri v2 (React 19 + TS)** | Single lightweight binary (~10× lower RAM than Electron when running 10+ agents + local LLMs). Decouples daemon from UI so Desktop, CLI/TUI, Web, and Remote/Tailscale clients share one runtime. |
| **ADR-03** | Plugin / Engine Extensibility | **Declarative `*.adapter.toml` + Out-of-Process JSON-RPC** (`Native RPC > ACP > NDJSON`) | Keeps Rust core fast and lean while letting contributors write adapters in TS/Python/Go/Rust without recompiling Rust. |
| **ADR-04** | Cross-Platform OS & Sandbox Matrix | **Explicit OS Capability Matrix from Day 1** | macOS (`sandbox-exec`/Seatbelt + APFS CoW), Linux (`bwrap`+Landlock+seccomp + OverlayFS), Windows (**WSL2 Tier-1** for autonomous isolation & `kiro-cli` + **Native Job Objects/Restricted Tokens** fallback). |
| **ADR-05** | Phase 1 Engine Roster | **5 First-Class Engines + Mock Replay** | Covers all 3 transport tiers: Built-in `local`, `kiro` (ACP v3), `antigravity` (ACP), `codex` (`app-server` RPC), `claude-code` (NDJSON/ACP), plus `mock` for \$0 deterministic testing. |
| **ADR-06** | UX Center of Gravity | **Spec & Mission Control Hybrid** | Sidebar: Projects + `.kiro/specs/` Waves + Attention Inbox; Main Stage: Spec Wave DAG ↔ Thread + Inline Diff Review; Bottom Dock: Shadow-Git Time-Machine Slider + Escape-Hatch PTY + Cost/Budget Meter. |
| **ADR-07** | Built-in Local Harness Staging | **Phase 1 = Layer A**, Phase 2 = Layer B+C | Phase 1 fixes ~80% of local coding failures (Hashline edits, Byte-0 KV-Prefix Stabilizer, Auto-Nudge/Repair, Tree-sitter AST Map); Phase 2 adds GBNF, live LSP, Verification Cascade Router, and Local Best-of-N Racing. |
| **ADR-08** | Storage & Repo Footprint | **Dual-Compatibility & Zero Git Pollution** | Reads/writes `.kiro/specs/` & `AGENTS.md` natively (opt-in commit); all runtime state (SQLite WAL, Session DAG, Worktrees, Shadow-Git) lives strictly out-of-tree in OS App Data. |
| **ADR-09** | Vendor Auth & ToS Compliance | **Front-Door Only (No OAuth Scraping/Rotation)** | External CLIs run unmodified via official interfaces (`agy acp`, `kiro-cli acp`, `codex app-server`, `claude`); `local-harness` uses local endpoints or BYOK metered API keys (`keyring-rs`). |

---

## 2. Four-Plane System Architecture

```text
+-----------------------------------------------------------------------------+
|  PLANE 1: NORTHBOUND CLIENTS (Thin Shells — Zero Agent Logic in UI)         |
|  Desktop (Tauri v2 + React 19) | CLI/TUI (`anvil`) | Web / Mobile (Tailscale)|
|  Transport: AG-UI (HTTP SSE/WS + JSON Patch) & Local Unix Socket/Named Pipe |
+--------------------------------------+--------------------------------------+
                                       |
+--------------------------------------v--------------------------------------+
|  PLANE 2: CORE DAEMON (`anvild` — Single Local Rust Binary)                 |
|  * SQLite WAL Durable Workflow Engine & Typed EventStream (`anvil-store`)   |
|  * Canonical Session DAG (`/handoff`, `/fork`, Boomerang)                   |
|  * Worktree Reserve Pool & Byte-Exact Shadow-Git Time-Machine (`worktree`)  |
|  * Kiro `.kiro/specs/` Parser & Wave DAG Scheduler (`core-spec`)            |
|  * Budget Circuit-Breaker, Attention Inbox & Local OTLP Ledger              |
+--------------------------------------+--------------------------------------+
                                       |
+--------------------------------------v--------------------------------------+
|  PLANE 3: HOST BROKER & INTELLIGENCE PLANE (Single Security Choke Point)    |
|  * Universal Hook Bus (`PreToolUse` exit-2 hard block, `PostEdit`, `Stop`)  |
|  * Graded Autonomy Gate (`read_only` | `low` | `medium` | `high`)           |
|  * MCP Gateway ("Toolshed") + Workspace MCP Server + Toolbox Script Bridge  |
|  * Context Compiler (Tree-sitter PageRank AST + Live LSP + SCIP + Trimmer)  |
|  * Tiered Sandbox (Tier 0 OS/WSL2 | Tier 1 MicroVM | Tier 2 Cloud Burst)    |
+-------------------+--------------------------------------+------------------+
                    |                                      |
+-------------------v-------------------+  +---------------v------------------+
|  PLANE 4A: 3-TIER EXTERNAL ADAPTERS   |  |  PLANE 4B: BUILT-IN LOCAL HARNESS|
|  (`adapters/*.adapter.toml`)          |  |  (`crates/local-harness`)        |
|  T1 Native RPC: `codex app-server`    |  |  * OpenAI & Anthropic `/v1/msg`  |
|  T2 Native ACP: `kiro-cli acp` (v3),  |  |    (Ollama/LM Studio/vLLM/oMLX)  |
|     `agy acp`, `gemini --acp`, etc.   |  |  * Hashline Edit (`42#VK| code`) |
|  T3 NDJSON: `claude -p stream-json`   |  |  * Byte-0 KV-Prefix Stabilizer   |
|  Test: `mock` (Deterministic Replay)  |  |  * Prose-Stall Auto-Nudge/Repair |
|  (Escape-Hatch PTY pane optional)     |  |  * Cascade Router + `ask_oracle` |
+---------------------------------------+  +----------------------------------+
```

---

## 3. Core Subsystem Specifications

### 3.1. Out-of-Tree Storage & Shadow-Git Time-Machine
All mutable runtime state lives outside user repositories (`%LOCALAPPDATA%\anvil` on Windows, `~/Library/Application Support/anvil` on macOS, `~/.local/share/anvil` on Linux, or `--data-dir` in dev):
- `anvil.db` — SQLite WAL database (`projects`, `sessions`, `events`, `spec_waves`, `approvals`, `budget_ledger`).
- `worktrees/<wt-id>/` — Isolated Git worktrees on `anvil/<wt-id>` branches (using random 12-hex UUIDv4 suffixes to avoid timestamp collisions).
- `shadows/<wt-id>.git/` — Bare out-of-tree Shadow-Git repositories with custom `info/exclude` (ignoring `.git/`, `node_modules/`, `target/`, `dist/`, `.venv/`) and `-c core.autocrlf=false` for byte-exact cross-platform snapshots.
- **Turn-Boundary Snapshots:** `anvild` captures `pre-turn` and `post-turn` Shadow-Git SHAs automatically so diff attribution works even when an external CLI mutates disk outside ACP `fs/*` callbacks.
- **Cross-Engine Fork (`/fork` & `/handoff`):** Forks any historical `shadow_sha` into a brand-new sibling worktree via isolated `GIT_INDEX_FILE` + `git read-tree --reset -u <sha>` (zero mutation to source shadow repo, zero Windows `C:` URL issues) and attaches a structured `HandoffPacket` (`goal`, `files[]`, `diff_summary`, `invariants[]`, `dead_ends[]`).

### 3.2. Host Broker: Hooks, Autonomy & Budget Circuit-Breaker
Every tool invocation routed through `core-broker` passes through 4 deterministic gates:
1. **Autonomy Gate:** Enforces session tier (`read_only` < `low` file edits < `medium` build/test/commit < `high` push/network). Disallowed actions create an `ApprovalRequest` pushed to the Attention Inbox via AG-UI.
2. **Pre-Hook Bus (`PreToolUse`, `PreTaskExec`, `PromptSubmit`):** Evaluates `.kiro/hooks/*.json` and `.anvil/hooks.toml` regex matchers. Exit `0` appends `stdout` to tail context; **Exit `2` hard-blocks** execution with actionable stderr feedback to the agent. Re-entrancy capped at depth 3.
3. **Budget Circuit-Breaker:** Checks `spent_usd < budget_limit_usd` and per-minute turn rate caps before every model turn to prevent runaway loops or anti-abuse triggers.
4. **Post-Hook & Telemetry:** Records local OTLP spans (tokens, KV cache hit %, latency, cost) and triggers post-turn Shadow-Git snapshotting.

### 3.3. Built-In Rust Local Harness (`crates/local-harness`)
Solves the 4 root causes of local LLM coding failure:
- **Layer A (Phase 1 / M3):**
  1. **Wire Compatibility:** Native HTTP streaming client speaking both OpenAI `/v1/chat/completions` and Anthropic `/v1/messages` (Ollama v0.14+, LM Studio v0.4.1+, vLLM, SGLang, oMLX).
  2. **Hashline Addressing:** `read_file` annotates every line with `<line>#<2-char-xxhash3>| <code>`. `hashline_edit` validates hashes before writing; stale hashes fail cleanly with a fresh ±5-line window instead of corrupting files.
  3. **Byte-0 KV-Prefix Stabilizer:** Pins static system prompt + alphabetically sorted tool schemas + commit-keyed AST repo map at byte 0 for the full Task Wave; forces `num_ctx >= 65536` on Ollama; pushes `git status`, time, errors, and `fileMatch` steering rules to the tail turn message.
  4. **Prose-Stall Auto-Nudge & JSON Repair:** Detects intent-only prose without `tool_calls` and auto-nudges (max 2 retries); repairs fenced/trailing-comma JSON; preserves interleaved `<think>...</think>` blocks for Qwen3-Coder / DeepSeek / GLM / Kimi.
  5. **Tree-sitter AST PageRank Repo Map (`core-context`):** Extracts multi-language symbol graphs compressed to ~1,000 tokens.
- **Layer B & C (Phase 2–4):** Delimiter-scoped GBNF/`guided_json`, live LSP `PostEdit` diagnostics, Verification-Driven Cascade Router (Local drafts → test gate → Frontier escalate on 2× failure + `ask_oracle`), optional 7B Fast-Apply merge, and Local Best-of-N Speculative Racing.

### 3.4. OS Sandbox Matrix (`crates/core-sandbox`)
| OS | Tier-0 Default (<50ms) | Tier-1 Autonomous / Untrusted | Tier-2 Cloud Burst |
| :--- | :--- | :--- | :--- |
| **macOS** | Seatbelt (`sandbox-exec` SBPL profile) | `apple/container` microVM | E2B / Fly Sprites / Daytona / Modal |
| **Linux** | `bwrap` + Landlock + seccomp-bpf + egress proxy | Sysbox / rootless Docker | E2B / Fly Sprites / Daytona / Modal |
| **Windows** | **WSL2 Bridge** (Linux `bwrap` parity + `kiro-cli`); Native fallback: Win32 Job Objects + Restricted Tokens + Host Broker path fence | Docker Desktop / WSL2 isolated container | E2B / Fly Sprites / Daytona / Modal |

---

## 4. Five Anti-Patterns (Strictly Forbidden)
1. **No PTY Scraping for Control** — Always use `Native RPC > ACP > NDJSON`; keep PTY as an escape-hatch view only.
2. **No Consumer OAuth Proxying or Account Rotation** — Never violate Anthropic/Google/OpenAI ToS.
3. **No Mid-Turn System Prompt / MCP Schema Mutation** — Always batch Power/MCP activation at Task Wave / Handoff boundaries to protect KV-cache prefixes.
4. **No Unbounded Frontier Swarms** — Always enforce hard budget circuit-breakers and default Best-of-N racing to \$0 local models.
5. **No Mandatory Heavy Local Infra** — Never require Temporal/Kubernetes/Docker just to run Anvil locally; embed SQLite durable workflows directly inside `anvild`.
