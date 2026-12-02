//! The wire (the design's §5): the preamble, frames and their JSON payloads, streams, flow control, and the order
//! frames go out in.

pub(crate) mod flow;
pub(crate) mod frame;
pub(crate) mod io;
pub(crate) mod messages;
pub(crate) mod outbox;
pub(crate) mod preamble;
pub(crate) mod streams;
