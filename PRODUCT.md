# Product

<!-- impeccable:product-schema 1 -->

> Written without an interview (no question tool was available in the session). Facts come from
> the repo docs and the request "the UI is ugly; it must be bright and modern". Items marked
> *(assumed)* are inferences; correct them and they become confirmed.

## Platform

web

## Stack
Existing: React 19, Vite, Tailwind CSS 4, Zustand, TypeScript, xterm.js. Also shipped inside a Tauri v2 shell (still `web`: the same UI in a webview).

## Users
Developers who run several coding agents (Kiro, Claude Code, Codex, Antigravity, local models) at once on their own machine. *(assumed)* They sit with the UI open beside an editor for hours, watch agents work, and are interrupted when an agent needs a decision.

## Product Purpose
Anvil is a local-first control plane for coding agents. The UI lets the user: answer approval requests before agents write files or run commands (Inbox), run a spec's task graph in waves on any engine (Specs), follow and steer one agent's session (Thread: conversation, diff review with inline comments, terminal), and rewind or fork a session from a checkpoint (dock). Success: the user never loses track of what each agent is doing, and every risky action gets a fast, informed decision.

## Positioning
Engine-neutral: the same inbox, diff review and time machine work for every agent. Nothing leaves the machine (zero telemetry), and agents work in isolated copies, so the user's repo is untouched until they apply.

## Operating Context
- Sessions are long-running; approvals arrive at any time and are time-sensitive.
- Content is dense and technical: file paths, shell commands, diffs, tool output, token counts, checkpoint hashes.
- Keyboard use matters (`j/k/a/d` in the Inbox, `Ctrl/Cmd+K` palette, `Ctrl/Cmd+Enter` to send).
- Runs in a browser tab or the Tauri window; desktop-first. *(assumed)* Used in bright rooms as often as dark ones.

## Capabilities and Constraints
- Views: Inbox, Specs, Thread (Conversation / Changes / Terminal tabs), command palette, bottom dock (time-machine slider, rewind, fork, cost and token meter).
- Terminology to keep: session, engine, autonomy tier (read only / low / medium / high), approval, wave, checkpoint, fork, sandbox ("the agent's copy of your project").
- Real data only: the UI shows what the daemon reports. No invented metrics.
- No telemetry, no external fonts or CDNs (offline-capable, privacy rule of the project): fonts must be bundled or system.

## Brand Commitments
Name: Anvil. No logo or brand colours exist yet. The one binding visual requirement from the user: the interface must be **bright (light) and modern**; the current dark look is rejected.

## Evidence on Hand
None beyond the running product. No customers, benchmarks or testimonials exist; do not invent any.

## Product Principles
1. A decision waiting for the user is the most important thing on screen.
2. Show what an agent did, in the words and shapes of the user's own project (paths, diffs, commands), not in the product's own jargon.
3. Reversible by default: rewind, fork and "apply later" are always visible.
4. Calm density: many facts, readable at a glance, nothing decorative that costs attention.

## Accessibility & Inclusion
*(assumed)* WCAG 2.2 AA contrast and full keyboard operation; state is never carried by colour alone (status badges carry text).
