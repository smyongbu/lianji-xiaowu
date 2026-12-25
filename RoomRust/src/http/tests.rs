use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn request(addr: std::net::SocketAddr, route: &str, headers: &str, body: &str) -> String {
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request=format!("{route} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len());
    client.write_all(request.as_bytes()).await.unwrap();
    let mut out = String::new();
    client.read_to_string(&mut out).await.unwrap();
    out
}

#[tokio::test]
async fn desktop_api_requires_local_origin_and_session_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::channel(1);
    let server = tokio::spawn(serve(listener, Controller::default(), move |action| {
        match action {
            WindowAction::SetTheme { dark, ready, .. } => tx.try_send((dark, ready)).unwrap(),
            _ => tx.try_send((false, false)).unwrap(),
        }
        Ok(json!({}))
    }));
    let page = request(addr, "GET /", "", "").await;
    let token = page
        .split("name=\"bridge-token\" content=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert_eq!(token.len(), 64);
    let header = format!("X-Bridge-Token: {token}\r\n");
    assert!(request(addr, "GET /api/status", "", "")
        .await
        .starts_with("HTTP/1.1 403"));
    assert!(request(addr, "GET /api/status", &header, "")
        .await
        .contains("\"phase\":\"idle\""));
    let theme = r#"{"action":"setTheme","dark":true,"ready":true}"#;
    assert!(request(
        addr,
        "POST /api/action",
        &format!("{header}Origin: http://localhost\r\n"),
        theme
    )
    .await
    .starts_with("HTTP/1.1 403"));
    assert!(rx.try_recv().is_err());
    assert!(request(
        addr,
        "POST /api/action",
        &format!("{header}Origin: http://{addr}\r\n"),
        theme
    )
    .await
    .starts_with("HTTP/1.1 200"));
    assert_eq!(rx.try_recv().unwrap(), (true, true));
    let close = r#"{"action":"closeWindow"}"#;
    assert!(request(
        addr,
        "POST /api/action",
        &format!("Origin: http://{addr}\r\n"),
        close,
    )
    .await
    .starts_with("HTTP/1.1 403"));
    assert!(rx.try_recv().is_err());
    assert!(request(
        addr,
        "POST /api/action",
        &format!("{header}Origin: http://{addr}\r\n"),
        close,
    )
    .await
    .starts_with("HTTP/1.1 200"));
    assert!(rx.try_recv().is_ok());
    server.abort();
}
