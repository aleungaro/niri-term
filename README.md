# niri-term

A clean, minimal, native Wayland terminal emulator written in Rust, tailored for **niri** (`wl_shm` CPU rendering + `smithay-client-toolkit` + `calloop` + `vte` + `fontdue`).

## Features (v0.4)

- **CLI Options & Help (`-h` / `--help`):** Shows application name and version (`niri-term 0.4.0`) and supports setting a custom background color (`-b` / `--bg` / `--background <COLOR>` via `#RRGGBB`, `#RGB`, or theme presets).
- **Native Wayland & Zero-Idle CPU:** Single-threaded `calloop` event loop polling Wayland events, `xkbcommon` keyboard repeat/compose, and the POSIX PTY file descriptor.
- **Dynamic Flat Top Bar (>50ms Debounced):** Minimal 28px header displaying `"niri-term"` at the shell prompt and automatically switching to active foreground commands lasting ≥60ms (e.g., `nvim`, `htop`, `cargo`) via Linux PTY process-group inspection (`tcgetpgrp`).
- **Custom VT/ANSI Grid:** Supports 16/256/TrueColor SGR, cursor motions, scroll regions, alternate screen (`?1049h`), and dynamic tiling resize reflow.
- **Security Hardened:** `#![deny(unsafe_code)]` outside `pty.rs`, async-signal-safe `execvpe` + `SYS_close_range` child FD isolation, ANSI query-amplification caps, Bidi/control label sanitization, and bounded glyph/font/surface buffers.

## Module Structure

```text
src/
├── main.rs              # Entry point & calloop event loop wiring
├── cli.rs               # Command-line options (-h/--help, -V, -b/--bg)
├── input.rs             # Keyboard shortcuts & key-to-ANSI sequence translation
├── pty.rs               # POSIX PTY lifecycle & foreground process detection
├── term/
│   ├── mod.rs           # 2D character grid, scroll regions, alt-screen & resize
│   ├── ansi.rs          # vte::Perform escape sequence state-machine handler
│   └── color.rs         # Theme constants & 16/256/TrueColor palette helpers
├── render/
│   ├── mod.rs           # Frame composition (top bar + grid + cursor)
│   ├── canvas.rs        # Safe ARGB8888 pixel drawing & glyph alpha-blending
│   ├── font.rs          # System font lookup, DPI scaling & glyph cache
│   └── topbar.rs        # Minimal 28px flat header bar renderer
└── wayland/
    ├── mod.rs           # App state, geometry calculation & wl_shm buffer commit
    └── handlers.rs      # smithay-client-toolkit protocol trait implementations
```

## Build & Run

```sh
cargo build --release
./target/release/niri-term --help
./target/release/niri-term --bg "#0f172a"
./target/release/niri-term --bg dracula
```

### Shortcuts & Environment

- `Ctrl + Shift + =` / `Ctrl + Shift + -`: Increase / decrease terminal font size
- `Ctrl + Shift + 0`: Reset terminal font size
- `NIRI_TERM_FONT=/path/to/font.ttf`: Override primary monospace font
