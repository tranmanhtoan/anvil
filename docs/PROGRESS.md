# Anvil — Live Progress & Agent Handoff Log

> **Update this file at the end of every completed task or work session.**
> Any agent opening this repo on Windows, macOS, or Linux should read this file immediately after `AGENTS.md` to resume seamlessly.

---

## Current Snapshot
- **Last Updated:** 2026-12-10
- **Repository:** `https://github.com/tranmanhtoan/anvil` (Private, branch `main`)
- **Phase 1 MVP Progress:** **~38%** (M1 done, M2.1 + M2.2 done)
- **Overall 100x Roadmap Progress:** **~8–10%**
- **Verified Test Baseline:** `cargo test --workspace` → **28/28 passed, 0 failed, 0 warnings**

---

## Milestone Status
| Milestone | Status | Completion | Key Artifacts |
| :--- | :--- | :---: | :--- |
| **M1:** Daemon Spine, SQLite Store, Worktree Shadow-Git, Adapters & Mock | **DONE** | 100% | `core-protocol`, `core-store`, `core-worktree`, `core-adapters`, `daemon`, `cli`, `adapters/*.adapter.toml` |
| **M2:** Host Broker, OS Sandbox, Kiro Spec DAG & 4 Live CLI Adapters | **IN PROGRESS** | 50% (M2.1, M2.2 done) | `core-broker` ✅, `core-sandbox` ✅, `core-spec`, ACP/RPC/NDJSON runners |
| **M3:** Built-In Rust Local Harness (Layer A) & Tree-sitter Context | **NOT STARTED** | 0% | `core-context`, `local-harness` |
| **M4:** Spec & Mission Control UI (React 19 Web + Tauri v2 Desktop) | **NOT STARTED** | 0% | `apps/desktop` |

---

## Exact Next Task to Pick Up
**M2.3** (live ACP/RPC/NDJSON adapters), then M2.4 (live ACP/RPC/NDJSON adapters, routed through `anvil_broker::Broker::authorize`), M2.4 (`core-spec`). M3.2 (`local-harness`) is a parallelizable alternative; it should call `Broker::authorize` for every tool.

M2.2 notes: `anvil_sandbox::SandboxedCommand::new(prog, SandboxPolicy).run()` wraps with seatbelt (macOS), bwrap (Linux, errors if missing; pass `Backend::None` to opt out) or job-object-only (Windows; `Backend::Wsl` for `windows_prefer_wsl` adapters). Process tree is killed on timeout and on future drop. Seatbelt/bwrap/WSL are verified only as generated argv/profile text on this Windows box; run `cargo test -p anvil-sandbox` on macOS/Linux to exercise them. `SandboxPolicy::check_write` is the path check the broker/harness must call before fs writes. Not yet wired into the broker or adapters (M2.3). WSL path translation is not done.

M2.1 notes for the next agent:
- `Broker::authorize(&ToolRequest)` = autonomy matrix → `PreToolUse` hooks (exit 2 blocks) → suspended approval (`approvals` table, `GET /v1/approvals`, `POST /v1/approvals/{id}/resolve`, AG-UI `APPROVAL_REQUESTED`/`APPROVAL_RESOLVED`). `git_push` needs approval even at `high`.
- `anvild` builds the broker with an empty `HookBus`; load per-project hooks with `HookBus::load(project_root)` when adapters start routing tool calls (M2.3).
- `POST /v1/sessions/{id}/turn` now returns 429 past 60 turns/min/session.
- `SecretStore` has only an in-memory impl; add the `keyring-rs` backend with the first BYOK adapter.
- Windows: `regex` was fetched via the corporate proxy; later builds work with `--offline`. `rustfmt`/`clippy` are not installed for the GNU toolchain here, so fmt/clippy were not run.

---
## Verified Milestone Log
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
  - Clone: `git clone https://github.com/tranmanhtoan/anvil.git ~/dev/anvil && cd ~/dev/anvil && cargo test --workspace`.
  - Native Seatbelt (`sandbox-exec`), APFS CoW, and `oMLX`/Ollama work out of the box.
