# Decision log

Newest last. Each entry: the decision, why, and what it rules out.

## D1 — Tauri 2 over egui, iced, Slint (2026-12-08)
Tauri gives a pure-Rust backend with an HTML/CSS interface — the only option that
realistically reaches the required visual polish — plus official tray, autostart,
notification and single-instance plugins. Small binary (uses the system WebView2).
Rules out: immediate-mode UIs with non-native text rendering.

## D2 — Windows 11 only (2026-12-08)
The user's platform. Allows Windows-specific APIs (file IDs, metered-network detection,
Credential Manager) without abstraction layers.

## D3 — `drive.file` scope only (2026-12-08)
Backpack can only see and change files it created. This is the strongest available
guarantee that a bug cannot touch the rest of the user's Drive, and it allows a personal
OAuth app to be published to Production without verification (avoiding the 7-day token
expiry of Testing mode). Consequence: Backpack creates its own destination
(`My Drive / Backpack / <folder>`); it cannot back up into a pre-existing user folder.

## D4 — Separate `backpack-core` crate (2026-12-08)
All logic in a crate with no Tauri dependency, so the engine is testable headless with a
fake Drive. The shell stays thin.

## D5 — Svelte 5 + TypeScript, no component library (2026-12-08)
Compiled, tiny runtime; reactive state for ~15 states. A component library would impose
another design language. Rules out: React, UI kits.

## D6 — Dark-only interface, own identity (2026-12-08)
User choice. Geist variable (SIL OFL, Latin subset only) for all text; Roboto Medium only
inside Google's sign-in button, which Google's branding guidelines require.

## D7 — TypeScript pinned to 6.x (2026-12-08)
`svelte-check` 4.7 does not yet support TypeScript 7. Revisit when it does.

## D8 — Window controls in the interface (2026-12-08)
`decorations: false` with a custom title bar so the window matches the design; Windows 11
still draws rounded corners and the shadow (`shadow: true`). Close quits until Phase 5
adds the tray, when it becomes hide-to-tray.

## D9 — Design skill applied selectively (2026-12-08)
`/design-taste-frontend` targets marketing websites. Its system rules are applied
(one accent, warm near-black, hairlines, sentence case, ≥13px text, verb+object buttons,
150/120/90 ms hover/press timings, visible focus ring, reduced motion, no violet, real logos
in their own colours). Its page rules (heroes, photographs, one section per screen, the
web checker) do not apply to a 420×560 utility. Deliberate deviation: 14px body text and
36px controls, the Windows desktop norm, instead of the skill's 16px / 44px web sizes.
