# fastclip

`fastclip` is a Rust-powered Linux clipboard and screenshot companion with an X11 clipboard daemon, a GTK history browser, and hotkey helpers for instant actions.

## Highlights

- Clipboard history for text, file lists, HTML, and images
- `flameshot`-first screenshot flow with automatic clipboard copy
- Real image previews in the history browser
- Cyberpunk / neon GTK theme with compact and expanded modes
- Global X11 hotkeys for clipboard, screenshots, and media transport keys

## Binaries

- `fastclipd`: background clipboard daemon
- `fastclip-menu`: GTK clipboard browser and preview deck
- `fastclip-hotkeyd`: X11 global hotkey helper

## Screenshot Flow

`scripts/screenshot-crop` is the screenshot entrypoint used by the hotkey layer.

- Preferred backend: `flameshot`
- Instant mode: `screenshot-crop --instant` for select-and-release capture
- Annotate mode: `screenshot-crop --annotate` for the richer Flameshot editing UI before confirming
- X11 mode: `flameshot gui --clipboard --path <file>` with `QT_QPA_PLATFORM=xcb`
- Wayland fallback: `grim + slurp + wl-copy`
- X11 fallback: `scrot + xclip`

The intended flow is immediate:

1. trigger screenshot
2. drag/select the region
3. release / accept the selection
4. the image is saved and copied to the clipboard automatically

No extra confirmation step is required on the preferred instant `flameshot` path.

## Clipboard UI

- Compact mode opens quickly for keyboard-first selection
- `Alt+Enter` expands the right-side preview deck
- Image history entries render real thumbnails in the list
- Selected image entries render a scaled live preview in the detail pane
- Text, HTML, URIs, and file lists render their captured payload directly
- The daemon prefers file payloads first, image payloads second, and text payloads last so copied images preview as actual images instead of collapsing into text fallbacks

## Supported Clipboard Targets

- plain text
- `text/html`
- `text/uri-list`
- `x-special/gnome-copied-files`
- `image/png`
- `image/jpeg`
- `image/webp`
- `image/gif`
- `image/bmp`
- `image/tiff`

History is stored in SQLite under the XDG data directory.

## Runtime Notes

- `fastclip-menu` starts `fastclipd` automatically if needed
- `fastclip-hotkeyd` can grab `Mod+v`, `Mod+Print`, `Mod+Shift+Print`, and media transport keys directly on X11
- For screenshot quality and UX, install `flameshot` on Arch Linux
- For fallback support, keep `xclip` and `scrot` on X11 or `grim`, `slurp`, and `wl-copy` on Wayland

## Public Repo Hygiene

The repository ignores local/runtime-only files such as:

- build artifacts (`target/`)
- environment files (`.env*`)
- editor directories (`.idea/`, `.vscode/`)
- logs, sqlite files, sockets, and swap files

Before publishing changes, review the tracked files only. This project should not store personal paths, credentials, private URLs, API tokens, or local runtime state.
