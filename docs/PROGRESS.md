# Anvil — Live Progress & Agent Handoff Log

> **Update this file at the end of every completed task or work session.**
> Any agent opening this repo on Windows, macOS, or Linux should read this file immediately after `AGENTS.md` to resume seamlessly.

---

## Current Snapshot
- **Last Updated:** 2026-12-10
- **Repository:** `https://github.com/tranmanhtoan/anvil` (Private, branch `main`)
- **Phase 1 MVP Progress:** **~25%** (Milestone 1/4 complete)
- **Overall 100x Roadmap Progress:** **~8–10%**
- **Verified Test Baseline:** `cargo test --workspace` → **8/8 passed, 0 failed, 0 warnings**

---

## Milestone Status
| Milestone | Status | Completion | Key Artifacts |
| :--- | :--- | :---: | :--- |
| **M1:** Daemon Spine, SQLite Store, Worktree Shadow-Git, Adapters & Mock | **DONE** | 100% | `core-protocol`, `core-store`, `core-worktree`, `core-adapters`, `daemon`, `cli`, `adapters/*.adapter.toml` |
| **M2:** Host Broker, OS Sandbox, Kiro Spec DAG & 4 Live CLI Adapters | **NOT STARTED** | 0% | `core-broker`, `core-sandbox`, `core-spec`, ACP/RPC/NDJSON runners |
| **M3:** Built-In Rust Local Harness (Layer A) & Tree-sitter Context | **NOT STARTED** | 0% | `core-context`, `local-harness` |
| **M4:** Spec & Mission Control UI (React 19 Web + Tauri v2 Desktop) | **NOT STARTED** | 0% | `apps/desktop` |

---

## Exact Next Task to Pick Up
Start **Milestone 2 — Task M2.1 (`crates/core-broker`)** OR **Milestone 3 — Task M3.1/M3.2 (`crates/core-context` + `crates/local-harness`)** depending on user priority:
1. **Recommended Next (M2.1):** Create `crates/core-broker` with Graded Autonomy gate, `approvals` table + HTTP resolve API in `anvild`, Universal Hook Bus (`PreToolUse` exit-2 hard block, re-entrancy cap), and turn rate-limiter.
2. **Parallelizable Alternative (M3.2):** Create `crates/local-harness` with `Hashline` edit engine, Byte-0 KV-Prefix Stabilizer, Ollama/LM Studio/vLLM/oMLX streaming client, and prose-stall auto-nudge.

---

## Verified Milestone Log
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
  - Clone: `git clone https://github.com/tranmanhtoan/anvil.git ~/dev/anvil && cd ~/dev/anvil && cargo test --workspace`.
  - Native Seatbelt (`sandbox-exec`), APFS CoW, and `oMLX`/Ollama work out of the box.
