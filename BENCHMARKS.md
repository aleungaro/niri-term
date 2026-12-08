# niri-term v1.13.1 Performance Benchmarks

Comprehensive, reproducible release performance measurements for **`niri-term` `v1.13.1`**, measured directly inside a standalone compiled `--release` binary (identical production compiler flags, zero `libtest` harness overhead), including the new **`OSC 8` hyperlink streaming** suite and a full **`v1.12.1 → v1.13.0 → v1.13.1`** recovery comparison.

---

## 1. Environment & Build Configuration

| Property | Value |
| :--- | :--- |
| **Version** | `niri-term v1.13.1` |
| **CPU** | Intel(R) Core(TM) i7-9750H @ 2.60 GHz (6 cores / 12 threads, 0.80–4.50 GHz) |
| **Architecture** | `x86_64` |
| **Kernel** | `Linux 7.3.4-arch1-Watanare-DHH-Is-A-Fascist-T2-2-t2` |
| **Compiler** | `rustc 1.100.1 (20ddd0171 2026-11-25) (Arch Linux rust 1:1.100.1-1)` |
| **Release Profile** | `opt-level = 3` (crate), `opt-level = "s"` (deps), `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` |
| **Primary Font** | `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2.81 MiB`) at `15.0 px` (`9×19 px` cell at `1.0×`, `18×38 px` at `2.0×`) |
| **Filesystem** | `btrfs` (`0x9123683E`) |

### Methodology

- All CPU, startup, VT parser, `OSC 8` hyperlink streaming, renderer, and `/proc/self/smaps_rollup` measurements ran in a standalone `--release` executable built with the exact `[profile.release]` settings from `Cargo.toml` (`cargo build --release --offline --locked`), with no `libtest` runner in memory.
- Memory measurements ran in a fresh, isolated process invocation (`--bench-mem`) stored on `btrfs` (ensuring binary pages are accounted under `Pss_File` with `0 KiB` `Pss_Shmem`), with no prior benchmark allocations polluting the allocator.
- Timing benchmarks use `std::time::Instant` (and `time.perf_counter()` for subprocess `--version` exec), warmup iterations before measurement, `std::hint::black_box` to prevent dead-code elimination, and report both **median** and **min** across repeated runs.
- Throughput rates are reported in both decimal **MB/s** (`10^6 B/s`) and binary **MiB/s** (`2^20 B/s`).

---

## 2. Binary Size & Dynamic Linkage

### ELF Size Breakdown

| Build Variant | File Size | `size` `.text` | `size` `.data` | `size` `.bss` | `.eh_frame` + `.eh_frame_hdr` | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Standard `--release`** (`target/release/niri-term`) | **`1,460,728 B`** (`1.39 MiB`) | `1,399,756 B` (`1.33 MiB`) | `57,712 B` (`56.4 KiB`) | `2,840 B` (`2.8 KiB`) | `75,936 B` + `13,372 B` (`87.2 KiB`) | Exact ELF `.text` code section: `1,132,624 B` (`1.08 MiB`); `.rodata`: `87,966 B`; `.data.rel.ro`: `53,384 B` (`+14.1 KiB` / `+1.00%` vs `v1.13.0`, `+64.0 KiB` / `+4.70%` vs `v1.12.1`) |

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
| **`./target/release/niri-term --version` (exec wall-clock)** | 20 (2 warmup) | **`1.10 ms`** (`1,100.60 µs`) | **`0.90 ms`** (`904.57 µs`) | Full kernel `fork`/`exec`, dynamic linker (`3` `DT_NEEDED` libs, no `libm.so.6`), CLI parse, stdout write, exit (`-6.1%` vs `v1.12.1`) |
| **`FontRenderer::with_font(15.0, None)`** | 10 | **`0.21 ms`** (`210.96 µs`) | **`0.18 ms`** (`177.88 µs`) | Font discovery + `2.81 MiB` `MesloLGSNerdFontMono-Regular.ttf` load + `ttf-parser::Face::parse` + metric calculation (measured under user-namespace `Owned` read fallback; zero-copy host `mmap` avoids the `2.81 MiB` copy) |
| **`Terminal::with_config(120, 40, ..., 3_000)`** | 100 (5 warmup) | **`6.15 µs`** (`0.006 ms`) | **`6.10 µs`** (`0.006 ms`) | `4,800 × 12 B` live grid (`57.6 KiB`) + inline tab stops + cached `Pen` + lazy `Option<Box<HyperlinkStore>>` & `Option<Box<SavedScreen>>` (`0` `HashMap` RNG syscalls; **`-34.2%`** vs `v1.13.0`'s `9.34 µs`, faster than `v1.12.1`'s `6.30 µs`) |

---

## 4. VT Parser, `OSC 8` Hyperlink & Terminal Throughput

Measured with `BoundedVteParser` + `Terminal` (`120×40`, `3,000`-line scrollback ring buffer), fed in `16 KiB` PTY-sized chunks (`reset_read_budget()` per chunk), **7 timed iterations after 2 warmups**:

| Workload | Payload Size | Median Time | Min Time | Median Throughput | Peak Throughput | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Colored SGR log stream** (`10,000` ANSI-colored lines) | `890,000 B` (`869.1 KiB`) | **`10.04 ms`** | **`9.94 ms`** | **`88.63 MB/s`** (`84.52 MiB/s`) | **`89.57 MB/s`** (`85.42 MiB/s`) | Restored `#[inline(always)] Perform::print` + `print_ascii_fast` inlining + packed `hyperlink_max_cell_key` 1-compare guard (**`+25.2%`** vs `v1.13.0`, **`+6.3%`** vs `v1.12.1`) |
| **Plain ASCII bulk flood** (`10,000` plain lines) | `800,000 B` (`781.3 KiB`) | **`8.01 ms`** | **`7.90 ms`** | **`99.87 MB/s`** (`95.24 MiB/s`) | **`101.25 MB/s`** (`96.56 MiB/s`) | `80 B`/line raw ASCII throughput with inlined `print_ascii_fast` + scrollback eviction slot reuse (**`+45.6%`** vs `v1.13.0`, **`+6.3%`** vs `v1.12.1`) |
| **`agy`-style TUI Unicode/Emoji/Grapheme stream** | `500,650 B` (`488.9 KiB`) | **`4.28 ms`** | **`4.25 ms`** | **`116.89 MB/s`** (`111.48 MiB/s`) | **`117.86 MB/s`** (`112.40 MiB/s`) | Box-drawing (`╭─╮│╰╯├┤`), `⚠️` (VS16), `👨‍💻` (ZWJ), `👍🏽` (skin tone), `🇺🇸` (flags), `🛠` (text-default pictograph), Braille spinners (`⠋..⠏`), `CSI ? 2026 h/l` (**`+15.0%`** vs `v1.13.0`, parity with `v1.12.1`) |
| **Alt-screen TUI full redraw loop** (`200` frames × `40×120`) | `1,710,608 B` (`8,553 B`/frame) | **`15.77 ms`** total (**`0.079 ms/frame`**) | **`15.52 ms`** total (**`0.078 ms/frame`**) | **`12,686 FPS`** (`108.50 MB/s`) | **`12,887 FPS`** (`110.23 MB/s`) | `CSI ? 1049 h`, then 200× (`CSI ? 2026 h` + `CSI 2 J` + `CSI H` + bordered Unicode/emoji 40×120 TUI + `CSI ? 2026 l`) (**`+21.4%` FPS** / **`+15.5%` MB/s** vs `v1.13.0`) |
| **`OSC 8` Unique URLs (`5,000` lines, `>512` URLs + eviction)** | `580,000 B` (`566.4 KiB`) | **`7.77 ms`** | **`7.72 ms`** | **`74.65 MB/s`** (`71.19 MiB/s`) | **`75.10 MB/s`** (`71.62 MiB/s`) | Monotonic `mono_row` + `O(1)` ref-counted `urls_by_id`/`id_by_url` + fast `record_hyperlink_ascii_fast` + packed `hyperlink_max_cell_key` (**`10.8×` faster** than `v1.13.0`'s `6.89 MB/s`) |
| **`OSC 8` Reused URLs (`5,000` lines, `200` URLs + eviction)** | `530,000 B` (`517.6 KiB`) | **`6.71 ms`** | **`6.67 ms`** | **`78.98 MB/s`** (`75.32 MiB/s`) | **`79.44 MB/s`** (`75.76 MiB/s`) | `O(1)` `id_by_url` interning + amortized `O(1)` front-pop scrollback eviction with zero per-line `HashSet` scans (**`16.3×` faster** than `v1.13.0`'s `4.86 MB/s`) |
| **`OSC 8` `ls --hyperlink` (`2,000` lines, `4,000` live spans, `0` evictions)** | `248,000 B` (`242.2 KiB`) | **`3.37 ms`** | **`3.32 ms`** | **`73.50 MB/s`** (`70.09 MiB/s`) | **`74.69 MB/s`** (`71.23 MiB/s`) | `2` links/line (`4,000` spans) + trailing plain ASCII skipping cold cleanup in 1 compare (**`17.8×` faster** than `v1.13.0`'s `4.14 MB/s`; even `4,000` all-unique URLs hitting `MAX_HYPERLINKS=512` runs at **`3.89 ms` / `63.70 MB/s`**, **`15.4×`** faster) |

---

## 5. Software Renderer Latency

Measured via `render_frame_into` with reused `damage_buf` (zero per-frame heap allocations) and warm glyph cache, **100 timed frames after 10 warmup frames**, at `15.0 px` font size with top bar enabled and `8 px` logical padding:

| Scenario | Resolution & Scale | Grid (`cols×rows`) | Median | Min | Theoretical FPS (Median) | Notes |
| :--- | :--- | :---: | ---: | ---: | ---: | :--- |
| **Full text frame (default window)** | `820×540` (`1.0×`) | `89×26` | **`0.26 ms`** (`257.60 µs`) | **`0.25 ms`** (`251.17 µs`) | `3,882 FPS` | Full repaint (`DirtyState::all` + topbar) with `hovered_url` hoisted out of Pass 2 + solid-BG SWAR SSE2 blitting + pre-dilated bold cache (**`-25.2%`** vs `v1.13.0`) |
| **Full text frame (1080p dense bold)** | `1920×1080` (`1.0×`) | `211×54` | **`1.13 ms`** (`1,132.63 µs`) | **`1.11 ms`** (`1,105.53 µs`) | `883 FPS` | Full repaint across all `54` rows of dense colored + bold (`6,372` non-space glyphs/frame, `+4.5%` denser than `v1.12.1`'s `~6,100`-glyph frame) with zero `hovered_url` spill in Pass 2 |
| **Full TUI frame (1080p box + emoji/grapheme)** | `1920×1080` (`1.0×`) | `211×54` | **`0.82 ms`** (`822.55 µs`) | **`0.80 ms`** (`799.81 µs`) | `1,216 FPS` | Procedural `boxdraw.rs` borders/blocks/shades/Braille + `⚠️ 👨‍💻 👍🏽 🇺🇸 🛠` graphemes + solid-BG SWAR glyph blending |
| **1-row partial dirty typing frame (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`10.57 µs`** (`0.011 ms`) | **`10.52 µs`** (`0.011 ms`) | `94,607 FPS` | Dirty-row partial repaint (`1` colored+bold prompt row + block cursor, `dirty_topbar = false`, `hovered_url = None`; **`-8.6%`** vs `v1.13.0`'s `11.56 µs`, parity with same-clock `v1.12.1`'s `10.62 µs`; active `hovered_url = Some` adds only `+0.23 µs` to `10.80 µs`) |
| **Topbar-only close-button hover repaint (1080p)** | `1920×1080` (`1.0×`) | `211×54` | **`10.44 µs`** (`0.010 ms`) | **`9.30 µs`** (`0.009 ms`) | `95,785 FPS` | `DirtyState::default()` + `dirty_topbar = true`, alternating `Normal`/`Hovered` inline-`sqrtss` anti-aliased `×` button (`0` grid rows touched) |
| **1-row partial dirty typing frame (4K HiDPI)** | `3840×2160` (`2.0×`) | `211×54` | **`32.52 µs`** (`0.033 ms`) | **`32.42 µs`** (`0.032 ms`) | `30,750 FPS` | `scale_120 = 240` (`18×38 px` cells, 4× pixel area per row vs 1080p), `< 0.2%` of a `16.67 ms` 60 Hz frame (**`-5.1%`** vs `v1.13.0`, faster than `v1.12.1`'s `32.87 µs`) |

---

## 6. Memory Footprint (`smaps_rollup`) & Runtime Guarantees

### Verified Compact Data Structures & Idle Design

| Guarantee | Verified Value | Details |
| :--- | :--- | :--- |
| **`size_of::<Cell>()`** | **`12 B`** | `char` (4 B) + `fg: Rgb` (3 B) + `bg: Rgb` (3 B) + `flags: u16` (2 B), zero padding |
| **`size_of::<RasterizedGlyph>()`** | **`24 B`** | `xmin`/`ymin` (`i16`) + `width`/`height` (`u16`) + `Box<[u8]>` (16 B) |
| **`size_of::<GraphemeState>()`** | **`12 B`** (`<= 12 B`) | Compact inline grapheme-cluster width tracker (zero heap allocations) |
| **`size_of::<Terminal>()`** | **`680 B`** | Down **`-272 B`** vs `v1.13.0` (`952 B`) and **`-104 B`** vs `v1.12.1` (`784 B`) via lazy `Option<Box<HyperlinkStore>>` & `Option<Box<SavedScreen>>` |
| **OS Threads** | **`1`** (`Threads: 1`) | Single-threaded `calloop` `epoll` loop; zero background worker threads |
| **Idle Wakeups/sec** | **`0.0`** | `next_foreground_poll_action` backs off (`150 ms → 500 ms → 500 ms → TimeoutAction::Drop`) even inside idle `nvim`/`tmux`/`ssh`/`less`; `next_url_reap_action` terminates cleanly (`TimeoutAction::Drop`); `bell` and `sync` timers are one-shot `Drop`; no cursor blink timer; `wl_surface.frame` skips off-workspace draws |

### Standalone `--release` `smaps_rollup` Breakdown (`120×40` Terminal, No `libtest`)

Measured on `btrfs` (`Pss_Shmem = 0 KiB` across all states) with `/usr/share/fonts/TTF/MesloLGSNerdFontMono-Regular.ttf` (`2,944,312 B` / `2,875.3 KiB`).

> **Note on `mmap` vs `Owned` font backing:** For `SIGBUS`/aliasing safety, `src/render/font_mmap.rs` zero-copy `mmap`s a font only when `meta.uid() == 0 && (mode & 0o022) == 0 && geteuid() != 0` on an allowlisted local immutable-safe filesystem (`btrfs`, `ext4`, `xfs`, etc., excluding `overlayfs`) with `MmapOptions::len` pinning, and falls back to a bounded heap copy (`FontBacking::Owned`) otherwise. Inside a rootless Linux user-namespace sandbox, root-owned host files appear as `nobody` (`uid 65534`), exercising the safe `Owned` fallback (`+2,876 KiB` `Pss_Anon`). Both the exact measured `Owned`-fallback figures and the corresponding host `mmap` delta (`-2,876 KiB` private anonymous memory, moved to shared OS page cache) are shown below.

| State | `RSS` | `PSS` | `Pss_Anon` | `Pss_File` | Delta vs Fresh (`PSS` / `Pss_Anon`) | Notes |
| :--- | ---: | ---: | ---: | ---: | ---: | :--- |
| **Fresh `120×40` (warm ASCII glyphs, `Owned` font copy)** | `6,236 KiB` (`6.09 MiB`) | `4,343 KiB` (`4.24 MiB`) | **`3,148 KiB`** (`3.07 MiB`) | `1,195 KiB` (`1.17 MiB`) | — | `3,148 KiB` `Pss_Anon` = `2,876 KiB` owned `MesloLGS` copy + **`272 KiB`** terminal grid (`57.6 KiB`), 95 warm ASCII glyphs, and runtime heap (`Pss_Anon` **`-12 KiB`** vs `v1.12.1`, **`-8 KiB`** vs `v1.13.0`; `0 B` `OSC 8` heap allocs until first link) |
| **Fresh `120×40` (host `uid 0` `mmap` font)** | `~3.1–3.4 MiB` | **`~1.5 MiB`** | **`~272 KiB`** (`~232 KiB` cold) | shared OS page cache | `-2,876 KiB` `Pss_Anon` | On a normal host session, `MesloLGSNerdFontMono-Regular.ttf` is `MAP_PRIVATE` `PROT_READ` (`0 KiB` `Pss_Anon`, shared across all `niri-term` windows) |
| **Full `3,000`-line scrollback (worst-case `120` non-space cols/line)** | `10,560 KiB` (`10.31 MiB`) | `8,667 KiB` (`8.46 MiB`) | `7,472 KiB` (`7.30 MiB`) | `1,195 KiB` (`1.17 MiB`) | **`+4,324 KiB` / `+4,324 KiB`** (`+4.22 MiB`) | Matches exact theoretical worst case `3,000 × 120 × 12 B = 4,320,000 B` (`4,218.75 KiB`) + `VecDeque`/`Box<[Cell]>` metadata; real-world lines with trailing spaces trimmed use less (~`3.0 MiB`) |
| **After `CSI 3 J` (`scrollback.shrink_to_fit()`)** | `6,412 KiB` (`6.26 MiB`) | `4,519 KiB` (`4.41 MiB`) | `3,324 KiB` (`3.25 MiB`) | `1,195 KiB` (`1.17 MiB`) | **`-4,148 KiB` / `-4,148 KiB` reclaimed** | Verified `scrollback.len() == 0` and `scrollback.capacity() == 0`; **`95.9%`** of scrollback anonymous pages immediately returned to the OS |
| **Wayland `wl_shm` surface pool** | `+W × H × 4 B` | `+W × H × 4 B` | `+W × H × 4 B` | `0` | Lazy on first `configure` | Persistent 2-slot double-buffered `SlotPool` ring with buffer-age dirty union (`+1.69 MiB`/slot at `820×540` `Argb8888`, hard `256 MiB` `MAX_SHM_POOL_BYTES` cap, `2.5×` shrink hysteresis) |

---

## 7. Head-to-Head Recovery Comparison (`v1.12.1 → v1.13.0 → v1.13.1`)

| Benchmark | `v1.12.1` (Median) | `v1.13.0` (Median) | `v1.13.1` (Median) | `v1.13.0 → v1.13.1` | Primary Drivers in `v1.13.1` |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **Release Binary Size** | `1,395,200 B` (`1.33 MiB`) | `1,446,280 B` (`1.38 MiB`) | **`1,460,728 B`** (`1.39 MiB`) | `+14.1 KiB` (`+1.00%`) | Added `O(1)` ref-counted `HyperlinkStore`, `#[inline(always)]` `Perform::print`, `record_hyperlink_ascii_fast`, hardened RFC 9110/IPv6 URL validator; still **3** `DT_NEEDED` libs |
| **`size_of::<Terminal>()`** | `784 B` | `952 B` | **`680 B`** | **`-272 B` (`-28.6%`)** | Lazy `Option<Box<HyperlinkStore>>` & `Option<Box<SavedScreen>>` (`-104 B` below `v1.12.1`) |
| **Cold `--version` Exec** | `1.17 ms` (`1,172.6 µs`) | `0.95 ms` (`954.5 µs`) | **`1.10 ms`** (`1,100.6 µs`) | `0.90 ms` min | Clean 3-library dynamic link (`libxkbcommon`, `libgcc_s`, `libc`) |
| **`Terminal::with_config(120, 40)`** | `6.30 µs` | `9.34 µs` | **`6.15 µs`** | **`-34.2%` (`1.52×`)** | Eliminated `HashMap::new()` / `hashmap_random_keys()` syscall on startup (`-2.4%` vs `v1.12.1`) |
| **VTE: Colored SGR (`10k`, `890 KB`)** | `10.67 ms` (`83.41 MB/s`) | `12.57 ms` (`70.81 MB/s`) | **`10.04 ms`** (**`88.63 MB/s`**) | **`+25.2%` (`1.25×`)** | Restored `Perform::print` inlining into `advance_inner` + 1-compare `hyperlink_max_cell_key` (**`+6.3%`** over `v1.12.1`) |
| **VTE: Plain ASCII (`10k`, `800 KB`)** | `8.51 ms` (`93.99 MB/s`) | `11.67 ms` (`68.58 MB/s`) | **`8.01 ms`** (**`99.87 MB/s`**) | **`+45.6%` (`1.46×`)** | Eliminated per-byte `call Perform::print` spill (**`+6.3%`** over `v1.12.1`, `101.3 MB/s` peak) |
| **VTE: `agy` Unicode/Emoji TUI (`500 KB`)** | `4.19 ms` (`119.47 MB/s`) | `4.92 ms` (`101.68 MB/s`) | **`4.28 ms`** (**`116.89 MB/s`**) | **`+15.0%` (`1.15×`)** | Full recovery to `v1.12.1` parity (`115.7 MB/s` same-clock A/B) |
| **VTE: Alt-Screen `200× 40×120`** | `14.28 ms` (`14,006 FPS`) | `19.13 ms` (`10,454 FPS`) | **`15.77 ms`** (**`12,686 FPS`**) | **`+21.4%` (`1.21×`)** | Restored `Perform::print` inlining (`108.5 MB/s` vs `93.9 MB/s` in `v1.13.0`) |
| **VTE: `OSC 8` Unique `5k` (`>512` URLs + evict)** | — (no-op) | `85.48 ms` (`6.89 MB/s`) | **`7.77 ms`** (**`74.65 MB/s`**) | **`10.8×` faster** | Ref-counted `O(1)` URL table + monotonic `mono_row` front-pop + `record_hyperlink_ascii_fast` |
| **VTE: `OSC 8` Reused `5k` (`200` URLs + evict)** | — (no-op) | `114.70 ms` (`4.86 MB/s`) | **`6.71 ms`** (**`78.98 MB/s`**) | **`16.3×` faster** | Eliminated `O(512)` intern scan & per-eviction `HashSet` + `O(4096)` span scan |
| **VTE: `OSC 8` `ls --hyperlink` `2k` (`4k` spans)** | — (no-op) | `59.97 ms` (`4.14 MB/s`) | **`3.37 ms`** (**`73.50 MB/s`**) | **`17.8×` faster** | Packed `hyperlink_max_cell_key` skips trailing plain-ASCII cleanup in 1 compare (`63.7 MB/s` even on 4k all-unique URLs) |
| **Render: `820×540` Full Text (`89×26`)** | `307.96 µs` (`0.31 ms`) | `344.54 µs` (`0.34 ms`) | **`257.60 µs`** (**`0.26 ms`**) | **`-25.2%` (`1.34×`)** | Cold post-pass `render_hovered_url_underline` removed per-cell spills in Pass 2 |
| **Render: `1920×1080` 1-Row Typing (`None`)** | `10.16 µs` (`10.62 µs` A/B) | `11.56 µs` | **`10.57 µs`** | **`-8.6%` (`1.09×`)** | Zero `hovered_url` cost when `None` (`10.80 µs` when hovering; parity with `v1.12.1` A/B) |
| **Render: `3840×2160` (`2.0×`) 1-Row Typing** | `32.87 µs` | `34.28 µs` | **`32.52 µs`** | **`-5.1%` (`1.05×`)** | Zero Pass 2 spills; faster than `v1.12.1` (`30,750 FPS` at 4K HiDPI) |
| **Memory: Fresh `120×40` `Pss_Anon` (`Owned`)** | `3,160 KiB` | `3,156 KiB` | **`3,148 KiB`** | **`-8 KiB`** | `272 KiB` excl. font (`-12 KiB` vs `v1.12.1`), `0 KiB` `OSC 8` heap until first link |

---

## 8. Performance Progression (`v1.9.1` → `v1.11.0` → `v1.12.1` → `v1.13.0` → `v1.13.1`)

| Metric | `v1.9.1` | `v1.11.0` | `v1.12.1` | `v1.13.0` | `v1.13.1` | Highlights |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Release Binary Size** | `1.4 MiB` | `1.31 MiB` (`1,373,328 B`) | `1.33 MiB` (`1,395,200 B`) | `1.38 MiB` (`1,446,280 B`) | **`1.39 MiB`** (`1,460,728 B`) | Full `OSC 8` + URL detection/hardening + triple-click + SIMD `memchr` + SWAR SSE2 blitting in `1.39 MiB` with **3** `DT_NEEDED` libs |
| **Colored SGR VTE (`10k` lines)** | `37.8 MB/s` | `67.1 MB/s` | `83.4 MB/s` | `70.8 MB/s` | **`88.6 MB/s`** (`10.04 ms`) | **`2.34×` faster than `v1.9.1`**, **`+25.2%`** recovery over `v1.13.0` (`+6.3%` over `v1.12.1`) |
| **Plain ASCII VTE (`10k` lines)** | — | `62.8 MB/s` | `94.0 MB/s` | `68.6 MB/s` | **`99.9 MB/s`** (`8.01 ms`, `101.3` peak) | **`+45.6%`** recovery over `v1.13.0` (`+6.3%` over `v1.12.1`) via inlined `Perform::print` |
| **`agy` Unicode/Emoji TUI (`500 KB`)** | — | `89.5 MB/s` | `119.5 MB/s` | `101.7 MB/s` | **`116.9 MB/s`** (`4.28 ms`) | **`+15.0%`** recovery over `v1.13.0`; full Unicode 16.0 grapheme compliance |
| **`OSC 8` Hyperlink Streams** | — | — | — | `4.1–6.9 MB/s` | **`73.5–79.0 MB/s`** | **`10.8×–17.8×` faster** than `v1.13.0` via `O(1)` ref-counted `HyperlinkStore`, monotonic `mono_row`, and packed `hyperlink_max_cell_key` |
| **Full Frame Render (`820×540` text)** | `0.77 ms` | `0.56 ms` | `0.31 ms` | `0.34 ms` | **`0.26 ms`** (`3,882 FPS`) | **`3.0×` faster than `v1.9.1`**; hoisted cold `render_hovered_url_underline` post-pass |
| **1-Row Partial Typing (`1080p` / `4K`)** | `17 µs` / — | `17.0 µs` / `45.2 µs` | `10.2 µs` / `32.9 µs` | `11.6 µs` / `34.3 µs` | **`10.6 µs` / `32.5 µs`** | Zero hover-branch spill when `None`; `94,607 FPS` at `1080p`, `30,750 FPS` at `4K` (`2.0×`) |
| **Core Structs (`Cell` / `Glyph` / `Grapheme` / `Terminal`)** | `12 / 32 / — / —` | `12 / 24 / — / —` | `12 / 24 / 12 / 784 B` | `12 / 24 / 12 / 952 B` | **`12 / 24 / 12 / 680 B`** | `Terminal` shrank `-272 B` below `v1.13.0` (`-104 B` below `v1.12.1`) |
| **Scrollback `CSI 3 J` Reclamation** | — | `-4,148 KiB` (`96.1%`) | `-4,148 KiB` (`96.0%`) | `-4,148 KiB` (`96.0%`) | **`-4,148 KiB` (`95.9%`)** | Verified `scrollback.len() == 0`, `capacity() == 0` in standalone `--release` process |
| **Idle CPU & Wakeups** | `0.0%` | `0.0%` (`0.0/s`) | `0.0%` (`0.0/s`) | `0.0%` (`0.0/s`) | **`0.0%` (`0.0/s`)** | Bounded foreground-poll & URL-reap timers both drop cleanly to `0.0` wakeups/sec |
