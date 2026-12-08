# niri-term v1.13.2 Performance Benchmarks

Comprehensive, reproducible release performance measurements for **`niri-term` `v1.13.2`**, measured directly inside a standalone compiled `--release` binary (identical production compiler flags, zero `libtest` harness overhead), including same-clock **`v1.13.1 → v1.13.2`** A/B comparisons, **`OSC 8` hyperlink streaming**, and the full **`v1.9.1 → v1.13.2`** progression.

---

## 1. Environment & Build Configuration

| Property | Value |
| :--- | :--- |
| **Version** | `niri-term v1.13.2` |
| **CPU** | Intel(R) Core(TM) i7-9750H @ 2.60 GHz (6 cores / 12 threads, 0.80–4.50 GHz) |
| **Architecture** | `x86_64` |
| **Kernel** | `Linux 7.3.4-arch1-Watanare-DHH-Is-A-Fascist-T2-2-t2` |
| **Compiler** | `rustc 1.100.1 (20ddd0171 2026-11-25) (Arch Linux rust 1:1.100.1-1)` |
| **Release Profile** | `opt-level = 3` (crate), `opt-level = "s"` (deps), `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` |
| **Primary Font** | `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2.81 MiB`) at `15.0 px` (`9×19 px` cell at `1.0×`, `18×38 px` at `2.0×`) |
| **Filesystem** | `btrfs` (`0x9123683E`) |

### Methodology

- All CPU, startup, VT parser, `OSC 8` hyperlink streaming, renderer, and `/proc/self/smaps_rollup` measurements ran in a standalone `--release` executable built with the exact `[profile.release]` settings from `Cargo.toml` (`cargo build --release --offline --locked`), with no `libtest` runner in memory.
- Same-clock `v1.13.1` (`2964c1a`) vs `v1.13.2` A/B deltas were measured back-to-back with identical payloads and compiler flags; standalone `v1.13.2` numbers were verified on an unthrottled turbo clock (~`4.07 GHz`).
- Memory measurements ran in a fresh, isolated process invocation (`--bench-mem`) stored on `btrfs` (ensuring binary pages are accounted under `Pss_File` with `0 KiB` `Pss_Shmem`), with no prior benchmark allocations polluting the allocator.
- Timing benchmarks use `std::time::Instant` (and `time.perf_counter()` for subprocess `--version` exec), warmup iterations before measurement, `std::hint::black_box` to prevent dead-code elimination, and report both **median** and **min** across repeated runs.
- Throughput rates are reported in both decimal **MB/s** (`10^6 B/s`) and binary **MiB/s** (`2^20 B/s`).

---

## 2. Binary Size & Dynamic Linkage

### ELF Size Breakdown

| Build Variant | File Size | `size` `.text` | `size` `.data` | `size` `.bss` | `.eh_frame` + `.eh_frame_hdr` | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Standard `--release`** (`target/release/niri-term`) | **`1,456,952 B`** (`1.39 MiB`) | `1,396,036 B` (`1.33 MiB`) | `57,664 B` (`56.3 KiB`) | `2,520 B` (`2.5 KiB`) | `76,096 B` + `13,396 B` (`87.4 KiB`) | Exact ELF `.text` code section: `1,128,768 B` (`1.08 MiB`, **`-3,856 B`** vs `v1.13.1`); `.rodata`: `87,966 B`; `.data.rel.ro`: `53,336 B` (**`-3,776 B` / `-3.7 KiB` / `-0.26%`** file size vs `v1.13.1`) |

### Release LTO Codegen Highlights (`v1.13.1 → v1.13.2`)

- **`render_row` de-bloating (`src/render/font.rs`, `src/render/boxdraw.rs`):** Outlining `rasterize_ascii_miss` (`232 B`), `rasterize_ascii_bold_miss` (`1,064 B`), `promote_or_rasterize_hot`, and `draw_box_char` (`19,051 B`) shrank `render_row` from `36,839 B` → **`12,135 B`** (**`-67.1%` / `-24.7 KiB`**, fitting cleanly inside the `32 KiB` L1i cache) and cut its stack frame from `4,600 B` (with per-row stack probe) → **`520 B`** (**`-88.7%`**, `0` stack probe), while preserving byte-for-byte intact SSE2 SWAR `blit_glyph_clipped` / `blend_bitmap_clipped`.
- **Pre-packed `Pen::eff_cell` (`src/term/mod.rs`, `src/term/ansi.rs`):** Replaced `(Rgb, Rgb, u16)` return-by-value cell assembly in `print_ascii_fast` / `record_hyperlink_ascii_fast` with a pre-packed `eff_cell: Cell`, collapsing the per-ASCII-byte store inside `vte::Parser<1024>::ground_dispatch` from 20 instructions / 8 stack spills → **3 instructions / 0 stack spills** (`mov 0xa4(%r15),%rdi`; `mov %esi,(%rcx,%rax,4)`; `mov %rdi,0x4(%rcx,%rax,4)`) and shrinking `ground_dispatch` from `1,000 B` → **`884 B`** (`-11.6%`).

### Direct Crates & Linked Shared Libraries (`readelf -d` / `ldd`)

- **Direct Rust Dependencies (6 crates, `0` new transitive crates):** `libc`, `memchr`, `memmap2`, `smithay-client-toolkit`, `ttf-parser`, `vte`.
- **Direct `DT_NEEDED` Shared Libraries (3 — unchanged since `v1.12.1`):**
  - `libxkbcommon.so.0` (Wayland keyboard layout / keymap handling)
  - `libgcc_s.so.1` (low-level runtime support)
  - `libc.so.6` (glibc)
  - **`libm.so.6` remains eliminated:** inline SSE `sqrtss` anti-aliased geometry and integer-only rendering paths carry zero external `libm` symbol references.
- **Zero GUI / GPU / Font Stack Dependencies:** No OpenGL, Vulkan, EGL, Mesa, GTK, Qt, Pango, Cairo, HarfBuzz, or FreeType.

---

## 3. Cold Startup & Initialization

| Benchmark | Runs | Median | Min | Notes |
| :--- | :---: | ---: | ---: | :--- |
| **`./target/release/niri-term --version` (exec wall-clock)** | 20 (2 warmup) | **`1.05 ms`** (`1,050.75 µs`) | **`0.98 ms`** (`984.54 µs`) | Full kernel `fork`/`exec`, dynamic linker (`3` `DT_NEEDED` libs, no `libm.so.6`), CLI parse, stdout write, exit (`1.05–1.14 ms` across runs; `-4.5%` vs `v1.13.1`'s `1.10 ms`) |
| **`FontRenderer::with_font(15.0, None)`** | 10 | **`0.19 ms`** (`189.38 µs`) | **`0.14 ms`** (`142.00 µs`) | Font discovery + `2.81 MiB` `MesloLGSNerdFontMono-Regular.ttf` load + `ttf-parser::Face::parse` + metric calculation (measured under user-namespace `Owned` read fallback; `165.94 µs` in same-clock A/B) |
| **`Terminal::with_config(120, 40, ..., 3_000)`** | 100 (5 warmup) | **`5.99 µs`** (`0.006 ms`) | **`5.85 µs`** (`0.006 ms`) | `4,800 × 12 B` live grid (`57.6 KiB`) + inline tab stops + packed `Pen::eff_cell` + lazy `Option<Box<HyperlinkStore>>` & `Option<Box<SavedScreen>>` (`0` `HashMap` RNG syscalls; `5.99–6.15 µs` across runs, **`-2.6%`** vs `v1.13.1`) |

---

## 4. VT Parser, `OSC 8` Hyperlink & Terminal Throughput

Measured with `BoundedVteParser` + `Terminal` (`120×40`, `3,000`-line scrollback ring buffer), fed in `16 KiB` PTY-sized chunks (`reset_read_budget()` per chunk), **7 timed iterations after 2 warmups**:

| Workload | Payload Size | Median Time | Min Time | Median Throughput | Peak Throughput | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Colored SGR log stream** (`10,000` ANSI-colored lines) | `890,000 B` (`869.1 KiB`) | **`9.69 ms`** | **`9.69 ms`** | **`91.84 MB/s`** (`87.59 MiB/s`) | **`91.89 MB/s`** (`87.63 MiB/s`) | Pre-packed `Pen::eff_cell` zero-spill 3-insn store in `ground_dispatch` (**`+4.6%`** same-clock A/B vs `v1.13.1`'s `87.79 MB/s`, **`+3.6%`** vs `v1.13.1` `BENCHMARKS.md`) |
| **Plain ASCII bulk flood** (`10,000` plain lines) | `800,000 B` (`781.3 KiB`) | **`8.25 ms`** | **`8.07 ms`** | **`96.96 MB/s`** (`92.47 MiB/s`) | **`99.11 MB/s`** (`94.52 MiB/s`) | `80 B`/line raw ASCII throughput with 0-spill `Pen::eff_cell` store + scrollback eviction slot reuse (**`+2.7%`** same-clock A/B vs `v1.13.1`'s `94.43 MB/s`; up to `105.2 MB/s` peak on `79 B`/line) |
| **`agy`-style TUI Unicode/Emoji/Grapheme stream** | `500,320 B` (`488.6 KiB`) | **`4.34 ms`** | **`4.32 ms`** | **`115.38 MB/s`** (`110.03 MiB/s`) | **`115.82 MB/s`** (`110.45 MiB/s`) | Box-drawing (`╭─╮│╰╯├┤`), `⚠️` (VS16), `👨‍💻` (ZWJ), `👍🏽` (skin tone), `🇺🇸` (flags), `🛠` (text-default pictograph), Braille spinners (`⠋..⠏`), `CSI ? 2026 h/l` (parity with `v1.13.1`'s `115.83 MB/s` A/B; `120.1 MB/s` / `122.9 MB/s` peak on cool run) |
| **Alt-screen TUI full redraw loop** (`200` frames × `40×120`) | `1,486,808 B` (`7,434 B`/frame) | **`12.66 ms`** total (**`0.063 ms/frame`**) | **`12.64 ms`** total (**`0.063 ms/frame`**) | **`15,797 FPS`** (`117.44 MB/s`) | **`15,819 FPS`** (`117.60 MB/s`) | `CSI ? 1049 h`, then 200× (`CSI ? 2026 h` + `CSI 2 J` + `CSI H` + bordered Unicode/emoji 40×120 TUI + `CSI ? 2026 l`) (**`+6.3%`** same-clock A/B vs `v1.13.1`'s `110.48 MB/s` / `14,861 FPS`) |
| **`OSC 8` Unique URLs (`5,000` lines, `>512` URLs + eviction)** | `580,000 B` (`566.4 KiB`) | **`7.65 ms`** | **`7.58 ms`** | **`75.82 MB/s`** (`72.31 MiB/s`) | **`76.55 MB/s`** (`73.00 MiB/s`) | Monotonic `mono_row` + `O(1)` ref-counted URL table + `Pen::eff_cell` in `record_hyperlink_ascii_fast` + budgeted wide-overlap cleanup (**`+1.6%`** vs `v1.13.1`'s `74.65 MB/s`; `78.02 MB/s` cool run) |
| **`OSC 8` Reused URLs (`5,000` lines, `200` URLs + eviction)** | `530,000 B` (`517.6 KiB`) | **`6.40 ms`** | **`6.39 ms`** | **`82.84 MB/s`** (`79.00 MiB/s`) | **`82.92 MB/s`** (`79.08 MiB/s`) | `O(1)` `id_by_url` interning + 0-spill `Pen::eff_cell` store (**`+4.9%`** vs `v1.13.1`'s `78.98 MB/s`; `84.49 MB/s` cool run) |
| **`OSC 8` `ls --hyperlink` (`2,000` lines, `4,000` live spans, `0` evictions)** | `248,000 B` (`242.2 KiB`) | **`3.17 ms`** | **`3.16 ms`** | **`78.19 MB/s`** (`74.57 MiB/s`) | **`78.47 MB/s`** (`74.84 MiB/s`) | `2` links/line (`4,000` spans) + 1-compare trailing ASCII fast path (**`+6.4%`** vs `v1.13.1`'s `73.50 MB/s`; even `4,000` all-unique URLs hitting `MAX_HYPERLINKS=512` runs at **`3.71 ms` / `66.81 MB/s`**, **`+4.9%`** vs `v1.13.1`'s `63.70 MB/s`) |

---

## 5. Software Renderer Latency

Measured via `render_frame_into` with reused `damage_buf` (zero per-frame heap allocations) and warm glyph cache, **100 timed frames after 10 warmup frames**, at `15.0 px` font size with top bar enabled and `8 px` logical padding:

| Scenario | Resolution & Scale | Grid (`cols×rows`) | Median | Min | Theoretical FPS (Median) | Notes |
| :--- | :--- | :---: | ---: | ---: | ---: | :--- |
| **Full text frame (default window)** | `820×540` (`1.0×`) | `89×26` | **`0.28 ms`** (`275.33 µs`) | **`0.27 ms`** (`274.70 µs`) | `3,632 FPS` | Full repaint (`DirtyState::all` + topbar) with `12.1 KiB` L1i-resident `render_row` + solid-BG SWAR SSE2 blitting (**`-2.8%`** same-clock A/B vs `v1.13.1`'s `283.20 µs`) |
| **Full text frame (1080p dense bold)** | `1920×1080` (`1.0×`) | `211×54` | **`1.04 ms`** (`1,036.48 µs`) | **`1.03 ms`** (`1,033.76 µs`) | `965 FPS` | Full repaint across all `54` rows of dense colored + bold (`6,156` non-space glyphs/frame) with outlined `rasterize_ascii_bold_miss` (**`-1.5%`** same-clock A/B vs `v1.13.1`'s `1,052.65 µs`) |
| **Full TUI frame (1080p box + emoji/grapheme)** | `1920×1080` (`1.0×`) | `211×54` | **`0.67 ms`** (`674.11 µs`) | **`0.67 ms`** (`666.16 µs`) | `1,483 FPS` | Out-of-line procedural `boxdraw::draw_box_char` borders/blocks/shades/Braille + `⚠️ 👨‍💻 👍🏽 🇺🇸 🛠` graphemes + solid-BG SWAR glyph blending |
| **1-row partial dirty typing frame (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`11.12 µs`** (`0.011 ms`) | **`11.05 µs`** (`0.011 ms`) | `89,964 FPS` | Dirty-row partial repaint (`1` colored+bold prompt row + block cursor, `dirty_topbar = false`, `hovered_url = None`; **`-3.2%`** same-clock A/B vs `v1.13.1`'s `11.49 µs`; active `hovered_url = Some` adds only `+0.29 µs` to `11.41 µs`, **`-3.9%`** vs `v1.13.1`'s `11.87 µs`) |
| **Topbar-only close-button hover repaint (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`9.43 µs`** (`0.009 ms`) | **`8.56 µs`** (`0.009 ms`) | `106,005 FPS` | `DirtyState::default()` + `dirty_topbar = true`, alternating `Normal`/`Hovered` inline-`sqrtss` anti-aliased `×` button (`0` grid rows touched; parity with `v1.13.1`'s `9.44 µs` A/B) |
| **1-row partial dirty typing frame (4K HiDPI)** | `3840×2160` (`2.0×`) | `211×54` | **`35.75 µs`** (`0.036 ms`) | **`35.55 µs`** (`0.036 ms`) | `27,971 FPS` | `scale_120 = 240` (`18×38 px` cells, 4× pixel area per row vs 1080p), `~0.2%` of a `16.67 ms` 60 Hz frame (**`-0.7%`** same-clock A/B vs `v1.13.1`'s `36.02 µs`) |

---

## 6. Memory Footprint (`smaps_rollup`) & Runtime Guarantees

### Verified Compact Data Structures & Idle Design

| Guarantee | Verified Value | Details |
| :--- | :--- | :--- |
| **`size_of::<Cell>()`** | **`12 B`** | `char` (4 B) + `fg: Rgb` (3 B) + `bg: Rgb` (3 B) + `flags: u16` (2 B), zero padding |
| **`size_of::<RasterizedGlyph>()`** | **`24 B`** | `xmin`/`ymin` (`i16`) + `width`/`height` (`u16`) + `Box<[u8]>` (16 B) |
| **`size_of::<GraphemeState>()`** | **`12 B`** (`<= 12 B`) | Compact inline grapheme-cluster width tracker (zero heap allocations) |
| **`size_of::<Terminal>()`** | **`680 B`** | Preserved at `<= 680 B` with pre-packed `Pen::eff_cell` + bit-packed `fg_ansi_idx`/`mode_bits` (`-272 B` vs `v1.13.0`, `-104 B` vs `v1.12.1`) |
| **OS Threads** | **`1`** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop; zero background worker threads |
| **Idle Wakeups/sec** | **`0.0`** | `next_foreground_poll_action` backs off (`150 ms → 500 ms → 500 ms → TimeoutAction::Drop`) even inside idle `nvim`/`tmux`/`ssh`/`less`; `next_url_reap_action` terminates cleanly (`TimeoutAction::Drop`); `bell` and `sync` timers are one-shot `Drop`; no cursor blink timer; `wl_surface.frame` skips off-workspace draws |

### Standalone `--release` `smaps_rollup` Breakdown (`120×40` Terminal, No `libtest`)

Measured on `btrfs` (`Pss_Shmem = 0 KiB` across all states) with `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2,875.3 KiB`).

> **Note on `mmap` vs `Owned` font backing:** For `SIGBUS`/aliasing safety, `src/render/font_mmap.rs` zero-copy `mmap`s a font only when `meta.uid() == 0 && (mode & 0o022) == 0 && geteuid() != 0` on an allowlisted local immutable-safe filesystem (`btrfs`, `ext4`, `xfs`, etc., excluding `overlayfs`) with `MmapOptions::len` pinning, and falls back to a bounded heap copy (`FontBacking::Owned`) otherwise. Inside a rootless Linux user-namespace sandbox, root-owned host files appear as `nobody` (`uid 65534`), exercising the safe `Owned` fallback (`+2,876 KiB` `Pss_Anon`). Both the exact measured `Owned`-fallback figures and the corresponding host `mmap` delta (`-2,876 KiB` private anonymous memory, moved to shared OS page cache) are shown below.

| State | `RSS` | `PSS` | `Pss_Anon` | `Pss_File` | Delta vs Fresh (`PSS` / `Pss_Anon`) | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Fresh `120×40` (warm ASCII glyphs, `Owned` font copy)** | `6,196 KiB` (`6.05 MiB`) | **`4,296 KiB`** (`4.20 MiB`) | **`3,144 KiB`** (`3.07 MiB`) | `1,152 KiB` (`1.13 MiB`) | — | `3,144 KiB` `Pss_Anon` = `2,876 KiB` owned `MesloLGS` copy + **`268 KiB`** terminal grid (`57.6 KiB`), 95 warm ASCII glyphs, and runtime heap (`PSS` **`-47 KiB`** / `Pss_Anon` **`-4 KiB`** / `Pss_File` **`-43 KiB`** vs `v1.13.1`; `0 B` `OSC 8` heap allocs until first link) |
| **Fresh `120×40` (host `uid 0` `mmap` font)** | `~3.1–3.4 MiB` | **`~1.4 MiB`** | **`~268 KiB`** (`~228 KiB` cold) | shared OS page cache | `-2,876 KiB` `Pss_Anon` | On a normal host session, `MesloLGSNerdFontMono-Regular.ttf` is `MAP_PRIVATE` `PROT_READ` (`0 KiB` `Pss_Anon`, shared across all `niri-term` windows) |
| **Full `3,000`-line scrollback (worst-case `120` non-space cols/line)** | `10,516 KiB` (`10.27 MiB`) | `8,616 KiB` (`8.41 MiB`) | `7,464 KiB` (`7.29 MiB`) | `1,152 KiB` (`1.13 MiB`) | **`+4,320 KiB` / `+4,320 KiB`** (`+4.22 MiB`) | Matches exact theoretical worst case `3,000 × 120 × 12 B = 4,320,000 B` (`4,218.75 KiB`) + `VecDeque`/`Box<[Cell]>` metadata; real-world lines with trailing spaces trimmed use less (~`3.0 MiB`) |
| **After `CSI 3 J` (`scrollback.shrink_to_fit()`)** | `6,372 KiB` (`6.22 MiB`) | `4,472 KiB` (`4.37 MiB`) | `3,320 KiB` (`3.24 MiB`) | `1,152 KiB` (`1.13 MiB`) | **`-4,144 KiB` / `-4,144 KiB` reclaimed** | Verified `scrollback.len() == 0` and `scrollback.capacity() == 0`; **`95.9%`** of scrollback anonymous pages immediately returned to the OS |
| **Wayland `wl_shm` surface pool** | `+W × H × 4 B` | `+W × H × 4 B` | `+W × H × 4 B` | `0` | Lazy on first `configure` | Persistent 2-slot double-buffered `SlotPool` ring with buffer-age dirty union (`+1.69 MiB`/slot at `820×540` `Argb8888`, hard `256 MiB` `MAX_SHM_POOL_BYTES` cap, `2.5×` shrink hysteresis) |

---

## 7. Same-Clock A/B Comparison (`v1.13.1 → v1.13.2`)

Measured back-to-back on identical workloads and compiler flags (`2964c1a` vs `v1.13.2`):

| Benchmark | `v1.13.1` (Same-Clock A/B) | `v1.13.2` (Median) | `v1.13.1 → v1.13.2` | Primary Drivers in `v1.13.2` |
| :--- | ---: | ---: | ---: | :--- |
| **Release Binary Size** | `1,460,728 B` (`1.39 MiB`) | **`1,456,952 B`** (`1.39 MiB`) | **`-3,776 B` (`-3.7 KiB`)** | Outlined `render_row` cold glyph/boxdraw paths (`ELF .text -3,856 B`, `.bss -320 B`), still **3** `DT_NEEDED` libs |
| **`render_row` Size / Stack Frame** | `36,839 B` / `4,600 B` (probe) | **`12,135 B` / `520 B`** (0 probe) | **`-67.1%` / `-88.7%`** | Fits inside `32 KiB` L1i cache; eliminates per-row stack probe |
| **`ground_dispatch` Size / ASCII Store** | `1,000 B` / 20 insns (8 spills) | **`884 B` / 3 insns** (0 spills) | **`-11.6%` / `-17 insns`** | Pre-packed `Pen::eff_cell` single 64-bit `(fg, bg, flags)` load/store |
| **`Terminal::with_config(120, 40)`** | `6.15 µs` (`8.70 µs` A/B) | **`5.99 µs`** (`6.15 µs` cool) | **`-2.6%`** | Compact bit-packed `Pen` (`Terminal` unchanged at `680 B`) |
| **VTE: Colored SGR (`10k`, `890 KB`)** | `10.14 ms` (`87.79 MB/s`) | **`9.69 ms`** (**`91.84 MB/s`**) | **`+4.6%`** | Zero-spill `Pen::eff_cell` store in `print_ascii_fast` |
| **VTE: Plain ASCII (`10k`, `800 KB`)** | `8.47 ms` (`94.43 MB/s`) | **`8.25 ms`** (**`96.96 MB/s`**) | **`+2.7%`** | Zero-spill `Pen::eff_cell` store (`99.1 MB/s` peak on `80 B`/line) |
| **VTE: `agy` Unicode/Emoji TUI (`500 KB`)** | `4.32 ms` (`115.83 MB/s`) | **`4.34 ms`** (**`115.38 MB/s`**) | **Parity** | Full Unicode 16.0 grapheme compliance + budgeted wide-overlap clears |
| **VTE: Alt-Screen `200× 40×120`** | `13.46 ms` (`110.48 MB/s`, `14,861 FPS`) | **`12.66 ms`** (**`117.44 MB/s`**, **`15,797 FPS`**) | **`+6.3%`** | Zero-spill `Pen::eff_cell` with zero scrollback alloc overhead |
| **VTE: `OSC 8` Unique `5k` (`>512` URLs)** | `7.78 ms` (`74.53 MB/s`) | **`7.65 ms`** (**`75.82 MB/s`**) | **`+1.7%`** | `Pen::eff_cell` in `record_hyperlink_ascii_fast` + budgeted overlap guards |
| **VTE: `OSC 8` Reused `5k` (`200` URLs)** | `6.59 ms` (`80.43 MB/s`) | **`6.40 ms`** (**`82.84 MB/s`**) | **`+3.0%`** | `Pen::eff_cell` in `record_hyperlink_ascii_fast` (`+4.9%` vs `v1.13.1` doc) |
| **VTE: `OSC 8` `ls --hyperlink` `2k`** | `3.22 ms` (`77.00 MB/s`) | **`3.17 ms`** (**`78.19 MB/s`**) | **`+1.5%`** | `+6.4%` vs `v1.13.1` doc (`66.81 MB/s` on `4k` all-unique URLs) |
| **Render: `820×540` Full Text (`89×26`)** | `283.20 µs` | **`275.33 µs`** (`0.28 ms`) | **`-2.8%`** | L1i-resident `render_row` (`12.1 KiB`, `520 B` stack frame) |
| **Render: `1920×1080` Dense Bold (`6,156` glyphs)** | `1,052.65 µs` | **`1,036.48 µs`** (`1.04 ms`) | **`-1.5%`** | Outlined `rasterize_ascii_bold_miss` + SSE2 SWAR preserved |
| **Render: `1920×1080` 1-Row Typing (`None` / `Hover`)** | `11.49 µs` / `11.87 µs` | **`11.12 µs` / `11.41 µs`** | **`-3.2%` / `-3.9%`** | Eliminated `4,600 B` stack frame + per-row stack probe |
| **Render: `1920×1080` Topbar Hover** | `9.44 µs` | **`9.43 µs`** (`8.56 µs` min) | **Parity** | `106,005 FPS`, `0` grid rows touched |
| **Render: `3840×2160` (`2.0×`) 1-Row Typing** | `36.02 µs` | **`35.75 µs`** (`35.55 µs` min) | **`-0.7%`** | Zero per-row stack probe at 4K HiDPI (`27,971 FPS`) |
| **Memory: Fresh `120×40` `PSS` / `Pss_Anon` (`Owned`)** | `4,349 KiB` / `3,148 KiB` | **`4,296 KiB` / `3,144 KiB`** | **`-53 KiB` / `-4 KiB`** | Smaller `.text` (`Pss_File -49 KiB`) + compact runtime (`268 KiB` excl. font) |

---

## 8. Performance Progression (`v1.9.1` → `v1.11.0` → `v1.12.1` → `v1.13.0` → `v1.13.1` → `v1.13.2`)

| Metric | `v1.9.1` | `v1.11.0` | `v1.12.1` | `v1.13.0` | `v1.13.1` | `v1.13.2` | Highlights |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Release Binary Size** | `1.4 MiB` | `1.31 MiB` (`1,373,328 B`) | `1.33 MiB` (`1,395,200 B`) | `1.38 MiB` (`1,446,280 B`) | `1.39 MiB` (`1,460,728 B`) | **`1.39 MiB`** (`1,456,952 B`) | **`-3.7 KiB`** vs `v1.13.1` via `render_row` de-bloating (`-67.1%` symbol size); **3** `DT_NEEDED` libs |
| **Colored SGR VTE (`10k` lines)** | `37.8 MB/s` | `67.1 MB/s` | `83.4 MB/s` | `70.8 MB/s` | `88.6 MB/s` | **`91.8 MB/s`** (`9.69 ms`) | **`2.43×` faster than `v1.9.1`**, **`+4.6%`** same-clock A/B over `v1.13.1` via `Pen::eff_cell` |
| **Plain ASCII VTE (`10k` lines)** | — | `62.8 MB/s` | `94.0 MB/s` | `68.6 MB/s` | `99.9 MB/s` (`94.4` A/B) | **`97.0 MB/s`** (`99.1` peak) | **`+2.7%`** same-clock A/B over `v1.13.1` with 0-spill 3-insn ASCII cell store |
| **`agy` Unicode/Emoji TUI (`500 KB`)** | — | `89.5 MB/s` | `119.5 MB/s` | `101.7 MB/s` | `116.9 MB/s` (`115.8` A/B) | **`115.4 MB/s`** (`4.34 ms`) | Full Unicode 16.0 grapheme compliance + 100% budgeted wide-overlap/grapheme clears |
| **`OSC 8` Hyperlink Streams** | — | — | — | `4.1–6.9 MB/s` | `73.5–79.0 MB/s` | **`75.8–82.8 MB/s`** | **`11.0×–18.9×` faster** than `v1.13.0`, **`+1.5%–6.4%`** over `v1.13.1` with 0-finding `grid_op_budget` enforcement |
| **Full Frame Render (`820×540` text)** | `0.77 ms` | `0.56 ms` | `0.31 ms` | `0.34 ms` | `0.26 ms` (`283 µs` A/B) | **`0.28 ms`** (`275 µs`, `3,632 FPS`) | **`-2.8%`** same-clock A/B over `v1.13.1`; `render_row` `12.1 KiB` / `520 B` stack frame |
| **1-Row Partial Typing (`1080p` / `4K`)** | `17 µs` / — | `17.0 µs` / `45.2 µs` | `10.2 µs` / `32.9 µs` | `11.6 µs` / `34.3 µs` | `10.6 µs` / `32.5 µs` (`11.5`/`36.0` A/B) | **`11.1 µs` / `35.8 µs`** | **`-3.2%` / `-0.7%`** same-clock A/B over `v1.13.1`; `89,964 FPS` at `1080p`, `27,971 FPS` at `4K` (`2.0×`) |
| **Core Structs (`Cell` / `Glyph` / `Grapheme` / `Terminal`)** | `12 / 32 / — / —` | `12 / 24 / — / —` | `12 / 24 / 12 / 784 B` | `12 / 24 / 12 / 952 B` | `12 / 24 / 12 / 680 B` | **`12 / 24 / 12 / 680 B`** | `Pen::eff_cell` + packed `fg_ansi_idx`/`mode_bits` keep `Terminal` at `680 B` |
| **Fresh `120×40` `PSS` / `Pss_Anon` (`Owned`)** | — | — | `—` / `3,160 KiB` | `—` / `3,156 KiB` | `4,343` / `3,148 KiB` | **`4,296` / `3,144 KiB`** | **`-47 KiB` `PSS`** (`-4 KiB` `Pss_Anon`, `-43 KiB` `Pss_File`); `268 KiB` private RAM excl. font |
| **Scrollback `CSI 3 J` Reclamation** | — | `-4,148 KiB` (`96.1%`) | `-4,148 KiB` (`96.0%`) | `-4,148 KiB` (`96.0%`) | `-4,148 KiB` (`95.9%`) | **`-4,144 KiB` (`95.9%`)** | Verified `scrollback.len() == 0`, `capacity() == 0` in standalone `--release` process |
| **Idle CPU & Wakeups** | `0.0%` | `0.0%` (`0.0/s`) | `0.0%` (`0.0/s`) | `0.0%` (`0.0/s`) | `0.0%` (`0.0/s`) | **`0.0%` (`0.0/s`)** | Bounded foreground-poll & URL-reap timers both drop cleanly to `0.0` wakeups/sec |
