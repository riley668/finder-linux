# Finder for Linux — work in progress (paused)

Last session: 2026-12-10. Tree is clean, 38 Rust tests + `tsc` pass.

## Commits

| | |
|---|---|
| `ae14d7a` | fix(core): data loss in transfers/batches, redo, clipboard, Open With |
| `cc30fc5` | feat(ui): Ctrl+L path field, click-to-deselect, redo, sort, live refresh, session restore |
| `8b2290d` | docs |
| `221316f` | feat: every file type opened in nvim |
| `ed5d846` | docs |
| `61c0fcd` | feat: pick the app that suits the file (imv / mpv / nvim / default) |

## Open thread — one thing, not finished

`61c0fcd` routes by file kind, but the image path is unverified. Spawning `imv`
from a non-terminal parent looked like it exited immediately; a later direct
spawn with `stdin(Stdio::null())` stayed up for 3 s, so the evidence conflicts.
`open_best("<path>.png")` returned `Ok` but no `imv` process appeared within 5 s.

To finish it:

1. Build and install: `npm run build` → `touch src-tauri/src/main.rs` → `cargo build --release --manifest-path src-tauri/Cargo.toml` → `./scripts/install.sh`
2. In the running app, open a PNG. If no window appears, spawn imv with
   `Stdio::null()` on stdin/stdout/stderr inside `spawn_first` and retest.
   (Tauri's own spawning may not be the problem — `timeout 3 setsid imv file.png`
   stayed alive, while a backgrounded subshell did not.)

## Installed binary

`~/.local/bin/finder-linux` is the **15:12** build = `221316f`, so today the app
opens *everything* in nvim, images included. `61c0fcd` is committed but not
installed.

## Known remaining gaps (from the review, not started)

- No Trash browser/restore UI (only Move to Trash, Empty, one-step undo).
- Network locations (SMB/SSH, "Connect to Server").
- Video/Office thumbnails in gallery/Quick Look.
- 22 components subscribe to the whole zustand store; `App.tsx`'s keydown effect
  re-binds on every state change.
- Clipboard writes `text/plain` paths only, not Nautilus's
  `x-special/gnome-copied-files` + `text/uri-list`, so you cannot paste the
  *file* into another file manager.
- `docs/screenshots/argtest.png` is untracked (predates this work).
