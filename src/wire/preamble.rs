//! The preamble: the bridge writes it before its first frame. The client skips up to [`MAX_NOISE`] bytes before it (a
//! login shell's motd), then gives up.

/// The bridge's first bytes; the `3` is the wire's version.
pub(crate) const PREAMBLE: &[u8] = b"\xFFCORRIDOR/3\n";

/// The most bytes the client skips before the preamble.
pub(crate) const MAX_NOISE: usize = 64 * 1024;

/// How much of what came instead of the preamble an error shows.
pub(crate) const SHOWN: usize = 200;

/// Where a buffer stands in looking for the preamble.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scan {
    /// Found; the frames start at `end`.
    Found { end: usize },
    /// Not yet, and more may come.
    NeedMore,
    /// More than [`MAX_NOISE`] bytes came first.
    TooMuchNoise,
}

pub(crate) fn scan(buf: &[u8]) -> Scan {
    let window = &buf[..buf.len().min(MAX_NOISE + PREAMBLE.len())];
    match window.windows(PREAMBLE.len()).position(|w| w == PREAMBLE) {
        Some(at) => Scan::Found {
            end: at + PREAMBLE.len(),
        },
        None if buf.len() >= MAX_NOISE + PREAMBLE.len() => Scan::TooMuchNoise,
        None => Scan::NeedMore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preamble_names_the_wire_version() {
        assert_eq!(PREAMBLE, [&[0xFF][..], b"CORRIDOR/3\n"].concat());
        let version = format!("CORRIDOR/{}\n", super::super::messages::WIRE_VERSION);
        assert_eq!(PREAMBLE, [&[0xFF][..], version.as_bytes()].concat());
    }

    #[test]
    fn the_preamble_first_is_found_at_once() {
        assert_eq!(
            scan(PREAMBLE),
            Scan::Found {
                end: PREAMBLE.len()
            }
        );
        let with_frames = [PREAMBLE, b"frames"].concat();
        assert_eq!(
            scan(&with_frames),
            Scan::Found {
                end: PREAMBLE.len()
            }
        );
    }

    #[test]
    fn the_preamble_after_a_motd_is_found() {
        let buf = [&b"Welcome to build-box\nLast login: today\n"[..], PREAMBLE].concat();
        assert_eq!(scan(&buf), Scan::Found { end: buf.len() });
    }

    #[test]
    fn a_partial_preamble_waits_for_more() {
        assert_eq!(scan(b""), Scan::NeedMore);
        assert_eq!(scan(b"motd\n"), Scan::NeedMore);
        assert_eq!(scan(&PREAMBLE[..PREAMBLE.len() - 1]), Scan::NeedMore);
    }

    #[test]
    fn a_lookalike_isnt_the_preamble() {
        assert_eq!(scan(b"CORRIDOR/3\n"), Scan::NeedMore);
        assert_eq!(scan(b"\xFFCORRIDOR/1\n"), Scan::NeedMore, "another wire's");
        assert_eq!(scan(b"\xFFCORRIDOR/2\n"), Scan::NeedMore, "another wire's");
        assert_eq!(scan(b"\xFFCORRIDOR/4\n"), Scan::NeedMore, "another wire's");
    }

    #[test]
    fn the_preamble_after_64_kib_of_noise_is_found() {
        let buf = [&vec![b'n'; MAX_NOISE][..], PREAMBLE].concat();
        assert_eq!(scan(&buf), Scan::Found { end: buf.len() });
    }

    #[test]
    fn the_preamble_after_64_kib_and_one_byte_of_noise_is_too_late() {
        let buf = [&vec![b'n'; MAX_NOISE + 1][..], PREAMBLE].concat();
        assert_eq!(scan(&buf), Scan::TooMuchNoise);
    }

    #[test]
    fn noise_alone_gives_up_once_the_preamble_can_no_longer_fit() {
        assert_eq!(
            scan(&vec![b'n'; MAX_NOISE + PREAMBLE.len() - 1]),
            Scan::NeedMore
        );
        assert_eq!(
            scan(&vec![b'n'; MAX_NOISE + PREAMBLE.len()]),
            Scan::TooMuchNoise
        );
    }

    mod properties {
        use proptest::prelude::*;

        use super::super::*;

        /// Noise of a length in `len` that can't hold a preamble, which starts with `0xFF`: a short random pattern,
        /// repeated, since generating 64 KiB byte by byte is slow.
        fn noise(len: std::ops::RangeInclusive<usize>) -> impl Strategy<Value = Vec<u8>> {
            (len, prop::collection::vec(0_u8..0xFF, 1..64))
                .prop_map(|(len, pattern)| pattern.into_iter().cycle().take(len).collect())
        }

        proptest! {
            #[test]
            fn the_preamble_is_found_behind_any_noise_up_to_the_limit(
                noise in noise(0..=MAX_NOISE),
                frames in prop::collection::vec(any::<u8>(), 0..64),
            ) {
                let buf = [&noise[..], PREAMBLE, &frames].concat();
                prop_assert_eq!(scan(&buf), Scan::Found { end: noise.len() + PREAMBLE.len() });
            }

            #[test]
            fn the_preamble_behind_more_noise_than_the_limit_is_refused(
                noise in noise(MAX_NOISE + 1..=MAX_NOISE + 1024),
            ) {
                let buf = [&noise[..], PREAMBLE].concat();
                prop_assert_eq!(scan(&buf), Scan::TooMuchNoise);
            }

            #[test]
            fn any_cut_before_the_preamble_ends_waits_for_more(
                noise in noise(0..=1024),
                cut in any::<prop::sample::Index>(),
            ) {
                let buf = [&noise[..], PREAMBLE].concat();
                let cut = cut.index(buf.len());
                prop_assert_eq!(scan(&buf[..cut]), Scan::NeedMore);
            }
        }
    }
}
