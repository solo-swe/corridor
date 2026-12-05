//! The bridge as a process: its arguments, its standard output kept for the wire, what it says about its machine,
//! how it reaches the endpoint, and its exit codes (the design's §6.4).

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::command::Command;
use super::library::Opener;
use super::relay::{self, Failure, ReachedEndpoint};
use super::{VERSION, prune};
use crate::endpoint::EndpointSpec;
use crate::names::Version;
use crate::wire::messages::Host;

/// Bad usage.
pub(crate) const USAGE: u8 = 64;
/// The endpoint couldn't be reached; the client was told why.
pub(crate) const UNAVAILABLE: u8 = 69;
/// A protocol failure.
pub(crate) const PROTOCOL: u8 = 70;

/// The program's exit code for `args` (without the program's name), loading library endpoints with `opener`.
pub(crate) fn main_with(args: &[OsString], opener: Option<Opener>) -> u8 {
    match args {
        [mode] if mode == "corridor" => serve_stdio(opener),
        [flag] if flag == "--version" => {
            println!("{VERSION}");
            0
        }
        _ => {
            eprintln!("usage: corridor-bridge corridor | --version");
            USAGE
        }
    }
}

fn serve_stdio(opener: Option<Opener>) -> u8 {
    let wire_out = match take_stdout() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("corridor: keeping standard output for the wire: {error}");
            return PROTOCOL;
        }
    };
    let install_dir = prune::install_dir(env::var_os("XDG_DATA_HOME"), env::var_os("HOME"));
    match env::current_exe().and_then(|exe| prune::at_start(&exe, install_dir.as_deref())) {
        Ok(removed) if !removed.is_empty() => {
            tracing::debug!(count = removed.len(), "old versions deleted");
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "pruning old versions failed"),
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("corridor: starting the runtime: {error}");
            return PROTOCOL;
        }
    };
    let home = env::var_os("HOME").map(PathBuf::from);
    let relayed = runtime.block_on(async {
        let (input, output) = streams(wire_out).map_err(|error| {
            Failure::Write(io::Error::new(
                error.kind(),
                format!("setting up standard input and output: {error}"),
            ))
        })?;
        relay::relay(input, output, host_info(), |endpoint| {
            connect(endpoint, home, opener)
        })
        .await
    });
    runtime.shutdown_background();
    exit_code(relayed)
}

/// The exit code for how relaying ended; a failure's reason goes to standard error.
pub(crate) fn exit_code(relayed: Result<(), Failure>) -> u8 {
    match relayed {
        Ok(()) => 0,
        Err(failure) => {
            eprintln!("corridor: {failure}");
            match failure {
                Failure::Unavailable(_) => UNAVAILABLE,
                _ => PROTOCOL,
            }
        }
    }
}

/// Reaches the endpoint, `~/` being `home`: a socket, the command found on the bridge's `PATH`, or the library
/// `opener` loads.
pub(crate) async fn connect(
    endpoint: EndpointSpec,
    home: Option<PathBuf>,
    opener: Option<Opener>,
) -> io::Result<ReachedEndpoint<EndpointSocket>> {
    match endpoint {
        #[cfg(unix)]
        EndpointSpec::Unix(path) => {
            let path = path
                .resolve(home.as_deref())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder for ~/"))?;
            let stream = tokio::net::UnixStream::connect(path).await?;
            crate::endpoint::widen_buffers(&stream);
            Ok(ReachedEndpoint::Socket(EndpointSocket::Unix(stream)))
        }
        // Windows remotes reach no Unix socket (the design's §3.4).
        #[cfg(not(unix))]
        EndpointSpec::Unix(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this bridge reaches Unix sockets only on Unix",
        )),
        EndpointSpec::Tcp(port) => connect_loopback(port.get())
            .await
            .map(|stream| ReachedEndpoint::Socket(EndpointSocket::Tcp(stream))),
        EndpointSpec::Command(line) => {
            Command::find(&line, home.as_deref(), env::var_os("PATH").as_deref())
                .map(ReachedEndpoint::Command)
        }
        EndpointSpec::Library(path) => {
            let path = path
                .resolve(home.as_deref())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder for ~/"))?;
            let opener = opener.ok_or_else(|| {
                io::Error::new(io::ErrorKind::Unsupported, "this bridge loads no library")
            })?;
            // Loading runs the library's initializers, which may block.
            let loaded = tokio::task::spawn_blocking(move || opener(&path))
                .await
                .map_err(io::Error::other)??;
            Ok(ReachedEndpoint::Library(loaded.into()))
        }
    }
}

/// Connects to `port` on the loopback address, IPv4's and then IPv6's, and never another address.
async fn connect_loopback(port: u16) -> io::Result<tokio::net::TcpStream> {
    use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

    let mut failures = Vec::new();
    for address in [
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
    ] {
        match tokio::net::TcpStream::connect(address).await {
            Ok(stream) => {
                // Small frames (a call, its reply) go at once, not when a segment fills.
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::debug!(%error, "setting TCP_NODELAY failed");
                }
                return Ok(stream);
            }
            Err(error) => failures.push(format!("{address}: {error}")),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::ConnectionRefused,
        failures.join("; "),
    ))
}

/// The endpoint's connection, a Unix socket's or a TCP one's.
pub(crate) enum EndpointSocket {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    Tcp(tokio::net::TcpStream),
}

impl AsyncRead for EndpointSocket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for EndpointSocket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tcp(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tcp(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tcp(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

/// The client's side of the wire, read.
type Reader = Box<dyn AsyncRead + Send + Unpin>;
/// The client's side of the wire, written.
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// Keeps a private copy of standard output for the wire and points fd 1 at `/dev/null`, so nothing else the process
/// prints reaches the wire.
#[cfg(unix)]
fn take_stdout() -> io::Result<std::fs::File> {
    use std::os::fd::AsFd;

    let wire = io::stdout().as_fd().try_clone_to_owned()?;
    let null = std::fs::OpenOptions::new().write(true).open("/dev/null")?;
    rustix::stdio::dup2_stdout(&null)?;
    Ok(std::fs::File::from(wire))
}

/// Windows remotes aren't supported yet (the design's §3.4): the wire is standard output itself.
#[cfg(not(unix))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the same signature as on Unix, where it can fail"
)]
fn take_stdout() -> io::Result<Writer> {
    Ok(Box::new(tokio::io::stdout()))
}

/// Standard input, and the wire's copy of standard output, as the runtime drives them best: a pipe or a socket (what
/// `ssh` and `sshd` give) polled by the runtime itself, with no thread between it and the relay; anything else
/// through tokio's blocking pool. Inside the runtime.
#[cfg(unix)]
fn streams(wire_out: std::fs::File) -> io::Result<(Reader, Writer)> {
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;

    let input = std::fs::File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let reader: Reader = match input.metadata()?.file_type() {
        kind if kind.is_fifo() => Box::new(tokio::net::unix::pipe::Receiver::from_file(input)?),
        kind if kind.is_socket() => Box::new(socket(input)?),
        _ => Box::new(tokio::io::stdin()),
    };
    let writer: Writer = match wire_out.metadata()?.file_type() {
        kind if kind.is_fifo() => Box::new(tokio::net::unix::pipe::Sender::from_file(wire_out)?),
        kind if kind.is_socket() => Box::new(socket(wire_out)?),
        _ => Box::new(tokio::fs::File::from_std(wire_out)),
    };
    Ok((reader, writer))
}

/// A stream socket given as a file, driven by the runtime.
#[cfg(unix)]
fn socket(file: std::fs::File) -> io::Result<tokio::net::UnixStream> {
    let stream = std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(file));
    stream.set_nonblocking(true)?;
    tokio::net::UnixStream::from_std(stream)
}

/// Windows remotes aren't supported yet (the design's §3.4).
#[cfg(not(unix))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the same signature as on Unix, where it can fail"
)]
fn streams(wire_out: Writer) -> io::Result<(Reader, Writer)> {
    Ok((Box::new(tokio::io::stdin()), wire_out))
}

/// What the HELLO says about this machine.
pub(crate) fn host_info() -> Host {
    Host {
        version: Version::new(VERSION).expect("corridor's version matches the name pattern"),
        os: env::consts::OS.to_owned(),
        cpu: env::consts::ARCH.to_owned(),
        hostname: hostname(),
        user: env::var("USER")
            .or_else(|_| env::var("LOGNAME"))
            .unwrap_or_default(),
        home: env::var("HOME").unwrap_or_default(),
    }
}

#[cfg(unix)]
fn hostname() -> String {
    rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned()
}

#[cfg(not(unix))]
fn hostname() -> String {
    env::var("COMPUTERNAME").unwrap_or_default()
}

#[cfg(test)]
mod tests;
