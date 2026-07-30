//! Directory enumeration abstraction: one `RawEntry` per child with all
//! the metadata the scanner needs, however the platform provides it.

use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    Other,
}

#[derive(Debug)]
pub struct RawEntry {
    pub name: Box<str>,
    pub kind: Kind,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
    /// Allocated on-disk size in bytes.
    pub alloc: u64,
    /// Bytes not shared with any other file (APFS clone-aware): what
    /// deleting this file would actually free. Equal to `alloc` when
    /// clone detection is off or unsupported.
    pub private: u64,
}

/// Portable enumeration: `readdir` + one `lstat` per entry.
pub fn read_dir_portable(path: &Path, errors: &mut u64) -> io::Result<Vec<RawEntry>> {
    let rd = fs::read_dir(path)?;
    let mut out = Vec::new();
    for entry in rd {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => {
                *errors += 1;
                continue;
            }
        };
        let meta = match fs::symlink_metadata(entry.path()) {
            Ok(m) => m,
            Err(_) => {
                *errors += 1;
                continue;
            }
        };
        let kind = if meta.is_dir() {
            Kind::Dir
        } else if meta.is_symlink() {
            Kind::Symlink
        } else if meta.is_file() {
            Kind::File
        } else {
            Kind::Other
        };
        let (dev, ino, nlink) = dev_ino_nlink(&meta);
        let alloc = allocated_size(&meta);
        out.push(RawEntry {
            name: entry.file_name().to_string_lossy().into(),
            kind,
            dev,
            ino,
            nlink,
            alloc,
            private: alloc,
        });
    }
    Ok(out)
}

/// Enumerate a directory, preferring the platform fast path. When
/// `with_private` is set (macOS), clone-aware unique sizes are fetched too.
pub fn read_dir(path: &Path, errors: &mut u64, with_private: bool) -> io::Result<Vec<RawEntry>> {
    #[cfg(target_os = "macos")]
    {
        // Fall back per-directory (e.g. exotic network filesystems).
        match crate::bulk::read_dir_bulk(path, errors, with_private) {
            Ok(entries) => return Ok(entries),
            Err(_) => return read_dir_portable(path, errors),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = with_private;
        read_dir_portable(path, errors)
    }
}

/// Allocated on-disk size of an entry, in bytes.
#[cfg(unix)]
pub fn allocated_size(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    // st_blocks is always in 512-byte units
    meta.blocks() * 512
}

#[cfg(not(unix))]
pub fn allocated_size(meta: &fs::Metadata) -> u64 {
    meta.len()
}

#[cfg(unix)]
pub fn dev_ino_nlink(meta: &fs::Metadata) -> (u64, u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino(), meta.nlink())
}

#[cfg(not(unix))]
pub fn dev_ino_nlink(_meta: &fs::Metadata) -> (u64, u64, u64) {
    (0, 0, 1)
}
