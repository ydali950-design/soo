#![forbid(unsafe_code)]

pub mod config;
pub mod daemon;
pub mod distributed;
pub mod dns;
pub mod geo;
pub mod inbound;
pub mod journal;
pub mod model;
pub mod panel;
pub mod protocol;
pub mod proxy;
pub mod resources;
pub mod routing;
pub mod server;
pub mod ssr;
pub mod users;
pub mod vmess;
pub mod wire;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("configuration_invalid")]
    Config,
    #[error("configuration_read_failed")]
    ConfigRead,
    #[error("configuration_invalid: line={line} field={field} reason={reason}")]
    ConfigEntry {
        line: usize,
        field: &'static str,
        reason: &'static str,
    },
    #[error("tls_configuration_invalid")]
    TlsConfig,
    #[error("io_failed")]
    Io,
    #[error("protocol_invalid")]
    Protocol,
    #[error("authentication_rejected")]
    Auth,
    #[error("policy_rejected")]
    Policy,
    #[error("request_deadline_exceeded")]
    Timeout,
    #[error("authorization_revoked")]
    Revoked,
    #[error("accounting_capacity_exceeded")]
    Accounting,
    #[error("destination_unavailable")]
    Destination,
    #[error("proxy_protocol_invalid")]
    ProxyProtocol,
    #[error("proxy_protocol_untrusted")]
    ProxyProtocolUntrusted,
    #[error(transparent)]
    Distributed(#[from] crate::distributed::LimitError),
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}
