use serde_json::{Value, json};
use sha2::{Digest, Sha224};
use soo::{
    model::{AliveIp, Authentication, InboundProtocol, Traffic, UserSnapshot},
    panel::{PanelClient, PanelError},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

#[derive(Clone, Debug)]
struct Request {
    method: String,
    target: String,
    headers: String,
    body: Vec<u8>,
}

struct Server {
    url: String,
    requests: Arc<Mutex<Vec<Request>>>,
    task: JoinHandle<()>,
}

impl Server {
    async fn raw(response: Vec<u8>, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut request = Vec::new();
                let header_end = loop {
                    let mut buf = [0; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&buf[..n]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8(request[..header_end].to_vec()).unwrap();
                let length = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .map(|(_, n)| n.trim().parse::<usize>().unwrap())
                    .unwrap_or(0);
                while request.len() < header_end + length {
                    let mut buf = [0; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&buf[..n]);
                }
                let mut first_line = headers.lines().next().unwrap().split_whitespace();
                let method = first_line.next().unwrap().to_owned();
                let target = first_line.next().unwrap().to_owned();
                captured.lock().unwrap().push(Request {
                    method,
                    target,
                    headers,
                    body: request[header_end..].to_vec(),
                });
                tokio::time::sleep(delay).await;
                let _ = stream.write_all(&response).await;
                let _ = stream.shutdown().await;
            }
        });
        Self {
            url,
            requests,
            task,
        }
    }

    async fn json(value: Value) -> Self {
        let body = value.to_string();
        Self::raw(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).into_bytes(), Duration::ZERO).await
    }

    fn client(&self) -> PanelClient {
        PanelClient::new(
            &self.url,
            "synthetic&test=key".into(),
            42,
            Duration::from_secs(2),
            true,
        )
        .unwrap()
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn user() -> Value {
    let uuid = "00000000-0000-4000-8000-000000000001";
    json!({"id": 7, "is_multi_user": 0, "uuid": uuid, "sha224uuid": hex::encode(Sha224::digest(uuid.as_bytes())),
        "node_speedlimit": 12.5, "node_connector": 2,
        "forbidden_ip": "127.0.0.0/8,::1/128,192.0.2.1", "forbidden_port": "25,443",
        "disconnect_ip": "192.0.2.10,2001:db8::10"})
}

fn node(server: &str) -> Value {
    json!({"ret":1,"data":{"sort":14,"type":"ss-panel-v3-mod_Uim","node_speedlimit":100.0,"server":server}})
}

fn ssr_carrier() -> Value {
    json!({"is_multi_user":2,"method":"chacha20-ietf","protocol":"auth_aes128_sha1",
        "obfs":"tls1.2_ticket_auth","protocol_param":"","obfs_param":"",
        "passwd":"synthetic-carrier","port":2035})
}

fn traffic() -> Vec<Traffic> {
    vec![Traffic {
        user_id: 7,
        u: 100,
        d: 200,
    }]
}

#[tokio::test]
async fn malformed_fields_are_response_errors_not_protocol_changes() {
    for value in [
        json!({"ret":1,"data":{"type":"ss-panel-v3-mod_Uim","server":"localhost"}}),
        json!({"ret":1,"data":{"sort":14,"server":"localhost;port=443"}}),
        json!({"ret":1,"data":{"sort":"14","type":"ss-panel-v3-mod_Uim","server":"localhost"}}),
    ] {
        let server = Server::json(value).await;
        assert!(matches!(
            server.client().node().await,
            Err(PanelError::Response)
        ));
    }
    for invalid in [json!(null), json!("0")] {
        let mut ordinary = user();
        ordinary["is_multi_user"] = invalid;
        let server = Server::json(json!({"ret":1,"data":[ordinary]})).await;
        assert!(matches!(
            server
                .client()
                .users_for(soo::model::InboundProtocol::Ssr)
                .await,
            Err(PanelError::Response)
        ));
    }
    let mut ordinary = user();
    ordinary["forbidden_port"] = json!("invalid");
    let server = Server::json(json!({"ret":1,"data":[ordinary]})).await;
    assert!(matches!(
        server.client().users().await,
        Err(PanelError::Response)
    ));
}

#[test]
fn configuration_enforces_https_and_explicit_literal_loopback_http() {
    for (url, allow, valid) in [
        ("https://panel.example.invalid", false, true),
        ("http://127.0.0.1:1234", false, false),
        ("http://127.0.0.1:1234", true, true),
        ("http://[::1]:1234", true, true),
        ("http://localhost:1234", true, false),
        ("http://192.0.2.1", true, false),
        ("ftp://127.0.0.1", true, false),
        ("https://name:password@panel.example.invalid", false, false),
        ("https://panel.example.invalid?key=hidden", false, false),
        ("https://panel.example.invalid/path", false, false),
        ("https://panel.example.invalid/#fragment", false, false),
    ] {
        assert_eq!(
            PanelClient::new(
                url,
                "synthetic-key".into(),
                42,
                Duration::from_secs(1),
                allow
            )
            .is_ok(),
            valid
        );
    }
    assert!(
        PanelClient::new(
            "https://panel.example.invalid",
            String::new(),
            42,
            Duration::from_secs(1),
            false
        )
        .is_err()
    );
    assert!(
        PanelClient::new(
            "https://panel.example.invalid",
            "key".into(),
            0,
            Duration::from_secs(1),
            false
        )
        .is_err()
    );
}

#[tokio::test]
async fn exact_node_and_user_contract_and_brand_headers() {
    let server = Server::json(node(
        "node.example.invalid;port=443#8443|host=tls.example.invalid",
    ))
    .await;
    let result = server.client().node().await.unwrap();
    assert_eq!(result.id, 42);
    assert_eq!(result.speed_mbps, 100.0);
    assert_eq!(
        result.server,
        "node.example.invalid;port=443#8443|host=tls.example.invalid"
    );
    let request = &server.requests()[0];
    assert_eq!(request.method, "GET");
    let url = reqwest::Url::parse(&format!("{}{}", server.url, request.target)).unwrap();
    assert_eq!(url.path(), "/mod_mu/nodes/42/info");
    assert_eq!(
        url.query_pairs().collect::<Vec<_>>(),
        [
            ("key".into(), "synthetic&test=key".into()),
            ("node_id".into(), "42".into())
        ]
    );
    assert!(
        request
            .headers
            .to_ascii_lowercase()
            .contains(concat!("user-agent: soo/", env!("CARGO_PKG_VERSION")))
    );
    let server = Server::json(json!({"ret":1,"data":[user(),{"is_multi_user":2}]})).await;
    let UserSnapshot::Active(users) = server.client().users().await.unwrap() else {
        panic!("expected active");
    };
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].id, 7);
    assert_eq!(users[0].speed_mbps, 12.5);
    assert_eq!(users[0].max_ips, 2);
    assert_eq!(users[0].forbidden_ips.len(), 3);
    assert_eq!(users[0].forbidden_ports, [25, 443]);
    assert_eq!(users[0].disconnect_ips.len(), 2);
    assert_eq!(users[0].credential, user()["sha224uuid"].as_str().unwrap());
    assert!(server.requests()[0].target.starts_with("/mod_mu/users?"));
}

#[tokio::test]
async fn vmess_listener_uses_internal_port_and_preserves_explicit_listener_compatibility() {
    for (value, expected) in [
        ("node.example.invalid;20111;0", Some(20111)),
        ("node.example.invalid;20111;0;tcp;;", Some(20111)),
        ("node.example.invalid;0;0;tcp", None),
        ("node.example.invalid;;0;tcp", None),
        (
            "node.example.invalid;20111;0;tcp;;outside_port=443",
            Some(20111),
        ),
        (
            "node.example.invalid;443;0;tcp;;inside_port=20112|outside_port=8443",
            Some(20112),
        ),
        (
            "node.example.invalid;443;0;tcp;;outside_port=8443|inside_port=20112",
            Some(20112),
        ),
        (
            "node.example.invalid;0;0;tcp;;inside_port=20113|server=relay.example.invalid",
            Some(20113),
        ),
    ] {
        let mut payload = node(value);
        payload["data"]["sort"] = json!(11);
        let server = Server::json(payload).await;
        let result = server.client().node().await.unwrap();
        assert_eq!(result.protocol, InboundProtocol::Vmess);
        assert_eq!(result.listen_port, expected, "{value}");
    }
    for value in [
        "node.example.invalid;65536;0;tcp",
        "node.example.invalid;443;0;tcp;;inside_port=0",
        "node.example.invalid;443;0;tcp;;inside_port=65536",
        "node.example.invalid;443;0;tcp;;inside_port=",
        "node.example.invalid;443;0;tcp;;inside_port= 2035",
        "node.example.invalid;443;0;tcp;;inside_port=20111|inside_port=20112",
        "node.example.invalid;443;0;tcp;;outside_port=0",
        "node.example.invalid;443;0;tcp;;Inside_port=20111",
        "node.example.invalid;443;0;ws;;inside_port=20111",
        "node.example.invalid;443;0;tcp;tls;inside_port=20111",
    ] {
        let mut payload = node(value);
        payload["data"]["sort"] = json!(11);
        let server = Server::json(payload).await;
        assert!(server.client().node().await.is_err(), "{value}");
    }
}

#[tokio::test]
async fn ssr_listener_override_is_separate_from_carrier_and_external_ports() {
    for (value, expected) in [
        ("node.example.invalid", None),
        ("node.example.invalid;port=12345#23456", None),
        (
            "node.example.invalid;port=12345#23456|soga_port=34567",
            Some(34567),
        ),
        (
            "node.example.invalid;soga_port=34567|port=12345#23456",
            Some(34567),
        ),
    ] {
        for sort in [0, 10] {
            let mut payload = node(value);
            payload["data"]["sort"] = json!(sort);
            payload["data"]["mu_only"] = json!(1);
            let server = Server::json(payload).await;
            let result = server.client().node().await.unwrap();
            assert_eq!(result.protocol, InboundProtocol::Ssr);
            assert_eq!(result.listen_port, expected, "{value}");
        }
    }
    for value in [
        "node.example.invalid;",
        "node.example.invalid;port=12345",
        "node.example.invalid;port=12345#23456#34567",
        "node.example.invalid;port=0#23456",
        "node.example.invalid;port=12345#65536",
        "node.example.invalid;port=12345#23456|soga_port=0",
        "node.example.invalid;port=12345#23456|soga_port=65536",
        "node.example.invalid;port=12345#23456|soga_port= 2035",
        "node.example.invalid;port=12345#23456|Soga_port=2035",
        "node.example.invalid;port=12345#23456|soga_port=2035|soga_port=2036",
        "node.example.invalid;port=12345#23456|port=12345#23456",
        "node.example.invalid;soga_port=2035",
        "node.example.invalid;port=12345#23456;",
        "node.example.invalid;port=12345#23456|host=other.example.invalid",
    ] {
        let mut payload = node(value);
        payload["data"]["sort"] = json!(0);
        payload["data"]["mu_only"] = json!(1);
        let server = Server::json(payload).await;
        assert!(server.client().node().await.is_err(), "{value}");
    }
}

#[tokio::test]
async fn malformed_listener_ports_are_response_errors_not_protocol_changes() {
    for (sort, value) in [
        (0, "node.example.invalid;port=12345#23456#34567"),
        (0, "node.example.invalid;port=12345#23456|soga_port= 2035"),
        (0, "node.example.invalid;port=12345#23456|soga_port=0"),
        (0, "node.example.invalid;port=12345#23456|soga_port=65536"),
        (11, "node.example.invalid;abc;0;tcp"),
        (11, "node.example.invalid;443;0;tcp;;inside_port= 2035"),
        (11, "node.example.invalid;443;0;tcp;;outside_port=abc"),
        (14, "node.example.invalid;port=abc"),
        (14, "node.example.invalid;port=443# 8443"),
        (14, "node.example.invalid;port=65536"),
    ] {
        let mut payload = node(value);
        payload["data"]["sort"] = json!(sort);
        payload["data"]["mu_only"] = json!(1);
        let server = Server::json(payload).await;
        assert_eq!(
            server.client().node().await.err(),
            Some(PanelError::Response),
            "{value}"
        );
    }
    for (sort, value) in [
        (0, "node.example.invalid;port=12345#23456|unknown=2035"),
        (11, "node.example.invalid;443;0;ws"),
        (11, "node.example.invalid;443;0;tcp;;unknown=2035"),
        (14, "node.example.invalid;port=443|unknown=2035"),
    ] {
        let mut payload = node(value);
        payload["data"]["sort"] = json!(sort);
        payload["data"]["mu_only"] = json!(1);
        let server = Server::json(payload).await;
        assert_eq!(
            server.client().node().await.err(),
            Some(PanelError::Unsupported),
            "{value}"
        );
    }
}

#[tokio::test]
async fn ssr_snapshot_takes_port_only_from_the_unique_carrier() {
    let mut ordinary = user();
    ordinary["passwd"] = json!("synthetic-user");
    ordinary["port"] = json!(54321);
    let server = Server::json(json!({"ret":1,"data":[ordinary,ssr_carrier()]})).await;
    let snapshot = server
        .client()
        .users_for(InboundProtocol::Ssr)
        .await
        .unwrap();
    assert_eq!(snapshot.listen_port, Some(2035));
    let UserSnapshot::Active(users) = snapshot.users else {
        panic!("active");
    };
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].id, 7);
    assert!(
        matches!(snapshot.authentication, Authentication::Ssr { users, .. } if users.len() == 1)
    );

    let mut carrier = ssr_carrier();
    carrier.as_object_mut().unwrap().remove("port");
    let server = Server::json(json!({"ret":1,"data":[ordinary,carrier]})).await;
    assert_eq!(
        server
            .client()
            .users_for(InboundProtocol::Ssr)
            .await
            .unwrap()
            .listen_port,
        None
    );
    for port in [
        json!(0),
        json!(65536),
        json!(-1),
        json!(2035.5),
        json!("2035"),
        json!(null),
    ] {
        let mut carrier = ssr_carrier();
        carrier["port"] = port;
        let server = Server::json(json!({"ret":1,"data":[ordinary,carrier]})).await;
        assert!(matches!(
            server.client().users_for(InboundProtocol::Ssr).await,
            Err(PanelError::Response)
        ));
    }
    let server = Server::json(json!({"ret":1,"data":[ordinary,ssr_carrier(),ssr_carrier()]})).await;
    assert!(matches!(
        server.client().users_for(InboundProtocol::Ssr).await,
        Err(PanelError::Unsupported)
    ));
    for data in [json!(null), json!([])] {
        let server = Server::json(json!({"ret":1,"data":data})).await;
        let snapshot = server
            .client()
            .users_for(InboundProtocol::Ssr)
            .await
            .unwrap();
        assert_eq!(snapshot.listen_port, None);
        assert!(matches!(snapshot.authentication, Authentication::Disabled));
    }
}

#[tokio::test]
async fn trojan_listener_uses_only_an_unambiguous_port() {
    for (value, expected) in [
        ("node.example.invalid", None),
        ("node.example.invalid;port=443", Some(443)),
        (
            "node.example.invalid;port=443|host=tls.example.invalid",
            Some(443),
        ),
        ("node.example.invalid;port=443#8443", None),
    ] {
        let server = Server::json(node(value)).await;
        let result = server.client().node().await.unwrap();
        assert_eq!(result.listen_port, expected, "{value}");
    }
}

#[tokio::test]
async fn disabled_empty_missing_and_rejected_are_distinct() {
    let server = Server::json(json!({"ret":1,"data":null})).await;
    assert!(matches!(
        server.client().users().await,
        Ok(UserSnapshot::Disabled)
    ));
    let server = Server::json(json!({"ret":1,"data":[]})).await;
    assert!(
        matches!(server.client().users().await, Ok(UserSnapshot::Active(users)) if users.is_empty())
    );
    for payload in [
        json!({"ret":1}),
        json!({"data":[]}),
        json!({"ret":"1","data":[]}),
        json!({"ret":1,"data":{}}),
    ] {
        let server = Server::json(payload).await;
        assert!(matches!(
            server.client().users().await,
            Err(PanelError::Response)
        ));
    }
    let server = Server::json(json!({"ret":0,"data":"synthetic-private-body"})).await;
    assert!(matches!(
        server.client().users().await,
        Err(PanelError::Rejected)
    ));
}

#[tokio::test]
async fn connector_accepts_only_integer_number_or_explicit_decimal_string() {
    for value in [json!(0), json!(2), json!("0"), json!("12"), json!("0012")] {
        let mut row = user();
        row["node_connector"] = value;
        let server = Server::json(json!({"ret":1,"data":[row]})).await;
        assert!(server.client().users().await.is_ok());
    }
    for value in [
        Value::Null,
        json!(-1),
        json!(1.5),
        json!("1.0"),
        json!("1e2"),
        json!(" 1"),
        json!("+1"),
        json!(""),
        json!(u32::MAX as u64 + 1),
        json!(true),
    ] {
        let mut row = user();
        row["node_connector"] = value;
        let server = Server::json(json!({"ret":1,"data":[row]})).await;
        assert!(matches!(
            server.client().users().await,
            Err(PanelError::Response)
        ));
    }
}

#[tokio::test]
async fn nullable_restrictions_and_strict_fields() {
    let mut row = user();
    for field in ["forbidden_ip", "forbidden_port", "disconnect_ip"] {
        row[field] = Value::Null;
    }
    let server = Server::json(json!({"ret":1,"data":[row]})).await;
    let UserSnapshot::Active(users) = server.client().users().await.unwrap() else {
        panic!("active");
    };
    assert!(
        users[0].forbidden_ips.is_empty()
            && users[0].forbidden_ports.is_empty()
            && users[0].disconnect_ips.is_empty()
    );
    for (field, value) in [
        ("forbidden_port", json!("100-200")),
        ("forbidden_port", json!("100:200")),
        ("forbidden_port", json!("25,")),
        ("forbidden_ip", json!("example.invalid")),
        ("disconnect_ip", json!("192.0.2.0/24")),
        ("node_speedlimit", json!(-1)),
        ("node_speedlimit", json!("10")),
        ("id", json!("7")),
    ] {
        let mut row = user();
        row[field] = value;
        let server = Server::json(json!({"ret":1,"data":[row]})).await;
        assert!(server.client().users().await.is_err());
    }
    let mut row = user();
    row.as_object_mut().unwrap().remove("disconnect_ip");
    row["disconnectIp"] = json!("");
    let server = Server::json(json!({"ret":1,"data":[row]})).await;
    assert!(matches!(
        server.client().users().await,
        Err(PanelError::Response)
    ));
}

#[tokio::test]
async fn invalid_credentials_and_duplicate_accounts_fail_the_whole_snapshot() {
    for (field, value) in [
        ("uuid", json!("")),
        ("sha224uuid", json!("bad")),
        (
            "sha224uuid",
            json!(user()["sha224uuid"].as_str().unwrap().to_ascii_uppercase()),
        ),
    ] {
        let mut row = user();
        row[field] = value;
        let server = Server::json(json!({"ret":1,"data":[row]})).await;
        assert!(matches!(
            server.client().users().await,
            Err(PanelError::Credential)
        ));
    }
    let server = Server::json(json!({"ret":1,"data":[user(),user()]})).await;
    assert!(matches!(
        server.client().users().await,
        Err(PanelError::Response)
    ));
    let mut second = user();
    second["id"] = json!(8);
    let server = Server::json(json!({"ret":1,"data":[user(),second]})).await;
    assert!(matches!(
        server.client().users().await,
        Err(PanelError::Response)
    ));
}

#[tokio::test]
async fn unsupported_protocol_and_transport_options_fail_closed() {
    for server_value in [
        "node.example.invalid;port=443|grpc=true",
        "node.example.invalid;enable_xtls=true",
        "node.example.invalid;flow=xtls-rprx-vision",
        "node.example.invalid;serviceName=test",
        "node.example.invalid;port=443|Port=8443",
        "node.example.invalid;port=443|port=8443",
    ] {
        let server = Server::json(node(server_value)).await;
        assert!(server.client().node().await.is_err());
    }
    let mut payload = node("node.example.invalid");
    payload["data"]["sort"] = json!(15);
    let server = Server::json(payload).await;
    assert!(matches!(
        server.client().node().await,
        Err(PanelError::Unsupported)
    ));
}

#[tokio::test]
async fn reports_use_exact_json_fields_and_success_acknowledgement() {
    let server = Server::json(json!({"ret":1,"data":"ok"})).await;
    let client = server.client();
    client.report_traffic(&traffic()).await.unwrap();
    client
        .report_alive(&[AliveIp {
            user_id: 7,
            ip: "192.0.2.3".parse().unwrap(),
        }])
        .await
        .unwrap();
    client.report_status("0.1 0.2 0.3", 123).await.unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.method, "POST");
    }
    assert!(requests[0].target.starts_with("/mod_mu/users/traffic?"));
    assert_eq!(
        serde_json::from_slice::<Value>(&requests[0].body).unwrap(),
        json!({"data":[{"user_id":7,"u":100,"d":200}]})
    );
    assert!(requests[1].target.starts_with("/mod_mu/users/aliveip?"));
    assert_eq!(
        serde_json::from_slice::<Value>(&requests[1].body).unwrap(),
        json!({"data":[{"user_id":7,"ip":"192.0.2.3"}]})
    );
    assert!(requests[2].target.starts_with("/mod_mu/nodes/42/info?"));
    assert_eq!(
        serde_json::from_slice::<Value>(&requests[2].body).unwrap(),
        json!({"load":"0.1 0.2 0.3","uptime":123})
    );
    let server = Server::json(json!({"ret":1,"data":null})).await;
    assert_eq!(
        server.client().report_traffic(&traffic()).await,
        Err(PanelError::Response)
    );
}

#[tokio::test]
async fn errors_never_retry_redirect_or_reveal_content() {
    let target = Server::json(json!({"ret":1,"data":"ok"})).await;
    let redirect = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {}/private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        target.url
    );
    let server = Server::raw(redirect.into_bytes(), Duration::ZERO).await;
    assert_eq!(
        server.client().report_traffic(&traffic()).await,
        Err(PanelError::Http)
    );
    assert_eq!(server.requests().len(), 1);
    assert!(target.requests().is_empty());
    let server = Server::raw(
        b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        Duration::ZERO,
    )
    .await;
    assert_eq!(
        server.client().report_traffic(&traffic()).await,
        Err(PanelError::Http)
    );
    assert_eq!(server.requests().len(), 1);
    let server = Server::raw(Vec::new(), Duration::ZERO).await;
    let error = server
        .client()
        .report_traffic(&traffic())
        .await
        .unwrap_err();
    assert_eq!(error, PanelError::Transport);
    assert_eq!(server.requests().len(), 1);
    assert_eq!(error.to_string(), "panel_transport");
    assert!(!format!("{error:?}").contains("key"));
    let server = Server::json(json!({"ret":0,"data":"synthetic-secret-body"})).await;
    assert_eq!(
        server
            .client()
            .report_traffic(&traffic())
            .await
            .unwrap_err()
            .to_string(),
        "panel_rejected"
    );
}

#[tokio::test]
async fn body_limits_apply_with_and_without_content_length() {
    let server = Server::raw(
        b"HTTP/1.1 200 OK\r\nContent-Length: 4194305\r\nConnection: close\r\n\r\n".to_vec(),
        Duration::ZERO,
    )
    .await;
    assert!(matches!(
        server.client().users().await,
        Err(PanelError::ResponseLimit)
    ));
    let body = "x".repeat(4 * 1024 * 1024 + 1);
    let response = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        body.len(),
        body
    );
    let server = Server::raw(response.into_bytes(), Duration::ZERO).await;
    assert!(matches!(
        server.client().users().await,
        Err(PanelError::ResponseLimit)
    ));
}

#[tokio::test]
async fn timeout_leaves_only_one_attempt() {
    let server = Server::raw(Vec::new(), Duration::from_secs(2)).await;
    let client = PanelClient::new(
        &server.url,
        "synthetic-key".into(),
        42,
        Duration::from_millis(40),
        true,
    )
    .unwrap();
    assert_eq!(
        client.report_traffic(&traffic()).await,
        Err(PanelError::Timeout)
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn keep_alive_connections_are_not_reused_for_reports() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 21\r\n\r\n{\"ret\":1,\"data\":\"ok\"}";
    let task = tokio::spawn(async move {
        let (mut first, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 4096];
        assert!(first.read(&mut buffer).await.unwrap() > 0);
        first.write_all(reply).await.unwrap();
        // If pooling is enabled the second request reuses first and accept times out.
        let (mut second, _) = tokio::time::timeout(Duration::from_secs(1), listener.accept())
            .await
            .expect("second request must use a fresh connection")
            .unwrap();
        assert!(second.read(&mut buffer).await.unwrap() > 0);
        second.write_all(reply).await.unwrap();
    });
    let client = PanelClient::new(
        &url,
        "synthetic-key".into(),
        42,
        Duration::from_secs(2),
        true,
    )
    .unwrap();
    client.report_traffic(&traffic()).await.unwrap();
    client.report_traffic(&traffic()).await.unwrap();
    task.await.unwrap();
}

#[tokio::test]
async fn invalid_report_never_reaches_server() {
    let server = Server::json(json!({"ret":1,"data":"ok"})).await;
    for rows in [
        vec![Traffic {
            user_id: 0,
            u: 0,
            d: 0,
        }],
        vec![Traffic {
            user_id: 7,
            u: u64::MAX,
            d: 0,
        }],
        vec![traffic()[0].clone(), traffic()[0].clone()],
    ] {
        assert_eq!(
            server.client().report_traffic(&rows).await,
            Err(PanelError::Input)
        );
    }
    assert!(server.requests().is_empty());
}
