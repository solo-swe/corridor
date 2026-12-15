//! One connection, relayed: the client's HELLO names the endpoint; the bridge reaches it, passes the HELLOs between
//! them, adding its machine's details to the endpoint's, and then copies bytes both ways until either side ends.
//! Flow control, the limits and the streams are the client's and the endpoint's: the bridge looks at no frame after
//! the HELLOs. Command and library endpoints are the exception: they speak no wire, so the bridge serves their streams
//! itself.

use std::future::Future;
use std::io;
use std::sync::Arc;

use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use super::JsonProtocol;
use super::command::Command;
use super::library::{self, Library, OtherAbi};
use crate::abi;
use crate::endpoint::EndpointSpec;
use crate::remote::{Handle, connection};
use crate::wire::frame::{Frame, Kind};
use crate::wire::io::{FrameReader, FrameWriter, ReadError};
use crate::wire::messages::{
    App, ENDPOINT_UNAVAILABLE, EndError, Hello, Host, NO_ANSWER, NOT_CORRIDOR, OTHER_CORRIDOR,
    WIRE_VERSION, from_payload, to_payload,
};
use crate::wire::streams::StreamId;

/// The size of each copy's buffer.
const COPY_BUFFER: usize = 64 * 1024;
/// How long an endpoint that took the connection has to send its HELLO: well inside the client's silence deadline
/// (30 s, then a ping's 30 s), so the client hears why.
pub(crate) const HELLO_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Why relaying a connection failed.
#[derive(Debug, Error)]
pub(crate) enum Failure {
    #[error("reading the client's HELLO: {0}")]
    Read(#[from] ReadError),
    #[error("writing to the client: {0}")]
    Write(#[from] io::Error),
    #[error("the client's first frame was a {0:?}, not a HELLO")]
    NoHello(Kind),
    #[error("the client's HELLO didn't decode: {0}")]
    BadHello(serde_json::Error),
    #[error("the client speaks wire {0}; this bridge speaks wire {WIRE_VERSION}")]
    Wire(u32),
    #[error("the client's HELLO names no endpoint")]
    NoEndpoint,
    /// The endpoint couldn't be reached, or didn't greet; the client was told, in the bridge's HELLO.
    #[error("{0}")]
    Unavailable(String),
    /// Serving a command's or a library's streams failed.
    #[error("serving the endpoint's streams: {0}")]
    Served(connection::Failure),
}

/// What `connect` reached at the endpoint. An error of the kind [`io::ErrorKind::InvalidData`] is an endpoint that is
/// there but that corridor can't use (`not_corridor`, or `other_corridor` when it carries a library's
/// [`OtherAbi`]); any other, one that isn't there (`endpoint_unavailable`).
pub(crate) enum ReachedEndpoint<S> {
    /// A socket, which speaks the wire: the bridge splices.
    Socket(S),
    /// A command, which the bridge runs once per stream, serving the streams itself.
    Command(Command),
    /// A library, loaded, which the bridge calls for each stream, serving the streams itself.
    Library(Arc<dyn Library>),
}

/// Relays one connection between the client on `input` and `output` and the endpoint `connect` reaches. Returns when
/// the endpoint's side ends, or the client's input does and the endpoint has said what it had to say.
pub(crate) async fn relay<R, W, C, F, S>(
    input: R,
    output: W,
    host: Host,
    connect: C,
) -> Result<(), Failure>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
    C: FnOnce(EndpointSpec) -> F,
    F: Future<Output = io::Result<ReachedEndpoint<S>>>,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut client = FrameWriter::new(output);
    client.queue_preamble();
    client.flush().await?;

    let mut from_client = FrameReader::new(input);
    let Some(first) = from_client.read().await? else {
        return Ok(());
    };
    if first.kind() != Kind::Hello {
        return Err(Failure::NoHello(first.kind()));
    }
    let hello: Hello = from_payload(first.payload()).map_err(Failure::BadHello)?;
    if hello.corridor != WIRE_VERSION {
        return Err(Failure::Wire(hello.corridor));
    }
    let endpoint = hello.endpoint.clone().ok_or(Failure::NoEndpoint)?;
    let refuse = |error: EndError| Hello {
        corridor: WIRE_VERSION,
        app: hello.app.clone(),
        endpoint: None,
        host: Some(host.clone()),
        error: Some(EndError {
            retryable: error.code == ENDPOINT_UNAVAILABLE || error.code == NO_ANSWER,
            ..error
        }),
    };

    let described = endpoint.to_string();
    let stream = match connect(endpoint).await {
        Ok(ReachedEndpoint::Socket(stream)) => stream,
        Ok(ReachedEndpoint::Command(command)) => {
            // A command has no HELLO of its own: the bridge answers with the client's app, so the app's version is
            // its command's to check (an argument can carry it).
            let app = hello.app.clone();
            return serve_here(client, from_client, app, host, command).await;
        }
        Ok(ReachedEndpoint::Library(loaded)) => {
            // The library names its app, which the client checks, as an endpoint's HELLO would.
            return match serde_json::from_slice::<App>(&loaded.app()) {
                Ok(app) => {
                    serve_here(client, from_client, app, host, library::Endpoint(loaded)).await
                }
                Err(error) => {
                    let message = format!("{described} names its app wrongly: {error}");
                    send_hello(&mut client, &refuse(refusal(NOT_CORRIDOR, &message))).await?;
                    Err(Failure::Unavailable(message))
                }
            };
        }
        Err(error) => {
            let unreached = unreached(&described, &error);
            let message = unreached.message.clone();
            send_hello(&mut client, &refuse(unreached)).await?;
            return Err(Failure::Unavailable(message));
        }
    };
    let (endpoint_in, endpoint_out) = tokio::io::split(stream);
    let mut to_endpoint = endpoint_out;
    let mut first_bytes = Vec::new();
    first.encode(&mut first_bytes);
    let (input, unread) = from_client.into_parts();
    first_bytes.extend_from_slice(&unread);
    let sent = async {
        to_endpoint.write_all(&first_bytes).await?;
        to_endpoint.flush().await
    };
    if let Err(error) = sent.await {
        // An endpoint that closed may still have greeted first: what it sent decides.
        tracing::debug!(%error, "writing to the endpoint failed");
    }
    let mut from_endpoint = FrameReader::new(endpoint_in);
    let greeting = match tokio::time::timeout(HELLO_WAIT, endpoint_hello(&mut from_endpoint)).await
    {
        Ok(Ok(greeting)) => greeting,
        Ok(Err((code, message))) => {
            let message = format!("{described} {message}");
            send_hello(&mut client, &refuse(refusal(code, &message))).await?;
            return Err(Failure::Unavailable(message));
        }
        Err(_) => {
            // What came of a frame that never finished stays in the reader's buffer.
            let (_, received) = from_endpoint.into_parts();
            let message = no_answer(&described, received.len());
            send_hello(&mut client, &refuse(refusal(NO_ANSWER, &message))).await?;
            return Err(Failure::Unavailable(message));
        }
    };
    send_hello(
        &mut client,
        &Hello {
            host: Some(host),
            ..greeting
        },
    )
    .await?;

    let (endpoint_in, unread) = from_endpoint.into_parts();
    let mut output = client.into_inner().await?;
    output.write_all(&unread).await?;
    output.flush().await?;
    splice(input, to_endpoint, endpoint_in, output).await;
    Ok(())
}

/// Serves the streams of an endpoint that speaks no wire (a command, a library) in the bridge itself, with `handler`,
/// once the client is told the endpoint's `app` and the machine's details.
async fn serve_here<R, W, H>(
    mut client: FrameWriter<W>,
    from_client: FrameReader<R>,
    app: App,
    host: Host,
    handler: H,
) -> Result<(), Failure>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
    H: Handle<JsonProtocol>,
{
    send_hello(
        &mut client,
        &Hello {
            corridor: WIRE_VERSION,
            app,
            endpoint: None,
            host: Some(host),
            error: None,
        },
    )
    .await?;
    connection::serve_streams::<JsonProtocol, H, _, _>(Arc::new(handler), None, from_client, client)
        .await
        .map_err(Failure::Served)
}

/// A refusal with `code` and `message`.
fn refusal(code: &str, message: &str) -> EndError {
    EndError {
        code: code.to_owned(),
        message: message.to_owned(),
        ..EndError::default()
    }
}

/// Why the endpoint `described` couldn't be reached, for the client: of another ABI (`other_corridor`, with the two
/// versions), no corridor at all (`not_corridor`), or not there (`endpoint_unavailable`).
fn unreached(described: &str, error: &io::Error) -> EndError {
    if error.kind() != io::ErrorKind::InvalidData {
        return refusal(
            ENDPOINT_UNAVAILABLE,
            &format!("nothing answers at {described}: {error}"),
        );
    }
    let message = format!("{described} can't be used: {error}");
    match OtherAbi::of(error) {
        Some(other) => EndError {
            bridge: Some(abi::VERSION),
            endpoint: Some(other.library),
            ..refusal(OTHER_CORRIDOR, &message)
        },
        None => refusal(NOT_CORRIDOR, &message),
    }
}

/// What the bridge saw of the endpoint `described` that took the connection and sent no HELLO within [`HELLO_WAIT`],
/// `received` bytes in all.
fn no_answer(described: &str, received: usize) -> String {
    let wait = HELLO_WAIT.as_secs();
    match received {
        0 => format!("{described} took the connection and sent nothing in {wait} s"),
        1 => format!(
            "{described} took the connection and sent 1 byte, not a whole frame, in {wait} s"
        ),
        n => format!(
            "{described} took the connection and sent {n} bytes, not a whole frame, in {wait} s"
        ),
    }
}

/// The endpoint's HELLO, or the error code and why for the client.
async fn endpoint_hello<R: AsyncRead + Unpin>(
    from_endpoint: &mut FrameReader<R>,
) -> Result<Hello, (&'static str, String)> {
    let frame = match from_endpoint.read().await {
        Ok(Some(frame)) => frame,
        Ok(None) => return Err((ENDPOINT_UNAVAILABLE, "closed before its HELLO".into())),
        Err(error) => {
            return Err((
                NOT_CORRIDOR,
                format!("doesn't speak corridor's wire: {error}"),
            ));
        }
    };
    if frame.kind() != Kind::Hello {
        return Err((
            NOT_CORRIDOR,
            format!("began with a {:?}, not a HELLO", frame.kind()),
        ));
    }
    let hello: Hello = from_payload(frame.payload()).map_err(|error| {
        (
            NOT_CORRIDOR,
            format!("sent a HELLO that didn't decode: {error}"),
        )
    })?;
    Ok(Hello {
        endpoint: None,
        host: None,
        error: None,
        ..hello
    })
}

async fn send_hello<W: AsyncWrite + Unpin>(
    client: &mut FrameWriter<W>,
    hello: &Hello,
) -> io::Result<()> {
    let payload = to_payload(hello).expect("a HELLO always serializes");
    let frame = Frame::new(Kind::Hello, StreamId::CONNECTION, payload)
        .map_err(|error| io::Error::other(format!("the endpoint's HELLO is too large: {error}")))?;
    client.queue(&frame);
    client.flush().await
}

/// Copies the client's bytes to the endpoint and the endpoint's to the client. The client's input ending is passed on
/// as the end of the endpoint's input; the endpoint's output ending ends the relay.
async fn splice<CR, EW, ER, CW>(
    from_client: CR,
    mut to_endpoint: EW,
    from_endpoint: ER,
    mut to_client: CW,
) where
    CR: AsyncRead + Unpin + Send + 'static,
    EW: AsyncWrite + Unpin + Send + 'static,
    ER: AsyncRead + Unpin,
    CW: AsyncWrite + Unpin,
{
    let up = tokio::spawn(async move {
        let mut from_client = BufReader::with_capacity(COPY_BUFFER, from_client);
        let copied = tokio::io::copy_buf(&mut from_client, &mut to_endpoint).await;
        let _ = to_endpoint.shutdown().await;
        copied
    });
    let mut from_endpoint = BufReader::with_capacity(COPY_BUFFER, from_endpoint);
    let down = copy_flushing(&mut from_endpoint, &mut to_client).await;
    up.abort();
    match down {
        Ok(bytes) => tracing::debug!(bytes, "the endpoint's side ended"),
        Err(error) => tracing::debug!(%error, "relaying to the client stopped"),
    }
}

/// Copies `from` to `to`, flushing after each read, so a frame never waits in a buffer for the next one.
async fn copy_flushing<R, W>(from: &mut BufReader<R>, to: &mut W) -> io::Result<u64>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut total = 0_u64;
    loop {
        let chunk = from.fill_buf().await?;
        if chunk.is_empty() {
            to.flush().await?;
            return Ok(total);
        }
        let len = chunk.len();
        to.write_all(chunk).await?;
        from.consume(len);
        to.flush().await?;
        total += len as u64;
    }
}

#[cfg(test)]
mod tests;
