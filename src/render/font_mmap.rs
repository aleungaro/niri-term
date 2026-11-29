use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use memmap2::Mmap;

const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;

enum FontBacking {
    Mmap(Mmap),
    Owned(Box<[u8]>),
}

/// Read-only font file storage: zero-copy `mmap` backed directly by the OS page cache (`0` `RssAnon`
/// bytes) for immutable root-owned system fonts, and a bounded heap copy for user-writable fonts
/// to prevent `&[u8]` aliasing UB and `SIGBUS` crashes on concurrent truncation/modification.
pub struct MappedFont {
    backing: FontBacking,
}

fn is_immutable_system_font(uid: u32, mode: u32) -> bool {
    uid == 0 && (mode & 0o022) == 0
}

impl MappedFont {
    pub fn open(path: &str) -> Option<Self> {
        // Open with `O_NONBLOCK | O_CLOEXEC` before `fstat` so FIFOs or blocking device nodes
        // never hang startup before `meta.is_file()` rejects them, and avoid stat-then-open TOCTOU.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_BYTES {
            return None;
        }

        if is_immutable_system_font(meta.uid(), meta.mode()) {
            // SAFETY: `file` is a verified regular, non-empty, root-owned file with no group/world
            // write bits (`uid == 0 && (mode & 0o022) == 0`, `<= 64 MiB`), mapped privately
            // (`MAP_PRIVATE`, `PROT_READ`). Unprivileged processes cannot mutate or truncate this
            // inode, and package upgrades atomically unlink and replace inodes, so the mapped
            // bytes remain immutable for the process lifetime while keeping `0 RssAnon` (~1.5 MiB
            // PSS) on large system Nerd Fonts.
            let mmap = unsafe { Mmap::map(&file).ok()? };
            Some(Self {
                backing: FontBacking::Mmap(mmap),
            })
        } else {
            let mut buf = Vec::new();
            file.take(MAX_FONT_BYTES + 1).read_to_end(&mut buf).ok()?;
            if buf.is_empty() || (buf.len() as u64) > MAX_FONT_BYTES {
                return None;
            }
            Some(Self {
                backing: FontBacking::Owned(buf.into_boxed_slice()),
            })
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        match &self.backing {
            FontBacking::Mmap(mmap) => mmap,
            FontBacking::Owned(bytes) => bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn immutable_system_font_predicate_requires_root_and_no_group_world_write() {
        assert!(is_immutable_system_font(0, 0o100644));
        assert!(is_immutable_system_font(0, 0o100444));
        assert!(!is_immutable_system_font(1000, 0o100644));
        assert!(!is_immutable_system_font(0, 0o100664));
        assert!(!is_immutable_system_font(0, 0o100646));
        assert!(!is_immutable_system_font(0, 0o100666));
    }

    #[test]
    fn user_owned_font_uses_owned_copy_safe_after_truncation_and_deletion() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "niri-term-font-mmap-test-{}-{nanos}.ttf",
            std::process::id()
        ));
        let payload = b"synthetic-user-writable-font-payload-bytes";

        {
            let mut f = fs::File::create(&path).expect("create temp font file");
            f.write_all(payload).expect("write payload");
            f.sync_all().expect("sync temp font file");
        }

        let path_str = path.to_str().expect("utf-8 temp path");
        let mapped = MappedFont::open(path_str).expect("open user-owned temp font");
        assert!(
            matches!(mapped.backing, FontBacking::Owned(_)),
            "user-owned file must use FontBacking::Owned rather than mmap"
        );
        assert_eq!(mapped.as_bytes(), payload);

        // Truncate and immediately unlink the backing file; owned bytes must stay intact and safe.
        fs::File::create(&path).expect("truncate temp font file");
        fs::remove_file(&path).expect("remove temp font file");

        assert_eq!(mapped.as_bytes(), payload);
    }

    #[test]
    fn rejects_non_regular_files() {
        assert!(MappedFont::open("/dev/null").is_none());
    }
}
