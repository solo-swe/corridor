//! The library's side of corridor's C ABI ([`crate::abi`]), for a Rust app's library endpoint: what
//! [`export!`](crate::remote::export) builds on. Everything here is safe; the macro adds only the C functions, which
//! turn pointers into slices and boxes and back.
//!
//! The library runs the app's [`Handle`] on a runtime of its own, on a thread of its own. Each stream is a task on it,
//! whose sinks feed a short queue; `corridor_next` blocks on that queue, so a stream whose items the bridge doesn't
//! take (a bytes stream without credit) waits there.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::Handle as Runtime;
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinHandle};

use super::Handle;
use super::connection::{end, reply};
use super::sinks::{ByteSink, Ctx, EventSink, Out};
use crate::names::AppName;
use crate::wire::frame::{Frame, Kind};
use crate::wire::messages::{App, End, EndError};
use crate::wire::outbox::Class;
use crate::wire::streams::StreamId;
use crate::{Protocol, RemoteError, abi};

/// Items a stream may hold before its handler waits for the bridge to take them.
const QUEUE: usize = 4;

/// The stream ID the sinks put on their frames; only their kinds and payloads cross the ABI.
const STREAM: StreamId = StreamId::from_wire(1);

/// A protocol and its handler, exported.
pub trait Serve: Send + Sync {
    /// The app, as `{"name": …, "version": …}`: `corridor_app`'s answer.
    fn app(&self) -> &[u8];

    /// Opens a stream of `kind` (the C ABI's number for it) with `request`: `corridor_open`.
    fn open(&self, kind: u32, request: &[u8]) -> Box<Stream>;
}

/// Exports `handler` for the protocol `P`.
pub fn exported<P: Protocol, H: Handle<P>>(handler: H) -> Box<dyn Serve> {
    let app = AppName::new(P::NAME)
        .ok()
        .and_then(|name| {
            serde_json::to_vec(&App {
                name,
                version: P::VERSION,
            })
            .ok()
        })
        // The bridge refuses a library that names no app, with `bad_endpoint`.
        .unwrap_or_default();
    let runtime = start_runtime().map_err(|error| error.to_string());
    Box::new(ExportedHandler::<P, H> {
        handler: Arc::new(handler),
        app,
        runtime,
        protocol: PhantomData,
    })
}

/// A runtime on a thread of its own, which runs the streams' tasks for as long as the process lives.
fn start_runtime() -> std::io::Result<Runtime> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let handle = runtime.handle().clone();
    std::thread::Builder::new()
        .name("corridor-library".into())
        .spawn(move || runtime.block_on(std::future::pending::<()>()))?;
    Ok(handle)
}

struct ExportedHandler<P, H> {
    handler: Arc<H>,
    app: Vec<u8>,
    runtime: Result<Runtime, String>,
    protocol: PhantomData<fn() -> P>,
}

impl<P: Protocol, H: Handle<P>> Serve for ExportedHandler<P, H> {
    fn app(&self) -> &[u8] {
        &self.app
    }

    fn open(&self, kind: u32, request: &[u8]) -> Box<Stream> {
        let runtime = match &self.runtime {
            Ok(runtime) => runtime.clone(),
            Err(error) => {
                return Box::new(Stream::failed(RemoteError::new(
                    "library_failed",
                    format!("the library's runtime didn't start: {error}"),
                )));
            }
        };
        let (out, items) = mpsc::channel(QUEUE);
        let (grants, granted) = mpsc::unbounded_channel();
        let (cancel, canceled) = watch::channel(false);
        let task = runtime.spawn(run::<P, H>(
            self.handler.clone(),
            kind,
            request.to_vec(),
            Ctx::new(canceled),
            out,
            granted,
        ));
        Box::new(Stream {
            kind,
            items: Mutex::new(items),
            grants: (kind == abi::BYTES).then_some(grants),
            cancel,
            abort: Some(task.abort_handle()),
            task: Mutex::new(Some((runtime, task))),
            done: AtomicBool::new(false),
        })
    }
}

/// Runs one stream's handler, and ends the stream with its outcome.
async fn run<P: Protocol, H: Handle<P>>(
    handler: Arc<H>,
    kind: u32,
    request: Vec<u8>,
    ctx: Ctx,
    out: Out,
    grants: mpsc::UnboundedReceiver<u32>,
) {
    let outcome = match kind {
        abi::CALL => match serde_json::from_slice::<P::Call>(&request) {
            Ok(request) => match handler
                .call(request, &ctx)
                .await
                .and_then(|value| reply(STREAM, &value))
            {
                Ok(frame) => {
                    let _ = out.send((Class::Interactive, frame)).await;
                    Ok(())
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(RemoteError::bad_request(error)),
        },
        abi::SUBSCRIBE => match serde_json::from_slice::<P::Subscribe>(&request) {
            Ok(request) => {
                handler
                    .subscribe(request, EventSink::new(STREAM, out.clone()), &ctx)
                    .await
            }
            Err(error) => Err(RemoteError::bad_request(error)),
        },
        abi::BYTES => match serde_json::from_slice::<P::Call>(&request) {
            Ok(request) => {
                handler
                    .bytes(request, ByteSink::new(STREAM, out.clone(), grants), &ctx)
                    .await
            }
            Err(error) => Err(RemoteError::bad_request(error)),
        },
        other => Err(RemoteError::new(
            "bad_request",
            format!("{other} isn't a stream kind"),
        )),
    };
    let _ = out
        .send((Class::Interactive, end(STREAM, outcome.err())))
        .await;
}

/// One stream of an exported handler: `corridor_open`'s answer.
pub struct Stream {
    kind: u32,
    items: Mutex<mpsc::Receiver<(Class, Frame)>>,
    /// For a bytes stream: the credit given back as the bridge takes its data.
    grants: Option<mpsc::UnboundedSender<u32>>,
    cancel: watch::Sender<bool>,
    abort: Option<AbortHandle>,
    /// The handler's task and its runtime, to learn how it ended when its queue closes without an END.
    task: Mutex<Option<(Runtime, JoinHandle<()>)>>,
    done: AtomicBool,
}

impl Stream {
    /// A stream that fails at once with `error`.
    fn failed(error: RemoteError) -> Self {
        let (out, items) = mpsc::channel(1);
        out.try_send((Class::Interactive, end(STREAM, Some(error))))
            .expect("a new queue has room");
        Self {
            kind: 0,
            items: Mutex::new(items),
            grants: None,
            cancel: watch::channel(false).0,
            abort: None,
            task: Mutex::new(None),
            done: AtomicBool::new(false),
        }
    }

    /// Blocks until the stream's next item: its [`abi`] number and its bytes. `corridor_next`.
    pub fn next(&self) -> (i32, Vec<u8>) {
        if self.done.load(Ordering::Acquire) {
            return (abi::END, Vec::new());
        }
        let received = self
            .items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .blocking_recv();
        let Some((_, frame)) = received else {
            self.done.store(true, Ordering::Release);
            return self.ended_without_end();
        };
        match frame.kind() {
            Kind::Msg if self.kind == abi::CALL => (abi::REPLY, frame.payload().to_vec()),
            Kind::Msg => (abi::EVENT, frame.payload().to_vec()),
            Kind::Data => {
                let data = frame.payload().to_vec();
                if let Some(grants) = &self.grants {
                    let _ = grants.send(u32::try_from(data.len()).unwrap_or(u32::MAX));
                }
                (abi::DATA, data)
            }
            _ => {
                self.done.store(true, Ordering::Release);
                match serde_json::from_slice::<End>(frame.payload()) {
                    Ok(End { error: Some(error) }) => (abi::ERROR, error_json(&error)),
                    _ => (abi::END, Vec::new()),
                }
            }
        }
    }

    /// The handler's task ended with no END: canceled, or it panicked.
    fn ended_without_end(&self) -> (i32, Vec<u8>) {
        let task = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let panicked = task.is_some_and(|(runtime, task)| {
            runtime.block_on(task).is_err_and(|error| error.is_panic())
        });
        if panicked {
            let error = EndError {
                code: "library_failed".into(),
                message: "the library's handler panicked".into(),
                retryable: false,
            };
            (abi::ERROR, error_json(&error))
        } else {
            (abi::END, Vec::new())
        }
    }

    /// Cancels the stream: the handler's future is dropped, and a `next` waiting returns [`abi::END`]. Any thread,
    /// any time. `corridor_cancel`.
    pub fn cancel(&self) {
        let _ = self.cancel.send(true);
        if let Some(abort) = &self.abort {
            abort.abort();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// An error as `corridor_next` gives it. It always serializes, being strings and a bool.
fn error_json(error: &EndError) -> Vec<u8> {
    serde_json::to_vec(error).unwrap_or_default()
}

/// `bytes` as a buffer the bridge owns until it gives it back to `corridor_free`: its pointer (null when empty) and
/// length.
#[must_use]
pub fn into_raw(bytes: Vec<u8>) -> (*mut u8, usize) {
    if bytes.is_empty() {
        return (std::ptr::null_mut(), 0);
    }
    let leaked: &'static mut [u8] = Box::leak(bytes.into_boxed_slice());
    (leaked.as_mut_ptr(), leaked.len())
}

#[cfg(test)]
mod tests;
