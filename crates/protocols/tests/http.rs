use postman_core::resolve::{ResolvedBody, ResolvedHttpRequest, ResolvedPart};
use postman_core::settings::Settings;
use postman_protocols::http::{HttpClient, execute, list_cookies, load_cookies, new_cookie_jar, save_cookies};
use postman_protocols::{ErrorKind, graphql};
use wiremock::matchers::{body_string, body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn client() -> HttpClient {
    HttpClient::new(&Settings::default(), new_cookie_jar()).unwrap()
}

fn req(m: &str, url: String) -> ResolvedHttpRequest {
    ResolvedHttpRequest { method: m.into(), url, headers: vec![], body: ResolvedBody::None }
}

#[tokio::test]
async fn get_with_query_and_headers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/users"))
        .and(query_param("page", "2"))
        .and(header("x-test", "yes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([{"id": 1}])))
        .mount(&server)
        .await;
    let mut r = req("GET", format!("{}/users?page=2", server.uri()));
    r.headers.push(("X-Test".into(), "yes".into()));
    let resp = execute(&client(), &r).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.status_text, "OK");
    assert!(resp.is_json());
    assert_eq!(resp.body_text(), "[{\"id\":1}]");
}

#[tokio::test]
async fn post_bodies() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/json"))
        .and(body_string("{\"a\":1}"))
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/form"))
        .and(header("content-type", "application/x-www-form-urlencoded"))
        .and(body_string("a=1&b=x+y"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/multi"))
        .and(body_string_contains("name=\"file\"; filename=\"up.txt\""))
        .and(body_string_contains("hello-file"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let mut r = req("POST", format!("{}/json", server.uri()));
    r.body = ResolvedBody::Bytes(b"{\"a\":1}".to_vec());
    assert_eq!(execute(&client(), &r).await.unwrap().status, 201);

    let mut r = req("POST", format!("{}/form", server.uri()));
    r.body = ResolvedBody::UrlEncoded(vec![("a".into(), "1".into()), ("b".into(), "x y".into())]);
    assert_eq!(execute(&client(), &r).await.unwrap().status, 200);

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("up.txt");
    std::fs::write(&file, "hello-file").unwrap();
    let mut r = req("POST", format!("{}/multi", server.uri()));
    r.body = ResolvedBody::Multipart(vec![
        ResolvedPart { name: "t".into(), value: "v".into(), is_file: false, content_type: None },
        ResolvedPart { name: "file".into(), value: file.display().to_string(), is_file: true, content_type: None },
    ]);
    assert_eq!(execute(&client(), &r).await.unwrap().status, 200);
}

#[tokio::test]
async fn errors_are_classified() {
    let server = MockServer::start().await;
    Mock::given(path("/slow"))
        .respond_with(ResponseTemplate::new(200).set_delay(std::time::Duration::from_millis(500)))
        .mount(&server)
        .await;
    let settings = Settings { timeout_ms: 100, ..Default::default() };
    let c = HttpClient::new(&settings, new_cookie_jar()).unwrap();
    let e = execute(&c, &req("GET", format!("{}/slow", server.uri()))).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Timeout);

    let e = execute(&client(), &req("GET", "http://127.0.0.1:1/".into())).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Connect, "{e}");

    let e = execute(&client(), &req("GET", "not a url".into())).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidUrl);
}

#[tokio::test]
async fn cookies_persist_between_requests() {
    let server = MockServer::start().await;
    Mock::given(path("/login"))
        .respond_with(ResponseTemplate::new(200).insert_header("set-cookie", "sid=abc; Path=/; Max-Age=3600"))
        .mount(&server)
        .await;
    Mock::given(path("/me"))
        .and(header("cookie", "sid=abc"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(path("/me")).respond_with(ResponseTemplate::new(401)).mount(&server).await;

    let c = client();
    let login = execute(&c, &req("GET", format!("{}/login", server.uri()))).await.unwrap();
    assert_eq!(login.cookies[0].name, "sid");
    assert_eq!(execute(&c, &req("GET", format!("{}/me", server.uri()))).await.unwrap().status, 200);

    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("cookies.json");
    save_cookies(&c.cookies, &p).unwrap();
    let jar = load_cookies(&p);
    assert_eq!(list_cookies(&jar).len(), 1);
}

#[tokio::test]
async fn graphql_introspection() {
    let server = MockServer::start().await;
    let schema = serde_json::json!({"data": {"__schema": {
        "queryType": {"name": "Query"}, "mutationType": null, "subscriptionType": null,
        "types": [{"kind": "OBJECT", "name": "Query", "description": null,
            "fields": [{"name": "user", "description": "", "args": [{"name": "id", "type": {"kind": "NON_NULL", "name": null, "ofType": {"kind": "SCALAR", "name": "ID"}}}],
                "type": {"kind": "LIST", "name": null, "ofType": {"kind": "OBJECT", "name": "User"}}}],
            "inputFields": null, "enumValues": null}]
    }}});
    Mock::given(method("POST"))
        .and(body_string_contains("IntrospectionQuery"))
        .respond_with(ResponseTemplate::new(200).set_body_json(schema))
        .mount(&server)
        .await;
    let s = graphql::introspect(&client(), &server.uri(), &[]).await.unwrap();
    assert_eq!(s.query_type.as_deref(), Some("Query"));
    let q = s.get("Query").unwrap();
    assert_eq!(q.fields[0].type_name, "[User]");
    assert_eq!(q.fields[0].args[0].type_name, "ID!");
}
