//! Stream IDs: stream 0 is the connection's own (the HELLO); the client opens every other stream, with odd IDs that
//! only increase, and at most [`MAX_OPEN`] at once.

use std::collections::BTreeSet;
use std::fmt;

use thiserror::Error;

/// The most streams open at once on one connection.
pub(crate) const MAX_OPEN: usize = 64;

/// A stream's ID on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct StreamId(u32);

impl StreamId {
    /// The connection's own stream, which carries the HELLO.
    pub(crate) const CONNECTION: Self = Self(0);

    /// The ID as a frame carries it; any value, checked by whoever handles the frame.
    pub(crate) const fn from_wire(id: u32) -> Self {
        Self(id)
    }

    pub(crate) const fn get(self) -> u32 {
        self.0
    }

    /// Whether the client opened it: client IDs are odd.
    pub(crate) const fn is_client(self) -> bool {
        self.0 % 2 == 1
    }
}

impl fmt::Display for StreamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Why a stream can't be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum StreamError {
    #[error("{MAX_OPEN} streams are open already")]
    TooMany,
    #[error("the connection has used up its stream IDs")]
    Exhausted,
    #[error("stream {0} isn't one the client may open")]
    NotClients(StreamId),
    #[error("stream {id} isn't above the last one opened, {last}")]
    NotIncreasing { id: StreamId, last: StreamId },
}

/// The client's side: hands out odd, increasing IDs, at most [`MAX_OPEN`] open at once.
#[derive(Debug)]
pub(crate) struct Opener {
    next: Option<u32>,
    open: BTreeSet<StreamId>,
}

impl Opener {
    pub(crate) fn new() -> Self {
        Self {
            next: Some(1),
            open: BTreeSet::new(),
        }
    }

    pub(crate) fn open(&mut self) -> Result<StreamId, StreamError> {
        if self.open.len() >= MAX_OPEN {
            return Err(StreamError::TooMany);
        }
        let id = self.next.ok_or(StreamError::Exhausted)?;
        self.next = id.checked_add(2);
        let id = StreamId(id);
        self.open.insert(id);
        Ok(id)
    }

    /// Ends a stream; whether it was open.
    pub(crate) fn close(&mut self, id: StreamId) -> bool {
        self.open.remove(&id)
    }
}

/// The bridge's side: checks the client's OPENs against the same rules.
#[derive(Debug)]
pub(crate) struct Acceptor {
    last: StreamId,
    open: BTreeSet<StreamId>,
}

impl Acceptor {
    pub(crate) fn new() -> Self {
        Self {
            last: StreamId::CONNECTION,
            open: BTreeSet::new(),
        }
    }

    pub(crate) fn accept(&mut self, id: StreamId) -> Result<(), StreamError> {
        if !id.is_client() {
            return Err(StreamError::NotClients(id));
        }
        if id <= self.last {
            return Err(StreamError::NotIncreasing {
                id,
                last: self.last,
            });
        }
        if self.open.len() >= MAX_OPEN {
            return Err(StreamError::TooMany);
        }
        self.last = id;
        self.open.insert(id);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn is_open(&self, id: StreamId) -> bool {
        self.open.contains(&id)
    }

    /// Ends a stream; whether it was open.
    pub(crate) fn close(&mut self, id: StreamId) -> bool {
        self.open.remove(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_opens_odd_increasing_ids() {
        let mut opener = Opener::new();
        let ids: Vec<u32> = (0..4).map(|_| opener.open().unwrap().get()).collect();
        assert_eq!(ids, [1, 3, 5, 7]);
        assert!(ids.iter().all(|id| StreamId::from_wire(*id).is_client()));
    }

    #[test]
    fn a_closed_id_is_never_handed_out_again() {
        let mut opener = Opener::new();
        let first = opener.open().unwrap();
        assert!(opener.close(first));
        assert!(!opener.close(first));
        assert_eq!(opener.open().unwrap(), StreamId::from_wire(3));
    }

    #[test]
    fn the_client_opens_at_most_64_at_once() {
        let mut opener = Opener::new();
        let ids: Vec<StreamId> = (0..MAX_OPEN).map(|_| opener.open().unwrap()).collect();
        assert_eq!(opener.open(), Err(StreamError::TooMany));
        opener.close(ids[10]);
        assert_eq!(opener.open(), Ok(StreamId::from_wire(129)));
    }

    #[test]
    fn the_client_runs_out_of_ids_at_the_top_of_u32() {
        let mut opener = Opener {
            next: Some(u32::MAX),
            open: BTreeSet::new(),
        };
        assert_eq!(opener.open(), Ok(StreamId::from_wire(u32::MAX)));
        assert_eq!(opener.open(), Err(StreamError::Exhausted));
    }

    #[test]
    fn the_host_accepts_odd_increasing_ids_with_gaps() {
        let mut acceptor = Acceptor::new();
        for id in [1, 3, 9, 11] {
            acceptor.accept(StreamId::from_wire(id)).unwrap();
        }
        assert!(acceptor.is_open(StreamId::from_wire(9)));
        assert!(acceptor.close(StreamId::from_wire(9)));
        assert!(!acceptor.is_open(StreamId::from_wire(9)));
        assert!(!acceptor.close(StreamId::from_wire(9)));
    }

    #[test]
    fn the_host_refuses_even_ids_and_stream_0() {
        let mut acceptor = Acceptor::new();
        for id in [0, 2, 4] {
            let id = StreamId::from_wire(id);
            assert_eq!(acceptor.accept(id), Err(StreamError::NotClients(id)));
        }
    }

    #[test]
    fn the_host_refuses_an_id_at_or_below_the_last() {
        let mut acceptor = Acceptor::new();
        acceptor.accept(StreamId::from_wire(5)).unwrap();
        acceptor.close(StreamId::from_wire(5));
        for id in [5, 3] {
            let id = StreamId::from_wire(id);
            assert_eq!(
                acceptor.accept(id),
                Err(StreamError::NotIncreasing {
                    id,
                    last: StreamId::from_wire(5)
                })
            );
        }
    }

    #[test]
    fn the_host_accepts_64_open_streams_and_refuses_the_65th() {
        let mut acceptor = Acceptor::new();
        for n in 0..u32::try_from(MAX_OPEN).unwrap() {
            acceptor.accept(StreamId::from_wire(2 * n + 1)).unwrap();
        }
        assert_eq!(
            acceptor.accept(StreamId::from_wire(129)),
            Err(StreamError::TooMany)
        );
        acceptor.close(StreamId::from_wire(1));
        assert_eq!(acceptor.accept(StreamId::from_wire(129)), Ok(()));
    }
}
