//! Optional Linux probes. Supply an upstream URI and a dual-stack or single-stack
//! public hostname via environment variables. Never log either value.
use soo::{
    dns::{DnsConfig, DnsResolver},
    geo::GeoData,
};
use std::{collections::BTreeMap, env, sync::Arc, time::Duration};

async fn check(variable: &str, scheme: &str) {
    let upstream = env::var(variable).expect("missing encrypted DNS upstream");
    let name = env::var("SOO_TEST_DNS_NAME").expect("missing DNS test name");
    assert!(upstream.starts_with(scheme) && !upstream.contains(','));
    assert!(name.parse::<std::net::IpAddr>().is_err());
    // An authoritative rule forbids system fallback. Require a non-loopback
    // result, so Hickory's built-in localhost handling cannot pass the probe.
    let yaml = serde_yaml_ng::to_string(&BTreeMap::from([(upstream, ["*"])])).unwrap();
    let resolver = DnsResolver::new(
        DnsConfig::default(),
        Some(&yaml),
        Arc::new(GeoData::default()),
    )
    .unwrap();
    let addresses = tokio::time::timeout(Duration::from_secs(10), resolver.lookup(&name))
        .await
        .unwrap()
        .unwrap();
    assert!(
        addresses
            .iter()
            .any(|ip| !ip.is_loopback() && !ip.is_unspecified())
    );
}

#[tokio::test]
#[ignore = "needs SOO_TEST_DOH, SOO_TEST_DNS_NAME and network access"]
async fn encrypted_https_upstream() {
    check("SOO_TEST_DOH", "https://").await;
}

#[tokio::test]
#[ignore = "needs SOO_TEST_DOT, SOO_TEST_DNS_NAME and network access"]
async fn encrypted_tls_upstream() {
    check("SOO_TEST_DOT", "tcp-tls://").await;
}
