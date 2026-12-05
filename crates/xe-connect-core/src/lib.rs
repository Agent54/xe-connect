//! Transport-neutral xe-connect types.
//!
//! Everything here builds for `wasm32-unknown-unknown`: no sockets, files, clocks
//! or async runtime. Native agents and browser/mobile peers share these types so
//! tickets, peer protocol frames and service names stay byte-for-byte compatible.

pub mod echo;
pub mod hostname;
pub mod protocol;
pub mod relay;
pub mod ticket;

pub use hostname::service_hostname;
pub use relay::{sanitize_endpoint_addr, strip_trailing_dot};
pub use ticket::{Peer, Profile, Ticket, validate_profile};
