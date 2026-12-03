//! corridor's C ABI, between the bridge and a library endpoint (the design's §3.4): its version, and the numbers
//! that cross it. `remote::export!` writes the library's side; the bridge program loads it. `docs/corridor.h` is the
//! same, for C.

/// The ABI's version, which `corridor_abi_version` returns. A library of another version isn't loaded.
pub const VERSION: u32 = 1;

/// A stream's kind, `corridor_open`'s first argument: a call.
pub const CALL: u32 = 1;
/// A subscription.
pub const SUBSCRIBE: u32 = 2;
/// A bytes stream.
pub const BYTES: u32 = 3;

/// What `corridor_next` gives: the stream is done, with nothing more.
pub const END: i32 = 0;
/// A call's reply, JSON; the call is done.
pub const REPLY: i32 = 1;
/// A subscription's event, JSON.
pub const EVENT: i32 = 2;
/// A piece of a bytes stream's data.
pub const DATA: i32 = 3;
/// The stream failed: `{"code": …, "message": …, "retryable": …}`; it is done.
pub const ERROR: i32 = 4;
