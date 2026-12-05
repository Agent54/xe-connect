//! Peer protocol over iroh QUIC (ALPN `xe-connect/1`).
//!
//! Every bidirectional stream starts with one frame from the dialer: a big-endian
//! u32 length followed by that many bytes of JSON [`Operation`]. The acceptor
//! answers with one [`Reply`] frame. For `http`, both sides then speak HTTP/1.1
//! (one request) on the same stream.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::ticket::Peer;

pub const ALPN: &[u8] = b"xe-connect/1";
pub const MAX_FRAME: usize = 16 * 1024;
pub const FRAME_HEADER: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    #[default]
    Http,
    Https,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    /// Redeem an invitation token and introduce the dialer.
    Pair { token: String, peer: Peer },
    /// Ask whether the acceptor offers `hostname`; the stream ends after the reply.
    Resolve { hostname: String },
    /// Open one HTTP/1.1 exchange for `hostname` after an `ok` reply.
    Http {
        hostname: String,
        #[serde(default)]
        scheme: Scheme,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub ok: bool,
    pub peer: Option<Peer>,
    pub error: Option<String>,
}

impl Reply {
    pub fn ok(peer: Option<Peer>) -> Self {
        Self {
            ok: true,
            peer,
            error: None,
        }
    }

    pub fn no(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            peer: None,
            error: Some(message.into()),
        }
    }
}

/// Serialize `value` as one length-prefixed frame.
pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(value)?;
    ensure!(body.len() <= MAX_FRAME, "protocol frame too large");
    let mut frame = Vec::with_capacity(FRAME_HEADER + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Read the body length from a frame header, rejecting oversized frames before allocating.
pub fn frame_length(header: [u8; FRAME_HEADER]) -> Result<usize> {
    let length = u32::from_be_bytes(header) as usize;
    ensure!(length <= MAX_FRAME, "protocol frame too large");
    Ok(length)
}

/// Deserialize a frame body (without its length header).
pub fn decode_frame<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T> {
    ensure!(body.len() <= MAX_FRAME, "protocol frame too large");
    Ok(serde_json::from_slice(body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_length_prefixed_json() -> Result<()> {
        let frame = encode_frame(&Operation::Http {
            hostname: "notes.app.localhost".into(),
            scheme: Scheme::Https,
        })?;
        let length = frame_length(frame[..4].try_into()?)?;
        assert_eq!(length, frame.len() - 4);
        let json: serde_json::Value = decode_frame(&frame[4..])?;
        assert_eq!(
            json,
            serde_json::json!({ "operation": "http", "hostname": "notes.app.localhost", "scheme": "https" })
        );
        let resolve: Operation =
            decode_frame(br#"{"operation":"http","hostname":"a.app.localhost"}"#)?;
        assert!(matches!(
            resolve,
            Operation::Http {
                scheme: Scheme::Http,
                ..
            }
        ));
        assert!(frame_length(((MAX_FRAME + 1) as u32).to_be_bytes()).is_err());
        assert!(
            decode_frame::<Operation>(br#"{"operation":"resolve","hostname":"a","x":1}"#).is_err()
        );
        Ok(())
    }
}
