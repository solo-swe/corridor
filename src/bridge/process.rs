//! The bridge as a process: its arguments, its standard output kept for the wire, what it says about its machine,
//! how it reaches the endpoint, and its exit codes (the design's §6.4).

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

use tokio::io::AsyncWrite;

use super::relay::{self, Failure};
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

/// The program's exit code for `args` (without the program's name).
pub(crate) fn main_with(args: &[OsString]) -> u8 {
    match args {
        [mode] if mode == "corridor" => serve_stdio(),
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

fn serve_stdio() -> u8 {
    let output = match take_stdout() {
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
    let relayed = runtime.block_on(relay::relay(
        tokio::io::stdin(),
        output,
        host_info(),
        |endpoint| connect(endpoint, home),
    ));
    runtime.shutdown_background();
    exit_code(relayed)
}

fn exit_code(relayed: Result<(), Failure>) -> u8 {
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

/// Reaches the endpoint, `~/` being `home`.
#[cfg(unix)]
async fn connect(
    endpoint: EndpointSpec,
    home: Option<PathBuf>,
) -> io::Result<tokio::net::UnixStream> {
    match endpoint {
        EndpointSpec::Unix(path) => {
            let path = path
                .resolve(home.as_deref())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder for ~/"))?;
            let stream = tokio::net::UnixStream::connect(path).await?;
            crate::endpoint::widen_buffers(&stream);
            Ok(stream)
        }
    }
}

/// Windows remotes aren't supported yet (the design's §3.4).
#[cfg(not(unix))]
async fn connect(
    endpoint: EndpointSpec,
    home: Option<PathBuf>,
) -> io::Result<tokio::io::DuplexStream> {
    let _ = (endpoint, home);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "this bridge reaches Unix sockets only on Unix",
    ))
}

/// Keeps a private copy of standard output for the wire and points fd 1 at `/dev/null`, so nothing else the process
/// prints reaches the wire.
#[cfg(unix)]
fn take_stdout() -> io::Result<Box<dyn AsyncWrite + Send + Unpin>> {
    use std::os::fd::AsFd;

    let wire = io::stdout().as_fd().try_clone_to_owned()?;
    let null = std::fs::OpenOptions::new().write(true).open("/dev/null")?;
    rustix::stdio::dup2_stdout(&null)?;
    Ok(Box::new(tokio::fs::File::from_std(std::fs::File::from(
        wire,
    ))))
}

/// Windows remotes aren't supported yet (the design's §3.4): the wire is standard output itself.
#[cfg(not(unix))]
fn take_stdout() -> io::Result<Box<dyn AsyncWrite + Send + Unpin>> {
    Ok(Box::new(tokio::io::stdout()))
}

/// What the HELLO says about this machine.
fn host_info() -> Host {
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
