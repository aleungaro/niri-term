# niri-term

A clean, minimal, native Wayland terminal emulator written in Rust, tailored for **niri** (`wl_shm` CPU rendering + `smithay-client-toolkit` + `calloop` + `vte` + `ttf-parser` — 5 direct crates, zero GPU/GTK/FreeType dependencies).

## Features (v1.9.4)

- **Fractional Scaling & Opaque Surface Hint:** Native `wp_fractional_scale_v1` + `wp_viewporter` support (with clean integer-scale fallback when absent) plus `wl_surface.set_opaque_region` so the compositor skips alpha blending beneath the terminal window.
- **Native Wayland Clipboard, Primary Selection & Cursor Shape:** Click-and-drag or double-click word selection auto-publishes to primary selection (`zwp_primary_selection_v1`) for middle-click paste (with clipboard fallback when unavailable), `Ctrl + Shift + C` / `Ctrl + Shift + V` over `wl_data_device`, unwrapped soft-wrap copy across live and scrollback lines, bracketed-paste (`?2004h`) escape-injection sanitization, and compositor-side `CursorShapeManager` (`Text` I-beam over the grid, `Default` arrow over the top bar or mouse-reporting TUIs).
- **CLI Exec & Window Identity Flags:** Run commands directly with `-e <CMD> [ARGS...]` or `-- <CMD> [ARGS...]`, set initial working directory (`-D` / `--working-directory`, with `~/` expansion), window title (`-t` / `--title`), Wayland `app_id` (`--app-id` / `--class`), `--no-topbar`, and `--no-osc52` for `niri` window rules and keybind spawning.
- **12-Byte Packed `Cell` SGR Attributes, Custom Palette & Pure-Rust Unicode:** Full SGR styling (bold, dim, italic, underline, undercurl, strikethrough, hidden, inverse) packed into a 12-byte `Cell`, configurable 16-color ANSI palette (`color0`–`color15`) + `cursor_color`, and pure-Rust Unicode wide (CJK/emoji) and zero-width character handling (`src/term/unicode.rs`).
- **Full Mouse Reporting & Keyboard Ergonomics:** Complete xterm/SGR mouse reporting (`?1000` normal, `?1002` button-motion, `?1003` any-motion, `?1006` SGR) with `Shift` bypass for local selection/paste inside TUI apps, smooth 1:1 touchpad and wheel scrolling, and `Ctrl+<key>` / `Ctrl+Alt+<key>` + non-Latin keyboard layout fixes.
- **Terminal Modes, Cursor Shapes & Escape Sequences:** `DECSCUSR` cursor shapes (`block`, `beam`, `underline` with zero blink timer), `OSC 10`/`11`/`4` dynamic colors, toggleable write-only `OSC 52` clipboard copy (`osc52 = write-only|off`, `--no-osc52`; read `?` queries always ignored), `DEC ?2026` synchronized output (with 100 ms safety timer), `?1004` focus reporting, `?7` autowrap, `?6` origin mode, `ESC ( 0` DEC Special Graphics charset, and a visual `BEL` indicator (header tint or 2 px top-edge flash in `--no-topbar` mode).
- **Dirty-Row Partial Rendering & Zero-Idle-Wakeup Pipeline:** Per-row dirty tracking with partial `wl_surface.damage_buffer` updates (`0.017 ms` 1-row typing frames), automatic `SlotPool` shrinking after large resizes, direct-indexed ASCII + 2 MiB 2-generation glyph cache, read-only `mmap` TrueType loading (`memmap2` + `ttf-parser`), analytic area-coverage rasterizer (`src/render/raster.rs`), `wl_surface.frame` vsync pacing, O(1) circular grid scrolling, lazily allocated trailing-space-trimmed scrollback ring buffer (default `3,000` lines), and `0` idle wakeups/sec.
- **Toggleable Light-Harmonized Top Bar:** Minimal 28 px flat header (`topbar = on|off` or `--no-topbar`) that automatically harmonizes with light and dark backgrounds, displaying the live smart-shortened working directory (`/proc/<pgrp>/cwd`), active foreground commands, `[↑ N]` scrollback offset, and `BEL` flash with zero per-frame heap allocations.
- **Pixel-Exact Box, Block & Braille Drawing (`src/render/boxdraw.rs`):** Procedural integer-aligned rendering for Unicode Box Drawing (`U+2500..=U+257F`, light/heavy/double junctions, rounded corners `╭╮╰╯`, dashes, diagonals), Block Elements & Shades (`U+2580..=U+259F`), and Braille Patterns (`U+2800..=U+28FF`) so `nvim`, `tmux`, `btop`, `lazygit`, and `tree` borders connect with zero seams at any zoom level or fractional/HiDPI scale.
- **Security Hardened:** `#![deny(unsafe_code)]` outside `src/pty.rs` and `src/render/font_mmap.rs`, async-signal-safe `chdir` + `execvpe` + `SYS_close_range` child FD isolation with `RLIMIT_NOFILE`-bounded `close()` fallback, non-blocking (`O_NONBLOCK | O_CLOEXEC | O_NOCTTY`) TOCTOU-free `fstat` + bounded reads for config & font loading (absolute `XDG_CONFIG_HOME` validation; zero-copy `mmap` restricted to non-root processes on `fstatfs`-verified local immutable-safe filesystems for root-owned system fonts, with bounded owned fallback otherwise), finite font metrics & saturating/slice-bounded canvas blitting, finite-coordinate & op-capped TTF outline rasterization, session- and pgrp-verified `/proc/<pid>/stat` process inspection with cached pgrp lookup and rate-limited/capped `/proc` scanning (`500 ms` / `2048` entries), bounded streaming OSC parser (`256 KiB` cap with automatic buffer release), hard terminal grid caps (`1024×512`), toggleable write-only `OSC 52` (`osc52 = write-only|off`, `--no-osc52`, strict RFC 4648 base64), per-read-cycle ANSI query/REP budgets, Bidi/control/NUL sanitization & caps for process/window labels and CLI `--title`/`--app-id`, paste ESC stripping, and non-blocking bounded clipboard pipes (`O_NONBLOCK` + concurrency/timeouts) and glyph/font/paste/surface buffers.

## Module Structure

```text
src/
├── main.rs              # Entry point & calloop event loop wiring
├── cli.rs               # CLI options (-c, -b, -s, -D, -t, --app-id/--class, --no-topbar, --no-osc52, -e/--, -h, -V)
├── config.rs            # Zero-dependency ~/.config/niri-term/config parser (palette, cursor, topbar, osc52, ~/)
├── clipboard.rs         # Selection coordinates, word bounds & paste sanitization
├── input.rs             # Keyboard shortcuts & key/mouse-to-ANSI sequence translation
├── pty.rs               # POSIX PTY lifecycle, pre-fork working dir & foreground process detection
├── term/
│   ├── mod.rs           # 12-byte Cell grid, 1024×512 cap, dirty-row tracking, alt-screen & resize
│   ├── parser.rs        # Bounded streaming vte::Parser wrapper (256 KiB OSC cap & buffer release)
│   ├── history.rs       # Bounded scrollback ring buffer & unwrapped soft-wrap selection extraction
│   ├── ansi.rs          # vte::Perform handler (SGR, DECSCUSR, OSC 10/11/4/52, DEC modes, ESC ( 0)
│   ├── color.rs         # Theme presets & customizable 16/256/TrueColor palette helpers
│   ├── unicode.rs       # Pure-Rust Unicode wide (CJK/emoji) & zero-width character tables
│   └── tests.rs         # Terminal state-machine, SGR, Unicode & scrollback unit tests
├── render/
│   ├── mod.rs           # Dirty-row frame composition (top bar + grid + selection + cursor + BEL)
│   ├── boxdraw.rs       # Pixel-exact Unicode box drawing, blocks, shades & braille
│   ├── canvas.rs        # SIMD-friendly ARGB8888 pixel drawing, italic shear & undercurl
│   ├── font.rs          # System/config font lookup, direct ASCII cache & 2 MiB 2-gen glyph cache
│   ├── font_mmap.rs     # Read-only OS page-cache mmap wrapper for TTF files
│   ├── raster.rs        # Analytic signed-area subpixel coverage TTF rasterizer
│   └── topbar.rs        # Zero-alloc 28px flat header (light/dark harmonized, CWD, app, scroll, BEL)
└── wayland/
    ├── mod.rs              # App coordinator, SlotPool shrink, opaque region & panic-free wl_shm commit
    ├── protocols.rs        # Optional wp_fractional_scale_v1 & wp_viewporter protocol bindings
    ├── clipboard_state.rs  # Bounded non-blocking wl_data_device & zwp_primary_selection_v1 pipes
    ├── pointer_state.rs    # CursorShapeManager, mouse selection, TUI reporting & scroll accumulators
    └── handlers.rs         # smithay-client-toolkit protocol trait implementations

extra/
├── niri-term.1          # Man page (section 1)
├── niri-term.desktop    # Freedesktop desktop entry
├── niri-term.svg        # Application icon
└── PKGBUILD             # Arch Linux package build script
```

## Configuration (`~/.config/niri-term/config`)

Loaded from `$XDG_CONFIG_HOME/niri-term/config` or `~/.config/niri-term/config` (override with `-c` / `--config <PATH>`). All settings are optional, leading `~/` is expanded in `font` paths, and CLI flags always override config values:

```ini
# ~/.config/niri-term/config
background = #181825
foreground = #cdd6f4

# Optional custom 16-color ANSI palette (color0..color7 normal, color8..color15 bright)
# color0  = #45475a
# color1  = #f38ba8
# color2  = #a6e3a1
# color3  = #f9e2af
# color4  = #89b4fa
# color5  = #f5c2e7
# color6  = #94e2d5
# color7  = #bac2de
# color8  = #585b70
# color9  = #f38ba8
# color10 = #a6e3a1
# color11 = #f9e2af
# color12 = #89b4fa
# color13 = #f5c2e7
# color14 = #94e2d5
# color15 = #a6adc8

# Cursor, header bar & clipboard
# cursor_color = #f5e0dc      # auto-adapts to light/dark background when unset
cursor_style = block          # block | beam | underline
topbar = on                   # on | off | true | false
osc52 = write-only            # write-only | on | off | true | false

# Font & layout
# font = ~/.local/share/fonts/JetBrainsMonoNerdFontMono-Regular.ttf
font_size = 15.0              # 9.0..=42.0
scrollback = 3000             # 0..=100000
padding = 8                   # 0..=64 logical px
```

## Build, Run & `niri` Integration

```sh
cargo build --release
./target/release/niri-term --help
./target/release/niri-term --bg dracula --scrollback 5000
./target/release/niri-term -c ~/.config/niri-term/config
./target/release/niri-term -D ~/Projects/niri-term -t "Dev Shell" --app-id niri-term-dev
./target/release/niri-term --no-topbar --app-id niri-term-float -e htop -d 10
./target/release/niri-term -- nvim README.md
```

Example `~/.config/niri/config.kdl` snippet:

```kdl
binds {
    Mod+T { spawn "niri-term"; }
    Mod+Shift+T { spawn "niri-term" "--no-topbar" "--app-id" "niri-term-float" "-D" "~/Projects" "-e" "btop"; }
}

window-rule {
    match app-id=r#"^niri-term-float$"#
    open-floating true
    default-column-width { proportion 0.6; }
    default-window-height { proportion 0.65; }
}
```

### Shortcuts & Mouse Controls

- `Left Click + Drag` / `Double Click`: Select text / select word and auto-copy to Wayland primary selection (hold `Shift` to bypass mouse reporting inside TUI apps)
- `Middle Click`: Paste from Wayland primary selection (falls back to regular clipboard if primary selection is unavailable; `Shift + Middle Click` inside TUI mouse apps)
- `Ctrl + Shift + C`: Copy selected text to Wayland clipboard
- `Ctrl + Shift + V`: Paste from Wayland clipboard
- `Mouse Wheel` / `Touchpad Scroll`: Scroll history (or forward wheel events to `nvim`/`htop`/`tmux`/`less`/`man`)
- `Shift + PageUp` / `Shift + PageDown`: Scroll up / down one page in history
- `Shift + Up` / `Shift + Down`: Scroll up / down 3 lines in history
- `Shift + Home` / `Shift + End`: Jump to oldest history line / live bottom
- `Ctrl + Shift + =` / `Ctrl + Shift + -` / `Ctrl + Shift + 0`: Zoom in / out / reset font size
- `NIRI_TERM_FONT=/path/to/font.ttf`: Override primary monospace font

### Arch Linux Package (`PKGBUILD`)

Install `niri-term` (binary, `.desktop` entry, icon, man page, and license) via `extra/PKGBUILD`:

```sh
cd extra
makepkg -si
```

## Memory & CPU Footprint

Measured on Linux `x86_64` (`v1.9.1` `--release` LTO build, `/proc/<pid>/status` & `/proc/<pid>/smaps_rollup`):

### Binary, CPU & Process Profile

| Metric | Value | Notes |
| :--- | :--- | :--- |
| **Release Binary Size** | `1.4 MiB` | `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, stripped (`.text`: `1.25 MiB`) |
| **Direct Rust Dependencies** | **5 crates** | `libc`, `memmap2`, `smithay-client-toolkit`, `ttf-parser`, `vte` |
| **Dynamic Shared Libraries** | **3** (`libc`, `libgcc_s`, `libxkbcommon`) | Pure-Rust Wayland wire backend; zero OpenGL/Vulkan/Mesa/GTK/FreeType |
| **OS Threads** | **1** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop (zero background worker threads) |
| **Processes** | **1** + child `$SHELL` | Child runs in an isolated session (`setsid`) with FDs `>= 3` closed |
| **Idle CPU & Wakeups** | **`0.0%` (`0` wakeups/sec)** | Timers drop via `TimeoutAction::Drop`; `wl_surface.frame` skips off-workspace draws |
| **Full Frame Render Time** | **`0.65–0.84 ms`** | `0.77 ms` (`820×540` text), `0.84 ms` (`1920×1080` text), `0.65 ms` (`1920×1080` TUI/box) |
| **1-Row Partial Typing Frame** | **`0.017 ms` (`17 µs`)** | Dirty-row `damage_buffer` update on `1920×1080` (colored prompt row + cursor) |
| **VTE + Scrollback Throughput** | **`23.7 ms` (`37.8 MB/s`)** | 10,000 colored lines (`917 KB`) into 3,000-line O(1) circular ring buffer |

### Runtime Memory (`smaps_rollup`) Breakdown

| State | `RSS` | `Pss` | `Pss_Anon` | Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Fresh Process (mmap font, pre-scrollback)** | **`3.31 MiB`** (`3,392 KiB`) | **`1.49 MiB`** (`1,523 KiB`) | **`244 KiB`** | Read-only `mmap` font pages are shared across instances |
| **After `3,000` Full `120`-Col Scrollback Lines** | **`6.35 MiB`** (`6,500 KiB`) | **`4.52 MiB`** (`4,631 KiB`) | **`3.27 MiB`** (`3,352 KiB`) | `+3.04 MiB` incremental (`0 KiB` upfront until lines scroll off-screen; trailing spaces trimmed) |
| **Wayland `wl_shm` Surface Pool** | `+W × H × 4 B` | `+W × H × 4 B` | `+W × H × 4 B` | e.g. `+1.69 MiB` at `820×540` `Argb8888`; `SlotPool` shrinks automatically when resized smaller |
