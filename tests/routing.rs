use soo::{
    geo::GeoData,
    model::{Endpoint, Host, IpStrategy, Transport},
    routing::{RouteError, RouteTable},
};
use std::{net::IpAddr, sync::Arc};

fn domain(name: &str, port: u16) -> Endpoint {
    Endpoint {
        host: Host::Name(name.to_owned()),
        port,
    }
}

fn ip(address: &str, port: u16) -> Endpoint {
    Endpoint {
        host: Host::Ip(address.parse().unwrap()),
        port,
    }
}

fn choose(table: &RouteTable, endpoint: &Endpoint) -> Result<Endpoint, RouteError> {
    table
        .choose(endpoint, Transport::Tcp, 1, "192.0.2.9".parse().unwrap())
        .map(|o| o.target)
}

fn single_route(rule: &str) -> String {
    format!("enable=true\n[[routes]]\nrules=['{rule}']\n[[routes.Outs]]\ntype='direct'\n")
}

#[test]
fn migration_routes_require_explicit_health_opt_out() {
    let geo = Arc::new(GeoData::from_bytes(None, None).unwrap());
    let raw = single_route("*");
    assert!(RouteTable::parse(&raw).is_ok());
    for input in [
        &raw,
        &raw.replace("rules=['*']", "rules=['*']\nhealth_check=true"),
    ] {
        assert!(matches!(
            RouteTable::parse_migration(input, 1, geo.clone()),
            Err(RouteError::HealthCheckUnsupported)
        ));
    }
    assert!(
        RouteTable::parse_migration(
            &raw.replace("rules=['*']", "rules=['*']\nhealth_check=false"),
            1,
            geo.clone()
        )
        .is_ok()
    );
    assert!(RouteTable::parse_migration("enable=false", 1, geo.clone()).is_ok());
    assert!(
        RouteTable::parse_migration(&raw.replace("enable=true", "enable=false"), 1, geo).is_ok()
    );
}

#[test]
fn node_routes_observe_table_order_protocol_and_the_instance_id() {
    let any = "[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\n";
    let node = "[[routes]]\nrules=['node_id:1,42,91']\n[[routes.Outs]]\ntype='redirect'\nserver='192.0.2.20'\nport=444\n";
    let geo = Arc::new(GeoData::default());
    let parse = |text: String, id| RouteTable::parse_with_context(&text, id, geo.clone()).unwrap();
    let endpoint = domain("www.example.invalid", 443);
    let redirected = ip("192.0.2.20", 444);
    let source = "192.0.2.10".parse().unwrap();

    let late = parse(format!("enable=true\n{any}{node}"), 42);
    assert_eq!(choose(&late, &endpoint).unwrap(), endpoint);
    let early = parse(format!("enable=true\n{node}{any}"), 42);
    assert_eq!(choose(&early, &endpoint).unwrap(), redirected);
    let other = parse(format!("enable=true\n{node}{any}"), 7);
    assert_eq!(
        other
            .choose(&endpoint, Transport::Tcp, 42, source)
            .unwrap()
            .target,
        endpoint
    );

    let udp = node.replace("[[routes]]", "[[routes]]\nprotocol='udp'");
    let limited = parse(format!("enable=true\n{udp}{any}"), 42);
    assert_eq!(choose(&limited, &endpoint).unwrap(), endpoint);
    assert_eq!(
        limited
            .choose(&endpoint, Transport::Udp, 7, source)
            .unwrap()
            .target,
        redirected
    );
}

#[test]
fn node_lists_are_alternatives_and_invalid_ids_never_hide_behind_a_match() {
    let geo = Arc::new(GeoData::default());
    let text = single_route("node_id:5").replace("'node_id:5'", "'node_id:5','port:53'");
    let table = RouteTable::parse_with_context(&text, 42, geo.clone()).unwrap();
    assert!(choose(&table, &ip("192.0.2.1", 53)).is_ok());
    assert_eq!(
        choose(&table, &ip("192.0.2.1", 443)),
        Err(RouteError::NoMatch)
    );
    for item in [
        "",
        "0",
        "-1",
        "+1",
        "1.1",
        "42,",
        "42, 5",
        "1,,3",
        "42,9223372036854775808",
        "18446744073709551616",
    ] {
        let text = single_route(&format!("node_id:{item}"));
        assert!(matches!(
            RouteTable::parse_with_context(&text, 42, geo.clone()),
            Err(RouteError::InvalidRule)
        ));
    }
    for id in [0, u64::MAX] {
        assert!(matches!(
            RouteTable::parse_with_context(&text, id, geo.clone()),
            Err(RouteError::InvalidConfig)
        ));
    }
}

#[test]
fn geographic_rules_match_only_the_corresponding_destination_type() {
    // V2Ray protobuf wire records for XY: Domain geo.invalid and 192.0.2.0/24.
    let sites = b"\x0a\x15\x0a\x02XY\x12\x0f\x08\x02\x12\x0bgeo.invalid";
    let ips = b"\x0a\x0e\x0a\x02XY\x12\x08\x0a\x04\xc0\x00\x02\x00\x10\x18";
    let geo = Arc::new(GeoData::from_bytes(Some(sites), Some(ips)).unwrap());
    let site =
        RouteTable::parse_with_context(&single_route("geosite:xy"), 42, geo.clone()).unwrap();
    let network = RouteTable::parse_with_context(&single_route("geoip:XY"), 42, geo).unwrap();
    let name = domain("NEW.GEO.INVALID.", 443);
    let address = ip("192.0.2.101", 443);
    assert!(choose(&site, &name).is_ok());
    assert!(choose(&network, &address).is_ok());
    assert_eq!(
        choose(&site, &domain("notgeo.invalid", 443)),
        Err(RouteError::NoMatch)
    );
    assert_eq!(
        choose(&network, &ip("192.0.3.0", 443)),
        Err(RouteError::NoMatch)
    );
    assert_eq!(choose(&site, &address), Err(RouteError::NoMatch));
    assert_eq!(choose(&network, &name), Err(RouteError::NoMatch));
}

#[test]
fn missing_geo_records_prevent_configuration_including_disabled_tables() {
    let geo = Arc::new(GeoData::default());
    for rule in ["geosite:private", "geoip:private", "geoip:", "geosite:x y"] {
        let text = single_route(rule);
        for text in [text.clone(), text.replace("enable=true", "enable=false")] {
            let err = RouteTable::parse_with_context(&text, 42, geo.clone())
                .err()
                .unwrap();
            assert_eq!(err, RouteError::InvalidGeo);
            assert_eq!(err.to_string(), "routing_geo_invalid");
        }
    }
}

fn error(config: &str) -> RouteError {
    match RouteTable::parse(config) {
        Ok(_) => panic!("configuration unexpectedly accepted"),
        Err(error) => error,
    }
}

#[test]
fn disabled_is_explicit_direct_but_enabled_empty_is_invalid() {
    let endpoint = domain("WWW.Example.Invalid.", 443);
    assert_eq!(
        choose(&RouteTable::direct(), &endpoint).unwrap(),
        domain("www.example.invalid", 443)
    );
    assert_eq!(
        choose(&RouteTable::parse("enable=false").unwrap(), &endpoint).unwrap(),
        domain("www.example.invalid", 443)
    );
    assert_eq!(error("enable=true"), RouteError::EmptyRoutes);
    assert_eq!(error(""), RouteError::InvalidConfig);
}

#[test]
fn first_route_wins_and_unmatched_traffic_is_not_direct() {
    let table = RouteTable::parse("enable=true\n[[routes]]\nrules=['domain:example.invalid']\n[[routes.Outs]]\ntype='redirect'\nserver='192.0.2.20'\nport=444\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'").unwrap();
    assert_eq!(
        choose(&table, &domain("www.example.invalid", 443)).unwrap(),
        ip("192.0.2.20", 444)
    );
    assert_eq!(
        choose(&table, &domain("else.invalid", 443)).unwrap(),
        domain("else.invalid", 443)
    );
    let limited = RouteTable::parse(&single_route("domain:example.invalid")).unwrap();
    assert_eq!(
        choose(&limited, &domain("else.invalid", 443)),
        Err(RouteError::NoMatch)
    );
}

#[test]
fn domain_rules_observe_label_boundaries_and_full_rules_are_exact() {
    let suffix = RouteTable::parse(&single_route("domain:Example.Invalid.")).unwrap();
    for name in ["example.invalid", "WWW.EXAMPLE.INVALID."] {
        assert!(choose(&suffix, &domain(name, 443)).is_ok());
    }
    for name in ["badexample.invalid", "example.invalid.attacker.invalid"] {
        assert_eq!(
            choose(&suffix, &domain(name, 443)),
            Err(RouteError::NoMatch)
        );
    }
    let full = RouteTable::parse(&single_route("full:example.invalid")).unwrap();
    assert!(choose(&full, &domain("example.invalid.", 443)).is_ok());
    assert_eq!(
        choose(&full, &domain("www.example.invalid", 443)),
        Err(RouteError::NoMatch)
    );
}

#[test]
fn rule_list_is_or_and_protocol_is_and() {
    let table = RouteTable::parse("enable=true\n[[routes]]\nrules=['full:example.invalid', 'port:53']\nprotocol='udp'\n[[routes.Outs]]\ntype='direct'").unwrap();
    let source = "192.0.2.1".parse().unwrap();
    assert!(
        table
            .choose(&domain("example.invalid", 443), Transport::Udp, 1, source)
            .is_ok()
    );
    assert!(
        table
            .choose(&ip("192.0.2.53", 53), Transport::Udp, 1, source)
            .is_ok()
    );
    assert!(matches!(
        table.choose(&ip("192.0.2.53", 53), Transport::Tcp, 1, source),
        Err(RouteError::NoMatch)
    ));
    assert!(matches!(
        table.choose(&ip("192.0.2.53", 54), Transport::Udp, 1, source),
        Err(RouteError::NoMatch)
    ));
}

#[test]
fn protocol_only_is_supported_but_missing_rule_and_protocol_is_not() {
    let table = RouteTable::parse(
        "enable=true\n[[routes]]\nprotocol='udp'\n[[routes.Outs]]\ntype='direct'",
    )
    .unwrap();
    let endpoint = ip("192.0.2.1", 123);
    assert!(
        table
            .choose(&endpoint, Transport::Udp, 1, "192.0.2.2".parse().unwrap())
            .is_ok()
    );
    assert_eq!(choose(&table, &endpoint), Err(RouteError::NoMatch));
    assert_eq!(
        error("enable=true\n[[routes]]\n[[routes.Outs]]\ntype='direct'"),
        RouteError::InvalidRule
    );
    assert_eq!(
        error("enable=true\n[[routes]]\nrules=[]\nprotocol='tcp'\n[[routes.Outs]]\ntype='direct'"),
        RouteError::InvalidRule
    );
}

#[test]
fn literal_ip_cidr_and_ports_match_without_dns() {
    let table = RouteTable::parse("enable=true\n[[routes]]\nrules=['ip:192.0.2.0/24','ip:2001:db8::/32','port:1-1024,12345']\n[[routes.Outs]]\ntype='direct'").unwrap();
    for endpoint in [
        ip("192.0.2.33", 15000),
        ip("2001:db8::42", 15000),
        domain("example.invalid", 443),
        ip("198.51.100.1", 12345),
    ] {
        assert!(choose(&table, &endpoint).is_ok());
    }
    assert_eq!(
        choose(&table, &ip("198.51.100.1", 12346)),
        Err(RouteError::NoMatch)
    );
    assert_eq!(
        choose(&table, &domain("192.0.2.33", 15000)),
        Err(RouteError::NoMatch)
    );
    let exact = RouteTable::parse(&single_route("ip:192.0.2.42")).unwrap();
    assert!(choose(&exact, &ip("192.0.2.42", 443)).is_ok());
    assert_eq!(
        choose(&exact, &ip("192.0.2.43", 443)),
        Err(RouteError::NoMatch)
    );
}

#[test]
fn substring_and_regex_only_match_domain_names() {
    let substring = RouteTable::parse(&single_route("example")).unwrap();
    assert!(choose(&substring, &domain("EXAMPLE.invalid", 443)).is_ok());
    assert_eq!(
        choose(&substring, &ip("192.0.2.1", 443)),
        Err(RouteError::NoMatch)
    );
    let regex = RouteTable::parse(&single_route(r"regexp:^api[0-9]+\.example\.invalid$")).unwrap();
    assert!(choose(&regex, &domain("Api12.example.invalid", 443)).is_ok());
    assert_eq!(
        choose(&regex, &domain("xapi12.example.invalid", 443)),
        Err(RouteError::NoMatch)
    );
}

#[test]
fn redirect_zero_port_retains_original_and_names_are_validated() {
    let table = RouteTable::parse("enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='redirect'\nserver='Gateway.Example.Invalid.'\nport=0").unwrap();
    assert_eq!(
        choose(&table, &ip("192.0.2.1", 853)).unwrap(),
        domain("gateway.example.invalid", 853)
    );
    for host in [
        "https://example.invalid",
        "example.invalid/path",
        "user@example.invalid",
        "host:80",
        "[::1]",
        "bad..invalid",
        "-bad.invalid",
        "bad-.invalid",
        "bad.invalid..",
        "example.invalid ",
        "",
    ] {
        let config = format!(
            "enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='redirect'\nserver='{host}'\nport=443"
        );
        assert_eq!(error(&config), RouteError::InvalidAddress);
    }
}

#[test]
fn explicit_bind_overrides_legacy_and_single_family_cannot_fall_back() {
    let table = RouteTable::parse("enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\nlisten='192.0.2.1'\nlisten_ipv4='192.0.2.2'\nlisten_strategy='ipv6_first'").unwrap();
    let selected = table
        .choose(
            &domain("example.invalid", 443),
            Transport::Tcp,
            1,
            "192.0.2.9".parse().unwrap(),
        )
        .unwrap();
    assert_eq!(selected.bind_v4, Some("192.0.2.2".parse().unwrap()));
    assert_eq!(selected.bind_v6, None);
    assert_eq!(selected.strategy, IpStrategy::V4First);
    assert_eq!(
        choose(&table, &ip("2001:db8::1", 443)),
        Err(RouteError::AddressFamilyMismatch)
    );
    let v6 = RouteTable::parse("enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\nlisten='2001:db8::1'").unwrap();
    assert_eq!(
        choose(&v6, &ip("192.0.2.1", 443)),
        Err(RouteError::AddressFamilyMismatch)
    );
}

#[test]
fn dual_family_retains_strategy_and_supports_both_destinations() {
    let table = RouteTable::parse("enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\nlisten_ipv4='192.0.2.1'\nlisten_ipv6='2001:db8::1'\nlisten_strategy='ipv6_first'").unwrap();
    for endpoint in [ip("192.0.2.2", 443), ip("2001:db8::2", 443)] {
        let selected = table
            .choose(&endpoint, Transport::Tcp, 1, "192.0.2.9".parse().unwrap())
            .unwrap();
        assert_eq!(selected.strategy, IpStrategy::V6First);
        assert!(selected.bind_v4.is_some() && selected.bind_v6.is_some());
    }
}

fn multi(balance: &str) -> RouteTable {
    RouteTable::parse(&format!("enable=true\n[[routes]]\nrules=['*']\nbalance='{balance}'\n[[routes.Outs]]\ntype='redirect'\nserver='192.0.2.1'\nport=1\n[[routes.Outs]]\ntype='redirect'\nserver='192.0.2.2'\nport=2\n[[routes.Outs]]\ntype='redirect'\nserver='192.0.2.3'\nport=3")).unwrap()
}

#[test]
fn round_robin_is_thread_safe() {
    let table = Arc::new(multi("round_robin"));
    assert_eq!(
        choose(&table, &domain("example.invalid", 443))
            .unwrap()
            .port,
        1
    );
    assert_eq!(
        choose(&table, &domain("example.invalid", 443))
            .unwrap()
            .port,
        2
    );
    assert_eq!(
        choose(&table, &domain("example.invalid", 443))
            .unwrap()
            .port,
        3
    );
    let threads = (0..6)
        .map(|_| {
            let table = table.clone();
            std::thread::spawn(move || {
                (0..50)
                    .map(|_| {
                        choose(&table, &domain("example.invalid", 443))
                            .unwrap()
                            .port
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>();
    let mut counts = [0; 3];
    for thread in threads {
        for port in thread.join().unwrap() {
            counts[usize::from(port - 1)] += 1;
        }
    }
    assert_eq!(counts, [100, 100, 100]);
}

#[test]
fn hash_balancing_is_stable_and_uses_requested_identity() {
    let endpoint = domain("example.invalid", 443);
    let ip_hash = multi("ip_hash");
    let source: IpAddr = "192.0.2.42".parse().unwrap();
    let first = ip_hash
        .choose(&endpoint, Transport::Tcp, 1, source)
        .unwrap()
        .target;
    for user in 0..25 {
        assert_eq!(
            ip_hash
                .choose(&endpoint, Transport::Udp, user, source)
                .unwrap()
                .target,
            first
        );
        assert_eq!(
            ip_hash
                .choose(
                    &endpoint,
                    Transport::Tcp,
                    user,
                    "::ffff:192.0.2.42".parse().unwrap()
                )
                .unwrap()
                .target,
            first
        );
    }
    let user_hash = multi("user_id_hash");
    let first = user_hash
        .choose(&endpoint, Transport::Tcp, 93, source)
        .unwrap()
        .target;
    for i in 1..25 {
        assert_eq!(
            user_hash
                .choose(&endpoint, Transport::Udp, 93, IpAddr::from([192, 0, 2, i]))
                .unwrap()
                .target,
            first
        );
    }
    assert_eq!(
        multi("user_id_hash")
            .choose(&endpoint, Transport::Tcp, 93, source)
            .unwrap()
            .target,
        first
    );
}

#[test]
fn random_selection_stays_within_configured_exits() {
    let table = multi("random");
    for _ in 0..100 {
        let target = choose(&table, &domain("example.invalid", 443)).unwrap();
        assert!((1..=3).contains(&target.port));
        assert_eq!(
            target.host,
            Host::Ip(IpAddr::from([192, 0, 2, target.port as u8]))
        );
    }
}

#[test]
fn strict_fields_and_unsupported_features_do_not_silently_fall_back() {
    for config in [
        "Enable=true",
        "enable=false\nunknown=1",
        "enable=true\n[[routes]]\nrules=['*']\n[[routes.outs]]\ntype='direct'",
        "enable=true\n[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\npassword='sensitive'",
    ] {
        assert_eq!(error(config), RouteError::InvalidConfig);
    }
    for rule in [
        "geosite:cn",
        "geoip:cn",
        "node_id:1",
        "DOMAIN:example.invalid",
        "unknown:value",
    ] {
        assert_eq!(error(&single_route(rule)), RouteError::UnsupportedRule);
    }
    for kind in ["socks", "http", "ss", "trojan", "DIRECT"] {
        assert_eq!(
            error(&single_route("*").replace("type='direct'", &format!("type='{kind}'"))),
            RouteError::UnsupportedOutbound
        );
    }
    assert_eq!(
        error(&single_route("*").replace("rules=['*']", "rules=['*']\nhealth_check=true")),
        RouteError::HealthCheckUnsupported
    );
    for flag in ["send_tcp_proxy_protocol", "send_udp_proxy_protocol"] {
        assert_eq!(
            error(&format!("{}\n{flag}=true", single_route("*"))),
            RouteError::ProxyProtocolUnsupported
        );
    }
    assert!(
        RouteTable::parse(
            &single_route("*").replace("rules=['*']", "rules=['*']\nhealth_check=false")
        )
        .is_ok()
    );
}

#[test]
fn malformed_rules_ports_regexes_and_addresses_are_rejected() {
    for rule in [
        "port:0",
        "port:65536",
        "port:5-4",
        "port:1--2",
        "port:1,",
        "port:+443",
        "port:1, 2",
        "port:",
    ] {
        assert_eq!(error(&single_route(rule)), RouteError::InvalidPort);
    }
    for rule in ["", " ", "ip:192.0.2.1/33", "ip:invalid"] {
        assert_eq!(error(&single_route(rule)), RouteError::InvalidRule);
    }
    assert_eq!(error(&single_route("regexp:[")), RouteError::InvalidRegex);
    assert_eq!(
        error(&single_route("regexp:(a{1000000})")),
        RouteError::InvalidRegex
    );
    assert_eq!(
        error(&format!("{}\nlisten_ipv4='2001:db8::1'", single_route("*"))),
        RouteError::InvalidAddress
    );
    assert_eq!(
        error(&format!("{}\nlisten_ipv6='192.0.2.1'", single_route("*"))),
        RouteError::InvalidAddress
    );
    assert_eq!(
        error(&single_route("*").replace("rules=['*']", "rules=['*']\nprotocol='UDP'")),
        RouteError::InvalidProtocol
    );
    assert_eq!(
        error(&single_route("*").replace("rules=['*']", "rules=['*']\nbalance='RoundRobin'")),
        RouteError::InvalidBalance
    );
}

#[test]
fn invalid_configuration_cannot_expose_sensitive_input_in_errors() {
    let secret = "private-secret.example.invalid";
    let problem = error(&format!("enable=true\nwrong='{secret}'"));
    assert_eq!(problem.to_string(), "routing_invalid_config");
    assert!(!format!("{problem:?}").contains(secret));
    let problem = error(&single_route(&format!("regexp:[{secret}")));
    assert_eq!(problem.to_string(), "routing_invalid_regex");
    assert!(!format!("{problem:?}").contains(secret));
}

#[test]
fn input_and_compiled_rule_limits_are_enforced() {
    assert_eq!(
        error(&" ".repeat(256 * 1024 + 1)),
        RouteError::CapacityExceeded
    );
    let many_routes = format!(
        "enable=true\n{}",
        "[[routes]]\nrules=['*']\n[[routes.Outs]]\ntype='direct'\n".repeat(257)
    );
    assert_eq!(error(&many_routes), RouteError::CapacityExceeded);
    let regexes = (0..129)
        .map(|_| "'regexp:^example$'")
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        error(&format!(
            "enable=true\n[[routes]]\nrules=[{regexes}]\n[[routes.Outs]]\ntype='direct'"
        )),
        RouteError::CapacityExceeded
    );
}

#[test]
fn an_existing_table_is_unaffected_by_a_failed_replacement_parse() {
    let table = RouteTable::parse(&single_route("full:example.invalid")).unwrap();
    assert!(RouteTable::parse("enable=true\n[[routes]]\nunknown=true").is_err());
    assert!(choose(&table, &domain("example.invalid", 443)).is_ok());
    assert_eq!(
        choose(&table, &domain("other.invalid", 443)),
        Err(RouteError::NoMatch)
    );
}
