//! Preview responder contract. While xe-connect is an early preview, embedders
//! may serve this echo instead of real applications: every paired device answers
//! any service request with its own device name and the requested service name,
//! so pairing, discovery and transport can be tested without exposing apps.

use serde::{Deserialize, Serialize};

/// Header carried by requests a peer forwards (and by probes made for a peer).
/// The echo only answers when it is present, so local requests never hit it.
pub const SOURCE_PEER_HEADER: &str = "x-xe-source-peer";

/// JSON body of an echo response.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EchoReply {
    /// Device name of the responding computer.
    pub device_name: String,
    /// Canonical service hostname that was requested, e.g. `notes.app.localhost`.
    pub service: String,
}
