//! Service names are the launcher's canonical HTTPS app hosts: exactly one label
//! before `.app.localhost`, for example `notes.app.localhost`,
//! `notes--p8080.app.localhost` or `notes--nweb.app.localhost`.
//!
//! The name is the routing key end to end. It is only lowercased and stripped of
//! its port; `--p…`/`--n…` suffixes are opaque here. Plain `.localhost` names,
//! extra labels and trailing-dot FQDNs are rejected rather than rewritten.

use anyhow::{Result, bail, ensure};

pub const SERVICE_SUFFIX: &str = ".app.localhost";
pub const MAX_LABEL_LENGTH: usize = 63;

/// Validate a `host[:port]` authority and return its canonical service name.
pub fn service_hostname(authority: &str) -> Result<String> {
    ensure!(
        !authority.is_empty() && authority.is_ascii(),
        "invalid service hostname"
    );
    ensure!(
        !authority.contains(['@', '/', '?', '#', '[', ']', ' ']),
        "invalid service hostname"
    );
    let host = match authority.split_once(':') {
        Some((host, port)) => {
            ensure!(
                !port.is_empty()
                    && port.bytes().all(|c| c.is_ascii_digit())
                    && port.parse::<u16>().is_ok(),
                "invalid port"
            );
            host
        }
        None => authority,
    };
    let name = host.to_ascii_lowercase();
    if name.ends_with('.') {
        bail!("service hostnames must not end with a dot");
    }
    let Some(label) = name.strip_suffix(SERVICE_SUFFIX) else {
        bail!("only <name>{SERVICE_SUFFIX} services are routed");
    };
    ensure!(
        is_service_label(label),
        "expected one name label before {SERVICE_SUFFIX}"
    );
    Ok(name)
}

/// One DNS-style label: alphanumeric first, then alphanumerics, `-` or `_`.
pub fn is_service_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= MAX_LABEL_LENGTH
        && label.as_bytes()[0].is_ascii_alphanumeric()
        && label
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_app_hosts_pass_through_unchanged() {
        for (input, expected) in [
            ("notes.app.localhost", "notes.app.localhost"),
            ("Notes.App.Localhost:5194", "notes.app.localhost"),
            ("notes--nweb.app.localhost", "notes--nweb.app.localhost"),
            (
                "notes--p8080.app.localhost:443",
                "notes--p8080.app.localhost",
            ),
            ("stack_web-1.app.localhost", "stack_web-1.app.localhost"),
        ] {
            assert_eq!(service_hostname(input).unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn other_hosts_are_rejected_not_normalized() {
        for input in [
            "",
            "notes.localhost",
            "notes.web.localhost",
            "app.localhost",
            ".app.localhost",
            "notes.app.localhost.",
            "notes.app.localhost.:80",
            "too.many.app.localhost",
            "notes.app",
            "example.com",
            "-notes.app.localhost",
            "no tes.app.localhost",
            "user@notes.app.localhost",
            "notes.app.localhost:",
            "notes.app.localhost:99999",
            "notes.app.localhost:8a",
            "http://notes.app.localhost",
            "[::1]",
            "localhost",
            "127.0.0.1",
            "nötes.app.localhost",
        ] {
            assert!(
                service_hostname(input).is_err(),
                "{input:?} must be rejected"
            );
        }
        let long = format!("{}.app.localhost", "a".repeat(64));
        assert!(service_hostname(&long).is_err());
        let longest = format!("{}.app.localhost", "a".repeat(63));
        assert!(service_hostname(&longest).is_ok());
    }
}
