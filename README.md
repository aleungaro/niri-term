# niri-term

A clean, minimal, native Wayland terminal emulator written in Rust, tailored for **niri** (`wl_shm` CPU rendering + `smithay-client-toolkit` + `calloop` + `vte` + `ttf-parser`).

## Features (v0.8)

- **Native Wayland Clipboard & Mouse Selection:** Click-and-drag or double-click word selection (works across both scrollback and live lines, or via `Shift + Drag` inside TUI apps), `Ctrl + Shift + C` copy, and `Ctrl + Shift + V` / middle-click paste over `wl_data_device` with bracketed-paste (`?2004h`) escape-injection sanitization.
- **Zero-Dependency Config File (`~/.config/niri-term/config`):** Clean `key = value` configuration for `background`, `foreground`, `font`, `font_size`, `scrollback`, and `padding`, overridable via `-c` / `--config <PATH>` and CLI flags.
- **Scrollback History & Mouse/Touchpad Scrolling:** Lazily allocated ring buffer (default `3,000` lines via `-s` / `--scrollback`, `0` bytes upfront) navigable via mouse wheel, smooth 1:1 touchpad scrolling, or `Shift + PageUp/PageDown/Up/Down/Home/End`, with a `[↑ N]` offset badge in the top bar and automatic TUI forwarding (`?1000h`/`?1006h` SGR wheel events for `nvim`/`htop`/`tmux` and cursor keys for `less`/`man`).
- **Ultra-Low Memory Footprint (~5.7 MiB PSS / ~7.6 MiB RSS):** Zero-allocation TrueType table parsing (`ttf-parser`) paired with a lazy on-demand analytic area-coverage rasterizer (`src/render/raster.rs`) and lazy fallback font loading.
- **Dynamic Flat Top Bar (>50ms Debounced):** Minimal 28px header displaying `"niri-term"` at the shell prompt and automatically switching to active foreground commands lasting ≥60ms (e.g., `nvim`, `htop`, `cargo`).
- **Security Hardened:** `#![deny(unsafe_code)]` outside `pty.rs`, async-signal-safe `execvpe` + `SYS_close_range` child FD isolation, ANSI query-amplification caps, Bidi/control label sanitization, paste ESC stripping, and bounded glyph/font/paste/surface buffers.

## Module Structure

```text
src/
├── main.rs              # Entry point & calloop event loop wiring
├── cli.rs               # Command-line options (-c/--config, -b/--bg, -s/--scrollback, -h, -V)
├── config.rs            # Zero-dependency ~/.config/niri-term/config parser
├── clipboard.rs         # Selection coordinates, word bounds & paste sanitization
├── input.rs             # Keyboard shortcuts & key/mouse-to-ANSI sequence translation
├── pty.rs               # POSIX PTY lifecycle & foreground process detection
├── term/
│   ├── mod.rs           # 2D character grid, alt-screen & resize
│   ├── history.rs       # Bounded scrollback ring buffer & selection extraction
│   ├── ansi.rs          # vte::Perform escape sequence state-machine handler
│   └── color.rs         # Theme constants & 16/256/TrueColor palette helpers
├── render/
│   ├── mod.rs           # Frame composition (top bar + grid + selection + cursor)
│   ├── canvas.rs        # Safe ARGB8888 pixel drawing & glyph alpha-blending
│   ├── font.rs          # System/config font lookup, lazy fallback & glyph cache
│   ├── raster.rs        # Analytic signed-area subpixel coverage TTF rasterizer
│   └── topbar.rs        # Minimal 28px flat header bar renderer & >50ms debounce
└── wayland/
    ├── mod.rs              # App coordinator, geometry & panic-free wl_shm commit
    ├── clipboard_state.rs  # Bounded non-blocking wl_data_device copy/paste pipes
    ├── pointer_state.rs    # Mouse selection state machine & wheel/touchpad accumulators
    └── handlers.rs         # smithay-client-toolkit protocol trait implementations
```

## Configuration (`~/.config/niri-term/config`)

All settings are optional; command-line flags override config file values:

```ini
# ~/.config/niri-term/config
background = #181825
foreground = #cdd6f4
font_size = 15.0
scrollback = 3000
padding = 8
# font = /usr/share/fonts/TTF/JetBrainsMonoNerdFontMono-Regular.ttf
```

## Build & Run

```sh
cargo build --release
./target/release/niri-term --help
./target/release/niri-term --bg dracula --scrollback 5000
./target/release/niri-term -c ~/.config/niri-term/config
```

### Shortcuts & Mouse Controls

- `Left Click + Drag` / `Double Click`: Select text / select word (`Shift + Drag` inside TUI mouse apps)
- `Ctrl + Shift + C`: Copy selected text to Wayland clipboard
- `Ctrl + Shift + V` / `Middle Click`: Paste from Wayland clipboard
- `Mouse Wheel` / `Touchpad Scroll`: Scroll history (or forward wheel events to `nvim`/`htop`/`less`/`man`)
- `Shift + PageUp` / `Shift + PageDown`: Scroll up / down one page in history
- `Shift + Up` / `Shift + Down`: Scroll up / down 3 lines in history
- `Shift + Home` / `Shift + End`: Jump to oldest history line / live bottom
- `Ctrl + Shift + =` / `Ctrl + Shift + -` / `Ctrl + Shift + 0`: Zoom / reset font size
- `NIRI_TERM_FONT=/path/to/font.ttf`: Override primary monospace font

## Memory & Process Footprint

Measured on Linux `x86_64` (`--release` build, `/proc/<pid>/status` & `/proc/<pid>/smaps_rollup`):

### Binary & Process Profile

| Metric | Value | Notes |
| :--- | :--- | :--- |
| **Release Binary Size** | `2.0 MiB` (`1.2 MiB` stripped) | `.text`: `1.15 MiB`, `.data`: `60 KiB`, `.bss`: `3.0 KiB` |
| **Dynamic Shared Libraries** | **3** (`libc`, `libgcc_s`, `libxkbcommon`) | Pure-Rust Wayland wire backend; zero OpenGL/Vulkan/Mesa/GTK/FreeType |
| **OS Threads** | **1** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop (zero background worker threads) |
| **Processes** | **1** + child `$SHELL` | Child runs in an isolated session (`setsid`) with FDs `>= 3` closed |
| **Open File Descriptors** | **~9** | Stdio (`0..2`), Wayland socket, `epoll`, `timerfd`, PTY master + poll dup, `wl_shm` memfd |
| **Idle CPU Usage** | **`0.0%`** | Event-driven wakeup on Wayland/PTY readiness + lightweight `100ms` `tcgetpgrp` check |

### Runtime Memory (`VmRSS` / `Pss` / `RssAnon`) Breakdown

| Subsystem | Incremental RSS | Private Heap / Shm (`RssAnon`) |
| :--- | :--- | :--- |
| Base process + shared libs (`libc`, `libxkbcommon`) | `2.96 MiB` | `~208 KiB` (`~2.75 MiB` shared file-backed pages) |
| `calloop` `EventLoop` + `Terminal` (`98×27` grid) + `Pty` | `+192 KiB` | `+64 KiB` |
| Primary Nerd Font (`MesloLGSNerdFontMono`, ~11k glyphs) | `+2.81 MiB` | `+2.81 MiB` (raw TTF bytes via `ttf-parser`, zero upfront outlines; fallback font stays unloaded until needed) |
| Wayland `wl_shm` pixel buffer (`820×540` `Argb8888`) + rendered glyph cache | `+1.69 MiB` | `+1.69 MiB` (scales with window size: `W × H × 4` bytes) |
| **Total (with Nerd Font + Active Frame)** | **`~7.65 MiB` (`VmRSS`)** | **`~4.77 MiB` (`RssAnon`) / `~5.70 MiB` (`Pss`)** |
