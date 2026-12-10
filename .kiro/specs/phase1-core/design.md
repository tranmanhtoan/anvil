# Phase 1 Core — Technical Design & Correctness Properties

See [`docs/architecture.md`](../../../docs/architecture.md) for the complete 4-plane system diagram, ADRs, and SQLite schema.

## Core Correctness Properties (Invariants)
1. **P1 — Repository Non-Mutation:** No daemon operation inside a session worktree ever alters uncommitted files or `.git/HEAD` of the user's primary repository checkout.
2. **P2 — Rewind Reversibility:** For any sequence of turn snapshots `S0 -> S1 -> S2`, `restore(S0)` followed by `restore(S2)` produces a worktree byte-identical to `S2`.
3. **P3 — Hook Blocking Soundness:** No tool call whose `PreToolUse` hook exits with code `2` may execute or mutate the worktree.
4. **P4 — Byte-0 KV Prefix Invariance:** For all turns `t >= 1` within the same Task Wave on `local-harness`, `prompt_prefix(t) == prompt_prefix(1)` byte-for-byte.
5. **P5 — Hashline Atomicity:** Any `hashline_edit` containing at least one mismatched line hash leaves the target file completely unmodified on disk.
6. **P6 — Spec DAG Acyclicity:** `core-spec` rejects cyclic task dependencies prior to allocating any worktree or spawning any engine.
7. **P7 — Process Tree Cleanliness:** Cancelling or timing out any external adapter subprocess terminates the entire descendant process group / Windows Job Object with zero orphan processes.
