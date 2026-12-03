//! The app's remote side, for a Rust app: [`serve`] answers corridor's streams at the protocol's endpoint with a
//! [`Handle`] (ADR 0002).
//!
//! corridor's bridge reaches the endpoint for each connection and relays the client's frames to it; [`serve`] runs
//! them: the HELLOs, each stream in a task of its own, flow control and the size limits. The handler sees typed
//! requests, never bytes. Authentication is SSH's: whoever reaches the endpoint came through the user's SSH login, or
//! is a local process with access to the socket.

pub(crate) mod connection;
mod sinks;
#[cfg(test)]
pub(crate) mod testing;

use std::future::Future;
use std::io;
use std::sync::Arc;

pub use sinks::{ByteSink, Ctx, EventSink, SendError};

use crate::names::AppName;
use crate::wire::messages::App;
use crate::{Protocol, RemoteError};

/// Answers the requests of the app's clients. One handler serves every stream of every connection, concurrently.
///
/// Implement it with `async fn`s; each must give a `Send` future. A stream the client cancels, or a connection that
/// ends, drops the handler's future at its next `.await`.
pub trait Handle<P: Protocol>: Send + Sync + 'static {
    /// Answers a call.
    ///
    /// # Errors
    ///
    /// The app's own [`RemoteError`], which the client receives.
    fn call(
        &self,
        call: P::Call,
        ctx: &Ctx,
    ) -> impl Future<Output = Result<P::Reply, RemoteError>> + Send;

    /// Sends a subscription's events on `events` until it is done or the client ends it. Without it, a subscription
    /// fails with `unsupported`.
    ///
    /// # Errors
    ///
    /// The app's own [`RemoteError`], which ends the subscription.
    fn subscribe(
        &self,
        request: P::Subscribe,
        events: EventSink<P::Event>,
        ctx: &Ctx,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send {
        let _ = (request, events, ctx);
        std::future::ready(Err(RemoteError::unsupported("subscribe")))
    }

    /// Writes a bytes stream's data on `out`, which waits for the client's flow-control credit. Without it, a bytes
    /// stream fails with `unsupported`.
    ///
    /// # Errors
    ///
    /// The app's own [`RemoteError`], which ends the stream.
    fn bytes(
        &self,
        call: P::Call,
        out: ByteSink,
        ctx: &Ctx,
    ) -> impl Future<Output = Result<(), RemoteError>> + Send {
        let _ = (call, out, ctx);
        std::future::ready(Err(RemoteError::unsupported("bytes")))
    }
}

/// Serves the protocol on `listener`, the socket at the protocol's [`Endpoint::unix`](crate::Endpoint::unix): each
/// connection the bridge makes is one client's, served until it ends. Returns only when accepting fails.
///
/// The app makes the listener, with the permissions it wants (a socket only its user can reach, say); corridor
/// never creates or removes the socket's file.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] when the protocol's `NAME` doesn't match `^[a-z0-9][a-z0-9.-]{0,63}$`; the
/// listener's error when accepting fails.
///
/// # Examples
///
/// The remote side of an imaginary notes app, with a client reaching it through corridor's bridge over
/// [`Target::local`](crate::Target::local). (This example puts the bridge in the remote's home first, as corridor's
/// install would.)
///
/// ```rust,standalone_crate,ignore-windows
/// # use serde::{Deserialize, Serialize};
/// pub struct NotesLink;
///
/// impl corridor::Protocol for NotesLink {
///     const NAME: &'static str = "notes";
///     const VERSION: u32 = 1;
///     const ENDPOINT: corridor::Endpoint = corridor::Endpoint::unix("~/notes.sock");
///     type Call = Call;
///     type Reply = Vec<String>;
///     type Subscribe = ();
///     type Event = ();
/// }
///
/// #[derive(Serialize, Deserialize)]
/// pub enum Call { Notebooks }
///
/// use corridor::RemoteError;
/// use corridor::remote::{Ctx, Handle};
///
/// struct Handler;
///
/// impl Handle<NotesLink> for Handler {
///     async fn call(&self, call: Call, _ctx: &Ctx) -> Result<Vec<String>, RemoteError> {
///         match call {
///             Call::Notebooks => Ok(vec!["work".into(), "home".into()]),
///         }
///     }
/// }
///
/// fn main() -> std::process::ExitCode {
/// #   if std::env::args().nth(1).as_deref() == Some("corridor") {
/// #       return corridor::__private::bridge_main();
/// #   }
/// #   let home = std::env::temp_dir().join(format!("notes-remote-example-{}", std::process::id()));
/// #   corridor::__private::put_bridge(&home, &std::env::current_exe().unwrap()).unwrap();
///     let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
///     runtime.block_on(async {
///         // The remote side, listening at the endpoint.
///         let listener = tokio::net::UnixListener::bind(home.join("notes.sock")).unwrap();
///         tokio::spawn(corridor::remote::serve::<NotesLink, _>(listener, Handler));
///
///         // A client, through corridor's bridge.
///         let remote = corridor::Client::<NotesLink>::builder(corridor::Target::local(&home)).connect().unwrap();
///         assert_eq!(remote.call(Call::Notebooks).await.unwrap(), ["work", "home"]);
///         remote.close().await;
///     });
/// #   std::fs::remove_dir_all(&home).unwrap();
///     std::process::ExitCode::SUCCESS
/// }
/// ```
#[cfg(unix)]
pub async fn serve<P: Protocol, H: Handle<P>>(
    listener: tokio::net::UnixListener,
    handler: H,
) -> io::Result<()> {
    let app = app::<P>()?;
    let handler = Arc::new(handler);
    loop {
        let (stream, _) = listener.accept().await?;
        crate::endpoint::widen_buffers(&stream);
        let (input, output) = stream.into_split();
        tokio::spawn(serve_one::<P, H, _, _>(
            handler.clone(),
            app.clone(),
            input,
            output,
        ));
    }
}

/// The protocol's app, as the HELLO names it.
fn app<P: Protocol>() -> io::Result<App> {
    let name = AppName::new(P::NAME).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the protocol's {error}"),
        )
    })?;
    Ok(App {
        name,
        version: P::VERSION,
    })
}

/// Serves one connection, logging why it failed if it did.
async fn serve_one<P, H, R, W>(handler: Arc<H>, app: App, input: R, output: W)
where
    P: Protocol,
    H: Handle<P>,
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    if let Err(failure) = connection::serve::<P, H, R, W>(handler, app, input, output).await {
        tracing::warn!(%failure, "a connection failed");
    }
}
