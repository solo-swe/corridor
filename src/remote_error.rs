//! The error a host program's handler answers with, carried to the client in the stream's END.

use std::fmt;

/// A handler's error: a code the app defines, a message for people, and whether trying again may help.
///
/// corridor uses a few codes of its own: `bad_request` (the request didn't decode as the protocol's type),
/// `too_large` (an answer over the 4 MiB limit) and `unsupported` (a stream kind the handler doesn't offer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteError {
    code: String,
    message: String,
    retryable: bool,
}

impl RemoteError {
    /// An error that trying again won't fix.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: false,
        }
    }

    /// The same error, marked as one that trying again may fix.
    #[must_use]
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    /// The app's code for the error.
    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    /// The message for people.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether trying again may help.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        self.retryable
    }

    pub(crate) fn bad_request(reason: impl fmt::Display) -> Self {
        Self::new(
            "bad_request",
            format!("the request didn't decode: {reason}"),
        )
    }

    pub(crate) fn too_large() -> Self {
        Self::new("too_large", "the answer is over the 4 MiB limit")
    }

    pub(crate) fn unsupported(kind: &str) -> Self {
        Self::new(
            "unsupported",
            format!("this host program offers no {kind} streams"),
        )
    }
}

impl fmt::Display for RemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RemoteError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_carries_its_parts() {
        let error = RemoteError::new("not_found", "no such note");
        assert_eq!(
            (error.code(), error.message(), error.is_retryable()),
            ("not_found", "no such note", false)
        );
        assert!(error.clone().retryable().is_retryable());
        assert_eq!(error.to_string(), "not_found: no such note");
    }

    #[test]
    fn corridors_own_codes() {
        assert_eq!(RemoteError::bad_request("eof").code(), "bad_request");
        assert_eq!(RemoteError::too_large().code(), "too_large");
        assert_eq!(RemoteError::unsupported("bytes").code(), "unsupported");
    }
}
