//! iroh's production relay constants use fully-qualified hostnames such as
//! `https://euc1-1.relay.n0.iroh.link.`. Safari/WebKit (including iOS browsers)
//! fail TLS and WebSocket connections to trailing-dot hosts, so every relay URL
//! that can reach a browser or mobile peer is normalized here. Native peers reach
//! the same relay either way.

use iroh_base::{EndpointAddr, RelayUrl, TransportAddr};
use url::Url;

/// Remove a trailing FQDN dot from a relay URL's hostname.
pub fn strip_trailing_dot(relay: &RelayUrl) -> RelayUrl {
    let mut url: Url = relay.clone().into();
    if let Some(host) = url.host_str().map(str::to_owned) {
        let trimmed = host.trim_end_matches('.');
        if trimmed.len() != host.len() && !trimmed.is_empty() && url.set_host(Some(trimmed)).is_ok()
        {
            return RelayUrl::from(url);
        }
    }
    relay.clone()
}

/// Sanitize every relay entry in an endpoint address; IP and custom entries are kept.
pub fn sanitize_endpoint_addr(address: EndpointAddr) -> EndpointAddr {
    let id = address.id;
    EndpointAddr::from_parts(
        id,
        address.addrs.into_iter().map(|transport| match transport {
            TransportAddr::Relay(relay) => TransportAddr::Relay(strip_trailing_dot(&relay)),
            other => other,
        }),
    )
}

#[cfg(test)]
mod tests {
    use iroh_base::SecretKey;

    use super::*;

    #[test]
    fn trailing_dots_are_removed_from_relay_hosts_only() {
        let dotted: RelayUrl = "https://euc1-1.relay.n0.iroh.link.".parse().unwrap();
        assert_eq!(
            strip_trailing_dot(&dotted).to_string(),
            "https://euc1-1.relay.n0.iroh.link/"
        );
        let plain: RelayUrl = "https://relay.example:8443/prefix/".parse().unwrap();
        assert_eq!(strip_trailing_dot(&plain), plain);

        let id = SecretKey::from_bytes(&[1; 32]).public();
        let ip = TransportAddr::Ip("192.0.2.1:7000".parse().unwrap());
        let address = sanitize_endpoint_addr(EndpointAddr::from_parts(
            id,
            [TransportAddr::Relay(dotted), ip.clone()],
        ));
        assert_eq!(address.id, id);
        assert!(address.addrs.contains(&ip));
        assert!(
            address
                .relay_urls()
                .all(|url| !url.host_str().unwrap().ends_with('.'))
        );
    }
}
