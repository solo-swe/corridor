//! The JSON payloads of HELLO, OPEN and END.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::endpoint::EndpointSpec;
use crate::names::{AppName, Version};

/// The wire's version, in the HELLO and the preamble. 3: `DATA` frames of up to 128 KiB (2 allowed 32 KiB).
pub(crate) const WIRE_VERSION: u32 = 3;

/// Each side's first frame. The client's names the endpoint; the endpoint's names its app; the bridge passes the
/// endpoint's on with `host`, or answers itself with `error` when it can't reach the endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Hello {
    /// The wire's version.
    pub(crate) corridor: u32,
    pub(crate) app: App,
    /// The client's side only: where the bridge reaches the app's remote side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) endpoint: Option<EndpointSpec>,
    /// The bridge's side only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) host: Option<Host>,
    /// The bridge's side only: why it couldn't reach the endpoint. Nothing follows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<EndError>,
}

/// The code of a bridge's HELLO `error` when nothing answers at the endpoint.
pub(crate) const ENDPOINT_UNAVAILABLE: &str = "endpoint_unavailable";
/// The code of a bridge's HELLO `error` when what is at the endpoint isn't corridor at all (the design's §3.1): it
/// doesn't speak the wire, or isn't a library of the C ABI, or names no app.
pub(crate) const NOT_CORRIDOR: &str = "not_corridor";
/// The code of a bridge's HELLO `error` for a library of another ABI version, with the two versions.
pub(crate) const OTHER_CORRIDOR: &str = "other_corridor";
/// The code of a bridge's HELLO `error` when the endpoint took the connection and sent no HELLO in time: retryable,
/// as a stuck or busy app's remote side looks the same as something that isn't corridor.
pub(crate) const NO_ANSWER: &str = "no_answer";

/// The app's protocol: its `NAME`, `VERSION` and `COMPATIBLE`. `compatible` is always sent; one a peer leaves out is
/// its `version` (an exact match, as a peer without it checks), so the field needs no new wire (the design's §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "AppFields")]
pub(crate) struct App {
    pub(crate) name: AppName,
    pub(crate) version: u32,
    pub(crate) compatible: u32,
}

/// [`App`] as read, `compatible` optional.
#[derive(Deserialize)]
struct AppFields {
    name: AppName,
    version: u32,
    compatible: Option<u32>,
}

impl From<AppFields> for App {
    fn from(fields: AppFields) -> Self {
        Self {
            name: fields.name,
            version: fields.version,
            compatible: fields.compatible.unwrap_or(fields.version),
        }
    }
}

/// The machine the bridge runs on. Data from the remote, shown to the app and never put into a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Host {
    /// The version of corridor the bridge was built from.
    pub(crate) version: Version,
    pub(crate) os: String,
    pub(crate) cpu: String,
    pub(crate) hostname: String,
    pub(crate) user: String,
    pub(crate) home: String,
}

/// What kind of stream an OPEN starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StreamKind {
    Call,
    Subscribe,
    Bytes,
    /// The client's keep-alive: the bridge ends it at once, with no handler.
    Ping,
}

/// A stream's first frame: its kind and the app's request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Open {
    pub(crate) kind: StreamKind,
    pub(crate) body: serde_json::Value,
}

/// The end of one side of a stream.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct End {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<EndError>,
}

/// The handler's error, carried to the client; or, in the bridge's HELLO, why it couldn't use the endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct EndError {
    pub(crate) code: String,
    pub(crate) message: String,
    pub(crate) retryable: bool,
    /// `other_corridor` only: the bridge's ABI version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) bridge: Option<u32>,
    /// `other_corridor` only: the library's ABI version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) endpoint: Option<u32>,
}

/// A value as a payload.
pub(crate) fn to_payload<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(value)
}

/// A payload as a value; the peer's bytes, so any failure is the peer's.
pub(crate) fn from_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, serde_json::Error> {
    serde_json::from_slice(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint_hello() -> Hello {
        Hello {
            corridor: WIRE_VERSION,
            app: App {
                name: AppName::new("notes").unwrap(),
                version: 3,
                compatible: 2,
            },
            endpoint: None,
            host: None,
            error: None,
        }
    }

    fn host() -> Host {
        Host {
            version: Version::new("0.1.0").unwrap(),
            os: "linux".into(),
            cpu: "aarch64".into(),
            hostname: "build-box".into(),
            user: "me".into(),
            home: "/home/me".into(),
        }
    }

    fn host_hello() -> Hello {
        Hello {
            host: Some(host()),
            ..endpoint_hello()
        }
    }

    /// The golden JSON: each payload's text, fixed. Changing one changes the wire's version, but for a field a peer of
    /// the same wire may lack, with a default that keeps its old meaning (`app.compatible`).
    #[test]
    fn payloads_encode_to_their_golden_json() {
        let client_hello = Hello {
            endpoint: Some(crate::Endpoint::unix("~/notes.sock").spec().unwrap()),
            ..endpoint_hello()
        };
        let refusal = Hello {
            error: Some(EndError {
                code: ENDPOINT_UNAVAILABLE.into(),
                message: "nothing listens".into(),
                retryable: true,
                ..EndError::default()
            }),
            ..host_hello()
        };
        let cases: [(Vec<u8>, &str); 9] = [
            (
                to_payload(&client_hello).unwrap(),
                r#"{"corridor":3,"app":{"name":"notes","version":3,"compatible":2},"endpoint":{"unix":"~/notes.sock"}}"#,
            ),
            (
                to_payload(&endpoint_hello()).unwrap(),
                r#"{"corridor":3,"app":{"name":"notes","version":3,"compatible":2}}"#,
            ),
            (
                to_payload(&host_hello()).unwrap(),
                r#"{"corridor":3,"app":{"name":"notes","version":3,"compatible":2},"host":{"version":"0.1.0","os":"linux","cpu":"aarch64","hostname":"build-box","user":"me","home":"/home/me"}}"#,
            ),
            (
                to_payload(&refusal).unwrap(),
                r#"{"corridor":3,"app":{"name":"notes","version":3,"compatible":2},"host":{"version":"0.1.0","os":"linux","cpu":"aarch64","hostname":"build-box","user":"me","home":"/home/me"},"error":{"code":"endpoint_unavailable","message":"nothing listens","retryable":true}}"#,
            ),
            (
                to_payload(&Open {
                    kind: StreamKind::Call,
                    body: serde_json::json!({"Notes": {"notebook": "n1"}}),
                })
                .unwrap(),
                r#"{"kind":"call","body":{"Notes":{"notebook":"n1"}}}"#,
            ),
            (
                to_payload(&Open {
                    kind: StreamKind::Subscribe,
                    body: serde_json::Value::Null,
                })
                .unwrap(),
                r#"{"kind":"subscribe","body":null}"#,
            ),
            (
                to_payload(&Open {
                    kind: StreamKind::Ping,
                    body: serde_json::Value::Null,
                })
                .unwrap(),
                r#"{"kind":"ping","body":null}"#,
            ),
            (to_payload(&End::default()).unwrap(), "{}"),
            (
                to_payload(&End {
                    error: Some(EndError {
                        code: "not_found".into(),
                        message: "no such note".into(),
                        retryable: false,
                        ..EndError::default()
                    }),
                })
                .unwrap(),
                r#"{"error":{"code":"not_found","message":"no such note","retryable":false}}"#,
            ),
        ];
        for (payload, json) in cases {
            assert_eq!(String::from_utf8(payload).unwrap(), json);
        }
    }

    #[test]
    fn payloads_decode_back() {
        assert_eq!(
            from_payload::<Hello>(&to_payload(&host_hello()).unwrap()).unwrap(),
            host_hello()
        );
        let bytes = Open {
            kind: StreamKind::Bytes,
            body: serde_json::json!([1, 2]),
        };
        assert_eq!(
            from_payload::<Open>(&to_payload(&bytes).unwrap()).unwrap(),
            bytes
        );
    }

    #[test]
    fn a_hello_with_fields_from_a_later_version_still_decodes() {
        let hello: Hello = from_payload(
            br#"{"corridor":4,"app":{"name":"notes","version":3},"compression":true}"#,
        )
        .unwrap();
        assert_eq!(hello.corridor, 4);
    }

    #[test]
    fn a_hello_without_compatible_is_read_as_its_exact_version() {
        let hello: Hello =
            from_payload(br#"{"corridor":3,"app":{"name":"notes","version":3}}"#).unwrap();
        assert_eq!((hello.app.version, hello.app.compatible), (3, 3));
        let hello: Hello =
            from_payload(br#"{"corridor":3,"app":{"name":"notes","version":3,"compatible":1}}"#)
                .unwrap();
        assert_eq!((hello.app.version, hello.app.compatible), (3, 1));
        assert!(
            from_payload::<Hello>(
                br#"{"corridor":3,"app":{"name":"notes","version":3,"compatible":-1}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn an_other_corridor_error_carries_the_two_abi_versions_and_others_leave_them_out() {
        let error: EndError = from_payload(
            br#"{"code":"other_corridor","message":"m","retryable":false,"bridge":1,"endpoint":2}"#,
        )
        .unwrap();
        assert_eq!(
            (error.code.as_str(), error.bridge, error.endpoint),
            (OTHER_CORRIDOR, Some(1), Some(2))
        );
        let plain = EndError {
            code: NOT_CORRIDOR.into(),
            message: "m".into(),
            ..EndError::default()
        };
        assert_eq!(
            to_payload(&plain).unwrap(),
            br#"{"code":"not_corridor","message":"m","retryable":false}"#
        );
    }

    #[test]
    fn malformed_payloads_are_refused() {
        for payload in [
            &b""[..],
            b"{",
            b"null",
            br#"{"corridor":1}"#,
            br#"{"corridor":-1,"app":{"name":"notes","version":3}}"#,
            br#"{"corridor":1,"app":{"name":"Notes; rm -rf","version":3}}"#,
            br#"{"corridor":1,"app":{"name":"notes","version":3},"host":{"version":"../x","os":"","cpu":"","hostname":"","user":"","home":""}}"#,
            br#"{"corridor":3,"app":{"name":"notes","version":3},"endpoint":{"unix":"../x.sock"}}"#,
            br#"{"corridor":3,"app":{"name":"notes","version":3},"endpoint":{"exec":"sh"}}"#,
        ] {
            assert!(from_payload::<Hello>(payload).is_err(), "{}", String::from_utf8_lossy(payload));
        }
        assert!(from_payload::<Open>(br#"{"kind":"exec","body":null}"#).is_err());
        assert!(from_payload::<Open>(br#"{"kind":"call"}"#).is_err());
        assert!(from_payload::<End>(br#"{"error":{"code":"x"}}"#).is_err());
    }
}
