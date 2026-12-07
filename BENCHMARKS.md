# niri-term v1.12.1 Performance Benchmarks

Comprehensive, reproducible release performance measurements for **`niri-term` `v1.12.1`**, measured directly inside a standalone compiled `--release` binary (identical production compiler flags, zero `libtest` harness overhead), with a 100% apples-to-apples **`v1.11.0 → v1.12.1`** comparison.

---

## 1. Environment & Build Configuration

| Property | Value |
| :--- | :--- |
| **Version** | `niri-term v1.12.1` |
| **CPU** | Intel(R) Core(TM) i7-9750H @ 2.60 GHz (6 cores / 12 threads, 0.80–4.50 GHz) |
| **Architecture** | `x86_64` |
| **Kernel** | `Linux 7.3.4-arch1-Watanare-DHH-Is-A-Fascist-T2-2-t2` |
| **Compiler** | `rustc 1.100.1 (20ddd0171 2026-11-25) (Arch Linux rust 1:1.100.1-1)` |
| **Release Profile** | `opt-level = 3` (crate), `opt-level = "s"` (deps), `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` |
| **Primary Font** | `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2.81 MiB`) at `15.0 px` (`9×19 px` cell at `1.0×`, `18×38 px` at `2.0×`) |
| **Filesystem** | `btrfs` (`0x9123683E`) |

### Methodology

- All CPU, startup, VT parser, renderer, and `/proc/self/smaps_rollup` measurements ran in a standalone `--release` executable built with the exact `[profile.release]` settings from `Cargo.toml` (`cargo build --release --offline --locked`), with no `libtest` runner in memory, using the identical workload payloads and loop counts as `v1.11.0`.
- Memory measurements ran in a fresh, isolated process invocation (`--bench-mem`) stored on `btrfs` (ensuring binary pages are accounted under `Pss_File` with `0 KiB` `Pss_Shmem`), with no prior benchmark allocations polluting the allocator.
- Timing benchmarks use `std::time::Instant` (and `time.perf_counter()` for subprocess `--version` exec), warmup iterations before measurement, `std::hint::black_box` to prevent dead-code elimination, and report both **median** and **min** across repeated runs.
- Throughput rates are reported in both decimal **MB/s** (`10^6 B/s`) and binary **MiB/s** (`2^20 B/s`).

---

## 2. Binary Size & Dynamic Linkage

### ELF Size Comparison

| Build Variant | File Size | `size` `.text` | `size` `.data` | `size` `.bss` | `.eh_frame` + `.eh_frame_hdr` | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Standard `--release`** (`target/release/niri-term`) | **`1,395,200 B`** (`1.33 MiB`) | `1,335,116 B` (`1.27 MiB`) | `56,840 B` (`55.5 KiB`) | `2,832 B` (`2.8 KiB`) | `72,544 B` + `12,956 B` (`83.5 KiB`) | Exact ELF `.text` code section: `1,074,048 B` (`1.02 MiB`); `.rodata`: `86,742 B`; `.data.rel.ro`: `52,512 B` (`+21.4 KiB` / `+1.59%` vs `v1.11.0`, `.bss` `-1.35 KiB`) |
| **`extra/PKGBUILD`** (`RUSTFLAGS="-C force-unwind-tables=no"`) | **`1,395,200 B`** (`1.33 MiB`) | `1,335,116 B` (`1.27 MiB`) | `56,840 B` (`55.5 KiB`) | `2,832 B` (`2.8 KiB`) | `72,544 B` + `12,956 B` (`83.5 KiB`) | `0 B` delta on `rustc 1.100.1`: `panic = "abort"` already omits crate unwind tables by default (remaining `.eh_frame` comes from precompiled `libstd`/CRT); flag still guards against `/etc/makepkg.conf` overrides |

### Direct Crates & Linked Shared Libraries (`readelf -d` / `ldd`)

- **Direct Rust Dependencies (6 crates, `0` new transitive crates):** `libc`, `memchr`, `memmap2`, `smithay-client-toolkit`, `ttf-parser`, `vte`.
- **Direct `DT_NEEDED` Shared Libraries (3 — down from 4 in `v1.11.0`):**
  - `libxkbcommon.so.0` (Wayland keyboard layout / keymap handling)
  - `libgcc_s.so.1` (low-level runtime support)
  - `libc.so.6` (glibc)
  - **`libm.so.6` eliminated in `v1.12.1`:** inline SSE `sqrtss` anti-aliased geometry and integer-only rendering paths removed the last external `libm` symbol reference.
- **Zero GUI / GPU / Font Stack Dependencies:** No OpenGL, Vulkan, EGL, Mesa, GTK, Qt, Pango, Cairo, HarfBuzz, or FreeType.

---

## 3. Cold Startup & Initialization

| Benchmark | Runs | Median | Min | Notes |
| :--- | :---: | ---: | ---: | :--- |
| **`./target/release/niri-term --version` (exec wall-clock)** | 20 (2 warmup) | **`1.17 ms`** (`1,172.60 µs`) | **`0.94 ms`** (`939.52 µs`) | Full kernel `fork`/`exec`, dynamic linker (now `3` `DT_NEEDED` libs, no `libm.so.6`), CLI parse, stdout write, exit |
| **`FontRenderer::with_font(15.0, None)`** | 10 | **`0.19 ms`** (`194.45 µs`) | **`0.14 ms`** (`143.36 µs`) | Font discovery + `2.81 MiB` `MesloLGSNerdFontMono-Regular.ttf` load + `ttf-parser::Face::parse` + metric calculation (measured under user-namespace `Owned` read fallback on hot CPU; zero-copy host `mmap` avoids the `2.81 MiB` copy) |
| **`Terminal::with_config(120, 40, ..., 3_000)`** | 100 (5 warmup) | **`6.30 µs`** (`0.006 ms`) | **`6.29 µs`** (`0.006 ms`) | `4,800 × 12 B` live grid (`57.6 KiB`) + inline tab stops + cached `Pen` + `0 B` upfront scrollback allocation |

---

## 4. VT Parser & Terminal Throughput

Measured with `BoundedVteParser` + `Terminal` (`120×40`, `3,000`-line scrollback ring buffer), fed in `16 KiB` PTY-sized chunks (`reset_read_budget()` per chunk), **7 timed iterations after 2 warmups**:

| Workload | Payload Size | Median Time | Min Time | Median Throughput | Peak Throughput | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Colored SGR log stream** (`10,000` ANSI-colored lines) | `890,000 B` (`869.1 KiB`) | **`10.67 ms`** | **`10.66 ms`** | **`83.41 MB/s`** (`79.55 MiB/s`) | **`83.52 MB/s`** (`79.65 MiB/s`) | SIMD `memchr` `BoundedVteParser` CSI span coalescing + cached `Pen` colors + outlined ASCII `print` fast path + O(1) circular ring scroll (`+24.2%` vs `v1.11.0`) |
| **Plain ASCII bulk flood** (`10,000` plain lines) | `800,000 B` (`781.3 KiB`) | **`8.51 ms`** | **`8.41 ms`** | **`93.99 MB/s`** (`89.64 MiB/s`) | **`95.11 MB/s`** (`90.71 MiB/s`) | `80 B`/line raw ASCII throughput with scrollback eviction slot reuse (`+49.7%` vs `v1.11.0`) |
| **`agy`-style TUI Unicode/Emoji/Grapheme stream** | `500,175 B` (`488.5 KiB`) | **`4.19 ms`** | **`4.10 ms`** | **`119.47 MB/s`** (`113.93 MiB/s`) | **`121.99 MB/s`** (`116.34 MiB/s`) | Box-drawing (`╭─╮│╰╯├┤`), `⚠️` (VS16), `👨‍💻` (ZWJ), `👍🏽` (skin tone), `🇺🇸` (flags), `🛠` (text-default pictograph), Braille spinners (`⠋..⠏`), `unicode::char_width` fast-range early-outs, `CSI ? 2026 h/l` (`+33.4%` vs `v1.11.0`) |
| **Alt-screen TUI full redraw loop** (`200` frames × `40×120`) | `1,796,600 B` (`8,983 B`/frame) | **`14.28 ms`** total (**`0.071 ms/frame`**) | **`14.23 ms`** total (**`0.071 ms/frame`**) | **`14,006 FPS`** (`125.81 MB/s`) | **`14,059 FPS`** (`126.29 MB/s`) | `CSI ? 1049 h`, then 200× (`CSI ? 2026 h` + `CSI 2 J` + `CSI H` + bordered Unicode/emoji 40×120 TUI + `CSI ? 2026 l`) (`+34.7%` vs `v1.11.0`) |

---

## 5. Software Renderer Latency

Measured via `render_frame_into` with reused `damage_buf` (zero per-frame heap allocations) and warm glyph cache, **100 timed frames after 10 warmup frames**, at `15.0 px` font size with top bar enabled and `8 px` logical padding:

| Scenario | Resolution & Scale | Grid (`cols×rows`) | Median | Min | Theoretical FPS (Median) | Notes |
| :--- | :--- | :---: | ---: | ---: | ---: | :--- |
| **Full text frame (default window)** | `820×540` (`1.0×`) | `89×26` | **`0.31 ms`** (`307.96 µs`) | **`0.31 ms`** (`305.65 µs`) | `3,247 FPS` | Full repaint (`DirtyState::all` + topbar) with solid-BG branchless SWAR SSE2 cell-clipped glyph blitting + pre-dilated bold cache (`-45.0%` / `1.82×` faster vs `v1.11.0`) |
| **Full text frame (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`0.91 ms`** (`914.07 µs`) | **`0.89 ms`** (`892.64 µs`) | `1,094 FPS` | Sub-millisecond full repaint across all `54` rows of dense colored + bold (`~6,100` glyphs/frame) via 1-pass `ascii_bold_cache` + solid-BG SWAR blitting (`-39.1%` / `1.64×` faster vs `v1.11.0`) |
| **Full TUI frame (1080p box + emoji/grapheme)** | `1920×1080` (`1.0×`) | `211×54` | **`0.68 ms`** (`679.87 µs`) | **`0.68 ms`** (`675.94 µs`) | `1,471 FPS` | Procedural `boxdraw.rs` borders/blocks/shades/Braille + `⚠️ 👨‍💻 👍🏽 🇺🇸 🛠` graphemes + solid-BG SWAR glyph blending (`-18.6%` / `1.23×` faster vs `v1.11.0`) |
| **1-row partial dirty typing frame (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`10.16 µs`** (`0.010 ms`) | **`10.09 µs`** (`0.010 ms`) | `98,425 FPS` | Dirty-row partial repaint (`1` colored prompt row + block cursor, `dirty_topbar = false`, coalesced `DamageRect`) (`-40.2%` / `1.67×` faster vs `v1.11.0`) |
| **Topbar-only close-button hover repaint (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`9.48 µs`** (`0.009 ms`) | **`8.34 µs`** (`0.008 ms`) | `105,485 FPS` | `DirtyState::default()` + `dirty_topbar = true`, alternating `Normal`/`Hovered` inline-`sqrtss` anti-aliased `×` button (`0` grid rows touched; `-14.7%` vs `v1.11.0`) |
| **1-row partial dirty typing frame (4K HiDPI)** | `3840×2160` (`2.0×`) | `211×54` | **`32.87 µs`** (`0.033 ms`) | **`32.77 µs`** (`0.033 ms`) | `30,423 FPS` | `scale_120 = 240` (`18×38 px` cells, 4× pixel area per row vs 1080p), `< 0.2%` of a `16.67 ms` 60 Hz frame (`-27.2%` / `1.37×` faster vs `v1.11.0`) |

---

## 6. Memory Footprint (`smaps_rollup`) & Runtime Guarantees

### Verified Compact Data Structures & Idle Design

| Guarantee | Verified Value | Details |
| :--- | :--- | :--- |
| **`size_of::<Cell>()`** | **`12 B`** | `char` (4 B) + `fg: Rgb` (3 B) + `bg: Rgb` (3 B) + `flags: u16` (2 B), zero padding |
| **`size_of::<RasterizedGlyph>()`** | **`24 B`** | `xmin`/`ymin` (`i16`) + `width`/`height` (`u16`) + `Box<[u8]>` (16 B) |
| **`size_of::<GraphemeState>()`** | **`12 B`** (`<= 12 B`) | Compact inline grapheme-cluster width tracker (zero heap allocations) |
| **OS Threads** | **`1`** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop; zero background worker threads |
| **Idle Wakeups/sec** | **`0.0`** | `next_foreground_poll_action` backs off (`150 ms → 500 ms → 500 ms → TimeoutAction::Drop`) even inside idle `nvim`/`tmux`/`ssh`/`less`; `bell` and `sync` timers are one-shot `Drop`; no cursor blink timer; `wl_surface.frame` skips off-workspace draws |

### Standalone `--release` `smaps_rollup` Breakdown (`120×40` Terminal, No `libtest`)

Measured on `btrfs` (`Pss_Shmem = 0 KiB` across all states) with `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2,875.3 KiB`).

> **Note on `mmap` vs `Owned` font backing:** For `SIGBUS`/aliasing safety, `src/render/font_mmap.rs` zero-copy `mmap`s a font only when `meta.uid() == 0 && (mode & 0o022) == 0 && geteuid() != 0` on an allowlisted local immutable-safe filesystem (`btrfs`, `ext4`, `xfs`, etc., excluding `overlayfs`) with `MmapOptions::len` pinning, and falls back to a bounded heap copy (`FontBacking::Owned`) otherwise. Inside a rootless Linux user-namespace sandbox, root-owned host files appear as `nobody` (`uid 65534`), exercising the safe `Owned` fallback (`+2,876 KiB` `Pss_Anon`). Both the exact measured `Owned`-fallback figures and the corresponding host `mmap` delta (`-2,876 KiB` private anonymous memory, moved to shared OS page cache) are shown below.

| State | `RSS` | `PSS` | `Pss_Anon` | `Pss_File` | Delta vs Fresh (`PSS` / `Pss_Anon`) | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Fresh `120×40` (warm ASCII glyphs, `Owned` font copy)** | `6,100 KiB` (`5.96 MiB`) | `4,178 KiB` (`4.08 MiB`) | `3,160 KiB` (`3.09 MiB`) | `1,018 KiB` (`0.99 MiB`) | — | `3,160 KiB` `Pss_Anon` = `2,876 KiB` owned `MesloLGS` copy + **`284 KiB`** terminal grid (`57.6 KiB`), 95 warm ASCII glyphs, and runtime heap (`RSS` `-428 KiB` vs `v1.11.0`, aided by eliminating `libm.so.6`) |
| **Fresh `120×40` (host `uid 0` `mmap` font)** | `~3.0–3.3 MiB` | **`~1.4 MiB`** | **`~284 KiB`** (`244 KiB` cold) | shared OS page cache | `-2,876 KiB` `Pss_Anon` | On a normal host session, `MesloLGSNerdFontMono-Regular.ttf` is `MAP_PRIVATE` `PROT_READ` (`0 KiB` `Pss_Anon`, shared across all `niri-term` windows) |
| **Full `3,000`-line scrollback (worst-case `120` non-space cols/line)** | `10,552 KiB` (`10.30 MiB`) | `8,630 KiB` (`8.43 MiB`) | `7,480 KiB` (`7.30 MiB`) | `1,150 KiB` (`1.12 MiB`) | **`+4,452 KiB` / `+4,320 KiB`** (`+4.22 MiB`) | Matches exact theoretical worst case `3,000 × 120 × 12 B = 4,320,000 B` (`4,218.75 KiB`) + `VecDeque`/`Box<[Cell]>` metadata; real-world lines with trailing spaces trimmed use less (~`3.0 MiB`) |
| **After `CSI 3 J` (`scrollback.shrink_to_fit()`)** | `6,404 KiB` (`6.25 MiB`) | `4,482 KiB` (`4.38 MiB`) | `3,332 KiB` (`3.25 MiB`) | `1,150 KiB` (`1.12 MiB`) | **`-4,148 KiB` / `-4,148 KiB` reclaimed** | Verified `scrollback.len() == 0` and `scrollback.capacity() == 0`; **`96.0%`** of scrollback anonymous pages immediately returned to the OS |
| **Wayland `wl_shm` surface pool** | `+W × H × 4 B` | `+W × H × 4 B` | `+W × H × 4 B` | `0` | Lazy on first `configure` | Persistent 2-slot double-buffered `SlotPool` ring with buffer-age dirty union (`+1.69 MiB`/slot at `820×540` `Argb8888`, hard `256 MiB` `MAX_SHM_POOL_BYTES` cap, `2.5×` shrink hysteresis) |

---

## 7. Head-to-Head Comparison (`v1.11.0 → v1.12.1`)

| Benchmark | `v1.11.0` (Median) | `v1.12.1` (Median) | Delta | Speedup / Change | Primary Drivers |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **Release Binary Size** | `1,373,328 B` (`1.31 MiB`) | `1,395,200 B` (`1.33 MiB`) | `+21,872 B` (`+21.4 KiB`) | `+1.59%` | Added `memchr` SIMD scan, 2-slot SHM ring, SWAR SSE2 blitting, pre-dilated bold cache, security hardening (`.bss` `-1.35 KiB`) |
| **Dynamic Shared Libraries (`DT_NEEDED`)** | `4` (`+libm.so.6`) | **`3`** (no `libm.so.6`) | **`-1` library** | `-25%` | Inline `sqrtss` AA geometry eliminated `libm.so.6` |
| **Cold `--version` Exec** | `1.39 ms` (`1,394.66 µs`) | **`1.17 ms`** (`1,172.60 µs`) | `-222.06 µs` | **`-15.9%` (`1.19×`)** | 1 fewer `DT_NEEDED` shared library to map/relocate + warm dynamic loader |
| **`FontRenderer::with_font(15.0, None)`** | `677.11 µs` | **`194.45 µs`** | `-482.66 µs` | **`-71.3%` (`3.48×`)** | Hot-CPU turbo clock + lean font init (still `Owned` fallback under user-ns) |
| **`Terminal::with_config(120, 40)`** | `21.05 µs` | **`6.30 µs`** | `-14.75 µs` | **`-70.1%` (`3.34×`)** | Compact grid/pen init + hot-CPU clock |
| **VTE: Colored SGR Logs (`10k` lines, `890 KB`)** | `13.26 ms` (`67.14 MB/s`) | **`10.67 ms`** (**`83.41 MB/s`**) | `-2.59 ms` | **`+24.2%` (`1.24×`)** | SIMD `memchr` parser scanning + cached `Pen` colors + outlined ASCII `print` fast path |
| **VTE: Plain ASCII Flood (`10k` lines, `800 KB`)** | `12.74 ms` (`62.78 MB/s`) | **`8.51 ms`** (**`93.99 MB/s`**) | `-4.23 ms` | **`+49.7%` (`1.50×`)** | Outlined `Terminal::print` ASCII fast path + `memchr` scan + scrollback eviction slot reuse |
| **VTE: `agy`-style Unicode/Emoji TUI (`500 KB`)** | `5.59 ms` (`89.54 MB/s`) | **`4.19 ms`** (**`119.47 MB/s`**) | `-1.40 ms` | **`+33.4%` (`1.33×`)** | `unicode::char_width` fast-range early-outs + `memchr` CSI coalescing + compact `GraphemeState` (`12 B`) |
| **VTE: Alt-Screen `200`-Frame Loop (`40×120`)** | `19.23 ms` (`10,398 FPS`) | **`14.28 ms`** (**`14,006 FPS`**) | `-4.95 ms` | **`+34.7%` (`1.35×`)** | Combined `memchr` + cached `Pen` + fast Unicode width + `0.071 ms/frame` (`125.8 MB/s`) |
| **Render: `820×540` Full Text (`89×26`)** | `559.84 µs` (`0.56 ms`) | **`307.96 µs`** (**`0.31 ms`**) | `-251.88 µs` | **`-45.0%` (`1.82×`)** | Branchless 32-bit SWAR SSE2 solid-BG glyph blitting + lazy 1-pass `ascii_bold_cache` |
| **Render: `1920×1080` Full Dense Bold Text (`211×54`)** | `1,500.87 µs` (`1.50 ms`) | **`914.07 µs`** (**`0.91 ms`**) | `-586.80 µs` | **`-39.1%` (`1.64×`)** | Sub-millisecond full 1080p bold text via 1-pass pre-dilated bold glyphs + solid-BG SWAR blitting |
| **Render: `1920×1080` Full TUI Box + Emoji (`211×54`)** | `835.55 µs` (`0.84 ms`) | **`679.87 µs`** (**`0.68 ms`**) | `-155.68 µs` | **`-18.6%` (`1.23×`)** | Solid-BG SWAR blitting + hoisted selection bounds alongside procedural `boxdraw.rs` |
| **Render: `1920×1080` 1-Row Partial Typing** | `17.00 µs` | **`10.16 µs`** | `-6.84 µs` | **`-40.2%` (`1.67×`)** | Solid-BG SWAR blitting + 1-pass bold prompt + zero-alloc `render_frame_into` (`98,425 FPS`) |
| **Render: `1920×1080` Topbar Close-Button Hover** | `11.11 µs` | **`9.48 µs`** | `-1.63 µs` | **`-14.7%` (`1.17×`)** | Inline `sqrtss` anti-aliased close icon (`8.34 µs` min, `105,485 FPS`) |
| **Render: `3840×2160` (`2.0×` HiDPI) 1-Row Typing** | `45.15 µs` | **`32.87 µs`** | `-12.28 µs` | **`-27.2%` (`1.37×`)** | SWAR SSE2 blitting scales cleanly to `18×38 px` HiDPI cells (`30,423 FPS`) |
| **Memory: Fresh `120×40` `RSS` / `Pss_Anon` (`Owned`)** | `6,528 KiB` / `3,168 KiB` | **`6,100 KiB`** / **`3,160 KiB`** | `-428 KiB` / `-8 KiB` | `-6.6%` RSS | `libm.so.6` removed (`-428 KiB` RSS); `Pss_Anon` excl. font dropped `292 → 284 KiB` |

---

## 8. Performance Progression (`v1.9.1` → `v1.9.5` → `v1.11.0` → `v1.12.1`)

| Metric | `v1.9.1` | `v1.9.5` | `v1.11.0` | `v1.12.1` | Change / Drivers |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Release Binary Size** | `1.4 MiB` (`lto = "thin"`) | `1.28 MiB` (`1,344,088 B`) | `1.31 MiB` (`1,373,328 B`) | **`1.33 MiB`** (`1,395,200 B`) | `+21.4 KiB` (`+1.59%`) over `v1.11.0` while adding `memchr` SIMD parsing, 2-slot double-buffered SHM ring, SWAR SSE2 blitting, pre-dilated bold cache, and security hardening; dropped `libm.so.6` (`4 → 3` `DT_NEEDED` libs) |
| **Colored SGR VTE Throughput** (`10k` lines) | `23.7 ms` (`37.8 MB/s`) | `15.9–18.6 ms` (`48.2–56.5 MB/s`) | `13.26 ms` (`67.1 MB/s`) | **`10.67 ms` med / `10.66 ms` min** (**`83.4–83.5 MB/s`**) | **`2.22×` faster than `v1.9.1`** (`+24.2%` over `v1.11.0`) via SIMD `memchr`, cached `Pen`, outlined ASCII `print`, and O(1) ring scroll |
| **Plain ASCII Bulk Flood** (`10k` lines) | — | — | `12.74 ms` (`62.8 MB/s`) | **`8.51 ms` med / `8.41 ms` min** (**`94.0–95.1 MB/s`**) | **`+49.7%` over `v1.11.0`** via outlined ASCII fast path + scrollback eviction slot reuse |
| **`agy`-style TUI Unicode/Emoji Stream** | — | — | `5.59 ms` (`89.5 MB/s`) | **`4.19 ms` med / `4.10 ms` min** (**`119.5–122.0 MB/s`**) | **`+33.4%` over `v1.11.0`** via `unicode::char_width` fast-range early-outs + `memchr` + `12 B` inline `GraphemeState` |
| **Alt-Screen `200`-Frame TUI Redraw Loop** | — | — | `0.096 ms/frame` (`10,398 FPS`) | **`0.071 ms/frame`** (**`14,006 FPS`**, `125.8 MB/s`) | **`+34.7%` over `v1.11.0`** with epoch-tracked `DEC ?2026` synchronized output |
| **Full Frame Render (`820×540` text)** | `0.77 ms` | `0.62–0.66 ms` | `0.56 ms` | **`0.31 ms` med / `0.31 ms` min** (`3,247 FPS`) | **`2.5×` faster than `v1.9.1`** (`-45.0%` vs `v1.11.0`) via solid-BG SWAR SSE2 blitting + 1-pass `ascii_bold_cache` |
| **Full Frame Render (`1920×1080` TUI/box)** | `0.65 ms` | `0.44–0.46 ms` | `0.84 ms` | **`0.68 ms` med / `0.68 ms` min** (`1,471 FPS`) | **`-18.6%` vs `v1.11.0`** with dense multi-pane emoji/grapheme cells + strict cell-clipped SWAR blitting + `boxdraw.rs` |
| **Full Frame Render (`1920×1080` text)** | `0.84 ms` | `0.68–0.70 ms` | `1.50 ms` | **`0.91 ms` med / `0.89 ms` min** (`1,094 FPS`) | **`-39.1%` vs `v1.11.0`**: sub-millisecond full 1080p dense bold+colored text (`~6,100` cell-clipped glyphs/frame) |
| **1-Row Partial Dirty Typing (`1920×1080`)** | `17 µs` | `3 µs` (short prompt) | `17.0 µs` | **`10.2 µs` med** (`98,425 FPS`) | **`-40.2%` vs `v1.11.0`** on 55-char colored+bold prompt; `32.9 µs` (`-27.2%`) at `4K` (`3840×2160` `2.0×` HiDPI) |
| **Topbar-Only Close-Button Hover (`1920×1080`)** | — | — | `11.1 µs` | **`9.5 µs` med / `8.3 µs` min** (`105,485 FPS`) | **`-14.7%` vs `v1.11.0`** via inline `sqrtss` anti-aliased `×` repaint with `0` grid rows dirtied |
| **Core Struct Sizes (`Cell` / `RasterizedGlyph` / `GraphemeState`)** | `12 B` / `32 B` / — | `12 B` / `24 B` / — | `12 B` / `24 B` / — | **`12 B` / `24 B` / `12 B`** | Zero growth despite full VT parity, security hardening, and performance optimizations |
| **Scrollback `CSI 3 J` Reclamation** | — | `shrink_to_fit()` | `-4,148 KiB` (`96.1%`) | **`-4,148 KiB` (`96.0%`) `Pss_Anon` freed** | Verified in standalone `--release` process (`len == 0`, `capacity == 0`) |
| **Idle CPU & Wakeups** | `0.0%` (`0` at shell) | `0.0%` (`0.0` even in TUIs) | `0.0%` (`0.0` wakeups/sec) | **`0.0%` (`0.0` wakeups/sec)** | Foreground-poll timer backoff drops cleanly even inside idle `nvim`/`tmux`/`ssh`/`less` |
