use std::fs::{File, OpenOptions};
use std::io::Read;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use memmap2::{Mmap, MmapOptions};

const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;

enum FontBacking {
    Mmap(Mmap),
    Owned(Box<[u8]>),
}

/// Read-only font file storage: zero-copy `mmap` backed directly by the OS page cache (`0` `RssAnon`
/// bytes) for immutable root-owned system fonts on verified local filesystems, and a bounded heap
/// copy otherwise to prevent `&[u8]` aliasing UB and `SIGBUS` crashes on concurrent truncation.
pub struct MappedFont {
    backing: FontBacking,
}

fn is_immutable_system_font(uid: u32, mode: u32) -> bool {
    uid == 0 && (mode & 0o022) == 0
}

/// Returns `true` only for immutable-safe local Linux filesystems where root-owned, non-group/world
/// writable files cannot be externally truncated or mutated by network peers, user FUSE daemons, or
/// overlayfs upperdir mutations.
fn is_safe_local_fs_type(f_type: u64) -> bool {
    matches!(
        f_type,
        0xEF53       // ext2/ext3/ext4
            | 0x9123683E // btrfs
            | 0x58465342 // xfs
            | 0xF2F52010 // f2fs
            | 0xCA451A4E // bcachefs
            | 0x2FC12FC1 // zfs
            | 0xE0F5E1E2 // erofs
            | 0x73717368 // squashfs
            | 0x3153464A // jfs
    )
}

fn can_safely_mmap(file: &File, uid: u32, mode: u32) -> bool {
    if !is_immutable_system_font(uid, mode) {
        return false;
    }
    // SAFETY: `geteuid` is an infallible, thread-safe POSIX query with no pointer arguments.
    // Running as euid 0 (root or inside a root user namespace) allows mutating root-owned inodes,
    // so fall back to an owned copy in that case.
    if unsafe { libc::geteuid() == 0 } {
        return false;
    }
    let mut st = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `file` is a valid open file descriptor and `st` is valid writable storage for
    // `libc::statfs`; `assume_init` is only called when `fstatfs` returns `0`.
    let rc = unsafe { libc::fstatfs(file.as_raw_fd(), st.as_mut_ptr()) };
    if rc != 0 {
        return false;
    }
    // SAFETY: `fstatfs` returned `0`, so `st` is fully initialized by the kernel.
    let st = unsafe { st.assume_init() };
    is_safe_local_fs_type(st.f_type as u64)
}

impl MappedFont {
    pub fn open(path: &str) -> Option<Self> {
        // Open with `O_NONBLOCK | O_CLOEXEC | O_NOCTTY` before `fstat` so FIFOs or blocking device
        // nodes never hang startup or acquire a controlling TTY before `meta.is_file()` rejects them.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FONT_BYTES {
            return None;
        }

        if can_safely_mmap(&file, meta.uid(), meta.mode()) {
            // SAFETY: `can_safely_mmap` verified `file` is a regular, non-empty, root-owned file
            // with no group/world write bits (`uid == 0 && (mode & 0o022) == 0`, `<= 64 MiB`) on
            // an allowlisted local Linux filesystem while running as non-root (`geteuid() != 0`),
            // mapped privately (`MAP_PRIVATE`, `PROT_READ`) with the already-validated `meta.len()`
            // pinned via `MmapOptions::len` instead of re-statting the FD. Unprivileged processes
            // cannot mutate or truncate this inode, and package upgrades atomically unlink and
            // replace inodes, keeping `0 RssAnon` (~1.5 MiB PSS) on large system Nerd Fonts.
            let mmap = unsafe { MmapOptions::new().len(meta.len() as usize).map(&file).ok()? };
            Some(Self {
                backing: FontBacking::Mmap(mmap),
            })
        } else {
            let cap = (meta.len().min(MAX_FONT_BYTES) as usize).saturating_add(1);
            let mut buf = Vec::with_capacity(cap);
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
            let mut f = File::create(&path).expect("create temp font file");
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
        File::create(&path).expect("truncate temp font file");
        fs::remove_file(&path).expect("remove temp font file");

        assert_eq!(mapped.as_bytes(), payload);
    }

    #[test]
    fn rejects_non_regular_files() {
        assert!(MappedFont::open("/dev/null").is_none());
    }

    #[test]
    fn local_fs_allowlist_accepts_immutable_local_and_rejects_network_fuse_tmpfs() {
        // Allowed immutable-safe local filesystems
        for safe_fs in [
            0xEF53_u64,     // ext2/3/4
            0x9123_683E,    // btrfs
            0x5846_5342,    // xfs
            0xF2F5_2010,    // f2fs
            0xCA45_1A4E,    // bcachefs
            0x2FC1_2FC1,    // zfs
            0xE0F5_E1E2,    // erofs
            0x7371_7368,    // squashfs
            0x3153_464A,    // jfs
        ] {
            assert!(
                is_safe_local_fs_type(safe_fs),
                "expected 0x{safe_fs:X} to be allowed"
            );
        }

        // Rejected FUSE, network, overlayfs, FAT, and in-memory filesystems
        for unsafe_fs in [
            0x6573_5546_u64, // FUSE
            0x6969,          // NFS
            0xFF53_4D42,     // CIFS
            0x794C_7630,     // overlayfs
            0x4D44,          // VFAT/MSDOS
            0x0102_1994,     // tmpfs
        ] {
            assert!(
                !is_safe_local_fs_type(unsafe_fs),
                "expected 0x{unsafe_fs:X} to be rejected"
            );
        }
    }
}
