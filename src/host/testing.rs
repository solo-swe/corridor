//! A test protocol and its handler, for the host half's tests.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};

use super::{ByteSink, Ctx, EventSink, Handle};
use crate::wire::frame::MAX_MSG;
use crate::{Protocol, RemoteError};

pub(crate) struct Notes;

impl Protocol for Notes {
    const NAME: &'static str = "notes";
    const VERSION: u32 = 3;
    const RELEASE: &'static str = "1.4.0";
    type Call = Call;
    type Reply = String;
    type Subscribe = Watch;
    type Event = u32;
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Call {
    Echo(String),
    Fail,
    TooBig,
    Print,
    Hang,
    Bytes(usize),
    /// Ends the host program's process, as a crash would. Only for a host program in a process of its own.
    Exit,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Watch {
    Count(u32),
    Forever,
}

/// Counts the `Hang` calls started, and the handler futures dropped before they finished.
#[derive(Default, Clone)]
pub(crate) struct Handler {
    pub(crate) started: Arc<AtomicUsize>,
    pub(crate) dropped: Arc<AtomicUsize>,
}

/// Counts a drop unless disarmed.
struct Guard(Option<Arc<AtomicUsize>>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(dropped) = self.0.take() {
            dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Handle<Notes> for Handler {
    async fn call(&self, call: Call, _ctx: &Ctx) -> Result<String, RemoteError> {
        match call {
            Call::Echo(text) => Ok(text),
            Call::Fail => Err(RemoteError::new("nope", "it failed").retryable()),
            Call::TooBig => Ok("x".repeat(MAX_MSG)),
            Call::Print => {
                println!("a stray print");
                let _ = std::io::stdout().write_all(b"a stray write\n");
                let _ = std::io::stdout().flush();
                Ok("printed".into())
            }
            Call::Hang => {
                let _guard = Guard(Some(self.dropped.clone()));
                self.started.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<()>().await;
                Ok(String::new())
            }
            Call::Bytes(_) => Err(RemoteError::new("not_a_call", "ask for bytes")),
            Call::Exit => std::process::exit(9),
        }
    }

    async fn subscribe(
        &self,
        watch: Watch,
        events: EventSink<u32>,
        _ctx: &Ctx,
    ) -> Result<(), RemoteError> {
        let mut guard = Guard(Some(self.dropped.clone()));
        match watch {
            Watch::Count(n) => {
                for event in 0..n {
                    events
                        .send(event)
                        .await
                        .map_err(|e| RemoteError::new("send", e.to_string()))?;
                }
                guard.0 = None;
                Ok(())
            }
            Watch::Forever => {
                events
                    .send(0)
                    .await
                    .map_err(|e| RemoteError::new("send", e.to_string()))?;
                std::future::pending().await
            }
        }
    }

    async fn bytes(&self, call: Call, mut out: ByteSink, _ctx: &Ctx) -> Result<(), RemoteError> {
        let Call::Bytes(len) = call else {
            return Err(RemoteError::new("not_bytes", "ask for Bytes"));
        };
        let data: Vec<u8> = (0..len)
            .map(|n| u8::try_from(n % 251).expect("below 251"))
            .collect();
        out.write(&data)
            .await
            .map_err(|e| RemoteError::new("send", e.to_string()))
    }
}

/// A handler that offers calls only.
pub(crate) struct CallsOnly;

impl Handle<Notes> for CallsOnly {
    fn call(
        &self,
        _call: Call,
        _ctx: &Ctx,
    ) -> impl Future<Output = Result<String, RemoteError>> + Send {
        std::future::ready(Ok("only calls".into()))
    }
}
