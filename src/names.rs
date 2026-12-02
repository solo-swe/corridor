//! Validated names: the strings that may go into a remote command or a file name (the design's §6.2), built only
//! through their check.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the wire's HELLO and the install use them, from COR-4 and COR-8"
    )
)]

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The longest name the pattern allows.
const MAX_LEN: usize = 64;

/// A string that failed `^[a-z0-9][a-z0-9.-]{0,63}$`. It doesn't carry the string, which may be the remote's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the {0} doesn't match ^[a-z0-9][a-z0-9.-]{{0,63}}$")]
pub(crate) struct InvalidName(&'static str);

fn check(what: &'static str, value: &str) -> Result<(), InvalidName> {
    let starts_well = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let continues_well = |b: &u8| starts_well(b) || *b == b'.' || *b == b'-';
    match value.as_bytes().split_first() {
        Some((first, rest))
            if starts_well(first) && rest.len() < MAX_LEN && rest.iter().all(continues_well) =>
        {
            Ok(())
        }
        _ => Err(InvalidName(what)),
    }
}

/// An app's name, as its protocol's `NAME`: it names the host program and its folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct AppName(String);

impl AppName {
    pub(crate) fn new(value: &str) -> Result<Self, InvalidName> {
        check("app name", value).map(|()| Self(value.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// A host program's release version, as it appears in the host program's file name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct Version(String);

impl Version {
    pub(crate) fn new(value: &str) -> Result<Self, InvalidName> {
        check("version", value).map(|()| Self(value.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

macro_rules! string_conversions {
    ($name:ident) => {
        impl TryFrom<String> for $name {
            type Error = InvalidName;

            fn try_from(value: String) -> Result<Self, InvalidName> {
                Self::new(&value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_conversions!(AppName);
string_conversions!(Version);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_matching_the_pattern_are_accepted() {
        for name in [
            "a",
            "0",
            "notes",
            "notes-2",
            "1.4.0",
            "1.4.0-rc.1",
            "a..b",
            "x-",
            &"a".repeat(64),
        ] {
            assert_eq!(
                AppName::new(name).map(|n| n.as_str().to_owned()),
                Ok(name.to_owned()),
                "{name}"
            );
            assert_eq!(
                Version::new(name).map(|v| v.as_str().to_owned()),
                Ok(name.to_owned()),
                "{name}"
            );
            assert_eq!(
                Version::new(name).map(|v| v.to_string()),
                Ok(name.to_owned()),
                "{name}"
            );
        }
    }

    #[test]
    fn names_outside_the_pattern_are_refused() {
        let too_long = "a".repeat(65);
        for name in [
            "", ".", "-", ".hidden", "-x", "Notes", "nOtes", "no tes", "no/tes", "../x", "no_tes",
            "nötes", "a\n", "$HOME", "a;b", "a'b", &too_long,
        ] {
            assert_eq!(AppName::new(name), Err(InvalidName("app name")), "{name:?}");
            assert_eq!(Version::new(name), Err(InvalidName("version")), "{name:?}");
        }
    }

    #[test]
    fn the_refusal_does_not_repeat_the_name() {
        let message = AppName::new("SECRET").unwrap_err().to_string();
        assert!(!message.contains("SECRET"), "{message}");
    }

    #[test]
    fn names_go_through_their_check_when_deserialized() {
        assert_eq!(
            serde_json::from_str::<AppName>("\"notes\"").unwrap(),
            AppName::new("notes").unwrap()
        );
        assert!(serde_json::from_str::<AppName>("\"../etc\"").is_err());
        assert!(serde_json::from_str::<Version>("\"1.0 ; rm\"").is_err());
        assert_eq!(
            serde_json::to_string(&Version::new("1.4.0").unwrap()).unwrap(),
            "\"1.4.0\""
        );
    }
}
