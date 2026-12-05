//! The app's SSH key (the design's §4.5): made on the device or pasted in, kept by the app, held here in memory only.

use std::fmt;

use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey, PublicKey};
use zeroize::Zeroizing;

/// The longest comment a public line takes, in bytes.
const COMMENT_MAX: usize = 255;

/// An SSH key the app keeps and hands to a direct target: Ed25519, or ECDSA on P-256, P-384 or P-521.
///
/// corridor holds it in memory only, never writes or logs it, and wipes it when it is dropped. Keeping it between
/// runs is the app's: [`SshKey::to_openssh`] gives it in OpenSSH's format for the platform's secure storage, and
/// [`SshKey::from_openssh`] reads it back. Its [`Debug`] shows the algorithm and the public key's fingerprint, never
/// the private key.
pub struct SshKey {
    key: PrivateKey,
}

/// Why an [`SshKey`] couldn't be made or read, or a line couldn't be made from it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SshKeyError {
    /// The system's random number generator failed, so no key was made.
    #[error("the system's random number generator failed: {reason}")]
    Random {
        /// What the system said.
        reason: String,
    },
    /// The text isn't an OpenSSH private key.
    #[error(
        "not an OpenSSH private key (one that starts with `-----BEGIN OPENSSH PRIVATE KEY-----`)"
    )]
    Malformed,
    /// The key is of an algorithm corridor doesn't take: RSA, DSA, a security key's, or any other.
    #[error("the key is {algorithm}; corridor takes Ed25519 and ECDSA (P-256, P-384, P-521) keys")]
    Unsupported {
        /// The key's algorithm, as OpenSSH names it.
        algorithm: String,
    },
    /// The key is protected by a passphrase, and none was given.
    #[error("the key is protected by a passphrase, and none was given")]
    PassphraseNeeded,
    /// The passphrase given doesn't open the key.
    #[error("the passphrase doesn't open the key")]
    WrongPassphrase,
    /// A comment for a public line has a quote or a control character in it, or is longer than 255 bytes.
    #[error(
        "a key's comment can't hold a quote or a control character, or be longer than 255 bytes"
    )]
    Comment,
}

impl SshKey {
    /// Makes a new Ed25519 key from the system's random number generator.
    ///
    /// # Errors
    ///
    /// [`SshKeyError::Random`] when the system's random number generator fails.
    pub fn generate() -> Result<Self, SshKeyError> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(seed.as_mut()).map_err(|error| SshKeyError::Random {
            reason: error.to_string(),
        })?;
        Ok(Self {
            key: PrivateKey::from(Ed25519Keypair::from_seed(&seed)),
        })
    }

    /// Reads a private key in OpenSSH's format (`-----BEGIN OPENSSH PRIVATE KEY-----`), opening it with `passphrase`
    /// when it has one. A passphrase given for a key that has none is ignored.
    ///
    /// # Errors
    ///
    /// [`SshKeyError::Malformed`] for text that isn't such a key; [`SshKeyError::Unsupported`] for a key that isn't
    /// Ed25519 or ECDSA; [`SshKeyError::PassphraseNeeded`] for a key with a passphrase when none was given; and
    /// [`SshKeyError::WrongPassphrase`] when the passphrase doesn't open it.
    pub fn from_openssh(text: &str, passphrase: Option<&str>) -> Result<Self, SshKeyError> {
        let key = PrivateKey::from_openssh(text.trim()).map_err(|_| SshKeyError::Malformed)?;
        let algorithm = key.algorithm();
        if !is_supported(&algorithm) {
            return Err(SshKeyError::Unsupported {
                algorithm: algorithm.as_str().to_owned(),
            });
        }
        let key = if key.is_encrypted() {
            let passphrase = passphrase.ok_or(SshKeyError::PassphraseNeeded)?;
            key.decrypt(passphrase)
                .map_err(|_| SshKeyError::WrongPassphrase)?
        } else {
            key
        };
        Ok(Self { key })
    }

    /// The private key in OpenSSH's format, unencrypted, for the app to keep in the platform's secure storage. The
    /// string is wiped when it is dropped.
    ///
    /// # Panics
    ///
    /// Never: an Ed25519 or ECDSA key, the only kinds an `SshKey` holds, always encodes.
    #[must_use]
    pub fn to_openssh(&self) -> Zeroizing<String> {
        self.key
            .to_openssh(LineEnding::LF)
            .expect("an Ed25519 or ECDSA key held in memory always encodes")
    }

    /// The public key's line for a host's `~/.ssh/authorized_keys`: `ssh-ed25519 AAAA… comment`.
    ///
    /// # Errors
    ///
    /// [`SshKeyError::Comment`] when `comment` has a quote or a control character in it, or is longer than 255
    /// bytes.
    ///
    /// # Panics
    ///
    /// Never: an Ed25519 or ECDSA public key always encodes.
    pub fn public_line(&self, comment: &str) -> Result<String, SshKeyError> {
        check_comment(comment)?;
        Ok(
            PublicKey::new(self.key.public_key().key_data().clone(), comment)
                .to_openssh()
                .expect("an Ed25519 or ECDSA public key always encodes"),
        )
    }

    /// A shell line that adds [`SshKey::public_line`] to the host's `~/.ssh/authorized_keys`, for the user to run on
    /// the host once: `umask 077; mkdir -p ~/.ssh && printf '%s\n' '<line>' >> ~/.ssh/authorized_keys`. The public
    /// line is the only thing that varies in it, and it holds no quote.
    ///
    /// # Errors
    ///
    /// [`SshKeyError::Comment`], as for [`SshKey::public_line`].
    pub fn authorized_keys_command(&self, comment: &str) -> Result<String, SshKeyError> {
        let line = self.public_line(comment)?;
        Ok(format!(
            "umask 077; mkdir -p ~/.ssh && printf '%s\\n' '{line}' >> ~/.ssh/authorized_keys"
        ))
    }

    /// The public key's SHA256 fingerprint, as `ssh-keygen -l` prints it.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        self.key.fingerprint(HashAlg::Sha256).to_string()
    }

    /// The private key, for the transport to sign the login with.
    pub(crate) fn private_key(&self) -> &PrivateKey {
        &self.key
    }
}

impl fmt::Debug for SshKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshKey")
            .field("algorithm", &self.key.algorithm().as_str())
            .field("fingerprint", &self.fingerprint())
            .finish_non_exhaustive()
    }
}

fn is_supported(algorithm: &Algorithm) -> bool {
    matches!(algorithm, Algorithm::Ed25519 | Algorithm::Ecdsa { .. })
}

/// A comment goes inside the single quotes of [`SshKey::authorized_keys_command`] and on one line of
/// `authorized_keys`, so it can hold neither a quote nor a control character (a newline among them).
fn check_comment(comment: &str) -> Result<(), SshKeyError> {
    if comment.len() > COMMENT_MAX || comment.chars().any(|c| c == '\'' || c.is_control()) {
        return Err(SshKeyError::Comment);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
