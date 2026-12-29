#![cfg(target_os = "linux")]

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

const COMMAND: &str = env!("CARGO_BIN_EXE_ruserbox-monitor");
const PASSWORD: &str = "monitor-test-password";
const PROTOCOL: Option<&str> = Some("3");

struct Monitor {
    process: Child,
    address: String,
}

impl Monitor {
    fn start(dir: &Path) -> Self {
        let mut command = Command::new(COMMAND);
        command
            .arg("serve")
            .arg("--data-dir")
            .arg(dir)
            .args(["--listen", "127.0.0.1:0"]);
        Self::launch(command)
    }

    fn launch(mut command: Command) -> Self {
        let process = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut monitor = Self {
            process,
            address: String::new(),
        };
        let stderr = monitor.process.stderr.take().unwrap();
        let mut diagnostic = BufReader::new(stderr);
        let mut first = String::new();
        diagnostic.read_line(&mut first).unwrap();
        monitor.address = first
            .trim()
            .strip_prefix("Monitor listening on ")
            .unwrap_or_else(|| panic!("startup failed: {first}"))
            .to_owned();
        monitor
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        version: Option<&str>,
        token: Option<&str>,
        body: Value,
    ) -> (u16, Value, String) {
        let mut conn = TcpStream::connect(&self.address).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        write!(
            conn,
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ).unwrap();
        if let Some(version) = version {
            write!(conn, "X-RUSerBox-Protocol: {version}\r\n").unwrap();
        }
        if let Some(token) = token {
            write!(conn, "Authorization: Bearer {token}\r\n").unwrap();
        }
        write!(conn, "\r\n{body}").unwrap();
        let mut response = String::new();
        conn.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        let body = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(body).unwrap()
        };
        (status, body, headers.to_ascii_lowercase())
    }

    fn login(&self, password: &str, device: Option<&str>) -> (u16, Value, String) {
        self.call("POST", "/api/v1/login", PROTOCOL, None, json!({
            "password": password, "name": "test device", "username": "ignored", "device": device,
        }))
    }

    fn read(&self, path: &str, token: &str) -> (u16, Value, String) {
        self.call("GET", path, PROTOCOL, Some(token), Value::Null)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn provision(dir: &Path) -> std::process::Output {
    Command::new(COMMAND)
        .arg("password")
        .arg("--data-dir")
        .arg(dir)
        .args(["--password-env", "RUSERBOX_TEST_MONITOR_PASSWORD"])
        .env("RUSERBOX_TEST_MONITOR_PASSWORD", PASSWORD)
        .output()
        .unwrap()
}

#[test]
fn toml_configuration_provisions_and_starts_the_same_service() {
    let staging = tempfile::tempdir().unwrap();
    let config_dir = staging.path().join("etc");
    fs::create_dir(&config_dir).unwrap();
    let file = config_dir.join("monitor.toml");
    fs::write(
        &file,
        "data_dir = 'state'\nlisten = '127.0.0.1:0'\nmetrics_days = 7\n",
    )
    .unwrap();
    let result = Command::new(COMMAND)
        .current_dir(staging.path())
        .args(["password", "--config"])
        .arg(&file)
        .args(["--password-env", "RUSERBOX_TEST_MONITOR_PASSWORD"])
        .env("RUSERBOX_TEST_MONITOR_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(config_dir.join("state/control.redb").is_file());

    let mut command = Command::new(COMMAND);
    command
        .current_dir(staging.path())
        .args(["serve", "--config"])
        .arg(&file);
    let service = Monitor::launch(command);
    let (status, session, _) = service.login(PASSWORD, None);
    assert_eq!(status, 200);
    let (status, capabilities, _) =
        service.read("/api/v1/capabilities", session["token"].as_str().unwrap());
    assert_eq!(status, 200);
    assert_eq!(capabilities["retention_days"], 7);
}

#[test]
fn linux_service_checks_protocol_scopes_live_metrics_and_durable_revocation() {
    let staging = tempfile::tempdir().unwrap();
    let dir = staging.path().join("monitor");
    let initialized = provision(&dir);
    assert!(
        initialized.status.success(),
        "{}",
        String::from_utf8_lossy(&initialized.stderr)
    );
    let service = Monitor::start(&dir);
    let (code, health, _) = service.call("GET", "/api/v1/health", Some("0"), None, Value::Null);
    assert_eq!((code, health["protocol"].as_u64()), (200, Some(3)));
    let (code, data, _) = service.call("POST", "/api/v1/login", Some("0"), None, Value::Null);
    assert_eq!(
        (code, data["error"].as_str()),
        (426, Some("client_too_old"))
    );
    assert_eq!(
        service
            .call("GET", "/api/v1/metrics", PROTOCOL, None, Value::Null)
            .0,
        401
    );

    let (code, login, _) = service.login(PASSWORD, None);
    assert_eq!(code, 200);
    let owner = login["token"].as_str().unwrap();
    let device = login["device"].as_str().unwrap();
    let (code, unnamed, _) = service.call(
        "GET",
        "/api/v1/capabilities",
        None,
        Some(owner),
        Value::Null,
    );
    assert_eq!(code, 426);
    assert_eq!(unnamed["min_client_protocol"], 3);
    let (code, known, _) = service.login(PASSWORD, Some(device));
    assert_eq!(code, 200);
    assert!(known.get("device").is_none());

    let watch_body = json!({"client_id":"watch-test"});
    let (code, watch, _) = service.call(
        "POST",
        "/api/v1/watch-token",
        PROTOCOL,
        Some(owner),
        watch_body.clone(),
    );
    assert_eq!(code, 200);
    let watch = watch["token"].as_str().unwrap();
    let (code, report, _) = service.read("/api/v1/capabilities", watch);
    assert_eq!(code, 200);
    assert_eq!(report["access"]["ok"], false);
    assert_eq!(
        service
            .call(
                "PUT",
                "/api/v1/me/password",
                PROTOCOL,
                Some(watch),
                Value::Null
            )
            .0,
        401
    );

    let metrics = (0..40)
        .find_map(|_| {
            let (code, report, _) = service.read("/api/v1/metrics", watch);
            if code == 200 {
                return Some(report);
            }
            assert_eq!(code, 503);
            thread::sleep(Duration::from_millis(250));
            None
        })
        .expect("live Linux sample");
    assert!(metrics["memory"]["total"].as_u64().unwrap() > 0);
    assert_eq!(
        metrics["network"]["rx_bytes_exact"].as_str().unwrap(),
        metrics["network"]["rx_bytes"].as_u64().unwrap().to_string(),
    );
    let sampled_at =
        chrono::DateTime::parse_from_rfc3339(metrics["timestamp"].as_str().unwrap()).unwrap();
    let from = sampled_at.timestamp();
    let to = from + 2;
    let history = format!("/api/v1/metrics/history?from={from}&to={to}&max_points=2");
    assert_eq!(
        service.call("GET", &history, PROTOCOL, None, Value::Null).0,
        401,
    );
    let (code, series, _) = service.read(&history, watch);
    assert_eq!(code, 200);
    let points = series.as_array().unwrap();
    assert_eq!(points.len(), 1);
    let timestamp =
        chrono::DateTime::parse_from_rfc3339(points[0]["timestamp"].as_str().unwrap()).unwrap();
    assert_eq!(timestamp.timestamp_millis(), sampled_at.timestamp_millis());
    assert!(points[0]["cpu"].is_number());
    if let Some(mount) = metrics["disk_details"]
        .as_array()
        .unwrap()
        .iter()
        .find(|mount| mount["total"].as_u64().unwrap() > 0 && mount["mount"] != "")
    {
        assert!(
            points[0]["mounts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|stored| {
                    stored["mount"] == mount["mount"] && stored["total"] == mount["total"]
                })
        );
        assert_eq!(mount["total"].as_u64().unwrap() % 1024, 0);
    }
    assert_eq!(
        service.read("/api/v1/metrics/history?from=0&to=1", watch).1,
        json!([]),
    );
    assert_eq!(
        service
            .read("/api/v1/metrics/history?from=yesterday", watch)
            .0,
        400,
    );
    let (code, report, _) = service.read("/api/v1/capabilities", watch);
    assert_eq!(code, 200);
    assert_eq!(report["retention_days"], 30);
    assert_eq!(report["oldest_sample"], points[0]["timestamp"]);
    assert_eq!(
        service
            .call(
                "GET",
                &format!("/api/v1/metrics/history?minutes=5&to={to}"),
                PROTOCOL,
                Some(owner),
                Value::Null,
            )
            .1,
        series,
    );

    drop(service);
    let service = Monitor::start(&dir);
    assert_eq!(service.read("/api/v1/capabilities", watch).0, 200);
    assert_eq!(service.read(&history, watch).1, series);
    assert_eq!(
        service
            .call(
                "DELETE",
                "/api/v1/watch-token",
                PROTOCOL,
                Some(owner),
                watch_body.clone()
            )
            .0,
        200
    );
    assert_eq!(service.read("/api/v1/capabilities", watch).0, 401);
    let (code, newer_watch, _) = service.call(
        "POST",
        "/api/v1/watch-token",
        PROTOCOL,
        Some(owner),
        watch_body,
    );
    assert_eq!(code, 200);
    let newer_watch = newer_watch["token"].as_str().unwrap();

    let (code, problem, _) = service.call(
        "PUT",
        "/api/v1/me/password",
        PROTOCOL,
        Some(owner),
        json!({"new_password":"new test password"}),
    );
    assert_eq!((code, problem["error"].as_str()), (403, Some("reauth")));
    assert_eq!(
        service
            .call(
                "PUT",
                "/api/v1/me/password",
                PROTOCOL,
                Some(owner),
                json!({"current_password": PASSWORD, "new_password": "new test password"})
            )
            .0,
        204
    );
    assert_eq!(service.read("/api/v1/capabilities", owner).0, 401);
    assert_eq!(service.read("/api/v1/capabilities", newer_watch).0, 401);
    let (code, fresh, _) = service.login("new test password", Some(device));
    assert_eq!(code, 200);
    assert!(fresh["device"].is_string());

    for _ in 0..3 {
        assert_eq!(service.login("invalid password", None).0, 401);
    }
    let (code, reply, headers) = service.login("invalid password", None);
    assert_eq!((code, reply["error"].as_str()), (429, Some("throttled")));
    assert!(headers.contains("retry-after: 1"));
}

#[test]
fn missing_key_leaves_the_existing_database_unmodified() {
    let staging = tempfile::tempdir().unwrap();
    let dir = staging.path().join("monitor");
    assert!(provision(&dir).status.success());
    let key = dir.join("credentials.key");
    assert_eq!(
        fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let original = fs::read(dir.join("control.redb")).unwrap();
    fs::rename(&key, dir.join("original.key")).unwrap();
    assert!(!provision(&dir).status.success());
    assert!(!key.exists());
    assert_eq!(fs::read(dir.join("control.redb")).unwrap(), original);
}

mod terminal {
    use super::*;

    use tokio_tungstenite::tungstenite::{
        self, Message, WebSocket,
        client::{IntoClientRequest, client},
        http::header,
    };

    const TERMINAL_PATH: &str = "/api/v1/terminal/ws";
    const TICKET_PATH: &str = "/api/v1/ws-ticket";

    type Socket = WebSocket<TcpStream>;

    fn issue(service: &Monitor, owner: &str) -> String {
        let (status, data, _) = service.call(
            "POST",
            TICKET_PATH,
            PROTOCOL,
            Some(owner),
            json!({"purpose":"terminal"}),
        );
        assert_eq!(status, 200);
        assert_eq!(data["expires_in"], 30);
        data["ticket"].as_str().unwrap().to_owned()
    }

    fn connect(
        service: &Monitor,
        path: &str,
        ticket: Option<&str>,
        origin: Option<&str>,
    ) -> Result<Socket, u16> {
        let mut request = format!("ws://{}{path}", service.address)
            .into_client_request()
            .unwrap();
        let subprotocol = ticket.map(|ticket| format!("ruserbox-ticket.{ticket}"));
        if let Some(protocol) = subprotocol.as_ref() {
            request
                .headers_mut()
                .insert(header::SEC_WEBSOCKET_PROTOCOL, protocol.parse().unwrap());
        }
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert(header::ORIGIN, origin.parse().unwrap());
        }
        // Native/browser upgrades do not require the HTTP protocol-version header.
        request
            .headers_mut()
            .insert("x-ruserbox-protocol", header::HeaderValue::from_static("0"));
        let stream = TcpStream::connect(&service.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        match client(request, stream) {
            Ok((socket, response)) => {
                assert_eq!(response.status().as_u16(), 101);
                assert_eq!(
                    response
                        .headers()
                        .get(header::SEC_WEBSOCKET_PROTOCOL)
                        .and_then(|value| value.to_str().ok()),
                    subprotocol.as_deref(),
                );
                Ok(socket)
            }
            Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response))) => {
                Err(response.status().as_u16())
            }
            Err(_) => panic!("unexpected WebSocket handshake failure"),
        }
    }

    fn control(socket: &mut Socket, value: Value) {
        socket
            .send(Message::Text(value.to_string().into()))
            .unwrap();
    }

    fn text(socket: &mut Socket) -> Value {
        for _ in 0..256 {
            let frame = socket.read().unwrap();
            if let Message::Text(value) = frame {
                let data: Value = serde_json::from_str(&value).unwrap();
                if data["type"] != "hb" {
                    return data;
                }
            }
        }
        panic!("no control frame received");
    }

    fn open(socket: &mut Socket) {
        control(socket, json!({"type":"open", "auth":{"kind":"local"}}));
        let reply = text(socket);
        assert_eq!(reply["type"], "ready", "{reply}");
        assert_eq!(reply["since"], 0);
        assert_eq!(reply["session"].as_str().unwrap().len(), 64);
    }

    #[test]
    fn owner_ticket_opens_real_resizable_pty_and_password_change_revokes_sockets() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("monitor");
        assert!(provision(&data_dir).status.success());
        let service = Monitor::start(&data_dir);
        let (code, login, _) = service.login(PASSWORD, None);
        assert_eq!(code, 200);
        let owner = login["token"].as_str().unwrap();
        let (code, capabilities, _) = service.read("/api/v1/capabilities", owner);
        assert_eq!(code, 200);
        assert!(
            capabilities["features"]
                .as_array()
                .unwrap()
                .contains(&json!("terminal"))
        );

        let (code, watch, _) = service.call(
            "POST",
            "/api/v1/watch-token",
            PROTOCOL,
            Some(owner),
            json!({"client_id":"terminal-check"}),
        );
        assert_eq!(code, 200);
        let watch = watch["token"].as_str().unwrap();
        let terminal_body = json!({"purpose":"terminal"});
        assert_eq!(
            service
                .call("POST", TICKET_PATH, PROTOCOL, None, terminal_body.clone())
                .0,
            401
        );
        assert_eq!(
            service
                .call(
                    "POST",
                    TICKET_PATH,
                    PROTOCOL,
                    Some(watch),
                    terminal_body.clone()
                )
                .0,
            401
        );
        assert_eq!(
            service
                .call("POST", TICKET_PATH, Some("0"), Some(owner), terminal_body)
                .0,
            426
        );
        assert_eq!(
            service
                .call(
                    "POST",
                    TICKET_PATH,
                    PROTOCOL,
                    Some(owner),
                    json!({"purpose":"stream"})
                )
                .0,
            400
        );

        let once = issue(&service, owner);
        assert_eq!(
            connect(
                &service,
                &format!("{TERMINAL_PATH}?ticket={once}"),
                None,
                None
            )
            .err(),
            Some(401)
        );
        assert_eq!(
            connect(
                &service,
                TERMINAL_PATH,
                Some(&once),
                Some("https://other.example.test")
            )
            .err(),
            Some(401)
        );
        let origin = format!("http://{}", service.address);
        let mut socket = connect(&service, TERMINAL_PATH, Some(&once), Some(&origin)).unwrap();
        assert_eq!(
            connect(&service, TERMINAL_PATH, Some(&once), None).err(),
            Some(401)
        );

        control(
            &mut socket,
            json!({"type":"open","auth":{"kind":"local","password":"unexpected"}}),
        );
        assert_eq!(text(&mut socket)["code"], "bad_request");
        control(
            &mut socket,
            json!({"type":"open","auth":{"kind":"local"}, "target":{"kind":"container","id":"test"}}),
        );
        assert_eq!(text(&mut socket)["code"], "target_unavailable");
        open(&mut socket);
        control(&mut socket, json!({"type":"resize","cols":93,"rows":37}));
        socket
            .send(Message::Binary(
                b"printf '[%s]\\n' \"$TERM\"; stty size; exit 7\n"
                    .as_slice()
                    .into(),
            ))
            .unwrap();
        let mut output = Vec::new();
        let mut exit = None;
        for _ in 0..256 {
            match socket.read().unwrap() {
                Message::Binary(bytes) => output.extend_from_slice(&bytes),
                Message::Text(value) => {
                    let event: Value = serde_json::from_str(&value).unwrap();
                    if event["type"] == "exit" {
                        exit = event["status"].as_u64();
                        break;
                    }
                }
                _ => {}
            }
        }
        assert_eq!(exit, Some(7));
        let output = String::from_utf8_lossy(&output);
        assert!(output.contains("[xterm-256color]"), "{output}");
        assert!(output.contains("37 93"), "{output}");

        let live = issue(&service, owner);
        let unredeemed = issue(&service, owner);
        let mut socket = connect(&service, TERMINAL_PATH, Some(&live), None).unwrap();
        open(&mut socket);
        let (code, _, _) = service.call(
            "PUT",
            "/api/v1/me/password",
            PROTOCOL,
            Some(owner),
            json!({
                "current_password":PASSWORD, "new_password":"terminal-test-new-password",
            }),
        );
        assert_eq!(code, 204);
        assert_eq!(text(&mut socket)["code"], "password_changed");
        assert_eq!(
            connect(&service, TERMINAL_PATH, Some(&unredeemed), None).err(),
            Some(401)
        );
    }
}

mod velocity {
    use super::*;

    #[test]
    fn velocity_routes_use_live_samples_and_read_scope() {
        let staging = tempfile::tempdir().unwrap();
        let dir = staging.path().join("monitor");
        let initialized = provision(&dir);
        assert!(initialized.status.success());
        let service = Monitor::start(&dir);
        let (code, login, _) = service.login(PASSWORD, None);
        assert_eq!(code, 200);
        let owner = login["token"].as_str().unwrap();
        let watch_body = json!({"client_id":"velocity-test"});
        let (code, watch, _) = service.call(
            "POST",
            "/api/v1/watch-token",
            PROTOCOL,
            Some(owner),
            watch_body.clone(),
        );
        assert_eq!(code, 200);
        let watch = watch["token"].as_str().unwrap();

        for path in ["/api/v1/velocity", "/api/v1/velocity/history"] {
            assert_eq!(
                service.call("GET", path, PROTOCOL, None, Value::Null).0,
                401
            );
            assert_eq!(
                service
                    .call("GET", path, Some("0"), Some(watch), Value::Null)
                    .0,
                426
            );
            assert_eq!(service.read(path, owner).0, 200);
        }

        let sample = (0..40)
            .find_map(|_| {
                let (code, sample, _) = service.read("/api/v1/metrics", watch);
                if code == 503 {
                    thread::sleep(Duration::from_millis(250));
                    return None;
                }
                assert_eq!(code, 200);
                Some(sample)
            })
            .expect("sample collected by the real Linux service");
        let sampled_at =
            chrono::DateTime::parse_from_rfc3339(sample["timestamp"].as_str().unwrap()).unwrap();
        let cpu_usages = sample["cpu_cores"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|core| core["usage_percent"].as_f64())
            .collect::<Vec<_>>();
        assert!(!cpu_usages.is_empty());
        let mean = cpu_usages.iter().sum::<f64>() / cpu_usages.len() as f64;

        let (code, activity, _) = service.read("/api/v1/velocity", watch);
        assert_eq!(code, 200);
        assert!(activity["timestamp"].is_string());
        assert!(activity["network"].get("rx_speed_formatted").is_some());
        assert!(activity["network"].get("tx_total").is_some());
        assert!(activity["is_ready"].is_boolean());
        assert!(activity["cpu_usage_percent"].is_number());

        let (code, history, _) = service.read("/api/v1/velocity/history?limit=4", watch);
        assert_eq!(code, 200);
        let points = history.as_array().unwrap();
        let matching = points
            .iter()
            .find(|point| {
                chrono::DateTime::parse_from_rfc3339(point["timestamp"].as_str().unwrap()).unwrap()
                    == sampled_at
            })
            .expect("velocity uses the exact metrics sample timestamp");
        assert!((matching["cpu_usage_percent"].as_f64().unwrap() - mean).abs() < 0.0001);
        assert!(matching.get("network_rx_speed").is_some());
        assert!(matching.get("network_tx_speed").is_some());
        let (code, last, _) = service.read("/api/v1/velocity/history?limit=1", watch);
        assert_eq!(code, 200);
        assert_eq!(last.as_array().unwrap().len(), 1);
        assert_eq!(
            service.read("/api/v1/velocity/history?limit=0", watch).1,
            json!([])
        );

        assert_eq!(
            service
                .call(
                    "DELETE",
                    "/api/v1/watch-token",
                    PROTOCOL,
                    Some(owner),
                    watch_body,
                )
                .0,
            200
        );
        assert_eq!(service.read("/api/v1/velocity", watch).0, 401);
        assert_eq!(service.read("/api/v1/velocity/history", watch).0, 401);
    }
}
