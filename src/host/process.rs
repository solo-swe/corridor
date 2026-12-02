//! The host program as a process: its arguments, its standard output kept for the wire, what it says about its
//! machine, and its exit codes (the design's §6.4).

use std::env;
use std::ffi::OsString;
use std::io;
use std::sync::Arc;

use tokio::io::AsyncWrite;

use super::{Handle, prune, serve};
use crate::Protocol;
use crate::names::{AppName, Version};
use crate::wire::messages::{App, Host};

/// Bad usage.
pub(crate) const USAGE: u8 = 64;
/// A protocol failure.
pub(crate) const PROTOCOL: u8 = 70;

/// The program's exit code for `args` (without the program's name).
pub(crate) fn main_with<P: Protocol, H: Handle<P>>(args: &[OsString], handler: H) -> u8 {
    let (name, release) = match (AppName::new(P::NAME), Version::new(P::RELEASE)) {
        (Ok(name), Ok(release)) => (name, release),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!("corridor: the protocol's {error}");
            return PROTOCOL;
        }
    };
    match args {
        [mode] if mode == "corridor" => serve_stdio::<P, H>(handler, name, release),
        [flag] if flag == "--version" => {
            println!("{release}");
            0
        }
        _ => {
            eprintln!("usage: {name}-{release} corridor | --version");
            USAGE
        }
    }
}

fn serve_stdio<P: Protocol, H: Handle<P>>(handler: H, name: AppName, release: Version) -> u8 {
    let output = match take_stdout() {
        Ok(output) => output,
        Err(error) => {
            eprintln!("corridor: keeping standard output for the wire: {error}");
            return PROTOCOL;
        }
    };
    let install_dir = prune::install_dir(&name, env::var_os("XDG_DATA_HOME"), env::var_os("HOME"));
    match env::current_exe().and_then(|exe| prune::at_start(&name, &exe, install_dir.as_deref())) {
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
    let app = App {
        name,
        version: P::VERSION,
    };
    let served = runtime.block_on(serve::serve::<P, H, _, _>(
        Arc::new(handler),
        app,
        host_info(release),
        tokio::io::stdin(),
        output,
    ));
    runtime.shutdown_background();
    match served {
        Ok(()) => 0,
        Err(failure) => {
            eprintln!("corridor: {failure}");
            PROTOCOL
        }
    }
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
fn host_info(release: Version) -> Host {
    Host {
        version: release,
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
