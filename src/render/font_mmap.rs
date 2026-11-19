use std::fs::File;

use memmap2::Mmap;

const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Read-only memory-mapped font file backed directly by the OS page cache (`0` `RssAnon` bytes).
pub struct MappedFont {
    mmap: Mmap,
}

impl MappedFont {
    pub fn open(path: &str) -> Option<Self> {
        // Open first and inspect `fstat` on the open FD to avoid a stat-then-open TOCTOU race.
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_FILE_BYTES {
            return None;
        }
        // SAFETY: `file` is a verified regular, non-empty read-only font file (`<= 64 MiB`),
        // mapped privately (`MAP_PRIVATE`, `PROT_READ`). System font files in `/usr/share/fonts`
        // are immutable during normal operation (package upgrades unlink and replace inodes).
        let mmap = unsafe { Mmap::map(&file).ok()? };
        Some(Self { mmap })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.mmap
    }
}
