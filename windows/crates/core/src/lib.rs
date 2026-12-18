//! Framework-independent local configuration, device identity and LAN runtime.

pub mod clipboard;
mod discovery;
pub mod input;
mod pairing;
mod route;
mod runtime;
mod share_transport;
mod sharing;
mod store;

pub use discovery::Candidate;
pub use runtime::{Command, CommandResult, Pairing, PortIssue, Ports, Runtime, Snapshot};
pub use sharing::SharingState;
pub use uuid::Uuid;
pub const PAIRING_PORT: u16 = pairing::PORT;
pub use store::{Language, Peer, Role};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[cfg(test)]
mod test_input;
