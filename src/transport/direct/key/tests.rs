use russh::keys::ssh_key::private::{EcdsaKeypair, KeypairData};
use russh::keys::ssh_key::rand_core::UnwrapErr;
use russh::keys::ssh_key::{Algorithm, EcdsaCurve, LineEnding, PrivateKey};

use super::{SshKey, SshKeyError};

fn random(algorithm: Algorithm) -> PrivateKey {
    PrivateKey::random(&mut UnwrapErr(getrandom::SysRng), algorithm).expect("a test key")
}

fn openssh(key: &PrivateKey) -> String {
    key.to_openssh(LineEnding::LF)
        .expect("a test key encodes")
        .to_string()
}

fn encrypted(key: &PrivateKey, passphrase: &str) -> String {
    openssh(
        &key.encrypt(&mut UnwrapErr(getrandom::SysRng), passphrase)
            .expect("a test key encrypts"),
    )
}

#[test]
fn generated_key_is_ed25519_and_reads_back_the_same() {
    let key = SshKey::generate().unwrap();
    let text = key.to_openssh();
    assert!(text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
    let read = SshKey::from_openssh(&text, None).unwrap();
    assert_eq!(read.fingerprint(), key.fingerprint());
    assert_eq!(
        read.public_line("a").unwrap(),
        key.public_line("a").unwrap()
    );
    assert!(key.public_line("").unwrap().starts_with("ssh-ed25519 AAAA"));
}

#[test]
fn generated_keys_differ() {
    let one = SshKey::generate().unwrap();
    let two = SshKey::generate().unwrap();
    assert_ne!(one.fingerprint(), two.fingerprint());
}

#[test]
fn fingerprint_is_sha256_as_ssh_keygen_prints_it() {
    let fingerprint = SshKey::generate().unwrap().fingerprint();
    assert!(fingerprint.starts_with("SHA256:"), "{fingerprint}");
    assert_eq!(fingerprint.len(), "SHA256:".len() + 43);
}

#[test]
fn public_line_is_algorithm_key_and_comment() {
    let key = SshKey::generate().unwrap();
    let line = key.public_line("notes on a phone").unwrap();
    let fields: Vec<&str> = line.splitn(3, ' ').collect();
    assert_eq!(fields[0], "ssh-ed25519");
    assert!(fields[1].starts_with("AAAA"));
    assert_eq!(fields[2], "notes on a phone");
    assert!(!line.ends_with('\n'));
}

#[test]
fn public_line_without_a_comment_has_two_fields() {
    let line = SshKey::generate().unwrap().public_line("").unwrap();
    assert_eq!(line.split(' ').count(), 2, "{line}");
}

#[test]
fn public_line_drops_the_comment_the_key_was_read_with() {
    let mut key = random(Algorithm::Ed25519);
    key.set_comment("old comment");
    let read = SshKey::from_openssh(&openssh(&key), None).unwrap();
    let line = read.public_line("new").unwrap();
    assert!(line.ends_with(" new"), "{line}");
    assert!(!line.contains("old comment"));
}

#[test]
fn authorized_keys_command_is_the_fixed_line_around_the_public_line() {
    let key = SshKey::generate().unwrap();
    let line = key.public_line("notes on a phone").unwrap();
    assert_eq!(
        key.authorized_keys_command("notes on a phone").unwrap(),
        format!("umask 077; mkdir -p ~/.ssh && printf '%s\\n' '{line}' >> ~/.ssh/authorized_keys")
    );
}

#[test]
fn comments_with_a_quote_or_a_control_character_are_refused() {
    let key = SshKey::generate().unwrap();
    for comment in [
        "Ana's phone",
        "two\nlines",
        "a\rb",
        "tab\there",
        "nul\0",
        "bell\u{7}",
        "del\u{7f}",
    ] {
        assert_eq!(
            key.public_line(comment),
            Err(SshKeyError::Comment),
            "{comment:?}"
        );
        assert_eq!(
            key.authorized_keys_command(comment),
            Err(SshKeyError::Comment),
            "{comment:?}"
        );
    }
}

#[test]
fn comments_up_to_255_bytes_are_taken_and_longer_ones_refused() {
    let key = SshKey::generate().unwrap();
    assert!(key.public_line(&"a".repeat(255)).is_ok());
    assert_eq!(key.public_line(&"a".repeat(256)), Err(SshKeyError::Comment));
}

#[test]
fn comments_may_hold_other_characters() {
    let key = SshKey::generate().unwrap();
    for comment in [
        "Ana’s phone",
        "notes@studio",
        "a \"b\" $HOME `c` \\ %s",
        "日本",
    ] {
        let line = key.public_line(comment).unwrap();
        assert!(line.ends_with(comment), "{line}");
    }
}

#[test]
fn ecdsa_keys_are_read() {
    for curve in [
        EcdsaCurve::NistP256,
        EcdsaCurve::NistP384,
        EcdsaCurve::NistP521,
    ] {
        let key = random(Algorithm::Ecdsa { curve });
        let read = SshKey::from_openssh(&openssh(&key), None).unwrap();
        assert_eq!(
            read.fingerprint(),
            key.fingerprint(russh::keys::HashAlg::Sha256).to_string()
        );
        assert!(
            read.public_line("")
                .unwrap()
                .starts_with("ecdsa-sha2-nistp")
        );
        SshKey::from_openssh(&read.to_openssh(), None).unwrap();
    }
}

#[test]
fn encrypted_key_is_read_with_its_passphrase() {
    let key = random(Algorithm::Ed25519);
    let read =
        SshKey::from_openssh(&encrypted(&key, "correct horse"), Some("correct horse")).unwrap();
    assert_eq!(
        read.fingerprint(),
        key.fingerprint(russh::keys::HashAlg::Sha256).to_string()
    );
    let exported = read.to_openssh();
    SshKey::from_openssh(&exported, None).expect("exported unencrypted");
}

#[test]
fn encrypted_ecdsa_key_is_read_with_its_passphrase() {
    let key = random(Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP256,
    });
    SshKey::from_openssh(&encrypted(&key, "pass"), Some("pass")).unwrap();
}

#[test]
fn encrypted_key_with_a_wrong_passphrase_is_refused() {
    let text = encrypted(&random(Algorithm::Ed25519), "correct horse");
    for wrong in ["wrong", "", "correct horse "] {
        assert_eq!(
            SshKey::from_openssh(&text, Some(wrong)).unwrap_err(),
            SshKeyError::WrongPassphrase,
            "{wrong:?}"
        );
    }
}

#[test]
fn encrypted_key_without_a_passphrase_is_refused() {
    let text = encrypted(&random(Algorithm::Ed25519), "correct horse");
    assert_eq!(
        SshKey::from_openssh(&text, None).unwrap_err(),
        SshKeyError::PassphraseNeeded
    );
}

#[test]
fn passphrase_for_a_key_without_one_is_ignored() {
    let key = random(Algorithm::Ed25519);
    SshKey::from_openssh(&openssh(&key), Some("unused")).unwrap();
}

#[test]
fn surrounding_whitespace_is_ignored() {
    let text = openssh(&random(Algorithm::Ed25519));
    SshKey::from_openssh(&format!("\n  {text}\n\n"), None).unwrap();
}

#[test]
fn malformed_text_is_refused() {
    let good = openssh(&random(Algorithm::Ed25519));
    let truncated = &good[..good.len() / 2];
    let public = SshKey::generate().unwrap().public_line("").unwrap();
    for text in [
        "",
        "not a key",
        truncated,
        public.as_str(),
        "-----BEGIN OPENSSH PRIVATE KEY-----\n!!!!\n-----END OPENSSH PRIVATE KEY-----\n",
        "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n",
    ] {
        assert_eq!(
            SshKey::from_openssh(text, None).unwrap_err(),
            SshKeyError::Malformed,
            "{text:?}"
        );
    }
}

#[test]
fn keys_of_other_algorithms_are_refused_by_name() {
    for (name, text) in [
        ("ssh-rsa", fixtures::rsa()),
        ("ssh-dss", fixtures::dsa()),
        ("ssh-unknown@example.com", fixtures::unknown()),
    ] {
        assert_eq!(
            SshKey::from_openssh(&text, None).unwrap_err(),
            SshKeyError::Unsupported {
                algorithm: name.to_owned()
            }
        );
    }
}

/// Whether dropping `value` runs code. A type that is nothing but bytes in place (an array) runs none unless it has a
/// `Drop` of its own: `ssh-key`'s private key types are such arrays, and theirs wipes them (`zeroize`).
fn runs_code_on_drop<T>(_value: &T) -> bool {
    std::mem::needs_drop::<T>()
}

#[test]
fn every_kind_of_key_held_wipes_its_private_part_when_dropped() {
    // The control: the same bytes with no `Drop` of their own run nothing.
    assert!(!std::mem::needs_drop::<[u8; 32]>());
    let ecdsa = |curve| SshKey::from_openssh(&openssh(&random(Algorithm::Ecdsa { curve })), None);
    let keys = [
        SshKey::generate().unwrap(),
        ecdsa(EcdsaCurve::NistP256).unwrap(),
        ecdsa(EcdsaCurve::NistP384).unwrap(),
        ecdsa(EcdsaCurve::NistP521).unwrap(),
    ];
    for key in &keys {
        let wiped = match key.private_key().key_data() {
            KeypairData::Ed25519(pair) => runs_code_on_drop(&pair.private),
            KeypairData::Ecdsa(EcdsaKeypair::NistP256 { private, .. }) => {
                runs_code_on_drop(private)
            }
            KeypairData::Ecdsa(EcdsaKeypair::NistP384 { private, .. }) => {
                runs_code_on_drop(private)
            }
            KeypairData::Ecdsa(EcdsaKeypair::NistP521 { private, .. }) => {
                runs_code_on_drop(private)
            }
            other => panic!("an SshKey holds Ed25519 and ECDSA keys only, not {other:?}"),
        };
        assert!(wiped, "{key:?}");
    }
}

#[test]
fn the_private_key_given_to_the_app_wipes_itself_when_dropped() {
    let text = SshKey::generate().unwrap().to_openssh();
    assert!(wipes_on_drop(&text));
}

/// Holds for a type that wipes itself when dropped, so only such a value compiles here.
fn wipes_on_drop<T: zeroize::ZeroizeOnDrop>(_value: &T) -> bool {
    true
}

#[test]
fn debug_shows_no_private_key() {
    let key = SshKey::generate().unwrap();
    let debug = format!("{key:?}");
    assert!(debug.contains("ssh-ed25519"), "{debug}");
    assert!(debug.contains(&key.fingerprint()), "{debug}");
    let private = key.to_openssh();
    let body: String = private
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    assert!(!debug.contains(&body[..16]));
    assert!(!debug.contains("PRIVATE"));
}

#[test]
fn errors_say_what_to_do() {
    assert!(
        SshKeyError::PassphraseNeeded
            .to_string()
            .contains("passphrase")
    );
    assert!(
        SshKeyError::Malformed
            .to_string()
            .contains("BEGIN OPENSSH PRIVATE KEY")
    );
    let unsupported = SshKeyError::Unsupported {
        algorithm: "ssh-rsa".to_owned(),
    };
    assert!(unsupported.to_string().contains("Ed25519"));
}

/// OpenSSH private keys of algorithms this build can't make (it has no RSA or DSA, and one is made up), written byte by byte in
/// OpenSSH's format (`PROTOCOL.key`), with numbers that are well formed but no real key.
mod fixtures {
    pub(super) fn rsa() -> String {
        let n = [0x00, 0xc3, 0x5a, 0x01, 0x77, 0x9e];
        let e = [0x01, 0x00, 0x01];
        let public = [string(b"ssh-rsa"), string(&e), string(&n)].concat();
        let private = [
            string(b"ssh-rsa"),
            string(&n),
            string(&e),
            string(&[0x05]),
            string(&[0x03]),
            string(&[0x07]),
            string(&[0x0b]),
        ]
        .concat();
        container(&public, &private)
    }

    pub(super) fn dsa() -> String {
        let p = [0x00, 0xd1];
        let public = [
            string(b"ssh-dss"),
            string(&p),
            string(&[0x05]),
            string(&[0x02]),
            string(&[0x03]),
        ]
        .concat();
        let private = [public.clone(), string(&[0x07])].concat();
        container(&public, &private)
    }

    pub(super) fn unknown() -> String {
        let public = [string(b"ssh-unknown@example.com"), string(&[0x01, 0x02])].concat();
        let private = [public.clone(), string(&[0x03])].concat();
        container(&public, &private)
    }

    fn container(public: &[u8], private: &[u8]) -> String {
        let mut secret = [7u32.to_be_bytes(), 7u32.to_be_bytes()].concat();
        secret.extend_from_slice(private);
        secret.extend_from_slice(&string(b""));
        let mut pad = 1u8;
        while secret.len() % 8 != 0 {
            secret.push(pad);
            pad += 1;
        }
        let mut bytes = b"openssh-key-v1\0".to_vec();
        for part in [
            string(b"none"),
            string(b"none"),
            string(b""),
            1u32.to_be_bytes().to_vec(),
            string(public),
            string(&secret),
        ] {
            bytes.extend_from_slice(&part);
        }
        let body = base64(&bytes);
        let lines: Vec<&str> = body
            .as_bytes()
            .chunks(70)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n",
            lines.join("\n")
        )
    }

    fn string(bytes: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(bytes.len()).unwrap().to_be_bytes().to_vec();
        out.extend_from_slice(bytes);
        out
    }

    fn base64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}
