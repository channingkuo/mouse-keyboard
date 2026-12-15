use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{store::valid_name, Role};

pub const PORT: u16 = 47833;
pub const LIMIT: usize = 1024;
pub const TTL: Duration = Duration::from_secs(15);
pub const MAX_CANDIDATES: usize = 64;
const PROTOCOL: &str = "mouse-keyboard/discovery/1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Device {
    pub id: Uuid,
    pub name: String,
    pub role: Role,
}

impl Device {
    pub fn valid(&self) -> bool {
        !self.id.is_nil() && valid_name(&self.name)
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Packet {
    protocol: String,
    pub device: Device,
    pub port: u16,
    pub query: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub id: Uuid,
    pub name: String,
    pub role: Role,
    pub address: SocketAddrV4,
    pub input_port: Option<u16>,
}

pub(crate) struct Seen {
    pub candidate: Candidate,
    pub until: Instant,
}

pub(crate) fn local_ip(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback()
}

impl Packet {
    pub fn encode(device: Device, port: u16, input_port: Option<u16>, query: bool) -> Vec<u8> {
        serde_json::to_vec(&Self {
            protocol: PROTOCOL.into(),
            device,
            port,
            query,
            input_port,
        })
        .expect("serializable packet")
    }

    pub fn parse(bytes: &[u8], source: SocketAddr, local: Uuid) -> Option<(Self, Candidate)> {
        // Use the datagram source IP and the advertised pairing port.
        let SocketAddr::V4(source) = source else {
            return None;
        };
        if bytes.len() > LIMIT || !local_ip(*source.ip()) {
            return None;
        }
        let packet: Self = serde_json::from_slice(bytes).ok()?;
        if packet.protocol != PROTOCOL
            || !packet.device.valid()
            || packet.device.id == local
            || packet.port < 1024
        {
            return None;
        }
        let candidate = Candidate {
            id: packet.device.id,
            name: packet.device.name.clone(),
            role: packet.device.role,
            address: SocketAddrV4::new(*source.ip(), packet.port),
            input_port: packet.input_port.filter(|port| *port >= 1024),
        };
        Some((packet, candidate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_uses_source_rejects_wrong_protocol_and_ignores_self() {
        let device = Device {
            id: Uuid::new_v4(),
            name: "Studio".into(),
            role: Role::Client,
        };
        let bytes = Packet::encode(device.clone(), 47834, None, true);
        let source = "192.168.2.21:47833".parse().unwrap();
        let (_, peer) = Packet::parse(&bytes, source, Uuid::new_v4()).unwrap();
        assert_eq!(peer.address.to_string(), "192.168.2.21:47834");
        assert!(Packet::parse(&bytes, source, device.id).is_none());
        assert!(Packet::parse(&bytes, "8.8.8.8:47833".parse().unwrap(), Uuid::new_v4()).is_none());
        let foreign = String::from_utf8(bytes)
            .unwrap()
            .replace(PROTOCOL, "example/discovery/1");
        assert!(Packet::parse(foreign.as_bytes(), source, Uuid::new_v4()).is_none());
    }
}
