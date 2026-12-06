//! A library endpoint, loaded and called across corridor's C ABI (the design's §3.4, `docs/corridor.h`).
//!
//! All of the bridge's `unsafe` is here, and no pointer or lifetime leaves this module: [`open`] loads a library and
//! checks it, and its streams take byte slices and give owned buffers, each buffer copied and given back to the
//! library's `corridor_free` at once.
//!
//! What can't be checked, and is the library's word: that each function has the signature the ABI gives it, that
//! loading it runs only its own initializers, and that it keeps the ABI's rules (a buffer valid until freed, a stream
//! valid until closed, `corridor_cancel` safe while `corridor_next` blocks). The ABI version is checked first, so a
//! library of another version is never called otherwise.

#![allow(
    unsafe_code,
    reason = "loading a shared library and calling across the C ABI, which no safe interface offers"
)]

use std::ffi::c_void;
use std::io;
use std::path::Path;
use std::ptr::NonNull;

use corridor::__private::{Item, Library, LibraryStream, OtherAbi, StreamKind, abi};

type AbiVersion = unsafe extern "C" fn() -> u32;
type App = unsafe extern "C" fn(*mut usize) -> *const u8;
type Open = unsafe extern "C" fn(u32, *const u8, usize) -> *mut c_void;
type Next = unsafe extern "C" fn(*mut c_void, *mut *mut u8, *mut usize) -> i32;
type StreamFn = unsafe extern "C" fn(*mut c_void);
type Free = unsafe extern "C" fn(*mut u8, usize);

/// The library's functions. They stay valid for as long as the process lives, since the library is never unloaded.
#[derive(Clone, Copy)]
struct Functions {
    app: App,
    open: Open,
    next: Next,
    cancel: StreamFn,
    close: StreamFn,
    free: Free,
}

/// Loads the library at `path` and checks it is one of corridor's C ABI, of this version: the bridge program's
/// [`Opener`](corridor::__private::Opener).
///
/// # Errors
///
/// [`io::ErrorKind::NotFound`] when no file is there (the app may install it later); [`io::ErrorKind::InvalidData`]
/// when the file isn't a library, lacks one of the ABI's functions, or is of another ABI version (then carrying an
/// [`OtherAbi`]).
pub fn open(path: &Path) -> io::Result<Box<dyn Library>> {
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no file is there"));
    }
    let invalid = |message: String| io::Error::new(io::ErrorKind::InvalidData, message);
    // SAFETY: loading runs the library's initializers; a library endpoint is the app's code, which the user's
    // protocol names and which runs as the SSH user, with no more rights than the user's own login has.
    let library = unsafe { libloading::Library::new(path) }
        .map_err(|error| invalid(format!("it doesn't load as a shared library: {error}")))?;
    // Never unloaded: its threads (a Rust library's runtime) may outlive any stream, and the functions below must
    // stay valid. The bridge is one process per connection, so this keeps one library for one connection.
    let library: &'static libloading::Library = Box::leak(Box::new(library));

    // SAFETY: `corridor_abi_version` takes nothing and returns a `uint32_t` in every version of the ABI.
    let version = unsafe { symbol::<AbiVersion>(library, "corridor_abi_version") }
        .map_err(|error| invalid(format!("it isn't a corridor library: {error}")))?;
    // SAFETY: as above.
    let found = unsafe { version() };
    if found != abi::VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            OtherAbi { library: found },
        ));
    }
    // SAFETY: the library says it speaks this ABI version, whose functions have these signatures.
    let functions = unsafe {
        Functions {
            app: symbol(library, "corridor_app")?,
            open: symbol(library, "corridor_open")?,
            next: symbol(library, "corridor_next")?,
            cancel: symbol(library, "corridor_cancel")?,
            close: symbol(library, "corridor_close")?,
            free: symbol(library, "corridor_free")?,
        }
    };
    Ok(Box::new(LoadedLibrary(functions)))
}

/// The function `name` of `library`, as `T`.
///
/// # Safety
///
/// `T` must be the function's type.
unsafe fn symbol<T: Copy>(library: &'static libloading::Library, name: &str) -> io::Result<T> {
    // SAFETY: the caller vouches for `T`; the library is never unloaded, so the copy outlives nothing.
    unsafe { library.get::<T>(name) }
        .map(|symbol| *symbol)
        .map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("it has no {name}: {error}"),
            )
        })
}

struct LoadedLibrary(Functions);

impl Library for LoadedLibrary {
    fn app(&self) -> Vec<u8> {
        let mut len = 0;
        // SAFETY: `len` is a valid `size_t` to write to; the library keeps the buffer it returns.
        let app = unsafe { (self.0.app)(&raw mut len) };
        if app.is_null() {
            return Vec::new();
        }
        // SAFETY: the ABI: `len` readable bytes at `app`, which the library keeps for as long as it is loaded.
        unsafe { std::slice::from_raw_parts(app, len) }.to_vec()
    }

    fn open(&self, kind: StreamKind, request: &[u8]) -> io::Result<Box<dyn LibraryStream>> {
        // SAFETY: `request` is readable for its length until the call returns, which is all the ABI asks.
        let handle = unsafe { (self.0.open)(kind.code(), request.as_ptr(), request.len()) };
        let handle = NonNull::new(handle).ok_or_else(|| {
            io::Error::other("the library opened no stream (corridor_open gave null)")
        })?;
        Ok(Box::new(Stream {
            functions: self.0,
            handle,
        }))
    }
}

/// One stream, closed when dropped.
struct Stream {
    functions: Functions,
    handle: NonNull<c_void>,
}

// SAFETY: the ABI lets any thread call a stream's functions: `corridor_next` from one at a time, which `&self` and the
// bridge's use (one `next` waited for at a time per stream) give, and `corridor_cancel` from any, also during it.
unsafe impl Send for Stream {}
// SAFETY: as above.
unsafe impl Sync for Stream {}

impl LibraryStream for Stream {
    fn next(&self) -> Item {
        let mut data = std::ptr::null_mut();
        let mut len = 0;
        // SAFETY: the stream is open (closed only on drop), and `data` and `len` are valid to write to.
        let code =
            unsafe { (self.functions.next)(self.handle.as_ptr(), &raw mut data, &raw mut len) };
        let bytes = if data.is_null() {
            Vec::new()
        } else {
            // SAFETY: the ABI: `len` readable bytes at `data`, the bridge's until it gives them to `corridor_free`.
            let bytes = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
            // SAFETY: given back once, as it came.
            unsafe { (self.functions.free)(data, len) };
            bytes
        };
        Item::from_abi(code, bytes)
    }

    fn cancel(&self) {
        // SAFETY: the stream is open; the ABI allows a cancel at any time, from any thread.
        unsafe { (self.functions.cancel)(self.handle.as_ptr()) };
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: dropped means no `next` runs (it takes `&self`), and the stream is closed once.
        unsafe { (self.functions.close)(self.handle.as_ptr()) };
    }
}

// Unix only, as remotes are (the design's §3.4).
#[cfg(all(test, unix))]
mod tests;
