//! The wire (the design's §5): the preamble, frames and their JSON payloads, streams, flow control, and the order
//! frames go out in.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the host and client halves use the wire, from COR-4 and COR-5"
    )
)]

pub(crate) mod flow;
pub(crate) mod frame;
pub(crate) mod io;
pub(crate) mod messages;
pub(crate) mod outbox;
pub(crate) mod preamble;
pub(crate) mod streams;
