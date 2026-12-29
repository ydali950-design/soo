//! Exact SSPanel `/mod_mu` contract. No retries, redirects, or response diagnostics.

use crate::model::{AliveIp, Node, Traffic, User, UserSnapshot};
use ipnet::IpNet;
use reqwest::{Client, Method, Url};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha224};
use std::{collections::HashSet, net::IpAddr, time::Duration};
use thiserror::Error;

const MAX_RESPONSE: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum PanelError {
    #[error("panel_config")]
    Config,
    #[error("panel_transport")]
    Transport,
    #[error("panel_timeout")]
    Timeout,
    #[error("panel_http")]
    Http,
    #[error("panel_response_limit")]
    ResponseLimit,
    #[error("panel_response")]
    Response,
    #[error("panel_rejected")]
    Rejected,
    #[error("panel_unsupported")]
    Unsupported,
    #[error("panel_credential")]
    Credential,
    #[error("panel_input")]
    Input,
}

// Do not derive Debug: the URL includes the panel key.
pub struct PanelClient {
    client: Client,
    base: Url,
    key: String,
    node_id: u64,
}

impl PanelClient {
    pub fn new(
        base_url: &str,
        key: String,
        node_id: u64,
        timeout: Duration,
        allow_http_loopback: bool,
    ) -> Result<Self, PanelError> {
        let base = Url::parse(base_url).map_err(|_| PanelError::Config)?;
        let loopback = base
            .host_str()
            .and_then(|host| {
                let host = host
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(host);
                host.parse::<IpAddr>().ok()
            })
            .is_some_and(|ip| ip.is_loopback());
        if base.host().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || base.path() != "/"
            || !(base.scheme() == "https"
                || (base.scheme() == "http" && allow_http_loopback && loopback))
            || key.is_empty()
            || key.chars().any(char::is_control)
            || node_id == 0
            || timeout.is_zero()
        {
            return Err(PanelError::Config);
        }
        // reqwest's no-provider feature requires an explicitly installed provider.
        // install_default is process-wide and succeeds only once, including concurrent calls.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            // hyper-util also retries canceled requests on reused connections.
            // Disabling its pool prevents that separate retry path.
            .pool_max_idle_per_host(0)
            .timeout(timeout)
            .user_agent(concat!("soo/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| PanelError::Config)?;
        Ok(Self {
            client,
            base,
            key,
            node_id,
        })
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, PanelError> {
        let mut url = self.base.clone();
        url.set_path(path);
        url.query_pairs_mut()
            .append_pair("key", &self.key)
            .append_pair("node_id", &self.node_id.to_string());
        let mut request = self.client.request(method, url);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request.send().await.map_err(transport_error)?;
        if !response.status().is_success() {
            return Err(PanelError::Http);
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
        {
            return Err(PanelError::ResponseLimit);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return Err(PanelError::ResponseLimit);
            }
            bytes.extend_from_slice(&chunk);
        }
        let envelope: Value = serde_json::from_slice(&bytes).map_err(|_| PanelError::Response)?;
        let envelope = object(&envelope)?;
        match envelope.get("ret").and_then(Value::as_u64) {
            Some(1) => envelope.get("data").cloned().ok_or(PanelError::Response),
            Some(0) => Err(PanelError::Rejected),
            _ => Err(PanelError::Response),
        }
    }

    pub async fn node(&self) -> Result<Node, PanelError> {
        let value = self
            .request(
                Method::GET,
                &format!("/mod_mu/nodes/{}/info", self.node_id),
                None,
            )
            .await?;
        let node = object(&value)?;
        if node.get("sort").and_then(Value::as_u64) != Some(14) {
            return Err(PanelError::Unsupported);
        }
        if node.get("type").and_then(Value::as_str) != Some("ss-panel-v3-mod_Uim") {
            return Err(PanelError::Unsupported);
        }
        let server = required_text(node, "server")?;
        validate_server(server)?;
        Ok(Node {
            id: self.node_id,
            speed_mbps: speed(node)?,
            server: server.to_owned(),
        })
    }

    pub async fn users(&self) -> Result<UserSnapshot, PanelError> {
        let value = self.request(Method::GET, "/mod_mu/users", None).await?;
        if value.is_null() {
            return Ok(UserSnapshot::Disabled);
        }
        let rows = value.as_array().ok_or(PanelError::Response)?;
        let mut users = Vec::with_capacity(rows.len());
        let mut ids = HashSet::new();
        let mut credentials = HashSet::new();
        for row in rows {
            let row = object(row)?;
            let multi = row
                .get("is_multi_user")
                .and_then(Value::as_u64)
                .ok_or(PanelError::Response)?;
            if multi != 0 {
                // The panel's synthetic carrier account must never become a real user.
                continue;
            }
            let id = row
                .get("id")
                .and_then(Value::as_u64)
                .filter(|n| *n > 0 && *n <= i64::MAX as u64)
                .ok_or(PanelError::Response)?;
            let uuid = required_text(row, "uuid")?;
            let credential = required_text(row, "sha224uuid")?;
            if uuid.is_empty() || credential != hex::encode(Sha224::digest(uuid.as_bytes())) {
                return Err(PanelError::Credential);
            }
            if !ids.insert(id) || !credentials.insert(credential.to_owned()) {
                return Err(PanelError::Response);
            }
            users.push(User {
                id,
                credential: credential.to_owned(),
                speed_mbps: speed(row)?,
                max_ips: connector(row.get("node_connector").ok_or(PanelError::Response)?)?,
                forbidden_ips: list(nullable_text(row, "forbidden_ip")?)?
                    .into_iter()
                    .map(|s| {
                        s.parse::<IpNet>()
                            .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
                            .map_err(|_| PanelError::Response)
                    })
                    .collect::<Result<_, _>>()?,
                forbidden_ports: list(nullable_text(row, "forbidden_port")?)?
                    .into_iter()
                    .map(port)
                    .collect::<Result<_, _>>()?,
                disconnect_ips: list(nullable_text(row, "disconnect_ip")?)?
                    .into_iter()
                    .map(|s| s.parse::<IpAddr>().map_err(|_| PanelError::Response))
                    .collect::<Result<_, _>>()?,
            });
        }
        Ok(UserSnapshot::Active(users))
    }

    async fn report(&self, path: &str, body: Value) -> Result<(), PanelError> {
        let data = self.request(Method::POST, path, Some(body)).await?;
        if data.as_str() != Some("ok") {
            return Err(PanelError::Response);
        }
        Ok(())
    }

    pub async fn report_traffic(&self, traffic: &[Traffic]) -> Result<(), PanelError> {
        let mut ids = HashSet::new();
        if traffic.iter().any(|t| {
            t.user_id == 0
                || t.user_id > i64::MAX as u64
                || t.u > i64::MAX as u64
                || t.d > i64::MAX as u64
                || !ids.insert(t.user_id)
        }) {
            return Err(PanelError::Input);
        }
        self.report("/mod_mu/users/traffic", json!({"data": traffic}))
            .await
    }

    pub async fn report_alive(&self, alive: &[AliveIp]) -> Result<(), PanelError> {
        if alive
            .iter()
            .any(|a| a.user_id == 0 || a.user_id > i64::MAX as u64)
        {
            return Err(PanelError::Input);
        }
        self.report("/mod_mu/users/aliveip", json!({"data": alive}))
            .await
    }

    pub async fn report_status(&self, load: &str, uptime: u64) -> Result<(), PanelError> {
        self.report(
            &format!("/mod_mu/nodes/{}/info", self.node_id),
            json!({"load": load, "uptime": uptime}),
        )
        .await
    }
}

fn transport_error(error: reqwest::Error) -> PanelError {
    if error.is_timeout() {
        PanelError::Timeout
    } else {
        PanelError::Transport
    }
}

fn object(value: &Value) -> Result<&Map<String, Value>, PanelError> {
    value.as_object().ok_or(PanelError::Response)
}

fn required_text<'a>(row: &'a Map<String, Value>, name: &str) -> Result<&'a str, PanelError> {
    row.get(name)
        .and_then(Value::as_str)
        .ok_or(PanelError::Response)
}

fn nullable_text<'a>(row: &'a Map<String, Value>, name: &str) -> Result<&'a str, PanelError> {
    match row.get(name) {
        Some(Value::Null) => Ok(""),
        Some(Value::String(s)) => Ok(s),
        _ => Err(PanelError::Response),
    }
}

fn speed(row: &Map<String, Value>) -> Result<f64, PanelError> {
    row.get("node_speedlimit")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .ok_or(PanelError::Response)
}

// Explicit compatibility rule for the one uncast integer field. No aliases,
// whitespace, signs, exponent notation, fractions, or numeric coercion.
fn connector(value: &Value) -> Result<u32, PanelError> {
    let number = match value {
        Value::Number(n) => n.as_u64().ok_or(PanelError::Response)?,
        Value::String(s) if decimal(s) => s.parse::<u64>().map_err(|_| PanelError::Response)?,
        _ => return Err(PanelError::Response),
    };
    u32::try_from(number).map_err(|_| PanelError::Response)
}

fn decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn list(s: &str) -> Result<Vec<&str>, PanelError> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<_> = s.split(',').collect();
    if items.iter().any(|s| s.is_empty() || *s != s.trim()) {
        return Err(PanelError::Response);
    }
    Ok(items)
}

fn port(s: &str) -> Result<u16, PanelError> {
    if !decimal(s) {
        return Err(PanelError::Unsupported);
    }
    s.parse::<u16>()
        .ok()
        .filter(|n| *n != 0)
        .ok_or(PanelError::Response)
}

fn validate_server(server: &str) -> Result<(), PanelError> {
    let mut parts = server.split(';');
    let address = parts.next().ok_or(PanelError::Response)?;
    if address.is_empty() || address.chars().any(char::is_whitespace) {
        return Err(PanelError::Response);
    }
    if let Some(options) = parts.next() {
        let mut seen = HashSet::new();
        for option in options.split('|') {
            let (key, value) = option.split_once('=').ok_or(PanelError::Response)?;
            if !seen.insert(key) {
                return Err(PanelError::Response);
            }
            match key {
                "host" if !value.is_empty() && !value.chars().any(char::is_whitespace) => {}
                "port" => {
                    let mut ports = value.split('#');
                    port(ports.next().ok_or(PanelError::Response)?)?;
                    if let Some(offset) = ports.next() {
                        port(offset)?;
                    }
                    if ports.next().is_some() {
                        return Err(PanelError::Response);
                    }
                }
                _ => return Err(PanelError::Unsupported),
            }
        }
    }
    if parts.next().is_some() {
        return Err(PanelError::Response);
    }
    Ok(())
}
