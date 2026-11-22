//! Framework-independent local configuration, device identity and LAN runtime.

mod discovery;
mod pairing;
mod runtime;
mod store;

pub use discovery::Candidate;
pub use runtime::{Command, Pairing, Runtime, Snapshot};
pub const PAIRING_PORT: u16 = pairing::PORT;
pub use store::{Peer, Role};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
