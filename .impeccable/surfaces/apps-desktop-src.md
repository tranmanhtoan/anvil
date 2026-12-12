---
version: 1
slug: "apps-desktop-src"
primary_target: "apps/desktop/src"
related_targets: []
---

# Surface: Anvil desktop UI (Operate)

Scope and visitor mode: Operate. Every view of `apps/desktop` (Inbox, Specs, Thread with Conversation/Changes/Terminal, palette, dock).

Audience, job, task: developers watching several coding agents; answer approvals fast, run spec waves, review an agent's work. Constraints: light and modern (the user rejected the dark look), no external fonts or CDNs, keyboard operable.

## Direction contract

THESIS: A working screen drawn like a transit wayfinding system: white panels, black ink, and one route colour per engine, instead of the dark developer-console default.

OWN-WORLD: Cool-white canvas (#f4f5f7) with white panels and 1px hairlines; ink #12151a; primary actions are solid ink, never a brand colour. Each engine is a round bullet with its letter in its route colour (claude orange, codex green, kiro violet, antigravity blue, local black, rovo teal, mock grey). Status is text plus a soft tinted badge, never colour alone. Public Sans (bundled) for UI, system mono only for paths, commands and hashes. Drawn 1.6-stroke icons, no emoji or glyph icons.

STORY: The user sees at once which agent needs them (Inbox count, bullet, plain sentence "kiro wants to edit a file"), decides with one key, and can always rewind.

FIRST VIEWPORT: Left rail (brand, Inbox/Specs, New session, session list as route bullets with status text); main area with a page title, then the work: approval cards, or the spec route board, or the conversation with the dock and composer docked at the bottom.

FORM: Wayfinding signage / transit diagram, own grounded list position 5 of 7 (triage board, timetable, Swiss grid, colour-chip book, wayfinding signage, studio wall, survey sheet). seed: seed:247d2030c480f08b. Signature move: the spec waves are a route diagram, tasks are stations (hollow = waiting, pulsing = running, solid with a tick = done, red cross = failed).

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance
