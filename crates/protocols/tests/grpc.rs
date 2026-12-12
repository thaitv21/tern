//! gRPC client tests against an in-process tonic server (health + reflection).

use std::net::SocketAddr;
use std::time::Duration;

use postman_protocols::ErrorKind;
use postman_protocols::grpc::{self, GrpcSchema, GrpcTarget};
use postman_protocols::session::{Direction, OutMessage, Payload, SessionCommand, SessionEvent, noop_waker};
use tokio::time::timeout;
use tonic_health::ServingStatus;

const HEALTH: &str = "grpc.health.v1.Health";
const LIMIT: Duration = Duration::from_secs(10);

/// Health service + reflection (v1 or v1alpha only) on an ephemeral port.
async fn start_server(v1: bool) -> SocketAddr {
    let (reporter, health) = tonic_health::server::health_reporter();
    reporter.set_service_status(HEALTH, ServingStatus::Serving).await;
    let builder = tonic_reflection::server::Builder::configure()
        .register_encoded_file_descriptor_set(tonic_health::pb::FILE_DESCRIPTOR_SET);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    let mut server = tonic::transport::Server::builder();
    let router = if v1 {
        server.add_service(health).add_service(builder.build_v1().unwrap())
    } else {
        server.add_service(health).add_service(builder.build_v1alpha().unwrap())
    };
    tokio::spawn(async move {
        // Keep the reporter alive so Watch streams stay open.
        let _reporter = reporter;
        router.serve_with_incoming(incoming).await.unwrap();
    });
    addr
}

fn target(addr: SocketAddr) -> GrpcTarget {
    GrpcTarget { url: format!("http://{addr}"), metadata: vec![("x-test".into(), "1".into())], timeout: Some(LIMIT) }
}

async fn reflect(addr: SocketAddr) -> GrpcSchema {
    timeout(LIMIT, GrpcSchema::from_reflection(&format!("http://{addr}"), &[])).await.unwrap().unwrap()
}

#[tokio::test]
async fn reflection_lists_health_service() {
    let addr = start_server(true).await;
    let schema = reflect(addr).await;
    let services = schema.services();
    assert!(services.iter().all(|s| !s.name.starts_with("grpc.reflection")), "{services:?}");
    let health = services.iter().find(|s| s.name == HEALTH).expect("health service listed");
    let check = health.methods.iter().find(|m| m.name == "Check").unwrap();
    assert_eq!(check.full_name, "/grpc.health.v1.Health/Check");
    assert_eq!(check.input_type, "grpc.health.v1.HealthCheckRequest");
    assert!(!check.client_streaming && !check.server_streaming);
    let watch = health.methods.iter().find(|m| m.name == "Watch").unwrap();
    assert!(!watch.client_streaming && watch.server_streaming);
    assert_eq!(schema.method("Health", "Watch").as_ref(), Some(watch));

    let example = schema.example_json(&check.input_type);
    let v: serde_json::Value = serde_json::from_str(&example).unwrap();
    assert_eq!(v, serde_json::json!({ "service": "" }));
}

#[tokio::test]
async fn reflection_falls_back_to_v1alpha() {
    let addr = start_server(false).await;
    let schema = reflect(addr).await;
    assert!(schema.services().iter().any(|s| s.name == HEALTH));
}

#[tokio::test]
async fn unary_check() {
    let addr = start_server(true).await;
    let schema = reflect(addr).await;
    let resp = timeout(LIMIT, grpc::call(&target(addr), &schema, HEALTH, "Check", r#"{"service": ""}"#))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status_code, 0);
    assert_eq!(resp.status_name, "OK");
    assert_eq!(resp.messages.len(), 1);
    assert!(resp.messages[0].contains("SERVING"), "{:?}", resp.messages);
    assert!(resp.headers.iter().any(|(k, _)| k == "content-type"), "{:?}", resp.headers);

    // Unknown service name in the request is a gRPC status, not an error.
    let resp = timeout(LIMIT, grpc::call(&target(addr), &schema, HEALTH, "Check", r#"{"service": "nope"}"#))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resp.status_name, "NOT_FOUND");
    assert!(resp.messages.is_empty());
}

#[tokio::test]
async fn invalid_json_is_rejected() {
    let addr = start_server(true).await;
    let schema = reflect(addr).await;
    let err = grpc::call(&target(addr), &schema, HEALTH, "Check", "{not json").await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Protocol);
    assert!(err.message.starts_with("invalid request JSON"), "{err}");
    let err = grpc::call(&target(addr), &schema, HEALTH, "Check", r#"{"unknown_field": 1}"#).await.unwrap_err();
    assert!(err.message.starts_with("invalid request JSON"), "{err}");
}

#[tokio::test]
async fn unknown_method() {
    let addr = start_server(true).await;
    let schema = reflect(addr).await;
    // Not in the schema: error.
    let err = grpc::call(&target(addr), &schema, HEALTH, "Nope", "{}").await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Protocol);

    // In a schema but not served: UNIMPLEMENTED status.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("other.proto");
    std::fs::write(
        &file,
        "syntax = \"proto3\";\npackage other;\nmessage Req {}\nservice Other { rpc Do(Req) returns (Req); }\n",
    )
    .unwrap();
    let other = GrpcSchema::from_files(&[file.to_string_lossy().into_owned()], &[]).unwrap();
    let resp = timeout(LIMIT, grpc::call(&target(addr), &other, "other.Other", "Do", "{}")).await.unwrap().unwrap();
    assert_eq!(resp.status_name, "UNIMPLEMENTED");
    assert_eq!(resp.status_code, 12);
}

#[tokio::test]
async fn connection_refused() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let err = timeout(LIMIT, GrpcSchema::from_reflection(&format!("http://{addr}"), &[])).await.unwrap().unwrap_err();
    assert_eq!(err.kind, ErrorKind::Connect, "{err}");

    // TLS against a plaintext server fails during the handshake.
    let addr = start_server(true).await;
    let err = timeout(LIMIT, GrpcSchema::from_reflection(&format!("https://{addr}"), &[])).await.unwrap().unwrap_err();
    assert_eq!(err.kind, ErrorKind::Tls, "{err}");
}

#[tokio::test]
async fn watch_stream_session() {
    let addr = start_server(true).await;
    let schema = reflect(addr).await;
    let rt = tokio::runtime::Handle::current();
    let mut handle = grpc::stream(&rt, target(addr), schema, HEALTH.to_string(), "Watch".to_string(), noop_waker());
    handle.send(SessionCommand::Send(OutMessage::text(format!(r#"{{"service": "{HEALTH}"}}"#))));

    let got_serving = timeout(LIMIT, async {
        while let Some(ev) = handle.next().await {
            match ev {
                SessionEvent::Message(m) if m.direction == Direction::In => {
                    assert_eq!(m.label.as_deref(), Some("HealthCheckResponse"));
                    if let Payload::Text(t) = &m.payload
                        && t.contains("SERVING")
                    {
                        return true;
                    }
                }
                SessionEvent::Error(e) => panic!("unexpected error: {e}"),
                SessionEvent::Closed { reason } => panic!("closed early: {reason}"),
                _ => {}
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(got_serving);

    handle.close();
    let closed = timeout(LIMIT, async {
        while let Some(ev) = handle.next().await {
            if let SessionEvent::Closed { .. } = ev {
                return true;
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(closed);
}

#[tokio::test]
async fn unary_session_reports_status() {
    let addr = start_server(true).await;
    let schema = reflect(addr).await;
    let rt = tokio::runtime::Handle::current();
    let mut handle = grpc::stream(&rt, target(addr), schema, HEALTH.to_string(), "Check".to_string(), noop_waker());
    handle.send(SessionCommand::Send(OutMessage::text("{}")));
    let events = timeout(LIMIT, async {
        let mut events = Vec::new();
        while let Some(ev) = handle.next().await {
            let done = matches!(ev, SessionEvent::Closed { .. });
            events.push(ev);
            if done {
                break;
            }
        }
        events
    })
    .await
    .unwrap();
    let texts: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            SessionEvent::Message(m) => Some(format!("{:?} {}", m.direction, m.payload.display())),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t.starts_with("Out")), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("In") && t.contains("SERVING")), "{texts:?}");
    assert!(texts.iter().any(|t| t == "System Status: OK"), "{texts:?}");
    assert!(matches!(events.last(), Some(SessionEvent::Closed { .. })));
}

const DEMO_PROTO: &str = r#"syntax = "proto3";
package demo;

import "google/protobuf/timestamp.proto";

enum Color {
  COLOR_RED = 0;
  COLOR_BLUE = 1;
}

message Item {
  string sku = 1;
  int64 quantity = 2;
  message Detail {
    bool fragile = 1;
  }
  Detail detail = 3;
}

message Order {
  string order_id = 1;
  Item first_item = 2;
  repeated Item items = 3;
  map<string, int32> labels = 4;
  Color color = 5;
  repeated string tags = 6;
  google.protobuf.Timestamp created_at = 7;
  bytes payload = 8;
  oneof target {
    string email = 9;
    string phone = 10;
  }
}

service Orders {
  rpc Get(Order) returns (Order);
  rpc Upload(stream Item) returns (Order);
  rpc Chat(stream Order) returns (stream Order);
}
"#;

fn demo_schema(dir: &std::path::Path) -> GrpcSchema {
    let file = dir.join("demo.proto");
    std::fs::write(&file, DEMO_PROTO).unwrap();
    GrpcSchema::from_files(&[file.to_string_lossy().into_owned()], &[]).unwrap()
}

#[tokio::test]
async fn example_json_is_a_valid_request() {
    let addr = start_server(true).await;
    let dir = tempfile::tempdir().unwrap();
    let schema = demo_schema(dir.path());
    let example = schema.example_json("demo.Order");
    // Parsing succeeds; the health server does not implement demo.Orders.
    let resp =
        timeout(LIMIT, grpc::call(&target(addr), &schema, "demo.Orders", "Get", &example)).await.unwrap().unwrap();
    assert_eq!(resp.status_name, "UNIMPLEMENTED");
}

#[test]
fn schema_from_proto_files() {
    let dir = tempfile::tempdir().unwrap();
    let schema = demo_schema(dir.path());
    let services = schema.services();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].name, "demo.Orders");
    let names: Vec<_> = services[0].methods.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Get", "Upload", "Chat"]);
    let upload = schema.method("demo.Orders", "Upload").unwrap();
    assert!(upload.client_streaming && !upload.server_streaming);
    assert_eq!(upload.input_type, "demo.Item");
    let chat = schema.method("Orders", "Chat").unwrap();
    assert!(chat.client_streaming && chat.server_streaming);

    let example = schema.example_json("demo.Order");
    let v: serde_json::Value = serde_json::from_str(&example).expect("valid JSON");
    for field in [
        "order_id",
        "first_item",
        "items",
        "labels",
        "color",
        "tags",
        "created_at",
        "payload",
        "sku",
        "quantity",
        "fragile",
    ] {
        assert!(example.contains(&format!("\"{field}\"")), "missing {field} in {example}");
    }
    assert_eq!(v["color"], "COLOR_RED");
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["first_item"]["detail"]["fragile"], false);
    assert!(v["labels"].is_object());
    // Only the first member of a oneof, so the skeleton parses back.
    assert!(v.get("email").is_some() && v.get("phone").is_none());

    // Errors are reported with context.
    let bad = dir.path().join("bad.proto");
    std::fs::write(&bad, "syntax = \"proto3\"; message {").unwrap();
    let err = GrpcSchema::from_files(&[bad.to_string_lossy().into_owned()], &[]).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Protocol);
}
