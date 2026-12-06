//! What a handler is given: its stream's context, and the sinks for a subscription's events and a bytes stream's
//! data.

use std::marker::PhantomData;

use serde::Serialize;
use thiserror::Error;
use tokio::sync::{mpsc, watch};

use crate::wire::flow::SendCredit;
use crate::wire::frame::{Frame, Kind, MAX_DATA};
use crate::wire::messages::to_payload;
use crate::wire::outbox::Class;
use crate::wire::streams::StreamId;

/// Frames on their way to the writer.
pub(crate) type Out = mpsc::Sender<(Class, Frame)>;

/// Why a sink couldn't send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum SendError {
    /// The stream is closed: the connection ended, or the client broke flow control.
    #[error("the stream is closed")]
    Closed,
    /// The event serializes to more than the 4 MiB limit.
    #[error("the event is over the 4 MiB limit")]
    TooLarge,
    /// The event didn't serialize.
    #[error("the event didn't serialize")]
    Encode,
}

/// A stream's context.
#[derive(Debug, Clone)]
pub struct Ctx {
    canceled: watch::Receiver<bool>,
    client_version: Option<u32>,
}

impl Ctx {
    pub(crate) fn new(canceled: watch::Receiver<bool>, client_version: Option<u32>) -> Self {
        Self {
            canceled,
            client_version,
        }
    }

    /// The client's [`VERSION`](crate::Protocol::VERSION), within the range the two sides work with (the design's
    /// §3.1), for a handler that adapts what it sends to an older client. `None` in a library endpoint
    /// ([`export!`](crate::remote::export)), whose C ABI doesn't carry the client's HELLO: there the client applies
    /// the range itself.
    #[must_use]
    pub fn client_version(&self) -> Option<u32> {
        self.client_version
    }

    /// Whether the client has canceled the stream, or the connection has ended. The handler's own future is dropped
    /// then anyway; this is for work it started elsewhere.
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        *self.canceled.borrow() || self.canceled.has_changed().is_err()
    }

    /// Waits until the stream is canceled.
    pub async fn canceled(&self) {
        let mut canceled = self.canceled.clone();
        let _ = canceled.wait_for(|canceled| *canceled).await;
    }
}

/// Sends a subscription's events to the client.
#[derive(Debug)]
pub struct EventSink<E> {
    stream: StreamId,
    out: Out,
    event: PhantomData<fn(E)>,
}

impl<E: Serialize> EventSink<E> {
    pub(crate) fn new(stream: StreamId, out: Out) -> Self {
        Self {
            stream,
            out,
            event: PhantomData,
        }
    }

    /// Sends one event; waits while the connection's outgoing queue is full.
    ///
    /// # Errors
    ///
    /// [`SendError::Closed`] once the connection is gone, [`SendError::TooLarge`] for an event over 4 MiB, and
    /// [`SendError::Encode`] for one that doesn't serialize.
    pub async fn send(&self, event: E) -> Result<(), SendError> {
        let payload = to_payload(&event).map_err(|_| SendError::Encode)?;
        let frame = Frame::new(Kind::Msg, self.stream, payload).map_err(|_| SendError::TooLarge)?;
        self.out
            .send((Class::Interactive, frame))
            .await
            .map_err(|_| SendError::Closed)
    }
}

/// Writes a bytes stream's data to the client, as fast as the client's flow-control credit allows.
#[derive(Debug)]
pub struct ByteSink {
    stream: StreamId,
    out: Out,
    credit: SendCredit,
    grants: mpsc::UnboundedReceiver<u32>,
}

impl ByteSink {
    pub(crate) fn new(stream: StreamId, out: Out, grants: mpsc::UnboundedReceiver<u32>) -> Self {
        Self {
            stream,
            out,
            credit: SendCredit::new(),
            grants,
        }
    }

    /// Writes all of `data`, in frames of at most 128 KiB; waits for credit when the client hasn't read enough yet.
    ///
    /// # Errors
    ///
    /// [`SendError::Closed`] once the connection is gone or the client broke flow control.
    pub async fn write(&mut self, mut data: &[u8]) -> Result<(), SendError> {
        while !data.is_empty() {
            let n = self.reserve(data.len().min(MAX_DATA)).await?;
            let frame = Frame::new(Kind::Data, self.stream, data[..n].to_vec())
                .map_err(|_| SendError::TooLarge)?;
            self.out
                .send((Class::Bulk, frame))
                .await
                .map_err(|_| SendError::Closed)?;
            data = &data[n..];
        }
        Ok(())
    }

    async fn reserve(&mut self, wanted: usize) -> Result<usize, SendError> {
        loop {
            while let Ok(grant) = self.grants.try_recv() {
                self.credit.grant(grant).map_err(|_| SendError::Closed)?;
            }
            let n = self.credit.take(wanted);
            if n > 0 {
                return Ok(n);
            }
            let grant = self.grants.recv().await.ok_or(SendError::Closed)?;
            self.credit.grant(grant).map_err(|_| SendError::Closed)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::flow::WINDOW;
    use crate::wire::frame::MAX_MSG;

    fn id() -> StreamId {
        StreamId::from_wire(1)
    }

    #[tokio::test]
    async fn a_ctx_is_canceled_when_told_or_when_its_stream_is_gone() {
        let (tx, rx) = watch::channel(false);
        let ctx = Ctx::new(rx, Some(3));
        assert!(!ctx.is_canceled());
        tx.send(true).unwrap();
        assert!(ctx.is_canceled());
        ctx.canceled().await;

        let (tx, rx) = watch::channel(false);
        let ctx = Ctx::new(rx, None);
        drop(tx);
        assert!(ctx.is_canceled());
        ctx.canceled().await;
    }

    #[tokio::test]
    async fn an_event_goes_out_as_an_interactive_msg() {
        let (out, mut frames) = mpsc::channel(4);
        EventSink::new(id(), out).send(vec![1, 2]).await.unwrap();
        let (class, frame) = frames.recv().await.unwrap();
        assert_eq!(
            (class, frame.kind(), frame.payload()),
            (Class::Interactive, Kind::Msg, &b"[1,2]"[..])
        );
    }

    #[tokio::test]
    async fn an_event_over_4_mib_is_refused() {
        let (out, _frames) = mpsc::channel(4);
        let sink = EventSink::new(id(), out);
        assert_eq!(sink.send("x".repeat(MAX_MSG - 2)).await, Ok(()));
        assert_eq!(
            sink.send("x".repeat(MAX_MSG - 1)).await,
            Err(SendError::TooLarge)
        );
    }

    #[tokio::test]
    async fn an_event_that_doesnt_serialize_is_refused() {
        let (out, _frames) = mpsc::channel(4);
        let map = std::collections::HashMap::from([((1, 2), 3)]);
        assert_eq!(
            EventSink::new(id(), out).send(map).await,
            Err(SendError::Encode)
        );
    }

    #[tokio::test]
    async fn sinks_report_a_closed_connection() {
        let (out, frames) = mpsc::channel(4);
        drop(frames);
        assert_eq!(
            EventSink::new(id(), out.clone()).send(1).await,
            Err(SendError::Closed)
        );
        let (_grants_tx, grants) = mpsc::unbounded_channel();
        assert_eq!(
            ByteSink::new(id(), out, grants).write(b"x").await,
            Err(SendError::Closed)
        );
    }

    #[tokio::test]
    async fn bytes_go_out_as_bulk_data_of_at_most_32_kib() {
        let (out, mut frames) = mpsc::channel(8);
        let (_grants_tx, grants) = mpsc::unbounded_channel();
        ByteSink::new(id(), out, grants)
            .write(&vec![7; MAX_DATA * 2 + 1])
            .await
            .unwrap();
        let sizes: Vec<(Class, usize)> = std::iter::from_fn(|| frames.try_recv().ok())
            .map(|(c, f)| (c, f.payload().len()))
            .collect();
        assert_eq!(
            sizes,
            [
                (Class::Bulk, MAX_DATA),
                (Class::Bulk, MAX_DATA),
                (Class::Bulk, 1)
            ]
        );
    }

    #[tokio::test]
    async fn writing_past_the_window_waits_for_a_grant() {
        let (out, mut frames) = mpsc::channel(64);
        let (grants_tx, grants) = mpsc::unbounded_channel();
        let window = usize::try_from(WINDOW).unwrap();
        let writer = tokio::spawn(async move {
            let mut sink = ByteSink::new(id(), out, grants);
            sink.write(&vec![1; window + 10]).await
        });
        let mut received = 0;
        while received < window {
            received += frames.recv().await.unwrap().1.payload().len();
        }
        tokio::task::yield_now().await;
        assert!(
            frames.try_recv().is_err(),
            "sent past the window without credit"
        );
        grants_tx.send(10).unwrap();
        assert_eq!(frames.recv().await.unwrap().1.payload().len(), 10);
        assert_eq!(writer.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn a_grant_past_the_window_closes_the_stream() {
        let (out, _frames) = mpsc::channel(64);
        let (grants_tx, grants) = mpsc::unbounded_channel();
        grants_tx.send(1).unwrap();
        assert_eq!(
            ByteSink::new(id(), out, grants).write(b"x").await,
            Err(SendError::Closed)
        );
    }
}
