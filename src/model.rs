use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Host {
    Ip(IpAddr),
    Name(String),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Endpoint {
    pub host: Host,
    pub port: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Transport {
    Tcp,
    Udp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IpStrategy {
    V4First,
    V6First,
}

#[derive(Clone, Debug)]
pub struct Outbound {
    pub target: Endpoint,
    pub bind_v4: Option<Ipv4Addr>,
    pub bind_v6: Option<Ipv6Addr>,
    pub strategy: IpStrategy,
}

// Do not derive Debug: credentials and restrictions must never enter diagnostics.
#[derive(Clone, PartialEq)]
pub struct User {
    pub id: u64,
    pub credential: String,
    pub speed_mbps: f64,
    pub max_ips: u32,
    pub forbidden_ips: Vec<IpNet>,
    pub forbidden_ports: Vec<u16>,
    pub disconnect_ips: HashSet<IpAddr>,
}

pub struct Node {
    pub id: u64,
    pub speed_mbps: f64,
    pub server: String,
}

pub enum UserSnapshot {
    Disabled,
    Active(Vec<User>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Traffic {
    pub user_id: u64,
    pub u: u64,
    pub d: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AliveIp {
    pub user_id: u64,
    pub ip: IpAddr,
}
