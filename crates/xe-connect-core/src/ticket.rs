use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh_base::EndpointAddr;
use serde::{Deserialize, Serialize};

use crate::relay::sanitize_endpoint_addr;

/// Prefix of the only supported ticket encoding: `xe1:` + base64url(JSON), no padding.
pub const TICKET_PREFIX: &str = "xe1:";
/// Largest accepted encoded ticket, including its prefix.
pub const MAX_TICKET_LENGTH: usize = 32_768;
/// Smallest accepted invitation token (32 random bytes, base64url without padding).
pub const MIN_TOKEN_LENGTH: usize = 32;

/// Human-readable metadata, independent of the cryptographic device identity.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub device_name: String,
    pub user_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub address: EndpointAddr,
    pub profile: Profile,
}

impl Peer {
    /// Strip trailing-dot relay hostnames so WebKit peers can dial this address.
    pub fn sanitized(mut self) -> Self {
        self.address = sanitize_endpoint_addr(self.address);
        self
    }
}

pub fn validate_profile(profile: &Profile) -> Result<()> {
    ensure!(profile.device_name.len() <= 256, "device name is too long");
    ensure!(
        profile
            .user_name
            .as_ref()
            .is_none_or(|name| name.len() <= 256),
        "user name is too long"
    );
    Ok(())
}

/// A one-use pairing invitation. The holder dials `peer` and redeems `token`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    pub version: u8,
    pub peer: Peer,
    pub token: String,
    /// Unix time in seconds.
    pub expires_at: u64,
}

impl Ticket {
    /// Encode with sanitized relay URLs; tickets are pasted into browsers too.
    pub fn encode(&self) -> Result<String> {
        let mut ticket = self.clone();
        ticket.peer = ticket.peer.sanitized();
        Ok(format!(
            "{TICKET_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ticket)?)
        ))
    }

    /// Decode and validate a ticket against `now` (Unix seconds). Browser peers
    /// supply their own clock; `SystemTime` is unavailable on wasm32-unknown-unknown.
    pub fn decode_at(text: &str, now: u64) -> Result<Self> {
        let text = text.trim();
        ensure!(
            text.len() <= MAX_TICKET_LENGTH,
            "pairing ticket is too large"
        );
        let encoded = text
            .strip_prefix(TICKET_PREFIX)
            .ok_or_else(|| anyhow::anyhow!("invalid pairing ticket prefix"))?;
        let mut ticket: Self = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded)?)?;
        ensure!(ticket.version == 1, "unsupported pairing ticket version");
        ensure!(ticket.expires_at >= now, "pairing ticket has expired");
        ensure!(
            ticket.token.len() >= MIN_TOKEN_LENGTH,
            "invalid pairing token"
        );
        validate_profile(&ticket.peer.profile)?;
        ticket.peer = ticket.peer.sanitized();
        Ok(ticket)
    }

    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    pub fn decode(text: &str) -> Result<Self> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Self::decode_at(text, now)
    }
}

#[cfg(test)]
mod tests {
    use iroh_base::{RelayUrl, SecretKey, TransportAddr};

    use super::*;

    fn ticket(relay: &str) -> Ticket {
        let id = SecretKey::from_bytes(&[7; 32]).public();
        Ticket {
            version: 1,
            peer: Peer {
                address: EndpointAddr::from_parts(
                    id,
                    [TransportAddr::Relay(relay.parse::<RelayUrl>().unwrap())],
                ),
                profile: Profile {
                    device_name: "Jan's Mac".into(),
                    user_name: Some("Jan".into()),
                },
            },
            token: "t".repeat(43),
            expires_at: 2_000,
        }
    }

    fn relays(ticket: &Ticket) -> Vec<String> {
        ticket
            .peer
            .address
            .relay_urls()
            .map(|url| url.to_string())
            .collect()
    }

    #[test]
    fn encoding_round_trips_and_strips_relay_trailing_dots() -> Result<()> {
        let dotted = ticket("https://euc1-1.relay.n0.iroh.link.");
        let encoded = dotted.encode()?;
        assert!(encoded.starts_with(TICKET_PREFIX));
        let decoded = Ticket::decode_at(&format!("  {encoded}\n"), 1_000)?;
        assert_eq!(relays(&decoded), ["https://euc1-1.relay.n0.iroh.link/"]);
        assert_eq!(decoded.token, dotted.token);
        assert_eq!(decoded.peer.profile, dotted.peer.profile);
        Ok(())
    }

    #[test]
    fn decoding_sanitizes_tickets_from_older_native_peers() -> Result<()> {
        let dotted = ticket("https://use1-1.relay.n0.iroh.link.");
        let raw = format!(
            "{TICKET_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&dotted)?)
        );
        let decoded = Ticket::decode_at(&raw, 1_000)?;
        assert_eq!(relays(&decoded), ["https://use1-1.relay.n0.iroh.link/"]);
        Ok(())
    }

    #[test]
    fn invalid_tickets_are_rejected() {
        let valid = ticket("https://relay.example/").encode().unwrap();
        assert!(Ticket::decode_at(&valid, 2_001).is_err(), "expired");
        assert!(Ticket::decode_at(&valid.replacen("xe1:", "xe2:", 1), 0).is_err());
        assert!(Ticket::decode_at("xe1:!!", 0).is_err());
        let mut short = ticket("https://relay.example/");
        short.token = "short".into();
        assert!(Ticket::decode_at(&short.encode().unwrap(), 0).is_err());
        let mut named = ticket("https://relay.example/");
        named.peer.profile.device_name = "x".repeat(257);
        assert!(Ticket::decode_at(&named.encode().unwrap(), 0).is_err());
        assert!(Ticket::decode_at(&format!("xe1:{}", "A".repeat(MAX_TICKET_LENGTH)), 0).is_err());
    }
}
