//! Flow control for DATA: each stream direction has a [`WINDOW`] of credit. The sender spends it on DATA payloads;
//! the receiver gives it back with CREDIT as the app reads, and resets a stream whose sender goes over.

use thiserror::Error;

/// The credit window per stream direction.
pub(crate) const WINDOW: u32 = 1024 * 1024;

/// The receiver gives credit back once the app has read this much.
const GRANT_AT: u32 = WINDOW / 2;

/// A peer that broke flow control; the stream is reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum FlowError {
    #[error("{len} bytes of DATA with only {credit} bytes of credit")]
    OverCredit { len: usize, credit: u32 },
    #[error("a CREDIT of {grant} would take the window past {WINDOW} bytes")]
    OverWindow { grant: u32 },
}

/// The sender's side of one stream: what it may still send.
#[derive(Debug)]
pub(crate) struct SendCredit {
    available: u32,
}

impl SendCredit {
    pub(crate) fn new() -> Self {
        Self { available: WINDOW }
    }

    #[cfg(test)]
    pub(crate) const fn available(&self) -> u32 {
        self.available
    }

    /// Spends up to `wanted` bytes of credit; how many may go now (0 means wait for a CREDIT).
    pub(crate) fn take(&mut self, wanted: usize) -> usize {
        let taken = self
            .available
            .min(u32::try_from(wanted).unwrap_or(u32::MAX));
        self.available -= taken;
        usize::try_from(taken).expect("a u32 fits in usize on every target corridor builds for")
    }

    /// Adds the peer's CREDIT. A grant past the window is the peer's error: a receiver never gives back more than was
    /// spent.
    pub(crate) fn grant(&mut self, grant: u32) -> Result<(), FlowError> {
        match self.available.checked_add(grant) {
            Some(available) if available <= WINDOW => {
                self.available = available;
                Ok(())
            }
            _ => Err(FlowError::OverWindow { grant }),
        }
    }
}

/// The receiver's side of one stream. Its parts always add up to [`WINDOW`]: credit the sender still has, bytes
/// received but not yet read, and bytes read but not yet given back.
#[derive(Debug)]
pub(crate) struct RecvWindow {
    credit: u32,
    unread: u32,
    to_grant: u32,
}

impl RecvWindow {
    pub(crate) fn new() -> Self {
        Self {
            credit: WINDOW,
            unread: 0,
            to_grant: 0,
        }
    }

    /// Takes in a DATA payload of `len` bytes. Over the sender's credit, the stream is to be reset.
    pub(crate) fn receive(&mut self, len: usize) -> Result<(), FlowError> {
        let over = FlowError::OverCredit {
            len,
            credit: self.credit,
        };
        let len = u32::try_from(len).map_err(|_| over)?;
        self.credit = self.credit.checked_sub(len).ok_or(over)?;
        self.unread += len;
        Ok(())
    }

    /// Notes that the app read `len` bytes; returns a CREDIT to send once enough has been read.
    pub(crate) fn consume(&mut self, len: usize) -> Option<u32> {
        let len = self.unread.min(u32::try_from(len).unwrap_or(u32::MAX));
        self.unread -= len;
        self.to_grant += len;
        if self.to_grant < GRANT_AT {
            return None;
        }
        self.credit += self.to_grant;
        Some(std::mem::take(&mut self.to_grant))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW_USIZE: usize = WINDOW as usize;

    #[test]
    fn a_sender_starts_with_the_whole_window() {
        assert_eq!(SendCredit::new().available(), WINDOW);
    }

    #[test]
    fn a_sender_spends_up_to_its_credit_then_waits() {
        let mut credit = SendCredit::new();
        assert_eq!(credit.take(1000), 1000);
        assert_eq!(credit.take(WINDOW_USIZE), WINDOW_USIZE - 1000);
        assert_eq!(credit.take(1), 0);
        assert_eq!(credit.available(), 0);
    }

    #[test]
    fn a_sender_takes_nothing_for_nothing() {
        let mut credit = SendCredit::new();
        assert_eq!(credit.take(0), 0);
        assert_eq!(credit.available(), WINDOW);
    }

    #[test]
    fn a_grant_restores_credit_up_to_the_window() {
        let mut credit = SendCredit::new();
        credit.take(WINDOW_USIZE);
        assert_eq!(credit.grant(WINDOW), Ok(()));
        assert_eq!(credit.available(), WINDOW);
    }

    #[test]
    fn a_grant_past_the_window_is_refused() {
        let mut credit = SendCredit::new();
        credit.take(10);
        assert_eq!(credit.grant(11), Err(FlowError::OverWindow { grant: 11 }));
        assert_eq!(
            credit.grant(u32::MAX),
            Err(FlowError::OverWindow { grant: u32::MAX })
        );
        assert_eq!(credit.available(), WINDOW - 10);
    }

    #[test]
    fn a_receiver_takes_the_whole_window() {
        let mut window = RecvWindow::new();
        assert_eq!(window.receive(WINDOW_USIZE), Ok(()));
    }

    #[test]
    fn a_sender_over_its_credit_is_refused_for_reset() {
        let mut window = RecvWindow::new();
        assert_eq!(
            window.receive(WINDOW_USIZE + 1),
            Err(FlowError::OverCredit {
                len: WINDOW_USIZE + 1,
                credit: WINDOW
            })
        );
        window.receive(WINDOW_USIZE - 1).unwrap();
        assert_eq!(
            window.receive(2),
            Err(FlowError::OverCredit { len: 2, credit: 1 })
        );
    }

    #[test]
    fn credit_goes_back_once_half_the_window_is_read() {
        let mut window = RecvWindow::new();
        window.receive(WINDOW_USIZE).unwrap();
        assert_eq!(window.consume(GRANT_AT as usize - 1), None);
        assert_eq!(window.consume(1), Some(GRANT_AT));
        assert_eq!(window.receive(GRANT_AT as usize), Ok(()));
        assert!(window.receive(1).is_err());
    }

    #[test]
    fn reading_more_than_arrived_counts_only_what_arrived() {
        let mut window = RecvWindow::new();
        window.receive(GRANT_AT as usize).unwrap();
        assert_eq!(window.consume(WINDOW_USIZE), Some(GRANT_AT));
        assert_eq!(window.consume(1), None);
    }

    #[test]
    fn sender_and_receiver_move_a_stream_of_many_windows() {
        let (mut send, mut recv) = (SendCredit::new(), RecvWindow::new());
        let mut moved = 0;
        while moved < 10 * WINDOW_USIZE {
            let n = send.take(32 * 1024);
            assert!(n > 0, "the sender stalled after {moved} bytes");
            recv.receive(n).unwrap();
            if let Some(grant) = recv.consume(n) {
                send.grant(grant).unwrap();
            }
            moved += n;
        }
    }

    mod properties {
        use proptest::prelude::*;

        use super::super::*;

        /// A step of a stream: the sender wants to send up to `.0` bytes, then the app reads up to `.1`.
        fn steps() -> impl Strategy<Value = Vec<(usize, usize)>> {
            prop::collection::vec((0..=64 * 1024_usize, 0..=64 * 1024_usize), 1..300)
        }

        proptest! {
            #[test]
            fn credit_is_never_lost_overspent_or_held_back(steps in steps()) {
                let (mut send, mut recv) = (SendCredit::new(), RecvWindow::new());
                for (wanted, read) in steps {
                    let sent = send.take(wanted);
                    prop_assert!(sent <= wanted);
                    prop_assert_eq!(recv.receive(sent), Ok(()));
                    if let Some(grant) = recv.consume(read) {
                        prop_assert!(grant >= GRANT_AT);
                        prop_assert_eq!(send.grant(grant), Ok(()));
                    }
                    // The window's parts add up, the sender sees exactly the receiver's credit, and less than half
                    // a window read is ever held back.
                    prop_assert_eq!(recv.credit + recv.unread + recv.to_grant, WINDOW);
                    prop_assert_eq!(send.available, recv.credit);
                    prop_assert!(recv.to_grant < GRANT_AT);
                }
            }

            #[test]
            fn a_reader_that_keeps_up_never_stalls_the_sender(
                pieces in prop::collection::vec(1..=32 * 1024_usize, 1..500),
            ) {
                let (mut send, mut recv) = (SendCredit::new(), RecvWindow::new());
                for wanted in pieces {
                    let sent = send.take(wanted);
                    prop_assert_eq!(sent, wanted);
                    recv.receive(sent).unwrap();
                    if let Some(grant) = recv.consume(sent) {
                        send.grant(grant).unwrap();
                    }
                }
            }

            #[test]
            fn more_data_than_the_credit_is_refused(credit_used in 0..=WINDOW, extra in 1..=u32::MAX) {
                let mut recv = RecvWindow::new();
                recv.receive(usize::try_from(credit_used).unwrap()).unwrap();
                let left = WINDOW - credit_used;
                let len = usize::try_from(u64::from(left) + u64::from(extra)).unwrap();
                prop_assert_eq!(recv.receive(len), Err(FlowError::OverCredit { len, credit: left }));
            }
        }
    }
}
