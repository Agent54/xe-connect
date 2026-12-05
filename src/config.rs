use std::{
    collections::BTreeMap,
    fmt,
    net::SocketAddr,
    path::PathBuf,
    str::FromStr,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hyper::Uri;
use iroh::EndpointAddr;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::state::Profile;
pub use xe_connect_core::{Peer, Ticket, validate_profile};

/// Longest Unix socket path accepted on every supported platform (`sun_path` minus NUL).
pub const MAX_UNIX_SOCKET_PATH: usize = 103;

/// Local HTTP listener: loopback TCP (`127.0.0.1:5198`) or a Unix socket (`unix:/path`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listen {
    Tcp(SocketAddr),
    Unix(PathBuf),
}

impl Listen {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Tcp(address) => {
                ensure!(
                    address.ip().is_loopback(),
                    "HTTP listener must use a loopback address"
                );
                ensure!(address.port() != 0, "choose a fixed HTTP listener port");
            }
            Self::Unix(path) => validate_socket_path(path, "listener")?,
        }
        Ok(())
    }
}

impl FromStr for Listen {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        Ok(match value.strip_prefix("unix:") {
            Some(path) => Self::Unix(PathBuf::from(path)),
            None => Self::Tcp(value.parse()?),
        })
    }
}

impl fmt::Display for Listen {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp(address) => write!(formatter, "{address}"),
            Self::Unix(path) => write!(formatter, "unix:{}", path.display()),
        }
    }
}

impl From<SocketAddr> for Listen {
    fn from(address: SocketAddr) -> Self {
        Self::Tcp(address)
    }
}

impl Serialize for Listen {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Listen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Where locally offered services are reached: a loopback HTTP(S) origin, or an
/// HTTP/1.1 server on a Unix socket (`unix:/path`). Requests keep their service Host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Upstream {
    Http(Uri),
    Unix(PathBuf),
}

impl Upstream {
    pub fn parse(value: &str) -> Result<Self> {
        if let Some(path) = value.strip_prefix("unix:") {
            let path = PathBuf::from(path);
            validate_socket_path(&path, "upstream")?;
            return Ok(Self::Unix(path));
        }
        let uri: Uri = value.parse()?;
        ensure!(
            matches!(uri.scheme_str(), Some("http" | "https")),
            "upstream must use HTTP(S) or unix:/path"
        );
        let host = uri.host().unwrap_or_default();
        ensure!(
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback()),
            "upstream must be a local loopback gateway"
        );
        ensure!(
            uri.path() == "/" && uri.query().is_none(),
            "upstream must be an origin without a path or query"
        );
        ensure!(
            uri.authority().is_some_and(|a| !a.as_str().contains('@')),
            "upstream cannot contain credentials"
        );
        Ok(Self::Http(uri))
    }
}

fn validate_socket_path(path: &std::path::Path, role: &str) -> Result<()> {
    ensure!(
        cfg!(unix),
        "Unix socket {role} addresses are not supported on this platform"
    );
    ensure!(
        path.is_absolute() && path.file_name().is_some(),
        "Unix socket {role} path must be absolute"
    );
    ensure!(
        path.as_os_str().len() <= MAX_UNIX_SOCKET_PATH,
        "Unix socket {role} path is longer than {MAX_UNIX_SOCKET_PATH} bytes"
    );
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub expires_at: u64,
    /// Binding redemption to one identity makes a lost pairing reply retryable.
    pub redeemed_by: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub version: u8,
    pub profile: Profile,
    pub listen: Listen,
    pub upstream: String,
    pub probe_timeout_ms: u64,
    pub peers: BTreeMap<String, Peer>,
    pub routes: BTreeMap<String, String>,
    pub invitations: BTreeMap<String, Invitation>,
    pub last_address: Option<EndpointAddr>,
    pub control_token: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            profile: Profile::default(),
            listen: Listen::Tcp("127.0.0.1:5198".parse().unwrap()),
            upstream: "http://127.0.0.1:5196".into(),
            probe_timeout_ms: 500,
            peers: BTreeMap::new(),
            routes: BTreeMap::new(),
            invitations: BTreeMap::new(),
            last_address: None,
            control_token: new_token(),
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "unsupported configuration version");
        self.listen.validate()?;
        ensure!(
            (1..=30_000).contains(&self.probe_timeout_ms),
            "probe timeout must be between 1 and 30000 milliseconds"
        );
        validate_profile(&self.profile)?;
        Upstream::parse(&self.upstream)?;
        ensure!(
            self.control_token.len() >= 32,
            "invalid local control token"
        );
        for (id, peer) in &self.peers {
            ensure!(
                *id == peer.address.id.to_string(),
                "peer map key must match endpoint identity"
            );
            validate_profile(&peer.profile)?;
        }
        Ok(())
    }

    pub fn upstream(&self) -> Result<Upstream> {
        Upstream::parse(&self.upstream)
    }

    pub fn remove_peer(&mut self, id: &str) -> bool {
        self.routes.retain(|_, provider| provider != id);
        self.invitations
            .retain(|_, invitation| invitation.redeemed_by.as_deref() != Some(id));
        self.peers.remove(id).is_some()
    }

    pub(crate) fn invitation_authorizes(&self, token: &str, id: &str) -> bool {
        self.invitations.get(token).is_some_and(|invitation| {
            invitation.expires_at >= now()
                && match invitation.redeemed_by.as_deref() {
                    None => true,
                    Some(redeemer) => redeemer == id && self.peers.contains_key(id),
                }
        })
    }
}

/// Settings that a running parent or CLI can change without replacing peer state.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub listen: Option<Listen>,
    pub upstream: Option<String>,
    pub probe_timeout_ms: Option<u64>,
    pub device_name: Option<String>,
    pub user_name: Option<String>,
}

impl Settings {
    pub fn is_empty(&self) -> bool {
        self.listen.is_none()
            && self.upstream.is_none()
            && self.probe_timeout_ms.is_none()
            && self.device_name.is_none()
            && self.user_name.is_none()
    }

    pub fn apply(self, config: &mut Config) -> Result<()> {
        if let Some(value) = self.listen {
            config.listen = value;
        }
        if let Some(value) = self.upstream {
            config.upstream = value;
        }
        if let Some(value) = self.probe_timeout_ms {
            config.probe_timeout_ms = value;
        }
        if let Some(value) = self.device_name {
            config.profile.device_name = value;
        }
        if let Some(value) = self.user_name {
            config.profile.user_name = Some(value);
        }
        config.validate()
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn new_token() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}
