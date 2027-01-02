//! Read-only Windows network inspection and interface-scoped DNS checks.

mod dns;
mod routes;
mod windows;

use std::net::IpAddr;

pub use dns::{LocalDnsProbe, LocalDnsProbeOutcome, ProbeTransport, probe_local_tun_dns};
pub use routes::{
    IpFamily, RouteCoverage, UnderlyingConnectivity, route_coverage, underlying_connectivity,
};
pub use windows::capture_snapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperStatus {
    Up,
    Down,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminStatus {
    Up,
    Down,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DadState {
    Preferred,
    Tentative,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnicastAddr {
    pub addr: IpAddr,
    pub prefix_len: u8,
    pub dad: DadState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterSnapshot {
    pub luid: u64,
    pub index: u32,
    pub friendly_name: String,
    pub description: String,
    pub if_type: u32,
    pub oper: OperStatus,
    pub admin: AdminStatus,
    pub ipv4_connected: bool,
    pub ipv6_connected: bool,
    pub unicast: Vec<UnicastAddr>,
    pub dns_servers: Vec<IpAddr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteSnapshot {
    pub destination: IpAddr,
    pub prefix_len: u8,
    pub next_hop: IpAddr,
    pub interface_luid: u64,
    /// Effective route cost including the interface metric for this family.
    pub metric: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkSnapshot {
    pub adapters: Vec<AdapterSnapshot>,
    pub routes: Vec<RouteSnapshot>,
}
