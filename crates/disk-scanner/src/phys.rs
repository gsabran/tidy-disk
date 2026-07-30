//! Physical location of a file's first data block — the primitive behind
//! clone detection: copy-on-write clones (APFS clonefile, XFS/btrfs
//! reflinks) share physical extents, so two files reporting the same
//! offset provably share storage.

#![cfg(any(target_os = "macos", target_os = "linux"))]

#[cfg(target_os = "macos")]
pub use crate::bulk::first_block_phys;

/// Linux: FIEMAP ioctl, first extent's physical offset. Falls back to a
/// per-inode value for empty/unmapped files so an unproven file can never
/// make two candidates look identical.
#[cfg(target_os = "linux")]
pub fn first_block_phys(path: &std::path::Path) -> std::io::Result<u64> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    #[repr(C)]
    #[derive(Default)]
    struct FiemapExtent {
        logical: u64,
        physical: u64,
        length: u64,
        reserved64: [u64; 2],
        flags: u32,
        reserved: [u32; 3],
    }
    #[repr(C)]
    #[derive(Default)]
    struct Fiemap {
        start: u64,
        length: u64,
        flags: u32,
        mapped_extents: u32,
        extent_count: u32,
        reserved: u32,
        extent: FiemapExtent,
    }
    const FS_IOC_FIEMAP: u64 = 0xC020660B;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;

    let mut map = Fiemap {
        length: u64::MAX,
        extent_count: 1,
        ..Default::default()
    };
    let rc = unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP as _, &mut map) };
    if rc == 0 && map.mapped_extents > 0 {
        return Ok(map.extent.physical);
    }
    // No extents (empty/inline file) or FIEMAP unsupported: per-inode value.
    let ino = file.metadata()?.ino();
    Ok(u64::MAX ^ ino.wrapping_mul(0x9E3779B97F4A7C15))
}
