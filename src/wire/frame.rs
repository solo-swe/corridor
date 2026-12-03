//! Frames: `len: u32le` (everything after it) · `kind: u8` · `stream: u32le` · payload. Encoding and decoding are
//! plain functions over buffers.

use bytes::{Buf, Bytes, BytesMut};
use thiserror::Error;

use super::streams::StreamId;

/// The largest MSG payload, and the largest of any frame (HELLO, OPEN and END carry one value too).
pub(crate) const MAX_MSG: usize = 4 * 1024 * 1024;
/// The largest DATA payload.
pub(crate) const MAX_DATA: usize = 128 * 1024;
/// A CREDIT's payload: one `u32le`.
const CREDIT_LEN: usize = 4;

/// The bytes of `len` itself.
const LEN_LEN: usize = 4;
/// What `len` counts besides the payload: the kind and the stream.
const HEADER_LEN: usize = 1 + 4;
/// A frame's bytes before its payload: `len`, the kind and the stream.
pub(crate) const PREFIX_LEN: usize = LEN_LEN + HEADER_LEN;

/// What a frame is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Both sides, first, on stream 0: who is talking (JSON).
    Hello,
    /// The client opens a stream (JSON).
    Open,
    /// One serialized value: a reply, an event.
    Msg,
    /// Raw bytes, under flow control.
    Data,
    /// More flow-control credit: one `u32le`.
    Credit,
    /// The sender's side of a stream is finished, maybe with an error (JSON).
    End,
    /// Both directions of a stream are aborted.
    Reset,
}

impl Kind {
    const fn byte(self) -> u8 {
        match self {
            Self::Hello => 1,
            Self::Open => 2,
            Self::Msg => 3,
            Self::Data => 4,
            Self::Credit => 5,
            Self::End => 6,
            Self::Reset => 7,
        }
    }

    const fn from_byte(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::Hello,
            2 => Self::Open,
            3 => Self::Msg,
            4 => Self::Data,
            5 => Self::Credit,
            6 => Self::End,
            7 => Self::Reset,
            _ => return None,
        })
    }

    /// The sizes a payload of this kind may have.
    const fn payload_sizes(self) -> (usize, usize) {
        match self {
            Self::Hello | Self::Open | Self::Msg | Self::End => (0, MAX_MSG),
            Self::Data => (0, MAX_DATA),
            Self::Credit => (CREDIT_LEN, CREDIT_LEN),
            Self::Reset => (0, 0),
        }
    }
}

/// A frame that breaks the wire's rules. Each ends the connection, except where the design says to reset a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum FrameError {
    #[error("a frame's length {0} is shorter than its header")]
    TooShort(u32),
    #[error("unknown frame kind {0}")]
    UnknownKind(u8),
    #[error("a frame of {len} bytes is over the limit of {max}")]
    TooLarge { len: usize, max: usize },
    #[error("a {kind:?} payload of {len} bytes, outside {min}..={max}")]
    WrongSize {
        kind: Kind,
        len: usize,
        min: usize,
        max: usize,
    },
    #[error("a {kind:?} frame on stream {stream}")]
    WrongStream { kind: Kind, stream: StreamId },
}

/// One frame, valid by construction: its payload fits its kind, and only a HELLO is on stream 0. The payload is
/// shared, not copied: a frame read keeps a piece of the reader's buffer, and a frame written is sent from where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    kind: Kind,
    stream: StreamId,
    payload: Bytes,
}

/// What a frame's header says, once the whole frame is in a buffer.
struct Head {
    kind: Kind,
    stream: StreamId,
    /// Where the frame ends in the buffer.
    end: usize,
}

impl Frame {
    pub(crate) fn new(
        kind: Kind,
        stream: StreamId,
        payload: impl Into<Bytes>,
    ) -> Result<Self, FrameError> {
        let payload = payload.into();
        let (min, max) = kind.payload_sizes();
        if payload.len() < min || payload.len() > max {
            return Err(FrameError::WrongSize {
                kind,
                len: payload.len(),
                min,
                max,
            });
        }
        if (kind == Kind::Hello) != (stream == StreamId::CONNECTION) {
            return Err(FrameError::WrongStream { kind, stream });
        }
        Ok(Self {
            kind,
            stream,
            payload,
        })
    }

    pub(crate) fn credit(stream: StreamId, amount: u32) -> Result<Self, FrameError> {
        Self::new(Kind::Credit, stream, amount.to_le_bytes().to_vec())
    }

    pub(crate) fn reset(stream: StreamId) -> Result<Self, FrameError> {
        Self::new(Kind::Reset, stream, Bytes::new())
    }

    pub(crate) const fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) const fn stream(&self) -> StreamId {
        self.stream
    }

    pub(crate) fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// The payload, shared rather than copied.
    pub(crate) fn payload_bytes(&self) -> Bytes {
        self.payload.clone()
    }

    pub(crate) fn into_payload(self) -> Bytes {
        self.payload
    }

    /// A CREDIT's amount; `None` for any other kind.
    pub(crate) fn credit_amount(&self) -> Option<u32> {
        match (self.kind, <[u8; CREDIT_LEN]>::try_from(&self.payload[..])) {
            (Kind::Credit, Ok(bytes)) => Some(u32::from_le_bytes(bytes)),
            _ => None,
        }
    }

    /// The frame's bytes before its payload.
    pub(crate) fn prefix(&self) -> [u8; PREFIX_LEN] {
        let len = u32::try_from(HEADER_LEN + self.payload.len())
            .expect("a payload is at most 4 MiB, which Frame::new checked");
        let mut prefix = [0; PREFIX_LEN];
        prefix[..LEN_LEN].copy_from_slice(&len.to_le_bytes());
        prefix[LEN_LEN] = self.kind.byte();
        prefix[LEN_LEN + 1..].copy_from_slice(&self.stream.get().to_le_bytes());
        prefix
    }

    /// Appends the frame's bytes to `out`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        out.reserve(PREFIX_LEN + self.payload.len());
        out.extend_from_slice(&self.prefix());
        out.extend_from_slice(&self.payload);
    }

    /// Reads one frame from the start of `buf`, copying its payload: the frame and how many bytes it took, or `None`
    /// until `buf` holds a whole one. A length over the limits fails as soon as the header is in, before its payload is
    /// waited for.
    #[cfg(test)]
    pub(crate) fn decode(buf: &[u8]) -> Result<Option<(Self, usize)>, FrameError> {
        let Some(head) = Self::head(buf)? else {
            return Ok(None);
        };
        let payload = Bytes::copy_from_slice(&buf[PREFIX_LEN..head.end]);
        Ok(Some((
            Self::new(head.kind, head.stream, payload)?,
            head.end,
        )))
    }

    /// Takes one frame from the start of `buf`, its payload kept where it is rather than copied, or `None` (`buf` left as
    /// it was) until `buf` holds a whole one. A length over the limits fails as soon as the header is in.
    pub(crate) fn split(buf: &mut BytesMut) -> Result<Option<Self>, FrameError> {
        let Some(head) = Self::head(buf)? else {
            return Ok(None);
        };
        let mut whole = buf.split_to(head.end);
        whole.advance(PREFIX_LEN);
        Self::new(head.kind, head.stream, whole.freeze()).map(Some)
    }

    /// How many bytes the frame at the start of `buf` takes in all, once its length is in: for a reader to make room.
    pub(crate) fn needed(buf: &[u8]) -> Option<usize> {
        let len = usize::try_from(read_u32(buf, 0)?).ok()?;
        Some(LEN_LEN.saturating_add(len))
    }

    /// The checked header of the frame at the start of `buf`, once the whole frame is in.
    fn head(buf: &[u8]) -> Result<Option<Head>, FrameError> {
        let Some(len) = read_u32(buf, 0) else {
            return Ok(None);
        };
        let len_usize = usize::try_from(len).map_err(|_| FrameError::TooLarge {
            len: usize::MAX,
            max: MAX_MSG,
        })?;
        let Some(payload_len) = len_usize.checked_sub(HEADER_LEN) else {
            return Err(FrameError::TooShort(len));
        };
        if payload_len > MAX_MSG {
            return Err(FrameError::TooLarge {
                len: payload_len,
                max: MAX_MSG,
            });
        }
        let Some(&kind_byte) = buf.get(LEN_LEN) else {
            return Ok(None);
        };
        let kind = Kind::from_byte(kind_byte).ok_or(FrameError::UnknownKind(kind_byte))?;
        let (min, max) = kind.payload_sizes();
        if payload_len < min || payload_len > max {
            return Err(FrameError::WrongSize {
                kind,
                len: payload_len,
                min,
                max,
            });
        }
        let end = LEN_LEN + len_usize;
        if buf.len() < end {
            return Ok(None);
        }
        let stream = StreamId::from_wire(
            read_u32(buf, LEN_LEN + 1).expect("the whole frame is in the buffer"),
        );
        if (kind == Kind::Hello) != (stream == StreamId::CONNECTION) {
            return Err(FrameError::WrongStream { kind, stream });
        }
        Ok(Some(Head { kind, stream, end }))
    }
}

fn read_u32(buf: &[u8], at: usize) -> Option<u32> {
    let bytes = buf.get(at..at + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> StreamId {
        StreamId::from_wire(n)
    }

    fn encoded(frame: &Frame) -> Vec<u8> {
        let mut out = Vec::new();
        frame.encode(&mut out);
        out
    }

    /// The golden vectors: each kind's bytes, fixed. Changing one changes the wire's version.
    fn golden() -> Vec<(Frame, Vec<u8>)> {
        let hello = br#"{"corridor":1}"#.to_vec();
        let open = br#"{"kind":"call","body":null}"#.to_vec();
        vec![
            (
                Frame::new(Kind::Hello, StreamId::CONNECTION, hello.clone()).unwrap(),
                [&[19, 0, 0, 0, 1, 0, 0, 0, 0][..], &hello].concat(),
            ),
            (
                Frame::new(Kind::Open, id(1), open.clone()).unwrap(),
                [&[32, 0, 0, 0, 2, 1, 0, 0, 0][..], &open].concat(),
            ),
            (
                Frame::new(Kind::Msg, id(3), b"\"hi\"".to_vec()).unwrap(),
                vec![9, 0, 0, 0, 3, 3, 0, 0, 0, b'"', b'h', b'i', b'"'],
            ),
            (
                Frame::new(Kind::Data, id(5), vec![0, 1, 0xFF]).unwrap(),
                vec![8, 0, 0, 0, 4, 5, 0, 0, 0, 0, 1, 0xFF],
            ),
            (
                Frame::credit(id(7), 1 << 20).unwrap(),
                vec![9, 0, 0, 0, 5, 7, 0, 0, 0, 0x00, 0x00, 0x10, 0x00],
            ),
            (
                Frame::new(Kind::End, id(9), b"{}".to_vec()).unwrap(),
                vec![7, 0, 0, 0, 6, 9, 0, 0, 0, b'{', b'}'],
            ),
            (
                Frame::reset(id(0x0102_0301)).unwrap(),
                vec![5, 0, 0, 0, 7, 0x01, 0x03, 0x02, 0x01],
            ),
        ]
    }

    #[test]
    fn every_kind_encodes_to_its_golden_vector() {
        for (frame, bytes) in golden() {
            assert_eq!(encoded(&frame), bytes, "{:?}", frame.kind());
        }
    }

    #[test]
    fn every_golden_vector_decodes_to_its_frame() {
        for (frame, bytes) in golden() {
            assert_eq!(Frame::decode(&bytes), Ok(Some((frame, bytes.len()))));
        }
    }

    #[test]
    fn a_split_frame_keeps_its_payload_where_it_was_read() {
        let mut bytes = Vec::new();
        Frame::new(Kind::Data, id(5), vec![9; 1000])
            .unwrap()
            .encode(&mut bytes);
        let mut buf = BytesMut::from(&bytes[..]);
        let start = buf.as_ptr();
        let frame = Frame::split(&mut buf).unwrap().unwrap();
        assert_eq!(frame.payload(), &[9; 1000][..]);
        assert_eq!(frame.payload().as_ptr(), start.wrapping_add(PREFIX_LEN));
        assert!(buf.is_empty());
    }

    #[test]
    fn a_split_takes_one_frame_and_leaves_the_rest_and_a_partial_one_untouched() {
        let all: Vec<u8> = golden().into_iter().flat_map(|(_, bytes)| bytes).collect();
        for cut in 0..all.len() {
            let mut buf = BytesMut::from(&all[..cut]);
            let mut taken = Vec::new();
            while let Some(frame) = Frame::split(&mut buf).unwrap() {
                taken.push(frame);
            }
            let used: usize = taken.iter().map(|frame| encoded(frame).len()).sum();
            assert_eq!(&buf[..], &all[used..cut], "cut at {cut}");
            let expected: Vec<Frame> = golden().into_iter().map(|(frame, _)| frame).collect();
            assert_eq!(taken, expected[..taken.len()], "cut at {cut}");
        }
    }

    #[test]
    fn a_split_refuses_what_decode_refuses() {
        for bytes in [
            header(MAX_DATA + 1, 4, 1),
            header(0, 1, 1),
            header(0, 8, 1),
            header(1, 7, 1),
        ] {
            assert_eq!(
                Frame::split(&mut BytesMut::from(&bytes[..])).map(|_| ()),
                Frame::decode(&bytes).map(|_| ())
            );
            assert!(Frame::decode(&bytes).is_err());
        }
    }

    #[test]
    fn needed_is_the_whole_frame_once_its_length_is_in() {
        let bytes = encoded(&Frame::new(Kind::Msg, id(3), b"\"hi\"".to_vec()).unwrap());
        assert_eq!(Frame::needed(&bytes[..3]), None);
        assert_eq!(Frame::needed(&bytes[..4]), Some(bytes.len()));
    }

    #[test]
    fn a_partial_frame_waits_for_more_at_every_cut() {
        for (_, bytes) in golden() {
            for cut in 0..bytes.len() {
                assert_eq!(Frame::decode(&bytes[..cut]), Ok(None), "cut at {cut}");
            }
        }
    }

    #[test]
    fn frames_back_to_back_decode_one_at_a_time() {
        let all: Vec<u8> = golden().into_iter().flat_map(|(_, bytes)| bytes).collect();
        let mut rest = all.as_slice();
        let mut kinds = Vec::new();
        while let Some((frame, used)) = Frame::decode(rest).unwrap() {
            kinds.push(frame.kind());
            rest = &rest[used..];
        }
        assert_eq!(rest, [0_u8; 0]);
        assert_eq!(
            kinds,
            [
                Kind::Hello,
                Kind::Open,
                Kind::Msg,
                Kind::Data,
                Kind::Credit,
                Kind::End,
                Kind::Reset
            ]
        );
    }

    #[test]
    fn a_msg_of_4_mib_goes_and_one_byte_more_is_refused() {
        let frame = Frame::new(Kind::Msg, id(1), vec![b'x'; MAX_MSG]).unwrap();
        let bytes = encoded(&frame);
        assert_eq!(Frame::decode(&bytes), Ok(Some((frame, bytes.len()))));
        assert_eq!(
            Frame::new(Kind::Msg, id(1), vec![b'x'; MAX_MSG + 1]),
            Err(FrameError::WrongSize {
                kind: Kind::Msg,
                len: MAX_MSG + 1,
                min: 0,
                max: MAX_MSG
            })
        );
    }

    #[test]
    fn a_data_frame_of_128_kib_goes_and_one_byte_more_is_refused() {
        let frame = Frame::new(Kind::Data, id(1), vec![7; MAX_DATA]).unwrap();
        let bytes = encoded(&frame);
        assert_eq!(Frame::decode(&bytes), Ok(Some((frame, bytes.len()))));
        let wrong = FrameError::WrongSize {
            kind: Kind::Data,
            len: MAX_DATA + 1,
            min: 0,
            max: MAX_DATA,
        };
        assert_eq!(
            Frame::new(Kind::Data, id(1), vec![7; MAX_DATA + 1]),
            Err(wrong)
        );
        let header = header(MAX_DATA + 1, 4, 1);
        assert_eq!(Frame::decode(&header), Err(wrong));
    }

    fn header(payload_len: usize, kind: u8, stream: u32) -> Vec<u8> {
        let len = u32::try_from(payload_len + HEADER_LEN).unwrap();
        [&len.to_le_bytes()[..], &[kind], &stream.to_le_bytes()].concat()
    }

    #[test]
    fn an_oversized_length_fails_before_its_payload_arrives() {
        let len = u32::try_from(MAX_MSG + HEADER_LEN + 1).unwrap();
        assert_eq!(
            Frame::decode(&len.to_le_bytes()),
            Err(FrameError::TooLarge {
                len: MAX_MSG + 1,
                max: MAX_MSG
            })
        );
        assert_eq!(
            Frame::decode(&u32::MAX.to_le_bytes()),
            Err(FrameError::TooLarge {
                len: usize::try_from(u32::MAX).unwrap() - HEADER_LEN,
                max: MAX_MSG
            })
        );
    }

    #[test]
    fn a_length_shorter_than_the_header_is_refused() {
        for len in 0..5_u32 {
            assert_eq!(
                Frame::decode(&len.to_le_bytes()),
                Err(FrameError::TooShort(len))
            );
        }
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        for kind in [0, 8, 0xFF] {
            assert_eq!(
                Frame::decode(&header(0, kind, 1)),
                Err(FrameError::UnknownKind(kind))
            );
        }
    }

    #[test]
    fn a_credit_must_carry_exactly_four_bytes() {
        for len in [0, 3, 5] {
            let wrong = FrameError::WrongSize {
                kind: Kind::Credit,
                len,
                min: 4,
                max: 4,
            };
            assert_eq!(Frame::decode(&header(len, 5, 1)), Err(wrong));
            assert_eq!(Frame::new(Kind::Credit, id(1), vec![0; len]), Err(wrong));
        }
    }

    #[test]
    fn a_reset_carries_nothing() {
        let wrong = FrameError::WrongSize {
            kind: Kind::Reset,
            len: 1,
            min: 0,
            max: 0,
        };
        assert_eq!(Frame::decode(&header(1, 7, 1)), Err(wrong));
    }

    #[test]
    fn only_a_hello_is_on_stream_0() {
        let not_zero = FrameError::WrongStream {
            kind: Kind::Hello,
            stream: id(1),
        };
        assert_eq!(Frame::new(Kind::Hello, id(1), Vec::new()), Err(not_zero));
        assert_eq!(Frame::decode(&header(0, 1, 1)), Err(not_zero));
        for kind in [Kind::Open, Kind::Msg, Kind::Data, Kind::End, Kind::Reset] {
            assert_eq!(
                Frame::new(kind, StreamId::CONNECTION, Vec::new()),
                Err(FrameError::WrongStream {
                    kind,
                    stream: StreamId::CONNECTION
                })
            );
        }
        assert_eq!(
            Frame::decode(&header(0, 3, 0)),
            Err(FrameError::WrongStream {
                kind: Kind::Msg,
                stream: StreamId::CONNECTION
            })
        );
    }

    #[test]
    fn a_credit_reads_back_its_amount_and_other_kinds_have_none() {
        assert_eq!(Frame::credit(id(1), 0).unwrap().credit_amount(), Some(0));
        assert_eq!(
            Frame::credit(id(1), u32::MAX).unwrap().credit_amount(),
            Some(u32::MAX)
        );
        assert_eq!(
            Frame::new(Kind::Data, id(1), vec![0; 4])
                .unwrap()
                .credit_amount(),
            None
        );
    }

    #[test]
    fn a_frame_gives_back_its_parts() {
        let frame = Frame::new(Kind::Msg, id(3), b"1".to_vec()).unwrap();
        assert_eq!(
            (frame.kind(), frame.stream(), frame.payload()),
            (Kind::Msg, id(3), &b"1"[..])
        );
        assert_eq!(frame.into_payload(), &b"1"[..]);
    }

    mod properties {
        use proptest::prelude::*;

        use super::super::*;
        use super::{encoded, header};

        /// The largest payload generated for the JSON kinds: the 4 MiB limit itself is a unit test's.
        const JSON_PAYLOAD: usize = 16 * 1024;

        fn stream() -> impl Strategy<Value = StreamId> {
            (1..=u32::MAX).prop_map(StreamId::from_wire)
        }

        fn payload(max: usize) -> impl Strategy<Value = Vec<u8>> {
            prop::collection::vec(any::<u8>(), 0..=max)
        }

        /// Any valid frame, of every kind.
        fn frame() -> impl Strategy<Value = Frame> {
            prop_oneof![
                payload(JSON_PAYLOAD).prop_map(|payload| Frame::new(
                    Kind::Hello,
                    StreamId::CONNECTION,
                    payload
                )
                .unwrap()),
                (
                    prop::sample::select(vec![Kind::Open, Kind::Msg, Kind::End]),
                    stream(),
                    payload(JSON_PAYLOAD)
                )
                    .prop_map(|(kind, stream, payload)| Frame::new(kind, stream, payload).unwrap()),
                (stream(), payload(MAX_DATA)).prop_map(|(stream, payload)| Frame::new(
                    Kind::Data,
                    stream,
                    payload
                )
                .unwrap()),
                (stream(), any::<u32>())
                    .prop_map(|(stream, amount)| Frame::credit(stream, amount).unwrap()),
                stream().prop_map(|stream| Frame::reset(stream).unwrap()),
            ]
        }

        proptest! {
            #[test]
            fn any_frame_decodes_back_to_itself(frame in frame()) {
                let bytes = encoded(&frame);
                prop_assert_eq!(Frame::decode(&bytes), Ok(Some((frame, bytes.len()))));
            }

            #[test]
            fn frames_decode_the_same_whatever_pieces_they_arrive_in(
                frames in prop::collection::vec(frame(), 1..8),
                pieces in prop::collection::vec(1_usize..4096, 1..64),
            ) {
                let all: Vec<u8> = frames.iter().flat_map(encoded).collect();
                let mut buffer = Vec::new();
                let mut decoded = Vec::new();
                let mut at = 0;
                for size in pieces.iter().cycle() {
                    if at == all.len() {
                        break;
                    }
                    let end = (at + size).min(all.len());
                    buffer.extend_from_slice(&all[at..end]);
                    at = end;
                    while let Some((frame, used)) = Frame::decode(&buffer).unwrap() {
                        decoded.push(frame);
                        buffer.drain(..used);
                    }
                }
                prop_assert_eq!(decoded, frames);
                prop_assert!(buffer.is_empty());
            }

            #[test]
            fn a_length_past_the_limit_is_refused_from_its_4_bytes(
                len in u32::try_from(MAX_MSG + HEADER_LEN + 1).unwrap()..=u32::MAX,
            ) {
                prop_assert_eq!(
                    Frame::decode(&len.to_le_bytes()),
                    Err(FrameError::TooLarge {
                        len: usize::try_from(len).unwrap() - HEADER_LEN,
                        max: MAX_MSG,
                    })
                );
            }

            #[test]
            fn a_payload_size_its_kind_refuses_is_refused_from_the_header(
                (kind, byte, len) in prop_oneof![
                    (MAX_DATA + 1..=MAX_MSG).prop_map(|len| (Kind::Data, 4, len)),
                    (0..=MAX_MSG)
                        .prop_filter("not a credit's 4 bytes", |len| *len != 4)
                        .prop_map(|len| (Kind::Credit, 5, len)),
                    (1..=MAX_MSG).prop_map(|len| (Kind::Reset, 7, len)),
                ],
                stream in 1..=u32::MAX,
            ) {
                let (min, max) = kind.payload_sizes();
                prop_assert_eq!(
                    Frame::decode(&header(len, byte, stream)),
                    Err(FrameError::WrongSize { kind, len, min, max })
                );
            }

            #[test]
            fn any_bytes_decode_without_panicking_and_a_frame_found_encodes_to_them(
                bytes in payload(64),
            ) {
                if let Ok(Some((frame, used))) = Frame::decode(&bytes) {
                    prop_assert_eq!(encoded(&frame), &bytes[..used]);
                }
            }
        }
    }
}
