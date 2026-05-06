# fastclip

Native X11 clipboard history for `dwm`, built in Rust with a centered GTK launcher.

## Binaries

- `fastclipd`: background clipboard daemon
- `fastclip-menu`: centered clipboard picker UI
- `fastclip-hotkeyd`: X11 global `Mod+v` hotkey helper

## What It Stores

- plain text
- file URI lists
- `x-special/gnome-copied-files`
- `image/png`
- `image/jpeg`

History is stored in SQLite under the XDG data directory.

## Usage

Run `fastclip-menu`. It starts `fastclipd` automatically if the daemon is not already running.

For full-session history, start `fastclipd` when your X session starts and bind `fastclip-menu` to a `dwm` shortcut.

In the current session, `fastclip-hotkeyd` can grab `Mod+v` directly on X11 so the shortcut works even before a full `dwm` restart picks up the rebuilt config.

## UI Notes

- the picker opens centered on screen
- it supports type-to-filter and keyboard selection
- fade-in works when the X session supports window opacity
- blur is compositor-driven; install and configure a compositor such as `picom` if you want background blur behind the translucent window
