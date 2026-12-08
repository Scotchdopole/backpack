# Backpack — Design system

Approved direction (Phase 1). Source of truth for values: `ui/src/styles/tokens.css`.
Built with the `/design-taste-frontend` skill's system rules (see `DECISIONS.md` D9).

## Character
A quiet, dark, paper-like instrument. ~95% neutral; colour appears only when it means
something. Every element earns its place; when in doubt, remove it.

## Colour

| Token | Value | Use |
|---|---|---|
| `--ground` | `#141413` | Window background (warm near-black, never `#000`) |
| `--raised` | `#1c1c1a` | Toggle track, pressed tools |
| `--ink` | `#edebe6` | Text, glyphs, primary button fill |
| `--muted` | `#9a978f` | Meta text, labels, quiet state dot |
| `--line` | ink at 12% | Hairlines |
| `--line-strong` | ink at 24% | Secondary button border, link underline |
| `--accent` | `#9dbf9e` sage | Up to date, progress, focus ring, toggle on |
| `--attention` | `#d9826b` terracotta | Errors and needs-attention only |

No gradients, no shadows inside the window, no violet.

## Type
Geist Variable, one family. Numbers are tabular everywhere.

| Role | Size / line | Weight |
|---|---|---|
| Status title | 22 / 28 | 500, −0.018em |
| Body | 14 / 20 | 400 |
| Meta, labels, title bar | 13 / 18 | 400–500 |

Nothing below 13px. Sentence case. No tracked capitals.

## Space and shape
4px base: 4, 8, 12, 16, 24, 32, 48. Window padding 32. Controls 36px high, 6px radius.
Rows 44px. No cards: sections are separated by hairlines and space.

## Components
- **Button** — primary (ink fill) marks the one main action of a view; secondary (hairline
  border) for everything else. Never a third style.
- **Google button** — Google's own dark sign-in button, unchanged.
- **State dot** — filled = settled (sage up to date, terracotta attention); ring = in motion
  or waiting (sage ring busy, muted ring quiet).
- **Progress line** — 2px hairline track, sage fill, only while uploading.
- **Route** — From / To rows; the real Google Drive logo in its own colours.
- **Link** — 13px ink with a faint underline that strengthens on hover.
- **Toggle** — 32×18, sage when on.
- **Icons** — settings, back, external, minimize, close. Nothing else without a reason.

## Motion
Hover in 150ms, out 120ms; press 90ms (sinks 1px, scale .985); state changes 200ms;
Settings slides in over 240ms; the progress line glides linearly. One ease:
`cubic-bezier(.2,.8,.2,1)`. No entrance animations, no loops. Reduced motion → everything
is instant.

## Copy
Plain words, no jargon. Titles say the state ("Up to date"), details say what happens next.
Buttons are a verb and an object ("Pause backup", "Choose folder"). All main-window copy
lives in `ui/src/lib/copy.ts`.

## Reviewing the design
`npm run dev`, then open `http://localhost:1420/?state=<name>` at 420×560. Names:
`chooseFolder connectDrive startAtLogin connecting confirmDestination initialBackup
backingUp upToDate paused waitingForConnection waitingForUnmetered folderNotFound
signInAgain driveFull destinationTrashed destinationMissing unreadableFiles`; add `&view=details` for Settings.
