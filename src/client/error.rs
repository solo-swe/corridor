//! The client's errors: a closed set, each one a caller can act on (the design's §3.2).

use thiserror::Error;

use crate::RemoteError;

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
    /// The login was refused.
    #[error("the login was refused: {reason}")]
    AuthFailed {
        /// What the remote, or `ssh`, said.
        reason: String,
    },
    /// The `tailscale` CLI isn't there, or its daemon isn't running.
    #[error("Tailscale isn't available")]
    TailscaleUnavailable,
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
    /// The two sides don't speak the same protocol: another wire, `NAME` or `VERSION`, or a value that doesn't fit
    /// the protocol's types.
    #[error("the two sides don't speak the same protocol: {reason}")]
    ProtocolMismatch {
        /// What differs.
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

    pub(crate) fn mismatch(reason: impl Into<String>) -> Self {
        Self::ProtocolMismatch {
            reason: reason.into(),
        }
    }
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
            Error::mismatch("notes 4"),
        ] {
            assert!(!error.is_retryable(), "{error}");
        }
    }
}
