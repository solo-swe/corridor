//! Reaching a host by name as RFC 8305 ("Happy Eyeballs") says: its addresses tried in a staggered race, so an
//! address that never answers (an IPv6 address the network can't route, the usual one) costs a moment, not the whole
//! connect limit.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::task::JoinSet;

/// How long an attempt runs alone before the next address is tried as well: RFC 8305's recommended delay.
pub(super) const STAGGER: Duration = Duration::from_millis(250);

/// A TCP connection to `host`'s `port`: its addresses raced (see [`race`]).
pub(super) async fn connect(host: &str, port: u16) -> io::Result<TcpStream> {
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
    race(addresses, STAGGER, TcpStream::connect).await
}

/// The first of `addresses` that `connect` reaches. They are tried in the resolver's order with their families
/// interleaved, the next one started `stagger` after the last or as soon as the last fails; the first to connect wins
/// and the others are dropped. With none reached, the last failure; with no address, `NotFound`.
pub(super) async fn race<C, F, S>(
    addresses: Vec<SocketAddr>,
    stagger: Duration,
    connect: C,
) -> io::Result<S>
where
    C: Fn(SocketAddr) -> F,
    F: Future<Output = io::Result<S>> + Send + 'static,
    S: Send + 'static,
{
    let mut waiting = interleave(addresses).into_iter();
    let mut running = JoinSet::new();
    let mut last_failure = None;
    loop {
        if running.is_empty() {
            match waiting.next() {
                Some(address) => {
                    running.spawn(connect(address));
                }
                None => {
                    return Err(last_failure.unwrap_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "the name has no address")
                    }));
                }
            }
        }
        let more = waiting.len() > 0;
        tokio::select! {
            Some(done) = running.join_next() => match done {
                Ok(Ok(stream)) => return Ok(stream),
                Ok(Err(error)) => {
                    last_failure = Some(error);
                    // A failure starts the next address at once.
                    if let Some(address) = waiting.next() {
                        running.spawn(connect(address));
                    }
                }
                Err(panicked) => last_failure = Some(io::Error::other(panicked)),
            },
            () = tokio::time::sleep(stagger), if more => {
                if let Some(address) = waiting.next() {
                    running.spawn(connect(address));
                }
            }
        }
    }
}

/// `addresses` with their families alternating, starting with the first one's, each family in its own order.
fn interleave(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(first) = addresses.first() else {
        return addresses;
    };
    let first_v6 = first.is_ipv6();
    let (mut leading, mut other): (Vec<_>, Vec<_>) = addresses
        .into_iter()
        .partition(|address| address.is_ipv6() == first_v6);
    leading.reverse();
    other.reverse();
    let mut ordered = Vec::with_capacity(leading.len() + other.len());
    loop {
        match (leading.pop(), other.pop()) {
            (None, None) => return ordered,
            (one, two) => ordered.extend(one.into_iter().chain(two)),
        }
    }
}

#[cfg(test)]
mod tests;
