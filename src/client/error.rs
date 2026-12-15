//! The client's errors: a closed set, each one a caller can act on (the design's §3.2).

use thiserror::Error;

use crate::{Endpoint, Fix, RemoteError, Versions};

/// Why a request, or the connection, failed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Error {
    /// The connection dropped before the answer came. Trying again may help; corridor never resends a request itself,
    /// since it can't know which requests are safe to repeat.
    #[error("the link to the remote was lost")]
    LinkLost,
    /// The remote's host key isn't known yet: the app shows its fingerprint for the user to confirm.
    #[error("the remote's host key isn't known yet (its fingerprint is {fingerprint})")]
    HostKeyUnknown {
        /// The key's SHA256 fingerprint, as `ssh-keygen -l` shows it.
        fingerprint: String,
    },
    /// The remote's host key isn't the one pinned. corridor never accepts it; the user removes the old key.
    #[error("the remote's host key changed")]
    HostKeyChanged,
    /// The target can't be used, so [`Client::connect`](crate::Client::connect) refuses it before any connection: an
    /// SSH destination, or a direct target's host or user, that is empty, starts with `-` or has spaces or control
    /// characters; or no home folder for corridor's known-hosts file. The app or its user fixes the target.
    #[error("the target can't be used: {reason}")]
    InvalidTarget {
        /// What is wrong with it.
        reason: String,
    },
    /// The login was refused.
    #[error("the login was refused: {reason}")]
    AuthFailed {
        /// What the remote, or `ssh`, said.
        reason: String,
    },
    /// There's no bridge for the remote's platform.
    #[error("no bridge for {os} {arch}")]
    UnsupportedPlatform {
        /// The remote's operating system, as `uname -s` says it.
        os: String,
        /// The remote's CPU, as `uname -m` says it.
        arch: String,
    },
    /// The bridge couldn't be installed.
    #[error("the bridge couldn't be installed: {reason}")]
    InstallFailed {
        /// Why.
        reason: String,
    },
    /// Nothing answers at the protocol's endpoint on the remote (the app's remote side isn't running, say). corridor
    /// tries again after a backoff, and trying the request again may help.
    #[error("the app's remote side isn't available: {reason}")]
    EndpointUnavailable {
        /// What the bridge found.
        reason: String,
    },
    /// The app at the endpoint is this one, but at a version outside the range the two sides work with (the
    /// design's §3.1), or built with another corridor. Final: the user updates the side `fix` names, then the app
    /// calls [`retry`](crate::Client::retry).
    #[error("{}", version_mismatch(versions, *fix))]
    VersionMismatch {
        /// The two versions, to show.
        versions: Versions,
        /// Which side the user updates.
        fix: Fix,
    },
    /// What answers at the endpoint is corridor, but another app: the endpoint is set up wrong. Final.
    #[error("{endpoint} is the app {found}, not {expected}: check the endpoint")]
    WrongApp {
        /// The protocol's endpoint.
        endpoint: Endpoint,
        /// This client's app, its protocol's `NAME`.
        expected: String,
        /// The app found there.
        found: String,
    },
    /// What is at the endpoint doesn't speak corridor at all (another server on the port, a file that isn't a
    /// library of corridor's): the endpoint is set up wrong. Final.
    #[error("{endpoint} doesn't speak corridor ({reason}): check the endpoint")]
    NotCorridor {
        /// The protocol's endpoint.
        endpoint: Endpoint,
        /// What was found there.
        reason: String,
    },
    /// A side broke the protocol: a protocol outside its patterns, a value that doesn't fit its types, or a frame
    /// against the wire's rules. A bug on one side, not a setup to fix; `reason` is for the developer.
    #[error("the protocol was broken: {reason}")]
    ProtocolViolation {
        /// What was wrong.
        reason: String,
    },
    /// The handler's own error.
    #[error("the remote answered with an error: {0}")]
    Remote(RemoteError),
    /// The request, or its answer, is over the 4 MiB limit.
    #[error("over the 4 MiB limit")]
    TooLarge,
    /// The client was closed, or dropped.
    #[error("the client was closed")]
    Canceled,
}

impl Error {
    /// Whether trying again may help: a lost link, an endpoint that isn't available yet, or a remote error its handler
    /// marked retryable.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::LinkLost | Self::EndpointUnavailable { .. } => true,
            Self::Remote(error) => error.is_retryable(),
            _ => false,
        }
    }

    pub(crate) fn violation(reason: impl Into<String>) -> Self {
        Self::ProtocolViolation {
            reason: reason.into(),
        }
    }
}

/// [`Error::VersionMismatch`]'s message: which side is at which version, and the fix, in plain words.
fn version_mismatch(versions: &Versions, fix: Fix) -> String {
    let (client, remote, what) = match *versions {
        Versions::App { client, remote } => (client, remote, "version"),
        Versions::Corridor { client, remote } => (client, remote, "built with corridor's version"),
    };
    let too_old = match fix {
        Fix::UpdateRemote => {
            format!("the app's remote side is {what} {remote}, too old for this app ({client})")
        }
        Fix::UpdateClient => {
            format!("this app is {what} {client}, too old for its remote side ({remote})")
        }
    };
    format!("{too_old}: {fix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lost_link_and_a_retryable_remote_error_may_be_tried_again() {
        assert!(Error::LinkLost.is_retryable());
        assert!(
            Error::EndpointUnavailable {
                reason: "not listening".into()
            }
            .is_retryable()
        );
        assert!(Error::Remote(RemoteError::new("busy", "later").retryable()).is_retryable());
        for error in [
            Error::Remote(RemoteError::new("not_found", "no such note")),
            Error::HostKeyChanged,
            Error::TooLarge,
            Error::Canceled,
        ] {
            assert!(!error.is_retryable(), "{error}");
        }
    }

    fn wrong_endpoint_errors() -> [Error; 6] {
        let endpoint = Endpoint::unix("~/.local/share/chat/chat.sock");
        [
            Error::VersionMismatch {
                versions: Versions::App {
                    client: 3,
                    remote: 2,
                },
                fix: Fix::UpdateRemote,
            },
            Error::VersionMismatch {
                versions: Versions::App {
                    client: 2,
                    remote: 4,
                },
                fix: Fix::UpdateClient,
            },
            Error::VersionMismatch {
                versions: Versions::Corridor {
                    client: 3,
                    remote: 2,
                },
                fix: Fix::UpdateRemote,
            },
            Error::WrongApp {
                endpoint,
                expected: "chat".into(),
                found: "notes".into(),
            },
            Error::NotCorridor {
                endpoint,
                reason: "no HELLO in its first bytes".into(),
            },
            Error::violation("an event didn't decode"),
        ]
    }

    #[test]
    fn each_wrong_endpoint_error_says_its_fix_in_plain_words() {
        let messages: Vec<String> = wrong_endpoint_errors()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            messages,
            [
                "the app's remote side is version 2, too old for this app (3): update the app on the remote",
                "this app is version 2, too old for its remote side (4): update this app",
                "the app's remote side is built with corridor's version 2, too old for this app (3): update the \
                 app on the remote",
                "the Unix socket ~/.local/share/chat/chat.sock is the app notes, not chat: check the endpoint",
                "the Unix socket ~/.local/share/chat/chat.sock doesn't speak corridor (no HELLO in its first bytes): \
                 check the endpoint",
                "the protocol was broken: an event didn't decode",
            ]
        );
    }

    #[test]
    fn a_wrong_endpoint_and_a_broken_protocol_are_final() {
        for error in wrong_endpoint_errors() {
            assert!(!error.is_retryable(), "{error}");
        }
    }
}
