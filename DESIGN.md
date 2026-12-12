# Design

Applies to `apps/desktop`. Direction: wayfinding signage on a light, modern working screen (Operate mode). Product truth lives in PRODUCT.md.

## Principles
1. A decision waiting for the user is the loudest thing on screen.
2. Identity is carried by the route colour of an engine; status is carried by words and shape, never by colour alone.
3. Panels are white on a cool-white canvas, separated by 1px hairlines; shadows are small and have an offset and blur.
4. Mono type is for paths, commands, hashes and diffs only.

## Tokens (`src/index.css`, Tailwind `@theme`)
- Surfaces: `canvas #f4f5f7`, `surface #ffffff`, `sunken #eef0f3`, `line #e2e5ea`, `line-strong #c9cfd8`.
- Ink: `ink #12151a`, `ink-2 #444d5a`, `ink-3 #636c7a` (4.8:1 on canvas, the floor for small secondary text).
- Accent (focus, links, selection, running): `#2457ff` on `accent-soft #e8eefe`.
- Status: ok `#0f7a56`/`#e4f4ec`, warn `#8f5300`/`#fcf0d9`, bad `#b7222a`/`#fbe9ea`.
- Route colours (engine identity only): claude `#c4531f`, codex `#0b8062`, kiro `#6a43d8`, antigravity `#1a66d6`, local `#12151a`, rovo `#0a7a9c`, mock `#7a8493`.
- Type: Public Sans Variable (bundled via `@fontsource-variable/public-sans`, no CDN), base 14px / 1.5; page titles 22px/700; section titles 15-16px/600; metadata 12px. System mono for code. Tabular numerals on counts, times and hashes.
- Radius: 6px controls, 12px panels. Shadows: `card` (1px) and `pop` (palette, toasts).
- Motion: 150-180ms ease-out; one authored moment (a running station breathes). All of it is off under `prefers-reduced-motion`.
- Browser surfaces are themed: selection, caret, scrollbars, focus ring (2px accent), range slider as a route line, light xterm palette.

## Components (`src/ui.tsx`)
`Icon` (authored 20-grid set), `EngineBullet`, `Badge` (soft tint + text), `Button` (primary = solid ink, default, danger, quiet), `Kbd`, `Field`, `Empty`. No nested cards; no coloured side stripes; no gradient text; no emoji icons.

## Signature
Spec waves are a route diagram (`views/Specs.tsx`): each wave is a track, each task a station. Hollow = waiting, pulsing blue = running, solid ink with tick = done, red with cross = failed.

## Known gaps
No dark theme (the brief asked for light). Only desktop widths were checked (1440x900); narrow layouts are untested. The finish review by a fresh agent was not run (no subagent in this session).
