//! The host half: what an app's host program is built from (the design's §3.3 and §3.4).
//!
//! A host program is a stdio program, never a server: `sshd` starts it for the connection, it reads frames on its
//! standard input and writes them on a private copy of its standard output, and it exits when its input ends. The
//! app writes its `main` around [`run`] and answers requests with a [`Handle`].

mod process;
mod prune;
mod serve;
mod sinks;
#[cfg(test)]
pub(crate) mod testing;

use std::future::Future;
use std::process::ExitCode;

pub use sinks::{ByteSink, Ctx, EventSink, SendError};

use crate::{Protocol, RemoteError};

/// Answers the requests of one connection. One handler serves every stream of the connection, concurrently.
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

/// The host program's main loop. Call it from `main` and return what it returns.
///
/// - `<program> corridor` serves one connection on standard input and output, and returns when the input ends. It
///   first points standard output at `/dev/null`, keeping a private copy for the wire, so a print in a handler can't
///   corrupt a frame, and it deletes all but the 3 most recently used versions of the program in its install folder.
/// - `<program> --version` prints the protocol's `RELEASE`.
///
/// Exit codes: 0 when the client ends the connection; 64 for bad usage; 70 for a protocol failure (the reason on
/// standard error), including a client whose wire, `NAME` or `VERSION` differ, and a `NAME` or `RELEASE` outside
/// `^[a-z0-9][a-z0-9.-]{0,63}$`. (65 is the start command's, when the program is missing.)
///
/// # Examples
///
/// The host program of an imaginary notes app. (This example then runs itself as its host program, through a
/// [`Client`](crate::Client) over [`Target::local`](crate::Target::local), to check its answer.)
///
/// ```rust,standalone_crate,ignore-windows
/// # use serde::{Deserialize, Serialize};
/// # pub struct NotesLink;
/// # impl corridor::Protocol for NotesLink {
/// #     const NAME: &'static str = "notes";
/// #     const VERSION: u32 = 1;
/// #     const RELEASE: &'static str = "1.4.0";
/// #     type Call = Call;
/// #     type Reply = Vec<String>;
/// #     type Subscribe = ();
/// #     type Event = ();
/// # }
/// # #[derive(Serialize, Deserialize)]
/// # pub enum Call { Notebooks }
/// use corridor::RemoteError;
/// use corridor::host::{Ctx, Handle};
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
/// #   if std::env::args().nth(1).is_none() {
/// #       let home = std::env::temp_dir().join(format!("notes-host-example-{}", std::process::id()));
/// #       let folder = home.join(".local/share/notes/corridor");
/// #       std::fs::create_dir_all(&folder).unwrap();
/// #       std::os::unix::fs::symlink(std::env::current_exe().unwrap(), folder.join("notes-1.4.0")).unwrap();
/// #       let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
/// #       runtime.block_on(async {
/// #           let remote = corridor::Client::<NotesLink>::builder(corridor::Target::local(&home)).connect().unwrap();
/// #           assert_eq!(remote.call(Call::Notebooks).await.unwrap(), ["work", "home"]);
/// #           remote.close().await;
/// #       });
/// #       std::fs::remove_dir_all(&home).unwrap();
/// #       return std::process::ExitCode::SUCCESS;
/// #   }
///     corridor::host::run::<NotesLink, _>(Handler)
/// }
/// ```
pub fn run<P: Protocol, H: Handle<P>>(handler: H) -> ExitCode {
    ExitCode::from(process::main_with::<P, H>(
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
        handler,
    ))
}
