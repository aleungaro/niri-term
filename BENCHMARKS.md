# niri-term v1.11.0 Performance Benchmarks

Comprehensive, reproducible release performance measurements for **`niri-term` `v1.11.0`**, measured directly inside a standalone compiled `--release` binary (identical production compiler flags, zero `libtest` harness overhead).

---

## 1. Environment & Build Configuration

| Property | Value |
| :--- | :--- |
| **Version** | `niri-term v1.11.0` |
| **CPU** | Intel(R) Core(TM) i7-9750H @ 2.60 GHz (6 cores / 12 threads, 0.80–4.50 GHz) |
| **Architecture** | `x86_64` |
| **Kernel** | `Linux 7.3.4-arch1-Watanare-DHH-Is-A-Fascist-T2-2-t2` |
| **Compiler** | `rustc 1.100.1 (20ddd0171 2026-11-25) (Arch Linux rust 1:1.100.1-1)` |
| **Release Profile** | `opt-level = 3` (crate), `opt-level = "s"` (deps), `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` |
| **Primary Font** | `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2.81 MiB`) at `15.0 px` (`9×19 px` cell at `1.0×`, `18×38 px` at `2.0×`) |
| **Filesystem** | `btrfs` (`0x9123683E`) |

### Methodology

- All CPU, startup, VT parser, renderer, and `/proc/self/smaps_rollup` measurements ran in a standalone `--release` executable built with the exact `[profile.release]` settings from `Cargo.toml` (`cargo build --release --offline --locked`), with no `libtest` runner in memory.
- Memory measurements ran in a fresh, isolated process invocation (`--bench-mem`) stored on `btrfs` (ensuring binary pages are accounted under `Pss_File` with `0 KiB` `Pss_Shmem`), with no prior benchmark allocations polluting the allocator.
- Timing benchmarks use `std::time::Instant` (and `time.perf_counter()` for subprocess `--version` exec), warmup iterations before measurement, `std::hint::black_box` to prevent dead-code elimination, and report both **median** and **min** across repeated runs.
- Throughput rates are reported in both decimal **MB/s** (`10^6 B/s`) and binary **MiB/s** (`2^20 B/s`).

---

## 2. Binary Size & Dynamic Linkage

### ELF Size Comparison

| Build Variant | File Size | `size` `.text` | `size` `.data` | `size` `.bss` | `.eh_frame` + `.eh_frame_hdr` | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Standard `--release`** (`target/release/niri-term`) | **`1,373,328 B`** (`1.31 MiB`) | `1,313,498 B` (`1.25 MiB`) | `56,568 B` (`55.2 KiB`) | `4,216 B` (`4.1 KiB`) | `71,408 B` + `12,804 B` (`82.2 KiB`) | Exact ELF `.text` code section: `1,053,856 B` (`1.01 MiB`); `.rodata`: `86,806 B`; `.data.rel.ro`: `52,224 B` |
| **`extra/PKGBUILD`** (`RUSTFLAGS="-C force-unwind-tables=no"`) | **`1,373,328 B`** (`1.31 MiB`) | `1,313,498 B` (`1.25 MiB`) | `56,568 B` (`55.2 KiB`) | `4,216 B` (`4.1 KiB`) | `71,408 B` + `12,804 B` (`82.2 KiB`) | `0 B` delta on `rustc 1.100.1`: `panic = "abort"` already omits crate unwind tables by default (remaining `.eh_frame` comes from precompiled `libstd`/CRT); flag still guards against `/etc/makepkg.conf` overrides |

### Direct Crates & Linked Shared Libraries (`readelf -d` / `ldd`)

- **Direct Rust Dependencies (5 crates):** `libc`, `memmap2`, `smithay-client-toolkit`, `ttf-parser`, `vte`.
- **Direct `DT_NEEDED` Shared Libraries (4):**
  - `libxkbcommon.so.0` (Wayland keyboard layout / keymap handling)
  - `libgcc_s.so.1` (low-level runtime support)
  - `libm.so.6` (glibc math routines for undercurl & anti-aliased geometry)
  - `libc.so.6` (glibc)
- **Zero GUI / GPU / Font Stack Dependencies:** No OpenGL, Vulkan, EGL, Mesa, GTK, Qt, Pango, Cairo, HarfBuzz, or FreeType.

---

## 3. Cold Startup & Initialization

| Benchmark | Runs | Median | Min | Notes |
| :--- | :---: | ---: | ---: | :--- |
| **`./target/release/niri-term --version` (exec wall-clock)** | 20 (2 warmup) | **`1.39 ms`** (`1,394.66 µs`) | **`1.13 ms`** (`1,130.97 µs`) | Full kernel `fork`/`exec`, dynamic linker, CLI parse, stdout write, exit |
| **`FontRenderer::with_font(15.0, None)`** | 10 | **`0.68 ms`** (`677.11 µs`) | **`0.64 ms`** (`639.65 µs`) | Font discovery + `2.81 MiB` `MesloLGSNerdFontMono-Regular.ttf` load + `ttf-parser::Face::parse` + metric calculation (measured under user-namespace `Owned` read fallback; zero-copy host `mmap` avoids the `2.81 MiB` copy) |
| **`Terminal::with_config(120, 40, ..., 3_000)`** | 100 (5 warmup) | **`21.05 µs`** (`0.021 ms`) | **`21.02 µs`** (`0.021 ms`) | `4,800 × 12 B` live grid (`57.6 KiB`) + inline tab stops + `0 B` upfront scrollback allocation |

---

## 4. VT Parser & Terminal Throughput

Measured with `BoundedVteParser` + `Terminal` (`120×40`, `3,000`-line scrollback ring buffer), fed in `16 KiB` PTY-sized chunks (`reset_read_budget()` per chunk), **7 timed iterations after 2 warmups**:

| Workload | Payload Size | Median Time | Min Time | Median Throughput | Peak Throughput | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Colored SGR log stream** (`10,000` ANSI-colored lines) | `890,000 B` (`869.1 KiB`) | **`13.26 ms`** | **`12.69 ms`** | **`67.14 MB/s`** (`64.03 MiB/s`) | **`70.16 MB/s`** (`66.91 MiB/s`) | `BoundedVteParser` CSI span coalescing + O(1) ring scrolling into 3,000-line scrollback |
| **Plain ASCII bulk flood** (`10,000` plain lines) | `800,000 B` (`781.3 KiB`) | **`12.74 ms`** | **`12.50 ms`** | **`62.78 MB/s`** (`59.87 MiB/s`) | **`64.01 MB/s`** (`61.05 MiB/s`) | `80 B`/line raw ASCII throughput with scrollback eviction |
| **`agy`-style TUI Unicode/Emoji/Grapheme stream** | `500,175 B` (`488.5 KiB`) | **`5.59 ms`** | **`5.51 ms`** | **`89.54 MB/s`** (`85.39 MiB/s`) | **`90.78 MB/s`** (`86.57 MiB/s`) | Box-drawing (`╭─╮│╰╯├┤`), `⚠️` (VS16), `👨‍💻` (ZWJ), `👍🏽` (skin tone), `🇺🇸` (flags), `🛠` (text-default pictograph), Braille spinners (`⠋..⠏`), 256/TrueColor SGR, `CSI ? 2026 h/l` |
| **Alt-screen TUI full redraw loop** (`200` frames × `40×120`) | `1,796,600 B` (`8,983 B`/frame) | **`19.23 ms`** total (**`0.096 ms/frame`**) | **`19.16 ms`** total (**`0.096 ms/frame`**) | **`10,398 FPS`** (`93.41 MB/s`) | **`10,438 FPS`** (`93.76 MB/s`) | `CSI ? 1049 h`, then 200× (`CSI ? 2026 h` + `CSI 2 J` + `CSI H` + bordered Unicode/emoji 40×120 TUI + `CSI ? 2026 l`) |

---

## 5. Software Renderer Latency

Measured via `render_frame_into` with reused `damage_buf` (zero per-frame heap allocations) and warm glyph cache, **100 timed frames after 10 warmup frames**, at `15.0 px` font size with top bar enabled and `8 px` logical padding:

| Scenario | Resolution & Scale | Grid (`cols×rows`) | Median | Min | Theoretical FPS (Median) | Notes |
| :--- | :--- | :---: | ---: | ---: | ---: | :--- |
| **Full text frame (default window)** | `820×540` (`1.0×`) | `89×26` | **`0.56 ms`** (`559.84 µs`) | **`0.52 ms`** (`520.24 µs`) | `1,786 FPS` | Full repaint (`DirtyState::all` + topbar) with dense colored & bold ASCII text, cell-clipped glyph blitting |
| **Full text frame (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`1.50 ms`** (`1,500.87 µs`) | **`1.40 ms`** (`1,397.03 µs`) | `666 FPS` | Full repaint across all `54` rows of dense colored + bold (double-blitted) cell-clipped text (`~6,100` glyphs/frame) |
| **Full TUI frame (1080p box + emoji/grapheme)** | `1920×1080` (`1.0×`) | `211×54` | **`0.84 ms`** (`835.55 µs`) | **`0.81 ms`** (`808.24 µs`) | `1,197 FPS` | Procedural `boxdraw.rs` borders/blocks/shades/Braille + `⚠️ 👨‍💻 👍🏽 🇺🇸 🛠` graphemes + SGR colors |
| **1-row partial dirty typing frame (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`17.00 µs`** (`0.017 ms`) | **`16.57 µs`** (`0.017 ms`) | `58,824 FPS` | Dirty-row partial repaint (`1` colored prompt row + block cursor, `dirty_topbar = false`, coalesced `DamageRect`) |
| **Topbar-only close-button hover repaint (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`11.11 µs`** (`0.011 ms`) | **`10.09 µs`** (`0.010 ms`) | `90,009 FPS` | `DirtyState::default()` + `dirty_topbar = true`, alternating `Normal`/`Hovered` anti-aliased `×` button (`0` grid rows touched) |
| **1-row partial dirty typing frame (4K HiDPI)** | `3840×2160` (`2.0×`) | `211×54` | **`45.15 µs`** (`0.045 ms`) | **`44.51 µs`** (`0.045 ms`) | `22,148 FPS` | `scale_120 = 240` (`18×38 px` cells, 4× pixel area per row vs 1080p), still `< 0.05 ms` (`< 0.3%` of a `16.67 ms` 60 Hz frame) |

---

## 6. Memory Footprint (`smaps_rollup`) & Runtime Guarantees

### Verified Compact Data Structures & Idle Design

| Guarantee | Verified Value | Details |
| :--- | :--- | :--- |
| **`size_of::<Cell>()`** | **`12 B`** | `char` (4 B) + `fg: Rgb` (3 B) + `bg: Rgb` (3 B) + `flags: u16` (2 B), zero padding |
| **`size_of::<RasterizedGlyph>()`** | **`24 B`** | `xmin`/`ymin` (`i16`) + `width`/`height` (`u16`) + `Box<[u8]>` (16 B) |
| **OS Threads** | **`1`** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop; zero background worker threads |
| **Idle Wakeups/sec** | **`0.0`** | `next_foreground_poll_action` backs off (`150 ms → 500 ms → 500 ms → TimeoutAction::Drop`) even inside idle `nvim`/`tmux`/`ssh`/`less`; `bell` and `sync` timers are one-shot `Drop`; no cursor blink timer; `wl_surface.frame` skips off-workspace draws |

### Standalone `--release` `smaps_rollup` Breakdown (`120×40` Terminal, No `libtest`)

Measured on `btrfs` (`Pss_Shmem = 0 KiB` across all states) with `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2,875.3 KiB`).

> **Note on `mmap` vs `Owned` font backing:** For `SIGBUS`/aliasing safety, `src/render/font_mmap.rs` zero-copy `mmap`s a font only when `meta.uid() == 0 && (mode & 0o022) == 0 && geteuid() != 0` on an allowlisted local filesystem (`btrfs`, `ext4`, `xfs`, etc.), and falls back to a bounded heap copy (`FontBacking::Owned`) otherwise. Inside a rootless Linux user-namespace sandbox, root-owned host files appear as `nobody` (`uid 65534`), exercising the safe `Owned` fallback (`+2,876 KiB` `Pss_Anon`). Both the exact measured `Owned`-fallback figures and the corresponding host `mmap` delta (`-2,876 KiB` private anonymous memory, moved to shared OS page cache) are shown below.

| State | `RSS` | `PSS` | `Pss_Anon` | `Pss_File` | Delta vs Fresh (`PSS` / `Pss_Anon`) | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Fresh `120×40` (warm ASCII glyphs, `Owned` font copy)** | `6,528 KiB` (`6.38 MiB`) | `4,174 KiB` (`4.08 MiB`) | `3,168 KiB` (`3.09 MiB`) | `1,006 KiB` (`0.98 MiB`) | — | `3,168 KiB` `Pss_Anon` = `2,876 KiB` owned `MesloLGS` copy + **`292 KiB`** terminal grid (`57.6 KiB`), 95 warm ASCII glyphs, and runtime heap |
| **Fresh `120×40` (host `uid 0` `mmap` font)** | `~3.3–3.6 MiB` | **`~1.5 MiB`** | **`~292 KiB`** (`244 KiB` cold) | shared OS page cache | `-2,876 KiB` `Pss_Anon` | On a normal host session, `MesloLGSNerdFontMono-Regular.ttf` is `MAP_PRIVATE` `PROT_READ` (`0 KiB` `Pss_Anon`, shared across all `niri-term` windows) |
| **Full `3,000`-line scrollback (worst-case `120` non-space cols/line)** | `10,908 KiB` (`10.65 MiB`) | `8,554 KiB` (`8.35 MiB`) | `7,484 KiB` (`7.31 MiB`) | `1,070 KiB` (`1.04 MiB`) | **`+4,380 KiB` / `+4,316 KiB`** (`+4.21 MiB`) | Matches exact theoretical worst case `3,000 × 120 × 12 B = 4,320,000 B` (`4,218.75 KiB`) + `VecDeque`/`Box<[Cell]>` metadata; real-world lines with trailing spaces trimmed use less (~`3.0 MiB`) |
| **After `CSI 3 J` (`scrollback.shrink_to_fit()`)** | `6,812 KiB` (`6.65 MiB`) | `4,458 KiB` (`4.35 MiB`) | `3,336 KiB` (`3.26 MiB`) | `1,122 KiB` (`1.10 MiB`) | **`-4,096 KiB` / `-4,148 KiB` reclaimed** | Verified `scrollback.len() == 0` and `scrollback.capacity() == 0`; **`96.1%`** of scrollback anonymous pages immediately returned to the OS |
| **Wayland `wl_shm` surface pool** | `+W × H × 4 B` | `+W × H × 4 B` | `+W × H × 4 B` | `0` | Lazy on first `configure` | e.g., `+1.69 MiB` at `820×540` `Argb8888`; `SlotPool` shrinks automatically with `2.5×` hysteresis |

---

## 7. Performance Progression (`v1.9.1` → `v1.9.5` → `v1.11.0`)

| Metric | `v1.9.1` | `v1.9.5` | `v1.11.0` | Change / Drivers |
| :--- | :--- | :--- | :--- | :--- |
| **Release Binary Size** | `1.4 MiB` (`lto = "thin"`) | `1.28 MiB` (`1,344,088 B`) | **`1.31 MiB`** (`1,373,328 B`) | `+28.6 KiB` (`+2.2%`) over `v1.9.5` while adding topbar close button & headerbar interactions (`v1.10.0`), Unicode 16.0 grapheme widths, Kitty keyboard + `modifyOtherKeys`, full `xterm-256color` VT parity, and cell-clipped blitting |
| **Colored SGR VTE Throughput** (`10k` lines) | `23.7 ms` (`37.8 MB/s`) | `15.9–18.6 ms` (`48.2–56.5 MB/s`) | **`13.26 ms` med / `12.69 ms` min** (**`67.1–70.2 MB/s`**) | **+78% faster than `v1.9.1`** via `BoundedVteParser` CSI span coalescing, branchless O(1) ring scroll, and zero-alloc inline grapheme tracking |
| **`agy`-style TUI Unicode/Emoji Stream** | — | — | **`5.59 ms` med** (**`89.5 MB/s`**) | New in `v1.11.0`: pure-Rust Unicode 16.0 tables + inline VS16/ZWJ/modifier/RI grapheme tracking (`0` heap allocs) |
| **Alt-Screen `200`-Frame TUI Redraw Loop** | — | — | **`0.096 ms/frame`** (**`10,398 FPS`**) | New in `v1.11.0`: epoch-tracked `DEC ?2026` synchronized output + fast `CSI 2 J`/`CSI H` |
| **Full Frame Render (`820×540` text)** | `0.77 ms` | `0.62–0.66 ms` | **`0.56 ms` med / `0.52 ms` min** | **-27% latency vs `v1.9.1`** even with strict cell-clipped glyph blitting |
| **Full Frame Render (`1920×1080` TUI/box)** | `0.65 ms` | `0.44–0.46 ms` | **`0.84 ms` med / `0.81 ms` min** | `v1.11.0` benchmark adds dense multi-pane emoji/grapheme cells + strict cell-clipped blitting alongside procedural `boxdraw.rs` |
| **Full Frame Render (`1920×1080` text)** | `0.84 ms` | `0.68–0.70 ms` | **`1.50 ms` med / `1.40 ms` min** | `v1.11.0` benchmark renders 54 dense bold+colored rows (`~6,100` glyphs/frame) with strict cell-clipped blitting (`blend_bitmap_clipped`) to eliminate NerdFont/italic bleed |
| **1-Row Partial Dirty Typing (`1920×1080`)** | `17 µs` | `3 µs` (short prompt) | **`17.0 µs` med** (55-char colored+bold prompt) | Sub-`20 µs` (`> 58,000 FPS` theoretical); `45.2 µs` at `4K` (`3840×2160` `2.0×` HiDPI) |
| **Topbar-Only Close-Button Hover (`1920×1080`)** | — | — | **`11.1 µs` med / `10.1 µs` min** | New in `v1.10.0`/`v1.11.0`: zero-alloc anti-aliased `×` hover repaint with `0` grid rows dirtied |
| **Core Struct Sizes (`Cell` / `RasterizedGlyph`)** | `12 B` / `32 B` | `12 B` / `24 B` | **`12 B` / `24 B`** | Zero growth despite adding undercurl, hidden, grapheme tracking, and full VT parity |
| **Scrollback `CSI 3 J` Reclamation** | — | `shrink_to_fit()` | **`-4,148 KiB` (`96.1%`) `Pss_Anon` freed** | Verified in standalone `--release` process (`len == 0`, `capacity == 0`) |
| **Idle CPU & Wakeups** | `0.0%` (`0` at shell) | `0.0%` (`0.0` even in TUIs) | **`0.0%` (`0.0` wakeups/sec)** | Foreground-poll timer backoff drops cleanly even inside idle `nvim`/`tmux`/`ssh`/`less` |
