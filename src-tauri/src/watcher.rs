//! Live filesystem watching via FSEvents. Directory-granularity change
//! events for the scan root are delivered (batched by the kernel with the
//! configured latency) to an mpsc channel; dropping the [`Watcher`] stops
//! the stream.

#![cfg(target_os = "macos")]

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::Path;
use std::sync::mpsc::Sender;

/// One changed directory: (path, event flags).
pub type Change = (String, u32);

pub const FLAG_MUST_SCAN_SUBDIRS: u32 = 0x0000_0001;
pub const FLAG_USER_DROPPED: u32 = 0x0000_0002;
pub const FLAG_KERNEL_DROPPED: u32 = 0x0000_0004;

type CFRef = *const c_void;
type FSEventStreamRef = *mut c_void;

#[repr(C)]
struct FSEventStreamContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

type Callback = extern "C" fn(
    stream: FSEventStreamRef,
    info: *mut c_void,
    num_events: usize,
    event_paths: *mut c_void,
    event_flags: *const u32,
    event_ids: *const u64,
);

#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    fn FSEventStreamCreate(
        allocator: CFRef,
        callback: Callback,
        context: *const FSEventStreamContext,
        paths_to_watch: CFRef,
        since_when: u64,
        latency: f64,
        flags: u32,
    ) -> FSEventStreamRef;
    fn FSEventStreamSetDispatchQueue(stream: FSEventStreamRef, queue: *mut c_void);
    fn FSEventStreamStart(stream: FSEventStreamRef) -> u8;
    fn FSEventStreamStop(stream: FSEventStreamRef);
    fn FSEventStreamInvalidate(stream: FSEventStreamRef);
    fn FSEventStreamRelease(stream: FSEventStreamRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithBytes(
        allocator: CFRef,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external: u8,
    ) -> CFRef;
    fn CFArrayCreate(
        allocator: CFRef,
        values: *const CFRef,
        num_values: isize,
        callbacks: CFRef,
    ) -> CFRef;
    fn CFRelease(cf: CFRef);
    static kCFTypeArrayCallBacks: c_void;
}

extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const SINCE_NOW: u64 = u64::MAX; // kFSEventStreamEventIdSinceNow

extern "C" fn stream_callback(
    _stream: FSEventStreamRef,
    info: *mut c_void,
    num_events: usize,
    event_paths: *mut c_void,
    event_flags: *const u32,
    _event_ids: *const u64,
) {
    let tx = unsafe { &*(info as *const Sender<Vec<Change>>) };
    let paths = event_paths as *const *const c_char;
    let mut batch = Vec::with_capacity(num_events);
    for i in 0..num_events {
        unsafe {
            let path = CStr::from_ptr(*paths.add(i)).to_string_lossy().into_owned();
            batch.push((path, *event_flags.add(i)));
        }
    }
    let _ = tx.send(batch);
}

pub struct Watcher {
    stream: FSEventStreamRef,
    queue: *mut c_void,
    /// Owned sender handed to the callback via the context pointer.
    tx: *mut Sender<Vec<Change>>,
}

// The raw pointers are only touched from `drop`, and FSEvents delivers on
// its own queue; the handle itself is just an opaque owner.
unsafe impl Send for Watcher {}

impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            dispatch_release(self.queue);
            drop(Box::from_raw(self.tx)); // closes the channel
        }
    }
}

/// Start watching `root`; changed-directory batches arrive on `tx`.
pub fn start(root: &Path, tx: Sender<Vec<Change>>) -> Result<Watcher, String> {
    let path = root.to_string_lossy();
    unsafe {
        let cf_path = CFStringCreateWithBytes(
            std::ptr::null(),
            path.as_bytes().as_ptr(),
            path.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
            0,
        );
        if cf_path.is_null() {
            return Err("could not create CFString".into());
        }
        let paths = CFArrayCreate(
            std::ptr::null(),
            &cf_path,
            1,
            &kCFTypeArrayCallBacks as *const c_void,
        );
        CFRelease(cf_path);
        if paths.is_null() {
            return Err("could not create CFArray".into());
        }

        let tx = Box::into_raw(Box::new(tx));
        let context = FSEventStreamContext {
            version: 0,
            info: tx as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        let stream = FSEventStreamCreate(
            std::ptr::null(),
            stream_callback,
            &context,
            paths,
            SINCE_NOW,
            1.0, // coalesce for a second; the UI updates are not urgent
            0,   // directory-level granularity
        );
        CFRelease(paths);
        if stream.is_null() {
            drop(Box::from_raw(tx));
            return Err("FSEventStreamCreate failed".into());
        }

        let label = CString::new("disk-usage-explorer.fsevents").unwrap();
        let queue = dispatch_queue_create(label.as_ptr(), std::ptr::null());
        FSEventStreamSetDispatchQueue(stream, queue);
        if FSEventStreamStart(stream) == 0 {
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
            dispatch_release(queue);
            drop(Box::from_raw(tx));
            return Err("FSEventStreamStart failed".into());
        }
        Ok(Watcher { stream, queue, tx })
    }
}
