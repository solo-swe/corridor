//! Frames over a byte stream: the reader finds the preamble and then reads frames; the writer queues frames and
//! sends them together, so a pipelined start (HELLO, OPEN and the request) is one write.

use std::io;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::frame::{Frame, FrameError};
use super::preamble::{self, PREAMBLE, SHOWN, Scan};

/// How much room the reader makes before each read: a whole DATA frame's worth, and small enough that an idle
/// connection stays inside ADR 0001's heap target. The buffer grows past it as frames need.
const READ_CHUNK: usize = 32 * 1024;

/// The preamble didn't come. Carries at most the first [`SHOWN`] bytes of what came instead.
#[derive(Debug, Error)]
pub(crate) enum PreambleError {
    #[error("no preamble in the first 64 KiB; the output began: {}", .shown.escape_ascii())]
    TooMuchNoise { shown: Vec<u8> },
    #[error("the output ended before the preamble; it began: {}", .shown.escape_ascii())]
    Ended { shown: Vec<u8> },
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug, Error)]
pub(crate) enum ReadError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("the stream ended inside a frame")]
    Truncated,
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug)]
pub(crate) struct FrameReader<R> {
    inner: R,
    buf: Vec<u8>,
    /// Where the bytes not yet read start in `buf`. What is before it is dropped only when more is read, so a
    /// buffer holding several frames isn't moved once per frame.
    start: usize,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            buf: Vec::new(),
            start: 0,
        }
    }

    /// The bytes not yet read.
    fn unread(&self) -> &[u8] {
        &self.buf[self.start..]
    }

    /// The stream, and what was read from it but not yet as a frame: for a reader that goes on with the raw bytes.
    pub(crate) fn into_parts(mut self) -> (R, Vec<u8>) {
        self.buf.drain(..self.start);
        (self.inner, self.buf)
    }

    /// Reads more into the buffer; whether anything came (false at the end of the stream).
    async fn fill(&mut self) -> io::Result<bool> {
        if self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
        } else if self.buf.capacity() - self.buf.len() < READ_CHUNK {
            // Moves what is left, at most a partial frame, to the front, only once the room behind it runs out.
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.reserve(READ_CHUNK);
        Ok(self.inner.read_buf(&mut self.buf).await? > 0)
    }

    /// Skips what comes before the preamble, and the preamble.
    pub(crate) async fn read_preamble(&mut self) -> Result<(), PreambleError> {
        loop {
            match preamble::scan(self.unread()) {
                Scan::Found { end } => {
                    tracing::trace!(skipped = end - PREAMBLE.len(), "preamble");
                    self.start += end;
                    return Ok(());
                }
                Scan::TooMuchNoise => {
                    return Err(PreambleError::TooMuchNoise {
                        shown: self.shown(),
                    });
                }
                Scan::NeedMore => {
                    if !self.fill().await? {
                        return Err(PreambleError::Ended {
                            shown: self.shown(),
                        });
                    }
                }
            }
        }
    }

    fn shown(&self) -> Vec<u8> {
        let unread = self.unread();
        unread[..unread.len().min(SHOWN)].to_vec()
    }

    /// The next frame, or `None` when the stream ends between frames.
    pub(crate) async fn read(&mut self) -> Result<Option<Frame>, ReadError> {
        loop {
            if let Some((frame, used)) = Frame::decode(self.unread())? {
                self.start += used;
                tracing::trace!(kind = ?frame.kind(), stream = %frame.stream(), len = frame.payload().len(), "frame in");
                return Ok(Some(frame));
            }
            if !self.fill().await? {
                return if self.buf.is_empty() {
                    Ok(None)
                } else {
                    Err(ReadError::Truncated)
                };
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct FrameWriter<W> {
    inner: W,
    buf: Vec<u8>,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            buf: Vec::new(),
        }
    }

    pub(crate) fn queue_preamble(&mut self) {
        self.buf.extend_from_slice(PREAMBLE);
    }

    /// Adds a frame to the next [`flush`](Self::flush).
    pub(crate) fn queue(&mut self, frame: &Frame) {
        tracing::trace!(kind = ?frame.kind(), stream = %frame.stream(), len = frame.payload().len(), "frame out");
        frame.encode(&mut self.buf);
    }

    /// Writes everything queued, in one write where the stream allows.
    pub(crate) async fn flush(&mut self) -> io::Result<()> {
        self.inner.write_all(&self.buf).await?;
        self.buf.clear();
        self.inner.flush().await
    }

    /// Writes what is queued and ends the stream, so the peer reads its end. The stream is dropped too: a child's stdin
    /// closes only then.
    pub(crate) async fn close(mut self) -> io::Result<()> {
        self.flush().await?;
        self.inner.shutdown().await
    }

    /// Writes what is queued and gives the stream back, for a writer that goes on with raw bytes.
    pub(crate) async fn into_inner(mut self) -> io::Result<W> {
        self.flush().await?;
        Ok(self.inner)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncWriteExt, duplex};

    use super::super::frame::{Kind, MAX_MSG};
    use super::super::preamble::MAX_NOISE;
    use super::super::streams::StreamId;
    use super::*;

    fn msg(stream: u32, payload: &[u8]) -> Frame {
        Frame::new(Kind::Msg, StreamId::from_wire(stream), payload.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn frames_pass_through_a_pipe_in_order() {
        let (near, far) = duplex(64);
        let mut writer = FrameWriter::new(near);
        let mut reader = FrameReader::new(far);
        let frames = [
            msg(1, b"1"),
            Frame::credit(StreamId::from_wire(1), 5).unwrap(),
            msg(3, &[b'x'; 1000]),
        ];
        let outgoing = frames.clone();
        let send = tokio::spawn(async move {
            writer.queue_preamble();
            for frame in &outgoing {
                writer.queue(frame);
            }
            writer.close().await.unwrap();
        });
        reader.read_preamble().await.unwrap();
        for frame in frames {
            assert_eq!(reader.read().await.unwrap(), Some(frame));
        }
        assert_eq!(reader.read().await.unwrap(), None);
        send.await.unwrap();
    }

    #[tokio::test]
    async fn a_4_mib_msg_arrives_whole_through_a_small_pipe() {
        let (near, far) = duplex(4096);
        let big = msg(1, &vec![b'y'; MAX_MSG]);
        let outgoing = big.clone();
        let send = tokio::spawn(async move {
            let mut writer = FrameWriter::new(near);
            writer.queue(&outgoing);
            writer.close().await.unwrap();
        });
        let mut reader = FrameReader::new(far);
        assert_eq!(reader.read().await.unwrap(), Some(big));
        send.await.unwrap();
    }

    #[tokio::test]
    async fn many_frames_of_every_size_arrive_whole_across_reads_of_any_split() {
        let frames: Vec<Frame> = (0..300_u32)
            .map(|n| {
                let len = usize::try_from(n * 997 % 40_000).unwrap();
                msg(n + 1, &vec![u8::try_from(n % 256).unwrap(); len])
            })
            .collect();
        let (near, far) = duplex(7_001);
        let outgoing = frames.clone();
        let send = tokio::spawn(async move {
            let mut writer = FrameWriter::new(near);
            for frame in &outgoing {
                writer.queue(frame);
                writer.flush().await.unwrap();
            }
            writer.close().await.unwrap();
        });
        let mut reader = FrameReader::new(far);
        for frame in frames {
            assert_eq!(reader.read().await.unwrap(), Some(frame));
        }
        assert_eq!(reader.read().await.unwrap(), None);
        send.await.unwrap();
    }

    #[tokio::test]
    async fn a_pipelined_start_is_one_write() {
        let mut writer = FrameWriter::new(Vec::new());
        writer.queue(&Frame::new(Kind::Hello, StreamId::CONNECTION, b"{}".to_vec()).unwrap());
        writer.queue(&Frame::new(Kind::Open, StreamId::from_wire(1), b"{}".to_vec()).unwrap());
        writer.queue(&msg(1, b"1"));
        assert_eq!(writer.inner, [0_u8; 0]);
        writer.flush().await.unwrap();
        let mut reader = FrameReader::new(writer.inner.as_slice());
        let kinds = [Kind::Hello, Kind::Open, Kind::Msg];
        for kind in kinds {
            assert_eq!(reader.read().await.unwrap().map(|f| f.kind()), Some(kind));
        }
    }

    async fn read_preamble_after(noise: &[u8]) -> Result<(), PreambleError> {
        let (mut near, far) = duplex(1024);
        let bytes = [noise, PREAMBLE].concat();
        let send = tokio::spawn(async move { near.write_all(&bytes).await });
        let result = FrameReader::new(far).read_preamble().await;
        drop(send);
        result
    }

    #[tokio::test]
    async fn the_preamble_is_found_behind_64_kib_of_noise() {
        read_preamble_after(&vec![b'n'; MAX_NOISE]).await.unwrap();
    }

    #[tokio::test]
    async fn the_preamble_behind_more_noise_fails_showing_200_bytes() {
        let noise: Vec<u8> = (0..=MAX_NOISE)
            .map(|n| u8::try_from(n % 251).unwrap())
            .collect();
        let Err(PreambleError::TooMuchNoise { shown }) = read_preamble_after(&noise).await else {
            panic!("expected too much noise")
        };
        assert_eq!(shown, noise[..SHOWN]);
    }

    #[tokio::test]
    async fn an_output_that_ends_before_the_preamble_shows_what_came() {
        let mut reader = FrameReader::new(&b"sh: 1: exec: notes-1.4.0: not found\n"[..]);
        let error = reader.read_preamble().await.unwrap_err();
        assert!(
            matches!(&error, PreambleError::Ended { shown } if shown.starts_with(b"sh: 1:")),
            "{error}"
        );
        assert!(error.to_string().contains("not found"));
    }

    #[tokio::test]
    async fn frames_right_behind_the_preamble_are_kept() {
        let mut bytes = [&b"motd\n"[..], PREAMBLE].concat();
        msg(1, b"1").encode(&mut bytes);
        let mut reader = FrameReader::new(bytes.as_slice());
        reader.read_preamble().await.unwrap();
        assert_eq!(reader.read().await.unwrap(), Some(msg(1, b"1")));
    }

    #[tokio::test]
    async fn a_reader_gives_back_what_it_read_past_the_frames_it_returned() {
        let mut bytes = Vec::new();
        msg(1, b"first").encode(&mut bytes);
        msg(3, b"second").encode(&mut bytes);
        bytes.extend_from_slice(b"part of a third");
        let mut reader = FrameReader::new(bytes.as_slice());
        assert_eq!(reader.read().await.unwrap(), Some(msg(1, b"first")));
        let (rest, unread) = reader.into_parts();
        let mut expected = Vec::new();
        msg(3, b"second").encode(&mut expected);
        expected.extend_from_slice(b"part of a third");
        assert_eq!([unread.as_slice(), rest].concat(), expected);
    }

    #[tokio::test]
    async fn a_writer_flushes_what_it_queued_before_it_gives_its_stream_back() {
        let (out, mut peer) = duplex(1024);
        let mut writer = FrameWriter::new(out);
        writer.queue_preamble();
        writer.queue(&msg(1, b"1"));
        let mut out = writer.into_inner().await.unwrap();
        out.write_all(b"raw").await.unwrap();
        drop(out);
        let mut got = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut peer, &mut got)
            .await
            .unwrap();
        let mut expected = PREAMBLE.to_vec();
        msg(1, b"1").encode(&mut expected);
        expected.extend_from_slice(b"raw");
        assert_eq!(got, expected);
    }

    #[tokio::test]
    async fn a_stream_cut_inside_a_frame_is_truncated() {
        let mut bytes = Vec::new();
        msg(1, b"12345").encode(&mut bytes);
        bytes.pop();
        let mut reader = FrameReader::new(bytes.as_slice());
        assert!(matches!(reader.read().await, Err(ReadError::Truncated)));
    }

    #[tokio::test]
    async fn a_bad_frame_is_an_error() {
        let mut reader = FrameReader::new(&[5, 0, 0, 0, 99, 1, 0, 0, 0][..]);
        assert!(matches!(
            reader.read().await,
            Err(ReadError::Frame(FrameError::UnknownKind(99)))
        ));
    }
}
