# niri-term

A clean, minimal, native Wayland terminal emulator written in Rust, tailored for **niri** (`wl_shm` CPU rendering + `smithay-client-toolkit` + `calloop` + `vte` + `ttf-parser`).

## Features (v1.0)

- **Pixel-Exact Box, Block & Braille Drawing (`src/render/boxdraw.rs`):** Procedural integer-aligned rendering for Unicode Box Drawing (`U+2500..=U+257F`, including light/heavy/double junctions, rounded corners `╭╮╰╯`, dashes, and diagonals), Block Elements & Shades (`U+2580..=U+259F`), and Braille Patterns (`U+2800..=U+28FF`) so `nvim`, `tmux`, `btop`, `lazygit`, and `tree` borders connect with zero seams at any zoom level or HiDPI scale.
- **Dynamic Flat Top Bar with Working Directory:** Minimal 28px header showing the live smart-shortened working directory on the left (`~/Projects/niri-term` via `/proc/<pgrp>/cwd`), `"niri-term"` or active foreground commands lasting ≥60ms centered, and `[↑ N]` scrollback offset on the right.
- **Native Wayland Clipboard & Mouse Selection:** Click-and-drag or double-click word selection (works across both scrollback and live lines, or via `Shift + Drag` inside TUI apps), `Ctrl + Shift + C` copy, and `Ctrl + Shift + V` / middle-click paste over `wl_data_device` with bracketed-paste (`?2004h`) escape-injection sanitization.
- **Zero-Dependency Config File (`~/.config/niri-term/config`):** Clean `key = value` configuration for `background`, `foreground`, `font`, `font_size`, `scrollback`, and `padding`, overridable via `-c` / `--config <PATH>` and CLI flags.
- **Scrollback History & Mouse/Touchpad Scrolling:** Lazily allocated ring buffer (default `3,000` lines via `-s` / `--scrollback`, `0` bytes upfront) navigable via mouse wheel, smooth 1:1 touchpad scrolling, or `Shift + PageUp/PageDown/Up/Down/Home/End`, with automatic TUI forwarding (`?1000h`/`?1006h` SGR wheel events for `nvim`/`htop`/`tmux` and cursor keys for `less`/`man`).
- **Ultra-Low Memory & CPU Footprint (~3.0 MiB PSS / ~4.8 MiB RSS, 0 Idle Wakeups):** Read-only `mmap` TrueType loading (`memmap2` + `ttf-parser`), lazy analytic area-coverage rasterization (`src/render/raster.rs`), `wl_surface.frame` vsync pacing, O(1) circular grid scrolling, horizontal background-run coalescing, trailing-space-trimmed scrollback rows, zero-allocation top bar rendering, and a rate-limited on-demand foreground timer that drops completely (`0` wakeups/sec) when idle.
- **Security Hardened:** `#![deny(unsafe_code)]` outside `pty.rs` / `font_mmap.rs`, async-signal-safe `execvpe` + `SYS_close_range` child FD isolation, TOCTOU-free `fstat` + bounded reads for config & font loading, session-verified `/proc/<pid>/stat` process inspection, ANSI query-amplification caps, Bidi/control label sanitization, paste ESC stripping, and bounded glyph/font/paste/surface buffers.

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
│   ├── boxdraw.rs       # Pixel-exact Unicode box drawing, blocks, shades & braille
│   ├── canvas.rs        # SIMD-friendly ARGB8888 pixel drawing & fast alpha-blending
│   ├── font.rs          # System/config font lookup, cached metrics & glyph cache
│   ├── font_mmap.rs     # Read-only OS page-cache mmap wrapper for TTF files
│   ├── raster.rs        # Analytic signed-area subpixel coverage TTF rasterizer
│   └── topbar.rs        # 28px flat header (CWD, >50ms debounced app, scroll badge)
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

## Memory & CPU Footprint

Measured on Linux `x86_64` (`--release` LTO build, `/proc/<pid>/status` & `/proc/<pid>/smaps_rollup`):

### Binary, CPU & Process Profile

| Metric | Value | Notes |
| :--- | :--- | :--- |
| **Release Binary Size** | `1.2 MiB` | `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, stripped (`.text`: `1.05 MiB`) |
| **Dynamic Shared Libraries** | **3** (`libc`, `libgcc_s`, `libxkbcommon`) | Pure-Rust Wayland wire backend; zero OpenGL/Vulkan/Mesa/GTK/FreeType |
| **OS Threads** | **1** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop (zero background worker threads) |
| **Processes** | **1** + child `$SHELL` | Child runs in an isolated session (`setsid`) with FDs `>= 3` closed |
| **Open File Descriptors** | **~9** | Stdio (`0..2`), Wayland socket, `epoll`, `timerfd`, PTY master + poll dup, `wl_shm` memfd |
| **Idle CPU & Wakeups** | **`0.0%` (`0` wakeups/sec)** | Foreground process timer drops via `TimeoutAction::Drop`; `wl_surface.frame` skips off-workspace draws |
| **Frame Render Time** | **`~0.81–1.15 ms`** | Full `820×540` to `1920×1080` text & box-drawing TUI frame (`> 850 FPS` ceiling on CPU) |
| **ANSI + Scrollback Throughput** | **`~50 ms` / 10k colored lines** | O(1) circular row ring (`grid_top`) avoids full-screen `memmove` on linefeeds |

### Runtime Memory (`VmRSS` / `Pss` / `RssAnon`) Breakdown

| Subsystem | Incremental RSS | Private Heap / Shm (`RssAnon`) |
| :--- | :--- | :--- |
| Base process + shared libs + `mmap` Nerd Font (`MesloLGS`) | `3.12 MiB` | `~212 KiB` (`~2.9 MiB` shared clean file/font pages across instances; `Pss`: `1.31 MiB`) |
| Wayland `wl_shm` pixel buffer (`820×540` `Argb8888`) | `+1.69 MiB` | `+1.69 MiB` (scales with window size: `W × H × 4` bytes) |
| **Active Window Total (Fresh Prompt)** | **`~4.81 MiB` (`VmRSS`)** | **`~1.90 MiB` (`RssAnon`) / `~3.00 MiB` (`Pss`)** |
| Full `3,000`-line Scrollback (`120` cols, trailing spaces trimmed) | `+3.03 MiB` | `+3.03 MiB` (`0 KiB` until lines scroll off-screen; `-61%` vs untrimmed rows) |
