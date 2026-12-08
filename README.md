# niri-term

A clean, minimal, native Wayland terminal emulator written in Rust, tailored for **niri** (`wl_shm` CPU rendering + `smithay-client-toolkit` + `calloop` + `vte` + `ttf-parser` + `memchr` — 6 direct crates, zero new transitive crates, zero GPU/GTK/FreeType dependencies).

## Features (v1.13.2)

- **Fractional Scaling, Startup `TIOCSWINSZ` Pixel Sync & Opaque Surface Hint:** Native `wp_fractional_scale_v1` + `wp_viewporter` support (with clean integer-scale fallback when absent), cached `viewport.set_destination` / `set_buffer_scale` requests, early cold-start `window.commit()` overlapped with font/PTY startup, skipped pre-configure `update_grid_geometry()` on HiDPI scale events (avoiding redundant startup `SIGWINCH`), guaranteed first-configure `TIOCSWINSZ` pixel-size sync (`ws_xpixel`/`ws_ypixel`), and `wl_surface.set_opaque_region` so the compositor skips alpha blending beneath the terminal window.
- **Native Wayland Clipboard, Primary Selection, Triple-Click & Clickable URLs:** Click-and-drag, double-click word selection, and triple-click full logical-line selection (across soft-wrapped rows) auto-publish to primary selection (`zwp_primary_selection_v1`) for middle-click paste (with clipboard fallback when unavailable), `Ctrl + Shift + C` / `Ctrl + Shift + V` over `wl_data_device`, unwrapped soft-wrap copy across live and scrollback lines, bracketed-paste (`?2004h`) escape-injection sanitization, sparse `OSC 8` hyperlinks & plain-text `http(s)://` URL detection (`Ctrl + Hover` underline + `Shape::Pointer` cursor, `Ctrl + Click` safe launch via `xdg-open` with strict scheme/character validation, rate limiting, concurrency cap, and `0.0`-idle-wakeup child reaping), and compositor-side `CursorShapeManager` (`Text` I-beam over the grid, `Pointer` over hovered URLs, `Default` arrow over the top bar or mouse-reporting TUIs) with idle pointer-motion fast paths.
- **CLI Exec & Window Identity Flags:** Run commands directly with `-e <CMD> [ARGS...]` or `-- <CMD> [ARGS...]`, set initial working directory (`-D` / `--working-directory`, with `~/` expansion), window title (`-t` / `--title`), Wayland `app_id` (`--app-id` / `--class`), `--no-topbar`, and `--no-osc52` for `niri` window rules and keybind spawning.
- **12-Byte Packed `Cell` SGR Attributes, Custom Palette & Pure-Rust Unicode 16.0 Grapheme Widths:** Full SGR styling (bold, dim, italic, underline, undercurl, strikethrough, hidden, inverse, plus clean SGR `58`/`59` underline-color parsing) packed into a 12-byte `Cell`, configurable 16-color ANSI palette (`color0`–`color15`) + `cursor_color`, and pure-Rust Unicode 16.0 display widths with zero-allocation grapheme-cluster width tracking (`VS16` widening, `VS15` narrowing, `ZWJ` emoji sequences, Fitzpatrick skin-tone modifiers, regional-indicator flags, keycaps, and `?2027` mode in `src/term/unicode.rs`).
- **Full Mouse Reporting, Kitty Keyboard Protocol & `modifyOtherKeys`:** Complete xterm/SGR mouse reporting (`?1000` normal, `?1002` button-motion, `?1003` any-motion, `?1006` SGR) with `Shift` bypass for local selection/paste inside TUI apps, smooth 1:1 touchpad and wheel scrolling, Kitty keyboard protocol (`CSI > flags u` / `CSI < u` / `CSI = u` / `CSI ? u` with `CSI u` encoding for `Shift+Enter`, `Ctrl+Enter`, modified `Tab`/`Escape`/`BackSpace` & `Ctrl`/`Alt` keys), xterm `modifyOtherKeys` (`CSI > 4 ; m`), `Shift+Tab` (`\x1b[Z`), primary-screen `Shift+Up`/`Down`/`Home`/`End` forwarding for TUI editors while keeping `Shift+PageUp`/`PageDown` for scrollback, and `Ctrl+<key>` / `Ctrl+Alt+<key>` + non-Latin keyboard layout fixes.
- **Full `xterm-256color` VT Parity & Hardened Synchronized Output:** `DECSCUSR` cursor shapes (`block`, `beam`, `underline` with zero blink timer), `OSC 10`/`11`/`4` dynamic colors, opt-in write-only `OSC 52` clipboard copy (default: `off`; enable via `osc52 = write-only`, override with `--no-osc52`; read `?` queries always ignored), epoch-tracked `DEC ?2026` synchronized output (race-free on back-to-back `?2026l`/`?2026h` frames with a 150 ms safety timer), `?1004` focus reporting, `?7` autowrap, `?6` origin mode, `ESC ( 0` DEC Special Graphics charset, O(1) word-wise inline tab stops (`HT`/`CBT`/`CHT`/`HTS`/`TBC`), `IL`/`DL`, `HPR`/`VPR`, `IRM` (`CSI 4 h/l`), `DECSTR` (`CSI ! p`), separated `?47`/`?1047`/`?1048`/`?1049` alt-screen & saved-cursor states, `CSI 18 t` / `DECXCPR` (`CSI ? 6 n`) / `XTVERSION` (`CSI > q`) / `DECRQM` queries, and a debounced visual `BEL` indicator (header tint or 2 px top-edge flash in `--no-topbar` mode).
- **Double-Buffered Dirty-Row SWAR Rendering & True `0.0` Idle Wakeups Pipeline:** Persistent 2-slot `SlotPool` buffer ring with buffer-age dirty union (eliminating full-screen fallback repaints on double-buffered compositors while bounding total SHM memory to `256 MiB` and `2` in-flight buffers), per-row dirty tracking with strictly cell-clipped branchless 32-bit SWAR glyph blitting (auto-vectorized SSE2 + uniform solid-BG fast path) and lazy 1-pass pre-dilated `ascii_bold_cache` + inline `sqrtss` anti-aliased topbar controls, zero-allocation `render_frame_into` damage reuse and hoisted selection bounds, no-op `configure`/zoom filtering and 1-row/0-row focus switch repaints (0 rows dirtied for Beam/Underline cursors), conditional Wayland socket flushing, lazy `SlotPool` allocation on first compositor configure with unreleased-buffer-safe `2.5×` shrink hysteresis, compact `24 B` `RasterizedGlyph` direct-indexed ASCII + 2 MiB 2-generation glyph cache (reclaiming map buckets via `mem::take` on zoom/scale), read-only `mmap` TrueType loading (`memmap2` + `ttf-parser`), analytic area-coverage rasterizer (`src/render/raster.rs`), `wl_surface.frame` vsync pacing, SIMD `memchr`-accelerated `BoundedVteParser` CSI span coalescing + outlined `Terminal::print` ASCII fast path + cached `Pen` colors + branchless O(1) circular grid scrolling + `unicode::char_width` fast-range early-outs, lazily allocated trailing-space-trimmed scrollback ring buffer with eviction slot reuse (default `3,000` lines, hard `8M`-cell / `~96 MiB` cap, `scrollback.shrink_to_fit()` reclaiming `96.0%` of scrollback `Pss_Anon` on `CSI 3 J` / `ESC c`), and true `0.0` idle wakeups/sec even inside idle `nvim`/`tmux`/`ssh`/`less` via foreground-poll timer backoff (`150 ms → 500 ms → 500 ms → Drop`) and skipped `/proc/<pid>/cwd` reads in `--no-topbar` mode.
- **Toggleable Light-Harmonized Top Bar & Native Headerbar Controls:** Minimal 28 px flat header (`topbar = on|off` or `--no-topbar`) that automatically harmonizes with light and dark backgrounds, displaying the live smart-shortened working directory (`/proc/<pgrp>/cwd`), active foreground commands, `[↑ N]` scrollback offset, `BEL` flash, and an anti-aliased HiDPI-crisp right-aligned close button (`×`) with hover/press/cancel-on-drag-off states and zero per-frame heap allocations. Supports standard Wayland/niri `xdg_toplevel` headerbar interactions: left-drag to move (`xdg_toplevel.move`), double-click to toggle maximize (when advertised by compositor `wm_capabilities`), and right-click for the compositor window menu (`xdg_toplevel.show_window_menu`).
- **Pixel-Exact Box, Block & Braille Drawing (`src/render/boxdraw.rs`):** Procedural integer-aligned rendering for Unicode Box Drawing (`U+2500..=U+257F`, light/heavy/double junctions, rounded corners `╭╮╰╯`, dashes, diagonals), Block Elements & Shades (`U+2580..=U+259F`), and Braille Patterns (`U+2800..=U+28FF`) so `nvim`, `tmux`, `btop`, `lazygit`, and `tree` borders connect with zero seams at any zoom level or fractional/HiDPI scale.
- **Security Hardened:** `#![deny(unsafe_code)]` outside `src/pty.rs` and `src/render/font_mmap.rs`, async-signal-safe `chdir` + `execvpe` + `SYS_close_range` child FD isolation with `RLIMIT_NOFILE`-bounded `close()` fallback, non-blocking (`O_NONBLOCK | O_CLOEXEC | O_NOCTTY`) TOCTOU-free `fstat` + bounded reads for config & font loading (absolute `XDG_CONFIG_HOME` validation; zero-copy `mmap` restricted to non-root processes on `fstatfs`-verified local immutable-safe filesystems excluding `overlayfs` with `MmapOptions::len` pinning for root-owned system fonts, with bounded owned fallback otherwise), hard `256 MiB` `MAX_SHM_POOL_BYTES` / 2-in-flight-buffer `SlotPool` cap preventing withheld-release OOM/`i32` overflow, finite non-negative pointer hit-testing (`is_over_topbar` & `is_over_close_button`), finite font metrics & saturating/slice-bounded canvas blitting, finite-coordinate & op-capped TTF outline rasterization, session- and pgrp-verified `/proc/<pid>/stat` process inspection with cached pgrp lookup and rate-limited/capped `/proc` scanning (`500 ms` / `2048` entries), bounded streaming OSC parser (`256 KiB` cap with automatic buffer release), hard terminal grid (`1024×512`) and scrollback cell (`8M` cells / `~96 MiB`) caps, opt-in write-only `OSC 52` (default: `off`; enable via `osc52 = write-only`, override with `--no-osc52`, strict RFC 4648 base64), per-read-cycle ANSI query/REP/tab-stepping budgets, Bidi/control/NUL sanitization & caps for process/window labels and CLI `--title`/`--app-id`, paste ESC stripping, and non-blocking bounded clipboard pipes (`O_NONBLOCK` + concurrency/timeouts) and glyph/font/paste/surface buffers.

## Module Structure

```text
src/
├── main.rs              # Entry point & calloop event loop wiring
├── cli.rs               # CLI options (-c, -b, -s, -D, -t, --app-id/--class, --no-topbar, --no-osc52, -e/--, -h, -V)
├── config.rs            # Zero-dependency ~/.config/niri-term/config parser (palette, cursor, topbar, osc52, ~/)
├── clipboard.rs         # Selection coordinates, word bounds & paste sanitization
├── input.rs             # Keyboard shortcuts, Kitty CSI u / modifyOtherKeys & key/mouse-to-ANSI translation
├── pty.rs               # POSIX PTY lifecycle, pre-fork working dir & foreground process detection
├── term/
│   ├── mod.rs           # 12-byte Cell grid, cached Pen colors, grapheme width tracking, O(1) tab stops & alt-screen
│   ├── parser.rs        # SIMD memchr-accelerated bounded streaming vte::Parser (CSI span coalescing, 256 KiB OSC cap)
│   ├── history.rs       # Bounded scrollback ring buffer (8M-cell cap, slot reuse, shrink_to_fit) & soft-wrap copy
│   ├── ansi.rs          # vte::Perform handler (outlined ASCII print fast path, xterm-256color VT parity, Kitty/OSC)
│   ├── color.rs         # Theme presets & customizable 16/256/TrueColor palette helpers
│   ├── unicode.rs       # Pure-Rust Unicode 16.0 display widths (fast-range early-outs) & grapheme helpers
│   └── tests.rs         # Terminal state-machine, SGR, Unicode & scrollback unit tests
├── render/
│   ├── mod.rs           # Dirty-row frame composition (zero-alloc render_frame_into, solid-BG SWAR glyphs, top bar, BEL)
│   ├── boxdraw.rs       # Pixel-exact Unicode box drawing, blocks, shades & braille
│   ├── canvas.rs        # Branchless 32-bit SWAR SSE2 ARGB8888 pixel blending, undercurl & inline-sqrt AA close icon
│   ├── font.rs          # System/config font lookup, 24 B RasterizedGlyph, ASCII + lazy bold cache & 2 MiB 2-gen cache
│   ├── font_mmap.rs     # Read-only OS page-cache mmap wrapper for immutable-safe local TTF files
│   ├── raster.rs        # Analytic signed-area subpixel coverage TTF rasterizer
│   └── topbar.rs        # Zero-alloc 28px flat header (light/dark harmonized, CWD, app, scroll, BEL, close button)
├── url.rs               # Safe http(s):// URL validation, logical-line link detection & xdg-open launcher
└── wayland/
    ├── mod.rs              # App coordinator, 2-slot SlotPool ring (256 MiB cap, age dirty union), opaque region & commit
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
# osc52 = write-only          # default: off; opt-in: write-only | on | off | true | false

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

- `Left Click + Drag` / `Double Click` / `Triple Click`: Select text / select word / select full logical (soft-wrapped) line and auto-copy to Wayland primary selection (hold `Shift` to bypass mouse reporting inside TUI apps)
- `Ctrl + Hover` / `Ctrl + Click`: Underline clickable `OSC 8` hyperlinks and plain-text `http(s)://` URLs with a pointer cursor and open safely via `xdg-open` on release (drag off before release to cancel)
- `Top Bar Close Button (×)`: Click to close the window cleanly (drag off before releasing to cancel)
- `Top Bar Left Drag` / `Double Click` / `Right Click`: Interactive window move (`xdg_toplevel.move`), toggle maximize (when supported by compositor `wm_capabilities`), or open the compositor window menu (`xdg_toplevel.show_window_menu`)
- `Middle Click`: Paste from Wayland primary selection (falls back to regular clipboard if primary selection is unavailable; `Shift + Middle Click` inside TUI mouse apps)
- `Ctrl + Shift + C`: Copy selected text to Wayland clipboard
- `Ctrl + Shift + V`: Paste from Wayland clipboard
- `Mouse Wheel` / `Touchpad Scroll`: Scroll history (or forward wheel events to `nvim`/`htop`/`tmux`/`less`/`man`)
- `Shift + PageUp` / `Shift + PageDown`: Scroll up / down one page in history
- `Shift + Up` / `Shift + Down`: Scroll up / down 3 lines in history (forwarded as CSI-modified keys on alternate screen or when a TUI enables Kitty keyboard / `modifyOtherKeys`)
- `Shift + Home` / `Shift + End`: Jump to oldest history line / live bottom (forwarded as CSI-modified keys on alternate screen or when a TUI enables Kitty keyboard / `modifyOtherKeys`)
- `Ctrl + Shift + =` / `Ctrl + Shift + -` / `Ctrl + Shift + 0`: Zoom in / out / reset font size
- `NIRI_TERM_FONT=/path/to/font.ttf`: Override primary monospace font

### Arch Linux Package (`PKGBUILD`)

Install `niri-term` (binary, `.desktop` entry, icon, man page, and license) via `extra/PKGBUILD`:

```sh
cd extra
makepkg -si
```

## Memory & CPU Footprint

Measured on Linux `x86_64` (`Intel Core i7-9750H`, `rustc 1.100.1`, standalone `v1.13.2` `--release` LTO build with zero `libtest` overhead; see [BENCHMARKS.md](BENCHMARKS.md) for the full suite, methodology, and `v1.9.1 → v1.11.0 → v1.12.1 → v1.13.0 → v1.13.1 → v1.13.2` progression):

### Binary, CPU & Process Profile

| Metric | Value | Notes |
| :--- | :--- | :--- |
| **Release Binary Size (`v1.13.2`)** | `1.39 MiB` (`1,456,952 B`) | `lto = "fat"`, dep `opt-level = "s"`, `codegen-units = 1`, `panic = "abort"`, stripped (`size` `.text`: `1.33 MiB`, ELF `.text`: `1.08 MiB`, `.bss`: `2.5 KiB`; **`-3.7 KiB`** vs `v1.13.1`, `render_row` **`-67.1%`** to `12.1 KiB` with `520 B` stack frame) |
| **Direct Rust Dependencies** | **6 crates** | `libc`, `memchr`, `memmap2`, `smithay-client-toolkit`, `ttf-parser`, `vte` (`0` new transitive crates) |
| **Dynamic Shared Libraries** | **3** (`libxkbcommon`, `libgcc_s`, `libc`) | Pure-Rust Wayland wire backend; `libm.so.6` eliminated in `v1.12.1` (inline `sqrtss`); zero OpenGL/Vulkan/Mesa/GTK/FreeType |
| **OS Threads** | **1** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop (zero background worker threads) |
| **Processes** | **1** + child `$SHELL` | Child runs in an isolated session (`setsid`) with FDs `>= 3` closed |
| **Cold Startup (`--version` / Init)** | **`1.05 ms`** / **`0.19 ms`** font / **`5.99 µs`** grid | Median of 20 `--version` execs (`0.98 ms` min); `FontRenderer::with_font(15.0, None)` (`0.14 ms` min); `Terminal::with_config(120, 40)` (`5.85 µs` min; lazy boxed `HyperlinkStore`/`SavedScreen`, `0` RNG syscalls) |
| **Idle CPU & Wakeups** | **`0.0%` (`0.0` wakeups/sec)** | Foreground-poll timer backoff (`150 ms → 500 ms → 500 ms → Drop`) even inside idle `nvim`/`tmux`/`ssh`/`less`; bounded URL reap timer drops cleanly; skipped `/proc/<pid>/cwd` in `--no-topbar` mode; skipped full redraws on focus switch / no-op `configure`; `wl_surface.frame` skips off-workspace draws |
| **Full Frame Render Time** | **`0.28 ms`** (`820×540`) / **`0.67–1.04 ms`** (`1080p`) | Median of 100 frames (warm cache, L1i-resident `12.1 KiB` `render_row`, solid-BG SWAR SSE2 blitting + pre-dilated bold cache): `0.28 ms` (`820×540` text, `-2.8%` same-clock A/B vs `v1.13.1`), `0.67 ms` (`1920×1080` TUI/box+emoji), `1.04 ms` (`1920×1080` 6,156-glyph dense bold text, `-1.5%` A/B) |
| **Partial Dirty Repaint** | **`11.1 µs`** (`1080p` 1-row) / **`9.4 µs`** (hover) / **`35.8 µs`** (`4K` `2.0×`) | Zero-alloc `render_frame_into` + `24 B` `RasterizedGlyph` + `520 B` stack frame (0 stack probe): 1-row colored-prompt typing (`11.1 µs` at `1080p`, `-3.2%` same-clock A/B vs `v1.13.1`; `11.4 µs` with active URL hover; `35.8 µs` at `3840×2160` `2.0×` HiDPI) and topbar-only close-button hover (`9.4 µs`, `8.6 µs` min) |
| **VTE + `OSC 8` Throughput** | **`91.8 MB/s`** (SGR) / **`97.0 MB/s`** (ASCII) / **`115.4 MB/s`** (TUI) / **`75.8–82.8 MB/s`** (`OSC 8`) | Pre-packed `Pen::eff_cell` (3-insn / 0-spill ASCII store) + inlined `Perform::print` + `O(1)` ref-counted `HyperlinkStore`: `9.69 ms` (`91.8 MB/s`, `+4.6%` A/B vs `v1.13.1`) on 10k colored SGR (`890 KB`), `8.25 ms` (`97.0 MB/s`, `99.1 MB/s` peak, `+2.7%` A/B) plain ASCII (`800 KB`), `4.34 ms` (`115.4 MB/s`) Unicode/emoji TUI (`500 KB`), `0.063 ms/frame` (`15,797 FPS`, `+6.3%` A/B) alt-screen, and **`75.8–82.8 MB/s`** across `OSC 8` hyperlink streams with full `grid_op_budget` enforcement |

### Runtime Memory (`smaps_rollup`) Breakdown

| State | `RSS` | `Pss` | `Pss_Anon` | Notes |
| :--- | :--- | :--- | :--- | :--- |
| **Fresh `120×40` (host `mmap` font)** | **`~3.1–3.4 MiB`** | **`~1.4 MiB`** | **`~268 KiB`** (`~228 KiB` cold) | Read-only `mmap` (`uid 0` local FS) shares font pages across instances; `12 B` `Cell`, `24 B` `RasterizedGlyph`, `12 B` `GraphemeState`, `680 B` `Terminal` (`-272 B` vs `v1.13.0`), `0 B` `OSC 8` heap until first link |
| **Fresh `120×40` (warm ASCII, `Owned` font copy)** | **`6.05 MiB`** (`6,196 KiB`) | **`4.20 MiB`** (`4,296 KiB`) | **`3.07 MiB`** (`3,144 KiB`) | Standalone `smaps_rollup` under user-namespace/non-root font fallback (`2,876 KiB` `MesloLGS` copy + `268 KiB` grid/glyphs/runtime; `1,152 KiB` `Pss_File`, `0 KiB` `Pss_Shmem`; **`-47 KiB` `PSS`** vs `v1.13.1`) |
| **After `3,000` Full `120`-Col Scrollback Lines** | **`10.27 MiB`** (`10,516 KiB`) | **`8.41 MiB`** (`8,616 KiB`) | **`7.29 MiB`** (`7,464 KiB`) | `+4.22 MiB` (`+4,320 KiB` PSS / `+4,320 KiB` `Pss_Anon`) worst-case full 120-col delta (`0 KiB` upfront until lines scroll off-screen; trailing spaces trimmed) |
| **After `CSI 3 J` (`scrollback.shrink_to_fit()`)** | **`6.22 MiB`** (`6,372 KiB`) | **`4.37 MiB`** (`4,472 KiB`) | **`3.24 MiB`** (`3,320 KiB`) | **`-4.05 MiB` (`-4,144 KiB`, `95.9%`) `Pss_Anon` immediately reclaimed** (`scrollback.len() == 0`, `capacity() == 0`) |
| **Wayland `wl_shm` Surface Pool** | `+W × H × 4 B` | `+W × H × 4 B` | `+W × H × 4 B` | Lazy 2-slot double-buffered `SlotPool` ring on first configure (e.g. `+1.69 MiB`/slot at `820×540` `Argb8888`, hard `256 MiB` `MAX_SHM_POOL_BYTES` cap, `2.5×` shrink hysteresis) |
