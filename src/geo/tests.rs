use super::*;

#[derive(Message)]
struct List {
    #[prost(message, repeated, tag = "1")]
    entries: Vec<Entry>,
}

#[derive(Message)]
struct Entry {
    #[prost(string, tag = "1")]
    code: String,
    #[prost(bytes = "vec", repeated, tag = "2")]
    rows: Vec<Vec<u8>>,
    #[prost(bool, tag = "3")]
    reverse: bool,
}

fn list(code: &str, rows: Vec<Vec<u8>>, reverse: bool) -> Vec<u8> {
    List {
        entries: vec![Entry {
            code: code.into(),
            rows,
            reverse,
        }],
    }
    .encode_to_vec()
}

fn domain(kind: u64, value: &str) -> Vec<u8> {
    Domain {
        kind,
        value: value.into(),
    }
    .encode_to_vec()
}

fn cidr(ip: &[u8], prefix: u64) -> Vec<u8> {
    Cidr {
        ip: ip.into(),
        prefix,
    }
    .encode_to_vec()
}

#[test]
fn whole_site_caches_categories_and_respects_domain_boundaries() {
    let mut with_attribute = domain(2, "Example.COM");
    // The attribute key "a" does not exclude a record from the whole category.
    with_attribute.extend_from_slice(&[0x1a, 3, 0x0a, 1, b'a']);
    let bytes = list(
        "Site",
        vec![
            domain(0, "foo.bar"),
            domain(1, r"^test[0-9]+\.example$"),
            with_attribute,
            domain(3, "only.invalid"),
        ],
        false,
    );
    let data = GeoData::from_bytes(Some(&bytes), None).unwrap();
    let site = data.geosite("SITE").unwrap();
    assert!(Arc::ptr_eq(&site, &data.geosite("site").unwrap()));
    for name in [
        "A.FOO.BAR.org",
        "TEST45.EXAMPLE",
        "example.com",
        "x.example.com.",
        "only.invalid",
    ] {
        assert!(site.matches(name), "{name}");
    }
    for name in [
        "a.fooxbar.org",
        "test.example",
        "badexample.com",
        "x.only.invalid",
        "..example.com",
    ] {
        assert!(!site.matches(name), "{name}");
    }
    assert!(matches!(data.geoip("Site"), Err(GeoError::Missing)));
    assert!(matches!(data.geosite("other"), Err(GeoError::Missing)));
}

#[test]
fn ip_ranges_include_nested_prefixes_mapped_addresses_and_reverse_matches() {
    let rows = vec![
        cidr(&[192, 0, 2, 1], 24),
        cidr(&[192, 0, 2, 8], 32),
        cidr(&[198, 51, 100, 9], 32),
        cidr(
            &"2001:db8::".parse::<std::net::Ipv6Addr>().unwrap().octets(),
            32,
        ),
        cidr(&[0; 16], 128),
    ];
    for reverse in [false, true] {
        let data = GeoData::from_bytes(None, Some(&list("XY", rows.clone(), reverse))).unwrap();
        let ip = data.geoip("xy").unwrap();
        assert!(Arc::ptr_eq(&ip, &data.geoip("XY").unwrap()));
        for text in [
            "192.0.2.255",
            "::ffff:192.0.2.9",
            "198.51.100.9",
            "2001:db8:ff::1",
            "::",
        ] {
            assert_eq!(ip.matches(text.parse().unwrap()), !reverse, "{text}");
        }
        for text in ["192.0.3.0", "198.51.100.10", "2001:db7::1", "::1"] {
            assert_eq!(ip.matches(text.parse().unwrap()), reverse, "{text}");
        }
    }
    let all = list("v4", vec![cidr(&[0; 4], 0)], false);
    let data = GeoData::from_bytes(None, Some(&all)).unwrap();
    assert!(
        data.geoip("v4")
            .unwrap()
            .matches("203.0.113.5".parse().unwrap())
    );
}

#[test]
fn malformed_data_and_ambiguous_categories_are_rejected() {
    let absent = GeoData::from_bytes(None, None).unwrap();
    assert!(matches!(absent.geoip("unknown"), Err(GeoError::Missing)));
    let mut repeated = list("US", vec![domain(3, "example.org")], false);
    repeated.extend(list("us", vec![domain(2, "example.com")], false));
    for bytes in [
        vec![],
        vec![0x0a, 2, 0],
        vec![0x0a, 0x80],
        vec![0x12, 0],
        list("", vec![domain(3, "example.org")], false),
        list("X", vec![domain(0, "")], false),
        list("X", vec![domain(4, "unknown")], false),
        list("X", vec![domain(1_u64 << 32, "overflow")], false),
        list("X", vec![domain(3, "wrong-type.example")], true),
        repeated,
    ] {
        assert!(matches!(
            GeoData::from_bytes(Some(&bytes), None),
            Err(GeoError::Invalid)
        ));
    }
    for row in [
        cidr(&[0; 5], 1),
        cidr(&[0; 4], 33),
        cidr(&[0; 16], 129),
        cidr(&[0; 4], 1_u64 << 32),
    ] {
        let bytes = list("X", vec![row], false);
        assert!(matches!(
            GeoData::from_bytes(None, Some(&bytes)),
            Err(GeoError::Invalid)
        ));
    }
    let empty_reverse = list("X", vec![], true);
    assert!(matches!(
        GeoData::from_bytes(None, Some(&empty_reverse)),
        Err(GeoError::Invalid)
    ));
}

#[test]
fn file_record_and_pattern_limits_precede_matcher_construction() {
    let too_large = vec![0; MAX_DATA_BYTES + 1];
    assert!(matches!(
        GeoData::from_bytes(Some(&too_large), None),
        Err(GeoError::Capacity)
    ));
    let records = list("X", vec![vec![0; MAX_RECORD + 1]], false);
    assert!(matches!(
        GeoData::from_bytes(None, Some(&records)),
        Err(GeoError::Capacity)
    ));
    let mut patterns = list("X", vec![domain(0, "literal"); MAX_PATTERNS], false);
    patterns.extend(list("Y", vec![domain(1, "regex")], false));
    assert!(matches!(
        GeoData::from_bytes(Some(&patterns), None),
        Err(GeoError::Capacity)
    ));
}

#[test]
fn selected_regex_errors_are_stable_and_redacted() {
    let mut bytes = list("Good", vec![domain(2, "ok.invalid")], false);
    bytes.extend(list("Private", vec![domain(1, "hidden[")], false));
    let data = GeoData::from_bytes(Some(&bytes), None).unwrap();
    assert!(data.geosite("good").unwrap().matches("ok.invalid"));
    for _ in 0..2 {
        assert_eq!(
            data.geosite("private").err().unwrap().to_string(),
            "geo_invalid_regex"
        );
    }
}
