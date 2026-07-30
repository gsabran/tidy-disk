//! macOS fast directory enumeration via `getattrlistbulk(2)`.
//!
//! One syscall returns a batch of entries with name, object type, inode,
//! link count and allocated size — so regular files need no per-entry
//! `lstat`, which is where a naive walk spends most of its time.

#![cfg(target_os = "macos")]

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::raw::{Kind, RawEntry};

const ATTR_BIT_MAP_COUNT: u16 = 5;

const ATTR_CMN_NAME: u32 = 0x0000_0001;
const ATTR_CMN_DEVID: u32 = 0x0000_0002;
const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
const ATTR_CMN_FILEID: u32 = 0x0200_0000;
const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;

const ATTR_DIR_ALLOCSIZE: u32 = 0x0000_0008;

const ATTR_FILE_LINKCOUNT: u32 = 0x0000_0001;
const ATTR_FILE_ALLOCSIZE: u32 = 0x0000_0004;

/// Bytes not shared with any other file (APFS clones): what deleting frees.
const ATTR_CMNEXT_PRIVATESIZE: u32 = 0x0000_0008;
/// Option flag: interpret `forkattr` as ATTR_CMNEXT_* attributes.
const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x0000_0020;

// fsobj_type_t values (sys/vnode.h)
const VREG: u32 = 1;
const VDIR: u32 = 2;
const VLNK: u32 = 5;

#[repr(C)]
struct AttrList {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AttributeSet {
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AttrReference {
    dataoffset: i32,
    length: u32,
}

extern "C" {
    fn getattrlistbulk(
        dirfd: libc::c_int,
        attr_list: *mut AttrList,
        attr_buf: *mut libc::c_void,
        attr_buf_size: libc::size_t,
        options: u64,
    ) -> libc::c_int;
}

/// Physical device offset of a file's first data block (`F_LOG2PHYS`).
/// APFS clones share data blocks, so two files reporting the same offset
/// provably share storage. Returns 0 for empty files.
pub fn first_block_phys(path: &Path) -> io::Result<u64> {
    // sys/fcntl.h declares struct log2phys under `#pragma pack(4)`:
    // devoffset sits at byte offset 12, not 16.
    #[repr(C, packed(4))]
    struct Log2Phys {
        flags: u32,
        contigbytes: i64,
        devoffset: i64,
    }

    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let fd = unsafe {
        libc::open(
            cpath.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd: OwnedFd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut l2p = Log2Phys {
        flags: 0,
        contigbytes: 0,
        devoffset: 0,
    };
    let mut rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_LOG2PHYS, &mut l2p) };
    if rc != 0 {
        // Freshly written files may have no physical blocks yet (delayed
        // allocation). Flush once and retry.
        unsafe { libc::fsync(fd.as_raw_fd()) };
        rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_LOG2PHYS, &mut l2p) };
    }
    if rc != 0 {
        // Still no blocks (e.g. empty file). Return a per-inode value so
        // an unproven file can never make two candidates look identical.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } == 0 {
            return Ok(u64::MAX ^ (st.st_ino).wrapping_mul(0x9E3779B97F4A7C15));
        }
        return Err(io::Error::last_os_error());
    }
    let devoffset = l2p.devoffset; // copy out of the packed struct
    Ok(devoffset as u64)
}

/// Cursor over one packed, 4-byte-aligned attribute record.
struct Fields {
    ptr: *const u8,
}

impl Fields {
    unsafe fn take<T: Copy>(&mut self) -> T {
        let v = (self.ptr as *const T).read_unaligned();
        self.ptr = self.ptr.add(std::mem::size_of::<T>());
        v
    }
}

/// Enumerate `path` with metadata in bulk. `errors` is incremented for
/// entries the kernel reported as unreadable. When `with_private` is set,
/// each file's clone-aware unique size is fetched too (extra kernel work).
pub fn read_dir_bulk(
    path: &Path,
    errors: &mut u64,
    with_private: bool,
) -> io::Result<Vec<RawEntry>> {
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
    let fd = unsafe {
        libc::open(
            cpath.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd: OwnedFd = unsafe { OwnedFd::from_raw_fd(fd) };

    let mut attrs = AttrList {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ATTR_CMN_RETURNED_ATTRS
            | ATTR_CMN_ERROR
            | ATTR_CMN_NAME
            | ATTR_CMN_DEVID
            | ATTR_CMN_OBJTYPE
            | ATTR_CMN_FILEID,
        volattr: 0,
        dirattr: ATTR_DIR_ALLOCSIZE,
        fileattr: ATTR_FILE_LINKCOUNT | ATTR_FILE_ALLOCSIZE,
        forkattr: if with_private {
            ATTR_CMNEXT_PRIVATESIZE
        } else {
            0
        },
    };
    let options = if with_private {
        FSOPT_ATTR_CMN_EXTENDED
    } else {
        0
    };

    let mut buf = vec![0u8; 128 * 1024];
    let mut out = Vec::new();

    loop {
        let n = unsafe {
            getattrlistbulk(
                fd.as_raw_fd(),
                &mut attrs,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
                options,
            )
        };
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        if n == 0 {
            return Ok(out);
        }

        let mut cursor = buf.as_ptr();
        for _ in 0..n {
            // Each record starts with its total length.
            let entry_len = unsafe { (cursor as *const u32).read_unaligned() };
            let mut f = Fields {
                ptr: unsafe { cursor.add(4) },
            };
            unsafe {
                let returned: AttributeSet = f.take();

                // ATTR_CMN_ERROR is returned immediately after RETURNED_ATTRS.
                if returned.commonattr & ATTR_CMN_ERROR != 0 {
                    let err: u32 = f.take();
                    if err != 0 {
                        *errors += 1;
                        cursor = cursor.add(entry_len as usize);
                        continue;
                    }
                }

                let mut name = String::new();
                if returned.commonattr & ATTR_CMN_NAME != 0 {
                    let ref_loc = f.ptr;
                    let nref: AttrReference = f.take();
                    let cstr = CStr::from_ptr(ref_loc.offset(nref.dataoffset as isize) as *const i8);
                    name = cstr.to_string_lossy().into_owned();
                }
                let mut dev = 0u64;
                if returned.commonattr & ATTR_CMN_DEVID != 0 {
                    dev = f.take::<i32>() as u64;
                }
                let mut objtype = 0u32;
                if returned.commonattr & ATTR_CMN_OBJTYPE != 0 {
                    objtype = f.take();
                }
                let mut ino = 0u64;
                if returned.commonattr & ATTR_CMN_FILEID != 0 {
                    ino = f.take();
                }
                let mut alloc = 0u64;
                if returned.dirattr & ATTR_DIR_ALLOCSIZE != 0 {
                    alloc = f.take();
                }
                let mut nlink = 1u64;
                if returned.fileattr & ATTR_FILE_LINKCOUNT != 0 {
                    nlink = f.take::<u32>() as u64;
                }
                if returned.fileattr & ATTR_FILE_ALLOCSIZE != 0 {
                    alloc = f.take();
                }
                // With FSOPT_ATTR_CMN_EXTENDED, forkattr bits are CMNEXT_*.
                let mut private = alloc;
                if returned.forkattr & ATTR_CMNEXT_PRIVATESIZE != 0 {
                    private = f.take();
                }

                let kind = match objtype {
                    VDIR => Kind::Dir,
                    VREG => Kind::File,
                    VLNK => Kind::Symlink,
                    _ => Kind::Other,
                };
                if !name.is_empty() {
                    out.push(RawEntry {
                        name: name.into_boxed_str(),
                        kind,
                        dev,
                        ino,
                        nlink,
                        alloc,
                        private,
                    });
                }
                cursor = cursor.add(entry_len as usize);
            }
        }
    }
}
