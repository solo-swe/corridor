//! The order frames go out in: interactive frames (calls, subscriptions, control) before bulk ones (a bytes stream's),
//! so a download can't hold up a call. Within a class, frames keep their order.

use std::collections::VecDeque;

use super::frame::Frame;

/// Which queue a frame waits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    /// A call's or a subscription's frames, CREDIT and RESET.
    Interactive,
    /// A bytes stream's frames, END included, so it stays behind the stream's DATA.
    Bulk,
}

#[derive(Debug, Default)]
pub(crate) struct Outbox {
    interactive: VecDeque<Frame>,
    bulk: VecDeque<Frame>,
}

impl Outbox {
    pub(crate) fn push(&mut self, class: Class, frame: Frame) {
        match class {
            Class::Interactive => self.interactive.push_back(frame),
            Class::Bulk => self.bulk.push_back(frame),
        }
    }

    /// The next frame to write: an interactive one if any waits.
    pub(crate) fn pop(&mut self) -> Option<Frame> {
        self.interactive
            .pop_front()
            .or_else(|| self.bulk.pop_front())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.interactive.is_empty() && self.bulk.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.interactive.len() + self.bulk.len()
    }
}

#[cfg(test)]
mod tests {
    use super::super::frame::{Kind, MAX_DATA};
    use super::super::streams::StreamId;
    use super::*;

    fn data(stream: u32, n: u8) -> Frame {
        Frame::new(Kind::Data, StreamId::from_wire(stream), vec![n; MAX_DATA]).unwrap()
    }

    fn msg(stream: u32, text: &str) -> Frame {
        Frame::new(
            Kind::Msg,
            StreamId::from_wire(stream),
            text.as_bytes().to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn an_empty_outbox_has_nothing_to_write() {
        let mut outbox = Outbox::default();
        assert!(outbox.is_empty());
        assert_eq!(outbox.len(), 0);
        assert_eq!(outbox.pop(), None);
        outbox.push(Class::Bulk, data(1, 0));
        outbox.push(Class::Interactive, msg(3, "1"));
        assert_eq!(outbox.len(), 2);
    }

    #[test]
    fn a_call_goes_before_a_download_already_queued() {
        let mut outbox = Outbox::default();
        for n in 0..1000 {
            outbox.push(Class::Bulk, data(1, u8::try_from(n % 256).unwrap()));
        }
        outbox.push(Class::Interactive, msg(3, "\"reply\""));
        assert_eq!(outbox.pop(), Some(msg(3, "\"reply\"")));
        assert_eq!(outbox.pop(), Some(data(1, 0)));
    }

    #[test]
    fn frames_keep_their_order_within_a_class() {
        let mut outbox = Outbox::default();
        outbox.push(Class::Bulk, data(1, 1));
        outbox.push(Class::Interactive, msg(3, "1"));
        outbox.push(Class::Bulk, data(1, 2));
        outbox.push(
            Class::Bulk,
            Frame::new(Kind::End, StreamId::from_wire(1), b"{}".to_vec()).unwrap(),
        );
        outbox.push(Class::Interactive, msg(3, "2"));
        let order: Vec<Frame> = std::iter::from_fn(|| outbox.pop()).collect();
        assert_eq!(
            order,
            [
                msg(3, "1"),
                msg(3, "2"),
                data(1, 1),
                data(1, 2),
                Frame::new(Kind::End, StreamId::from_wire(1), b"{}".to_vec()).unwrap()
            ]
        );
        assert!(outbox.is_empty());
    }

    #[test]
    fn interactive_frames_arriving_during_a_download_each_go_next() {
        let mut outbox = Outbox::default();
        for n in 0..10 {
            outbox.push(Class::Bulk, data(1, n));
        }
        let mut written = Vec::new();
        for n in 0..10 {
            written.push(outbox.pop().unwrap());
            outbox.push(Class::Interactive, msg(3, &n.to_string()));
            written.push(outbox.pop().unwrap());
        }
        for (n, pair) in written.chunks(2).enumerate() {
            assert_eq!(pair[0], data(1, u8::try_from(n).unwrap()));
            assert_eq!(pair[1], msg(3, &n.to_string()));
        }
    }
}
