//! One connection at the endpoint, served: the HELLOs, then each stream the client opens, each in a task of its own,
//! until the input ends. A writer task sends the frames, interactive before bulk. The bridge in between adds the
//! preamble and its machine's details to the HELLO.

use std::collections::HashMap;
use std::io;
use std::marker::PhantomData;
use std::sync::Arc;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle};

use super::Handle;
use super::sinks::{ByteSink, Ctx, EventSink, Out};
use crate::wire::frame::{Frame, Kind};
use crate::wire::io::{FrameReader, FrameWriter, ReadError};
use crate::wire::messages::{
    App, End, EndError, Hello, Open, StreamKind, WIRE_VERSION, from_payload, to_payload,
};
use crate::wire::outbox::{Class, Outbox};
use crate::wire::streams::{Acceptor, StreamId};
use crate::{Protocol, RemoteError};

/// Frames waiting for the writer, beyond which senders wait.
const OUT_CAPACITY: usize = 64;
/// Frames the writer holds to order them, interactive first.
const OUTBOX_MAX: usize = 256;
/// Frames written in one flush.
const BATCH: usize = 32;

/// Why serving a connection failed: exit code 70.
#[derive(Debug, Error)]
pub(crate) enum Failure {
    #[error("reading the client's frames: {0}")]
    Read(#[from] ReadError),
    #[error("writing frames: {0}")]
    Write(#[from] io::Error),
    #[error("the client's first frame was a {0:?}, not a HELLO")]
    NoHello(Kind),
    #[error("the client's HELLO didn't decode: {0}")]
    BadHello(serde_json::Error),
    #[error(
        "the client speaks wire {wire} with {name} {version}; this endpoint speaks wire {WIRE_VERSION} with {ours}"
    )]
    Mismatch {
        wire: u32,
        name: String,
        version: u32,
        ours: String,
    },
    #[error("the client sent a second HELLO")]
    SecondHello,
    #[error("the writer stopped: {0}")]
    Writer(JoinError),
}

/// Serves one connection on `input` and `output`: returns when `input` ends.
pub(crate) async fn serve<P, H, R, W>(
    handler: Arc<H>,
    app: App,
    input: R,
    output: W,
) -> Result<(), Failure>
where
    P: Protocol,
    H: Handle<P>,
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut writer = FrameWriter::new(output);
    let hello = Hello {
        corridor: WIRE_VERSION,
        app: app.clone(),
        endpoint: None,
        host: None,
        error: None,
    };
    writer.queue(
        &Frame::new(
            Kind::Hello,
            StreamId::CONNECTION,
            to_payload(&hello).expect("a HELLO always serializes"),
        )
        .expect("a HELLO is far under the 4 MiB limit"),
    );
    writer.flush().await?;

    let mut reader = FrameReader::new(input);
    if !read_hello(&mut reader, &app).await? {
        return Ok(());
    }
    serve_streams::<P, H, R, W>(handler, reader, writer).await
}

/// Serves the streams of a connection whose HELLOs are done, `reader` holding whatever came behind the client's: each
/// stream the client opens, in a task of its own, until the input ends. The bridge serves a command endpoint so.
pub(crate) async fn serve_streams<P, H, R, W>(
    handler: Arc<H>,
    reader: FrameReader<R>,
    writer: FrameWriter<W>,
) -> Result<(), Failure>
where
    P: Protocol,
    H: Handle<P>,
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, frames) = mpsc::channel(OUT_CAPACITY);
    let writing = tokio::spawn(write_frames(writer, frames));
    let reading = read_frames::<P, H, R>(handler, reader, out).await;
    let written = writing.await.map_err(Failure::Writer)?;
    reading?;
    Ok(written?)
}

async fn write_frames<W: AsyncWrite + Unpin>(
    mut writer: FrameWriter<W>,
    mut frames: mpsc::Receiver<(Class, Frame)>,
) -> io::Result<()> {
    let mut outbox = Outbox::default();
    loop {
        if outbox.is_empty() {
            match frames.recv().await {
                Some((class, frame)) => outbox.push(class, frame),
                None => break,
            }
        }
        while outbox.len() < OUTBOX_MAX {
            let Ok((class, frame)) = frames.try_recv() else {
                break;
            };
            outbox.push(class, frame);
        }
        for frame in std::iter::from_fn(|| outbox.pop()).take(BATCH) {
            writer.queue(&frame);
        }
        writer.flush().await?;
    }
    writer.close().await
}

/// Reads the client's HELLO and checks it names this wire and `app`; false when the input ended first.
async fn read_hello<R: AsyncRead + Unpin>(
    reader: &mut FrameReader<R>,
    app: &App,
) -> Result<bool, Failure> {
    let Some(first) = reader.read().await? else {
        return Ok(false);
    };
    if first.kind() != Kind::Hello {
        return Err(Failure::NoHello(first.kind()));
    }
    let hello: Hello = from_payload(first.payload()).map_err(Failure::BadHello)?;
    if hello.corridor != WIRE_VERSION
        || (&hello.app.name, hello.app.version) != (&app.name, app.version)
    {
        return Err(Failure::Mismatch {
            wire: hello.corridor,
            name: hello.app.name.to_string(),
            version: hello.app.version,
            ours: format!("{} {}", app.name, app.version),
        });
    }
    Ok(true)
}

async fn read_frames<P: Protocol, H: Handle<P>, R: AsyncRead + Unpin>(
    handler: Arc<H>,
    mut reader: FrameReader<R>,
    out: Out,
) -> Result<(), Failure> {
    tracing::debug!("connection open");
    let mut streams = Streams::<P, H>::new(handler, out);
    let result = loop {
        match reader.read().await {
            Ok(Some(frame)) => {
                if let Err(failure) = streams.handle(frame).await {
                    break Err(failure);
                }
            }
            Ok(None) => break Ok(()),
            Err(error) => break Err(error.into()),
        }
    };
    streams.stop_all();
    tracing::debug!("connection closed");
    result
}

/// A stream whose handler runs.
struct HandlerTask {
    task: JoinHandle<()>,
    cancel: watch::Sender<bool>,
    grants: Option<mpsc::UnboundedSender<u32>>,
}

struct Streams<P, H> {
    handler: Arc<H>,
    out: Out,
    acceptor: Acceptor,
    running: HashMap<StreamId, HandlerTask>,
    done: mpsc::UnboundedSender<StreamId>,
    finished: mpsc::UnboundedReceiver<StreamId>,
    protocol: PhantomData<fn() -> P>,
}

impl<P: Protocol, H: Handle<P>> Streams<P, H> {
    fn new(handler: Arc<H>, out: Out) -> Self {
        let (done, finished) = mpsc::unbounded_channel();
        Self {
            handler,
            out,
            acceptor: Acceptor::new(),
            running: HashMap::new(),
            done,
            finished,
            protocol: PhantomData,
        }
    }

    async fn handle(&mut self, frame: Frame) -> Result<(), Failure> {
        self.reap();
        let id = frame.stream();
        match frame.kind() {
            Kind::Hello => return Err(Failure::SecondHello),
            Kind::Open => self.open(id, frame.payload()).await,
            Kind::Credit => {
                let amount = frame
                    .credit_amount()
                    .expect("a CREDIT frame carries its amount");
                match self.running.get(&id).map(|running| running.grants.as_ref()) {
                    Some(Some(grants)) => {
                        let _ = grants.send(amount);
                    }
                    Some(None) => {
                        self.reset(id, "CREDIT on a stream that isn't a bytes stream")
                            .await;
                    }
                    None => {}
                }
            }
            Kind::End => {
                if self.stop(id) {
                    self.send(Class::Interactive, end(id, None)).await;
                }
            }
            Kind::Reset => {
                self.stop(id);
            }
            Kind::Msg | Kind::Data => {
                if self.running.contains_key(&id) {
                    self.reset(
                        id,
                        "the client sent on a stream that only the bridge sends on",
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    /// Forgets the streams whose handlers have finished.
    fn reap(&mut self) {
        while let Ok(id) = self.finished.try_recv() {
            self.running.remove(&id);
            self.acceptor.close(id);
        }
    }

    async fn open(&mut self, id: StreamId, payload: &[u8]) {
        if let Err(refusal) = self.acceptor.accept(id) {
            tracing::debug!(stream = %id, %refusal, "open refused");
            self.send(
                Class::Interactive,
                Frame::reset(id).expect("an OPEN is never on stream 0"),
            )
            .await;
            return;
        }
        let open: Open = match from_payload(payload) {
            Ok(open) => open,
            Err(error) => {
                self.acceptor.close(id);
                self.send(
                    Class::Interactive,
                    end(id, Some(RemoteError::bad_request(error))),
                )
                .await;
                return;
            }
        };
        tracing::debug!(stream = %id, kind = ?open.kind, "stream open");
        let (cancel, canceled) = watch::channel(false);
        let ctx = Ctx::new(canceled);
        let (handler, out, done) = (self.handler.clone(), self.out.clone(), self.done.clone());
        let (task, grants) = match open.kind {
            StreamKind::Call => (
                tokio::spawn(call::<P, H>(handler, id, open.body, ctx, out, done)),
                None,
            ),
            StreamKind::Subscribe => (
                tokio::spawn(subscribe::<P, H>(handler, id, open.body, ctx, out, done)),
                None,
            ),
            StreamKind::Bytes => {
                let (grants, granted) = mpsc::unbounded_channel();
                (
                    tokio::spawn(bytes::<P, H>(
                        handler, id, open.body, ctx, out, done, granted,
                    )),
                    Some(grants),
                )
            }
            StreamKind::Ping => {
                self.acceptor.close(id);
                self.send(Class::Interactive, end(id, None)).await;
                return;
            }
        };
        self.running.insert(
            id,
            HandlerTask {
                task,
                cancel,
                grants,
            },
        );
    }

    /// Cancels a running stream's handler; whether it was running.
    fn stop(&mut self, id: StreamId) -> bool {
        let Some(running) = self.running.remove(&id) else {
            return false;
        };
        let _ = running.cancel.send(true);
        running.task.abort();
        self.acceptor.close(id);
        tracing::debug!(stream = %id, "stream canceled");
        true
    }

    async fn reset(&mut self, id: StreamId, why: &str) {
        tracing::debug!(stream = %id, why, "stream reset");
        self.stop(id);
        self.send(
            Class::Interactive,
            Frame::reset(id).expect("only stream 0 can't be reset, and it is never open"),
        )
        .await;
    }

    async fn send(&self, class: Class, frame: Frame) {
        let _ = self.out.send((class, frame)).await;
    }

    fn stop_all(&mut self) {
        for id in self.running.keys().copied().collect::<Vec<_>>() {
            self.stop(id);
        }
    }
}

/// A stream's END, with the handler's error if it failed.
pub(crate) fn end(id: StreamId, error: Option<RemoteError>) -> Frame {
    let end = End {
        error: error.map(|error| EndError {
            code: error.code().to_owned(),
            message: error.message().to_owned(),
            retryable: error.is_retryable(),
        }),
    };
    let payload = to_payload(&end).expect("an END always serializes");
    Frame::new(Kind::End, id, payload).unwrap_or_else(|_| {
        let short = End {
            error: Some(EndError {
                code: "too_large".into(),
                message: String::new(),
                retryable: false,
            }),
        };
        Frame::new(
            Kind::End,
            id,
            to_payload(&short).expect("an END always serializes"),
        )
        .expect("a short END fits the limit")
    })
}

/// A call's reply as a frame: `bad_reply` when it doesn't serialize, `too_large` over the limit.
pub(crate) fn reply<T: serde::Serialize>(id: StreamId, value: &T) -> Result<Frame, RemoteError> {
    let payload = to_payload(value).map_err(|error| {
        RemoteError::new("bad_reply", format!("the answer didn't serialize: {error}"))
    })?;
    Frame::new(Kind::Msg, id, payload).map_err(|_| RemoteError::too_large())
}

/// Ends a stream from its task: tells the reader it's finished first, so the stream's slot is free by the time the
/// client sees its END.
async fn finish(
    id: StreamId,
    class: Class,
    frames: Vec<Frame>,
    out: &Out,
    done: &mpsc::UnboundedSender<StreamId>,
) {
    let _ = done.send(id);
    for frame in frames {
        if out.send((class, frame)).await.is_err() {
            return;
        }
    }
}

fn ended(id: StreamId, result: Result<(), RemoteError>) -> Vec<Frame> {
    vec![end(id, result.err())]
}

async fn call<P: Protocol, H: Handle<P>>(
    handler: Arc<H>,
    id: StreamId,
    body: serde_json::Value,
    ctx: Ctx,
    out: Out,
    done: mpsc::UnboundedSender<StreamId>,
) {
    let answer = match serde_json::from_value::<P::Call>(body) {
        Ok(request) => handler
            .call(request, &ctx)
            .await
            .and_then(|value| reply(id, &value)),
        Err(error) => Err(RemoteError::bad_request(error)),
    };
    let frames = match answer {
        Ok(message) => vec![message, end(id, None)],
        Err(error) => vec![end(id, Some(error))],
    };
    finish(id, Class::Interactive, frames, &out, &done).await;
}

async fn subscribe<P: Protocol, H: Handle<P>>(
    handler: Arc<H>,
    id: StreamId,
    body: serde_json::Value,
    ctx: Ctx,
    out: Out,
    done: mpsc::UnboundedSender<StreamId>,
) {
    let result = match serde_json::from_value::<P::Subscribe>(body) {
        Ok(request) => {
            handler
                .subscribe(request, EventSink::new(id, out.clone()), &ctx)
                .await
        }
        Err(error) => Err(RemoteError::bad_request(error)),
    };
    finish(id, Class::Interactive, ended(id, result), &out, &done).await;
}

async fn bytes<P: Protocol, H: Handle<P>>(
    handler: Arc<H>,
    id: StreamId,
    body: serde_json::Value,
    ctx: Ctx,
    out: Out,
    done: mpsc::UnboundedSender<StreamId>,
    grants: mpsc::UnboundedReceiver<u32>,
) {
    let result = match serde_json::from_value::<P::Call>(body) {
        Ok(request) => {
            handler
                .bytes(request, ByteSink::new(id, out.clone(), grants), &ctx)
                .await
        }
        Err(error) => Err(RemoteError::bad_request(error)),
    };
    finish(id, Class::Bulk, ended(id, result), &out, &done).await;
}

#[cfg(test)]
mod tests;
