---
name: showcase
description: Regenerate the README's highlight screenshots and the feature page, or add a feature to them. Use when asked to refresh, retake or update the screenshots, README pictures, portfolio, feature page or marketing shots, to show off a new feature, or after a change to how the app looks.
---

# The README's pictures and the feature page

One command takes every picture offscreen, on a made-up drive, and writes both outputs:

```powershell
pwsh .\build.ps1 -Config release      # the pictures are of this build
pwsh tools\showcase.ps1               # about 40 s
```

| Written | What | Committed |
|---|---|---|
| `docs/images/showcase/*.png` | the 4 highlights | yes |
| `README.md`, between the `showcase` markers | the table that shows them | yes |
| `site/dist/` | the feature page and all its pictures | no |
| `out/showcase/` | raw captures, and a log per scene | no |

If any scene fails, the first three are left as they were. `-Only panes,search` retakes just those into
`out/showcase` and writes nothing else; `-HighlightsOnly` skips the page; `-SkipReadme` skips the README.
A run borrows the letter `Q:` (it shows in Explorer for that time) and stops if something has it.

## Then look at every picture

A scene that passes can still be a bad picture. Read each PNG in `out/showcase`, highlights at full size:

- Nothing of this machine: only `Data (Q:)` and `Pixel 8` in the tree, no real paths, names or drives.
- The feature is obvious at README width, and is in the picture at all (a tool window that says "No results" passes).
- No column or label cut in half, no large empty pane, text readable on its selection in that theme.

Then the page, at desktop and phone widths, and look at what it writes:

```powershell
node tools\showcase\shoot-page.mjs $env:TEMP\page-look
```

## Adding a feature

1. `tools/showcase/scenes/<id>.bbs`: harness verbs (see the `verify` skill), ending in `shot <id>`,
   `dialog <kind> <id>` or, for a tool window, `window-over <kind> <id>`. `common.bbs` runs first: it indexes
   the drive and fills the sidebar. Assert what the picture is of, so it fails rather than shows something else.
2. A row in `tools/showcase/showcase.json`: `id`, `nav` (its name in the page's tree), `group`, `theme` (an id from
   `bb-theming/src/catalog.rs`), `size`, `title`, `caption`, `alt`. Add `"writes": true` if it changes the drive.
   Plain words, about what the reader can do.
3. Files it needs go in `tools/showcase/demo-tree.ps1`. Big ones are sparse, dates are fixed. A photo must be CC0 or
   public domain, checked on its own source page, and listed in `photos/CREDITS.md`.
4. `pwsh tools\showcase.ps1 -Only <id>` until it looks right, then a whole run.

`highlight` 1-4 puts a scene in the README. Keep a different theme on each, and one of them light.

## Limits

- Never run `BertBrowser.exe` for a picture. A verb the harness lacks is added to the harness.
- Commit, push or deploy only when asked. `npm run deploy` in `site/` retakes everything and publishes to
  `bertbrowser.smileysmazehunt.com`.
- The pictures are of the working tree, uncommitted changes included. Say so when there are any.
