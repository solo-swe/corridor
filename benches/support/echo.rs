//! The baseline of [ADR 0001](../../docs/adr/0001-kpis.md): the same bytes echoed back by `cat` over the same
//! transport, so a KPI's timing minus the baseline's is corridor's own cost.

use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout};

use crate::fixture::Fixture;

/// The size of each write when streaming, a `DATA` frame's largest payload.
const CHUNK: usize = 128 * 1024;
/// The size of the app's reads when streaming, the same for corridor and both baselines.
pub const READ: usize = 256 * 1024;

/// A `cat` running on the remote.
pub struct Echo {
    _child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    buffer: Vec<u8>,
}

impl Echo {
    /// Starts `cat` through the fixture's transport.
    pub fn start(fixture: &Fixture) -> Self {
        let mut child = fixture
            .cat()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            _child: child,
            stdin,
            stdout,
            buffer: Vec::new(),
        }
    }

    /// The cold baseline: starting `cat` and reading `bytes` back from it.
    pub async fn cold(fixture: &Fixture, bytes: &[u8]) -> Duration {
        let started = Instant::now();
        let mut echo = Self::start(fixture);
        echo.round_trip(bytes).await;
        started.elapsed()
    }

    /// The warm baseline: sends `bytes` and reads them back.
    pub async fn round_trip(&mut self, bytes: &[u8]) -> Duration {
        let Self {
            stdin,
            stdout,
            buffer,
            ..
        } = self;
        buffer.resize(bytes.len(), 0);
        let started = Instant::now();
        let (written, read) = tokio::join!(
            async {
                stdin.write_all(bytes).await?;
                stdin.flush().await
            },
            stdout.read_exact(buffer)
        );
        written.unwrap();
        read.unwrap();
        started.elapsed()
    }

    /// The streaming baseline: `total` bytes written in 128 KiB pieces, read back as they come.
    pub async fn stream(&mut self, total: usize) -> Duration {
        let Self {
            stdin,
            stdout,
            buffer,
            ..
        } = self;
        let chunk = vec![7; CHUNK];
        buffer.resize(READ, 0);
        let started = Instant::now();
        let (written, read) = tokio::join!(
            async {
                let mut left = total;
                while left > 0 {
                    let n = left.min(CHUNK);
                    stdin.write_all(&chunk[..n]).await?;
                    left -= n;
                }
                stdin.flush().await
            },
            async {
                let mut got = 0;
                while got < total {
                    match stdout.read(buffer).await? {
                        0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                        n => got += n,
                    }
                }
                Ok::<_, std::io::Error>(())
            }
        );
        written.unwrap();
        read.unwrap();
        started.elapsed()
    }
}

/// KPI 4's baseline over the same route as a bytes stream: a raw relay started as the bridge is, to a raw source at
/// an endpoint socket, with no frames, flow control or streams.
pub struct RawRoute {
    _child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    buffer: Vec<u8>,
}

impl RawRoute {
    /// Starts the relay through the fixture's transport, and the source if it isn't running.
    pub fn start(fixture: &Fixture) -> Self {
        let mut child = fixture
            .raw_route()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        Self {
            _child: child,
            stdin,
            stdout,
            buffer: vec![0; READ],
        }
    }

    /// Asks the source for `total` bytes and reads them as they come: the time from the request to the last byte,
    /// as a bytes stream is timed.
    pub async fn stream(&mut self, total: usize) -> Duration {
        let started = Instant::now();
        self.stdin
            .write_all(&(total as u64).to_le_bytes())
            .await
            .unwrap();
        self.stdin.flush().await.unwrap();
        let mut got = 0;
        while got < total {
            match self.stdout.read(&mut self.buffer).await.unwrap() {
                0 => panic!("the raw route ended after {got} bytes"),
                n => got += n,
            }
        }
        started.elapsed()
    }
}
