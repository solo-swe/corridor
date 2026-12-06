use proptest::prelude::*;

use super::*;
use crate::remote::testing::Notes;

fn range(version: u32, compatible: u32) -> Range {
    Range {
        version,
        compatible,
    }
}

#[test]
fn the_rule_for_examples_of_each_case() {
    // (client c, c′), (remote r, r′), and the answer.
    for (client, remote, answer) in [
        ((3, 3), (3, 3), Ok(())),
        ((3, 2), (2, 2), Ok(())),
        ((2, 2), (3, 2), Ok(())),
        ((3, 1), (1, 1), Ok(())),
        ((3, 3), (2, 2), Err(Fix::UpdateRemote)),
        ((3, 3), (2, 1), Err(Fix::UpdateRemote)),
        ((2, 2), (3, 3), Err(Fix::UpdateClient)),
        ((2, 1), (4, 3), Err(Fix::UpdateClient)),
        ((5, 4), (4, 4), Ok(())),
        ((4, 4), (5, 4), Ok(())),
    ] {
        assert_eq!(
            agree(range(client.0, client.1), range(remote.0, remote.1)),
            answer,
            "client {client:?}, remote {remote:?}"
        );
    }
}

/// Every order of the four numbers: each from 0 to 4, each side's `compatible` at most its `version`.
#[test]
fn the_rule_for_every_order_of_the_four_numbers() {
    for c in 0..5 {
        for c_ in 0..=c {
            for r in 0..5 {
                for r_ in 0..=r {
                    let answer = agree(range(c, c_), range(r, r_));
                    let expected = if r < c_ {
                        Err(Fix::UpdateRemote)
                    } else if c < r_ {
                        Err(Fix::UpdateClient)
                    } else {
                        Ok(())
                    };
                    assert_eq!(answer, expected, "c={c} c′={c_} r={r} r′={r_}");
                    assert!(
                        !(r < c_ && c < r_),
                        "both sides too old: c={c} c′={c_} r={r} r′={r_}"
                    );
                }
            }
        }
    }
}

/// A range with `compatible` at most `version`.
fn any_range() -> impl Strategy<Value = Range> {
    (0..u32::MAX)
        .prop_flat_map(|version| (Just(version), 0..=version))
        .prop_map(|(version, compatible)| Range {
            version,
            compatible,
        })
}

fn mirrored(fix: Fix) -> Fix {
    match fix {
        Fix::UpdateClient => Fix::UpdateRemote,
        Fix::UpdateRemote => Fix::UpdateClient,
    }
}

proptest! {
    /// Both sides decide the same: the remote side, applying the rule with the roles swapped, agrees or names the
    /// same side to update; and a mismatch names exactly the side that is too old.
    #[test]
    fn both_sides_decide_the_same_and_a_mismatch_names_exactly_one_side(
        client in any_range(),
        remote in any_range(),
    ) {
        let answer = agree(client, remote);
        prop_assert_eq!(agree(remote, client), answer.map_err(mirrored));
        let remote_too_old = remote.version < client.compatible;
        let client_too_old = client.version < remote.compatible;
        prop_assert!(!(remote_too_old && client_too_old));
        match answer {
            Ok(()) => prop_assert!(!remote_too_old && !client_too_old),
            Err(Fix::UpdateRemote) => prop_assert!(remote_too_old),
            Err(Fix::UpdateClient) => prop_assert!(client_too_old),
        }
    }
}

#[test]
fn compatible_is_the_version_when_left_out() {
    let notes = app::<Notes>().unwrap();
    assert_eq!(
        (notes.version, notes.compatible),
        (Notes::VERSION, Notes::VERSION)
    );
}

macro_rules! protocol {
    ($type:ident, $version:expr, $compatible:expr) => {
        struct $type;

        impl Protocol for $type {
            const NAME: &'static str = "notes";
            const VERSION: u32 = $version;
            const COMPATIBLE: u32 = $compatible;
            const ENDPOINT: Endpoint = Endpoint::unix("~/notes.sock");
            type Call = ();
            type Reply = ();
            type Subscribe = ();
            type Event = ();
        }
    };
}

#[test]
fn a_compatible_up_to_the_version_is_taken_and_one_above_it_refused() {
    protocol!(Ranged, 3, 1);
    protocol!(Exact, 3, 3);
    protocol!(Above, 3, 4);
    let ranged = app::<Ranged>().unwrap();
    assert_eq!((ranged.version, ranged.compatible), (3, 1));
    assert!(app::<Exact>().is_ok());
    assert_eq!(
        app::<Above>().unwrap_err(),
        "the protocol's COMPATIBLE (4) is above its VERSION (3)"
    );
}

#[test]
fn fix_says_which_app_to_update() {
    assert_eq!(Fix::UpdateClient.to_string(), "update this app");
    assert_eq!(
        Fix::UpdateRemote.to_string(),
        "update the app on the remote"
    );
}
