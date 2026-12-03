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

/// Serves the protocol on `listener`, at the protocol's endpoint: a [`UnixListener`](tokio::net::UnixListener) at
/// its [`Endpoint::unix`](crate::Endpoint::unix), or a [`TcpListener`](tokio::net::TcpListener) on a loopback
/// address at its [`Endpoint::tcp`](crate::Endpoint::tcp). Each connection the bridge makes is one client's, served
/// until it ends. Returns only when accepting fails.
///
/// The app makes the listener, with the permissions it wants (a socket only its user can reach, say); corridor
/// never creates or removes the socket's file. A TCP listener must be bound to `127.0.0.1` or `::1`: the bridge
/// connects to nothing else, and a port open to the network would let anyone reach the app's remote side.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] when the protocol's `NAME` doesn't match `^[a-z0-9][a-z0-9.-]{0,63}$`, or a TCP
/// listener isn't on a loopback address; the listener's error when accepting fails.
///
/// # Examples
///
/// The remote side of an imaginary notes app, with a client reaching it through corridor's bridge over
/// [`Target::local`](crate::Target::local). corridor installs its bridge in the remote's home on the first connect.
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
/// #   let home = std::env::temp_dir().join(format!("notes-remote-example-{}", std::process::id()));
/// #   std::fs::create_dir_all(&home).unwrap();
///     let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
///     runtime.block_on(async {
///         // The remote side, listening at the endpoint.
///         let listener = tokio::net::UnixListener::bind(home.join("notes.sock")).unwrap();
///         tokio::spawn(corridor::remote::serve::<NotesLink, _>(listener, Handler));
///
///         // A client, through corridor's bridge.
///         let remote = corridor::Client::<NotesLink>::connect(corridor::Target::local(&home)).unwrap();
///         assert_eq!(remote.call(Call::Notebooks).await.unwrap(), ["work", "home"]);
///         remote.close().await;
///     });
/// #   std::fs::remove_dir_all(&home).unwrap();
///     std::process::ExitCode::SUCCESS
/// }
/// ```
pub async fn serve<P: Protocol, H: Handle<P>>(
    listener: impl Listener,
    handler: H,
) -> io::Result<()> {
    let app = app::<P>()?;
    listener.check()?;
    let handler = Arc::new(handler);
    loop {
        let (input, output) = listener.accept().await?;
        tokio::spawn(serve_one::<P, H, _, _>(
            handler.clone(),
            app.clone(),
            input,
            output,
        ));
    }
}

/// A listener [`serve`] takes: a [`UnixListener`](tokio::net::UnixListener) or a
/// [`TcpListener`](tokio::net::TcpListener). Implemented by corridor only.
pub trait Listener: listener::Accept {}

#[cfg(unix)]
impl Listener for tokio::net::UnixListener {}

impl Listener for tokio::net::TcpListener {}

mod listener {
    use std::future::Future;
    use std::io;

    use tokio::io::{AsyncRead, AsyncWrite};

    /// What [`serve`](super::serve) needs of a listener; private, so that only corridor implements
    /// [`Listener`](super::Listener).
    pub trait Accept: Send {
        type Read: AsyncRead + Send + Unpin + 'static;
        type Write: AsyncWrite + Send + Unpin + 'static;

        /// Refuses a listener the bridge can't reach, or that others could.
        fn check(&self) -> io::Result<()>;

        /// The next connection, set up for the wire.
        fn accept(&self) -> impl Future<Output = io::Result<(Self::Read, Self::Write)>> + Send;
    }

    #[cfg(unix)]
    impl Accept for tokio::net::UnixListener {
        type Read = tokio::net::unix::OwnedReadHalf;
        type Write = tokio::net::unix::OwnedWriteHalf;

        fn check(&self) -> io::Result<()> {
            Ok(())
        }

        async fn accept(&self) -> io::Result<(Self::Read, Self::Write)> {
            let (stream, _) = tokio::net::UnixListener::accept(self).await?;
            crate::endpoint::widen_buffers(&stream);
            Ok(stream.into_split())
        }
    }

    impl Accept for tokio::net::TcpListener {
        type Read = tokio::net::tcp::OwnedReadHalf;
        type Write = tokio::net::tcp::OwnedWriteHalf;

        fn check(&self) -> io::Result<()> {
            loopback_only(self.local_addr()?)
        }

        async fn accept(&self) -> io::Result<(Self::Read, Self::Write)> {
            let (stream, _) = tokio::net::TcpListener::accept(self).await?;
            // Small frames (a call, its reply) go at once, not when a segment fills.
            if let Err(error) = stream.set_nodelay(true) {
                tracing::debug!(%error, "setting TCP_NODELAY failed");
            }
            Ok(stream.into_split())
        }
    }

    /// Refuses a listener's address that isn't a loopback one.
    pub(super) fn loopback_only(address: std::net::SocketAddr) -> io::Result<()> {
        if address.ip().is_loopback() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the TCP listener is on {address}, not a loopback address: corridor's bridge reaches only \
                     127.0.0.1 and ::1, and a port open to the network would let anyone reach the app"
                ),
            ))
        }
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

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::listener::loopback_only;

    #[test]
    fn a_tcp_listener_on_a_loopback_address_is_served_and_any_other_refused() {
        for served in ["127.0.0.1:7340", "127.0.0.2:7340", "[::1]:7340"] {
            assert!(
                loopback_only(served.parse::<SocketAddr>().unwrap()).is_ok(),
                "{served}"
            );
        }
        for refused in [
            "0.0.0.0:7340",
            "[::]:7340",
            "192.168.1.20:7340",
            "10.0.0.1:7340",
            "[fe80::1]:7340",
            "[::ffff:127.0.0.1]:7340",
        ] {
            let error = loopback_only(refused.parse::<SocketAddr>().unwrap()).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{refused}");
            assert!(
                error.to_string().contains("not a loopback address"),
                "{refused}"
            );
        }
    }

    #[tokio::test]
    async fn a_tcp_listener_bound_to_loopback_passes_the_check() {
        // Only loopback is bound, so the test stays off the network; other addresses are refused above.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert!(super::listener::Accept::check(&listener).is_ok());
    }
}
