//! One connection, relayed: the client's HELLO names the endpoint; the bridge reaches it, passes the HELLOs between
//! them, adding its machine's details to the endpoint's, and then copies bytes both ways until either side ends.
//! Flow control, the limits and the streams are the client's and the endpoint's: the bridge looks at no frame after
//! the HELLOs. A command endpoint is the exception: it speaks no wire, so the bridge serves its streams itself.

use std::future::Future;
use std::io;
use std::sync::Arc;

use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use super::command::{Command, Commands};
use crate::endpoint::EndpointSpec;
use crate::remote::connection;
use crate::wire::frame::{Frame, Kind};
use crate::wire::io::{FrameReader, FrameWriter, ReadError};
use crate::wire::messages::{
    BAD_ENDPOINT, ENDPOINT_UNAVAILABLE, EndError, Hello, Host, WIRE_VERSION, from_payload,
    to_payload,
};
use crate::wire::streams::StreamId;

/// The size of each copy's buffer.
const COPY_BUFFER: usize = 64 * 1024;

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
    /// Serving a command endpoint's streams failed.
    #[error("serving the command's streams: {0}")]
    Commands(connection::Failure),
}

/// What `connect` reached at the endpoint.
pub(crate) enum Reached<S> {
    /// A socket, which speaks the wire: the bridge splices.
    Socket(S),
    /// A command, which the bridge runs once per stream, serving the streams itself.
    Command(Command),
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
    F: Future<Output = io::Result<Reached<S>>>,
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
    let refuse = |code: &str, message: String| Hello {
        corridor: WIRE_VERSION,
        app: hello.app.clone(),
        endpoint: None,
        host: Some(host.clone()),
        error: Some(EndError {
            code: code.to_owned(),
            message,
            retryable: code == ENDPOINT_UNAVAILABLE,
        }),
    };

    let described = endpoint.to_string();
    let stream = match connect(endpoint).await {
        Ok(Reached::Socket(stream)) => stream,
        Ok(Reached::Command(command)) => {
            // A command has no HELLO of its own: the bridge answers with the client's app, so the app's version is
            // its command's to check (an argument can carry it).
            send_hello(
                &mut client,
                &Hello {
                    corridor: WIRE_VERSION,
                    app: hello.app.clone(),
                    endpoint: None,
                    host: Some(host),
                    error: None,
                },
            )
            .await?;
            return connection::serve_streams::<Commands, Command, _, _>(
                Arc::new(command),
                from_client,
                client,
            )
            .await
            .map_err(Failure::Commands);
        }
        Err(error) => {
            let message = format!("nothing answers at {described}: {error}");
            send_hello(&mut client, &refuse(ENDPOINT_UNAVAILABLE, message.clone())).await?;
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
    let greeting = match endpoint_hello(&mut from_endpoint).await {
        Ok(greeting) => greeting,
        Err((code, message)) => {
            let message = format!("{described} {message}");
            send_hello(&mut client, &refuse(code, message.clone())).await?;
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

/// The endpoint's HELLO, or the error code and why for the client.
async fn endpoint_hello<R: AsyncRead + Unpin>(
    from_endpoint: &mut FrameReader<R>,
) -> Result<Hello, (&'static str, String)> {
    let frame = match from_endpoint.read().await {
        Ok(Some(frame)) => frame,
        Ok(None) => return Err((ENDPOINT_UNAVAILABLE, "closed before its HELLO".into())),
        Err(error) => {
            return Err((
                BAD_ENDPOINT,
                format!("doesn't speak corridor's wire: {error}"),
            ));
        }
    };
    if frame.kind() != Kind::Hello {
        return Err((
            BAD_ENDPOINT,
            format!("began with a {:?}, not a HELLO", frame.kind()),
        ));
    }
    let hello: Hello = from_payload(frame.payload()).map_err(|error| {
        (
            BAD_ENDPOINT,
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
