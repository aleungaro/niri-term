# niri-term

A minimal, native Wayland terminal emulator written in Rust, tailored for **niri** (`wl_shm` CPU rendering + `smithay-client-toolkit` + `calloop` + `vte` + `fontdue`).

## Architecture

- `src/main.rs` — Pure Wayland client (`xdg_toplevel`, `wl_shm` shared-memory pixel buffers, `xkbcommon` keyboard + repeat + compose, single-threaded `calloop` event loop).
- `src/pty.rs` — POSIX pseudo-terminal (`openpty` + `fork` + `TIOCSWINSZ`) spawning `$SHELL`.
- `src/term.rs` — Custom 2D character grid and ANSI/VT state-machine target (`vte::Perform`), supporting 16/256/truecolor SGR, cursor motions, scroll regions, and alternate screen (`?1049h`).
- `src/font.rs` — Monospace glyph rasterizer and alpha-blended cell renderer using `fontdue`.

## Build & Run

```sh
cargo run --release
```

### Shortcuts & Environment

- `Ctrl + Shift + =` / `Ctrl + Shift + -`: Increase / decrease font size
- `Ctrl + Shift + 0`: Reset font size
- `NIRI_TERM_FONT=/path/to/font.ttf`: Override primary monospace font
