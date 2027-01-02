//! A complete routing/DNS generation is validated before becoming visible.
use crate::{Error, config::Config, dns::DnsResolver, geo::GeoData, routing::RouteTable};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub const DEFAULT_SITE_URL: &str =
    "https://github.com/v2fly/domain-list-community/releases/latest/download/dlc.dat";
pub const DEFAULT_IP_URL: &str =
    "https://github.com/v2fly/geoip/releases/latest/download/geoip.dat";
const RULE_BYTES: usize = 256 * 1024;

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeoConfig {
    pub geosite: Option<PathBuf>,
    pub geoip: Option<PathBuf>,
    pub update_enable: bool,
    pub update_interval_hours: u64,
    pub site_url: String,
    pub ip_url: String,
}
impl Default for GeoConfig {
    fn default() -> Self {
        Self {
            geosite: None,
            geoip: None,
            update_enable: false,
            update_interval_hours: 24,
            site_url: DEFAULT_SITE_URL.into(),
            ip_url: DEFAULT_IP_URL.into(),
        }
    }
}

pub struct NetworkPolicy {
    pub routes: Arc<RouteTable>,
    pub dns: Arc<DnsResolver>,
}
impl Default for NetworkPolicy {
    fn default() -> Self {
        Self {
            routes: Arc::new(RouteTable::direct()),
            dns: Arc::new(
                DnsResolver::new(
                    Default::default(),
                    None,
                    Arc::new(GeoData::from_bytes(None, None).expect("empty geo")),
                )
                .expect("default DNS"),
            ),
        }
    }
}

pub fn validate_settings(config: &Config) -> Result<(), Error> {
    for url in [
        config.routes_url.as_deref(),
        config.dns_config_url.as_deref(),
        Some(config.geo.site_url.as_str()),
        Some(config.geo.ip_url.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        let url = reqwest::Url::parse(url).map_err(|_| Error::Config)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Config);
        }
    }
    if !(1..=8760).contains(&config.geo.update_interval_hours) {
        return Err(Error::Config);
    }
    // No network is needed to validate defaults and upstream syntax.
    DnsResolver::new(
        config.dns.clone(),
        None,
        Arc::new(GeoData::from_bytes(None, None).map_err(|_| Error::Config)?),
    )
    .map_err(|_| Error::Config)?;
    Ok(())
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Raw {
    routes: Option<Arc<[u8]>>,
    dns: Option<Arc<[u8]>>,
    site: Option<Arc<[u8]>>,
    ip: Option<Arc<[u8]>>,
}
impl Raw {
    fn compile(&self, config: &Config) -> Result<Arc<NetworkPolicy>, Error> {
        let geo = Arc::new(
            GeoData::from_bytes(self.site.as_deref(), self.ip.as_deref())
                .map_err(|_| Error::Config)?,
        );
        let routes = match self.routes.as_deref() {
            Some(raw) => {
                let parse = if config.soga_route_compatibility {
                    RouteTable::parse_migration
                } else {
                    RouteTable::parse_with_context
                };
                parse(text(raw)?, config.panel.node_id, geo.clone()).map_err(|_| Error::Config)?
            }
            None => RouteTable::direct(),
        };
        let yaml = self.dns.as_deref().map(text).transpose()?;
        let dns = DnsResolver::new(config.dns.clone(), yaml, geo).map_err(|_| Error::Config)?;
        Ok(Arc::new(NetworkPolicy {
            routes: Arc::new(routes),
            dns: Arc::new(dns),
        }))
    }
}
fn text(bytes: &[u8]) -> Result<&str, Error> {
    std::str::from_utf8(bytes).map_err(|_| Error::Config)
}

pub struct NetworkResources {
    raw: Raw,
    client: reqwest::Client,
    geo_updated: Instant,
}
impl NetworkResources {
    pub async fn load(config: &Config) -> Result<(Self, Arc<NetworkPolicy>), Error> {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .referer(false)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 3
                    || (attempt.url().scheme() == "http"
                        && attempt.previous().iter().any(|url| url.scheme() == "https"))
                {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .user_agent(concat!("soo/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| Error::Config)?;
        let mut resources = Self {
            raw: Raw::default(),
            client,
            geo_updated: Instant::now(),
        };
        resources.raw = resources.read(config, true, true, true).await?;
        let policy = compile(&resources.raw, config).await?;
        Ok((resources, policy))
    }

    pub async fn refresh(
        &mut self,
        config: &Config,
        remote: bool,
    ) -> Result<Option<Arc<NetworkPolicy>>, Error> {
        let geo_due = remote
            && self.geo_updated.elapsed()
                >= Duration::from_secs(config.geo.update_interval_hours * 3600);
        let raw = self
            .read(config, remote, geo_due, !remote || geo_due)
            .await?;
        if raw == self.raw {
            if geo_due {
                self.geo_updated = Instant::now();
            }
            return Ok(None);
        }
        let policy = compile(&raw, config).await?;
        self.raw = raw;
        if geo_due {
            self.geo_updated = Instant::now();
        }
        Ok(Some(policy))
    }

    async fn read(
        &self,
        config: &Config,
        remote: bool,
        geo_due: bool,
        local: bool,
    ) -> Result<Raw, Error> {
        let (routes, dns, site, ip) = tokio::try_join!(
            self.source(
                config.routes.as_deref(),
                config.routes_url.as_deref(),
                remote,
                &self.raw.routes,
                RULE_BYTES,
                local
            ),
            self.source(
                config.dns_rules.as_deref(),
                config.dns_config_url.as_deref(),
                remote,
                &self.raw.dns,
                RULE_BYTES,
                local
            ),
            self.source(
                config.geo.geosite.as_deref(),
                config
                    .geo
                    .update_enable
                    .then_some(config.geo.site_url.as_str()),
                geo_due,
                &self.raw.site,
                crate::geo::MAX_DATA_BYTES,
                local
            ),
            self.source(
                config.geo.geoip.as_deref(),
                config
                    .geo
                    .update_enable
                    .then_some(config.geo.ip_url.as_str()),
                geo_due,
                &self.raw.ip,
                crate::geo::MAX_DATA_BYTES,
                local
            ),
        )?;
        Ok(Raw {
            routes,
            dns,
            site,
            ip,
        })
    }

    async fn source(
        &self,
        path: Option<&Path>,
        url: Option<&str>,
        fetch: bool,
        previous: &Option<Arc<[u8]>>,
        limit: usize,
        local: bool,
    ) -> Result<Option<Arc<[u8]>>, Error> {
        if let Some(url) = url {
            if !fetch {
                return Ok(previous.clone());
            }
            let mut response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|_| Error::ConfigRead)?;
            if response.status() != reqwest::StatusCode::OK
                || response
                    .headers()
                    .contains_key(reqwest::header::CONTENT_RANGE)
                || response.content_length().is_some_and(|n| n > limit as u64)
            {
                return Err(Error::ConfigRead);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Error::ConfigRead)? {
                if chunk.len() > limit.saturating_sub(bytes.len()) {
                    return Err(Error::Config);
                }
                bytes.extend_from_slice(&chunk);
            }
            return Ok(Some(bytes.into()));
        }
        if !local {
            return Ok(previous.clone());
        }
        match path {
            Some(path) => {
                let path = path.to_owned();
                tokio::task::spawn_blocking(move || crate::config::read_limited(&path, limit))
                    .await
                    .map_err(|_| Error::ConfigRead)?
                    .map(|bytes| Some(bytes.into()))
            }
            None => Ok(None),
        }
    }
}
async fn compile(raw: &Raw, config: &Config) -> Result<Arc<NetworkPolicy>, Error> {
    let raw = raw.clone();
    let config = config.clone();
    tokio::task::spawn_blocking(move || raw.compile(&config))
        .await
        .map_err(|_| Error::Config)?
}
