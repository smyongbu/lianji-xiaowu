//! The WebView and development browser use the same loopback API. Bind before
//! navigating, check Host and Origin, and never expose the OS adapter over HTTP.
use crate::{controller::Controller, files::BLOCK_SIZE};
use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocketUpgrade},
        DefaultBodyLimit, Query, Request, State,
    },
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::{net::TcpListener, sync::mpsc};
use uuid::Uuid;

#[derive(Clone)]
struct Server {
    controller: Controller,
    authority: String,
    token: String,
    window: Arc<dyn Fn(WindowAction) -> anyhow::Result<Value> + Send + Sync>,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum WindowAction {
    SetTheme {
        dark: bool,
        #[serde(default)]
        ready: bool,
        #[serde(default, rename = "titlebarVisible")]
        titlebar_visible: bool,
    },
    MinimizeWindow,
    ToggleWindowMaximized,
    WindowMaximized,
    DragWindow,
    CloseWindow,
}

pub async fn serve(
    listener: TcpListener,
    controller: Controller,
    window: impl Fn(WindowAction) -> anyhow::Result<Value> + Send + Sync + 'static,
) -> std::io::Result<()> {
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "本地控制服务只能监听回环地址",
        ));
    }
    let state = Server {
        controller,
        authority: listener.local_addr()?.to_string(),
        token: hex::encode_upper(rand::random::<[u8; 32]>()),
        window: Arc::new(window),
    };
    let router = Router::new()
        .route("/api/status", get(status))
        .route(
            "/api/action",
            post(command).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/api/file",
            post(upload).layer(DefaultBodyLimit::max(BLOCK_SIZE)),
        )
        .route("/api/talk", get(talk))
        .fallback(get(asset))
        .layer(middleware::from_fn_with_state(state.clone(), authorize))
        .with_state(state);
    axum::serve(listener, router).await
}
async fn authorize(State(state): State<Server>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let matches = |field: &str, value: &str| {
        headers
            .get(field)
            .is_some_and(|v| v.as_bytes() == value.as_bytes())
    };
    let path = req.uri().path();
    let websocket = path == "/api/talk";
    if !matches("host", &state.authority)
        || ((websocket || req.method() == Method::POST)
            && !matches("origin", &format!("http://{}", state.authority)))
        || (websocket && !matches("sec-websocket-protocol", &format!("br-{}", state.token)))
        || (path.starts_with("/api/") && !websocket && !matches("x-bridge-token", &state.token))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"请刷新本地页面。"})),
        )
            .into_response();
    }
    let mut reply = next.run(req).await;
    let headers = reply.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let csp=format!("default-src 'self'; img-src 'self' blob:; connect-src 'self' ws://{}; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'; object-src 'none'",state.authority);
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp).unwrap(),
    );
    reply
}

async fn asset(State(state): State<Server>, req: Request) -> Response {
    let path = req.uri().path();
    if path == "/" {
        let page = include_str!("../www/index.html")
            .replace("__BRIDGE_TOKEN__", &state.token)
            .replace("__BRIDGE_VERSION__", env!("CARGO_PKG_VERSION"));
        return axum::response::Html(page).into_response();
    }
    let (mime, bytes): (&str, &'static [u8]) = match path {
        "/web.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../www/web.js"),
        ),
        "/folder-archive.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../www/folder-archive.js"),
        ),
        "/talk.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../www/talk.js"),
        ),
        "/voice.js" => (
            "text/javascript; charset=utf-8",
            include_bytes!("../www/voice.js"),
        ),
        "/style.css" => (
            "text/css; charset=utf-8",
            include_bytes!("../www/style.css"),
        ),
        "/ipv6-check.png" => ("image/png", include_bytes!("../www/ipv6-check.png")),
        "/xianyu-quote.png" => ("image/png", include_bytes!("../www/xianyu-quote.png")),
        "/xianyu-cover.jpg" => ("image/jpeg", include_bytes!("../www/xianyu-cover.jpg")),
        "/xianyu-cover-password.jpg" => (
            "image/jpeg",
            include_bytes!("../www/xianyu-cover-password.jpg"),
        ),
        "/unicom-firewall.png" => (
            "image/png",
            include_bytes!("../www/unicom-firewall.png"),
        ),
        "/setup-comic.webp" => (
            "image/webp",
            include_bytes!("../www/setup-comic.webp"),
        ),
        "/setup.woff2" => ("font/woff2", include_bytes!("../www/setup.woff2")),
        "/favicon.ico" => ("image/x-icon", include_bytes!("../www/favicon.ico")),
        "/home-orbit.png" => ("image/png", include_bytes!("../www/home-orbit.png")),
        "/home-orbit-day.png" => ("image/png", include_bytes!("../www/home-orbit-day.png")),
        "/help-bridge-room.webp" => (
            "image/webp",
            include_bytes!("../www/help-bridge-room.webp"),
        ),
        "/wechat-collection.png" => (
            "image/png",
            include_bytes!("../www/wechat-collection.png"),
        ),
        "/help-ipv6.webp" => (
            "image/webp",
            include_bytes!("../www/help-ipv6.webp"),
        ),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, mime)], bytes).into_response()
}
async fn status(State(s): State<Server>) -> Json<Value> {
    Json(s.controller.status())
}
fn fail(error: anyhow::Error) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error":format!("{error:#}")})),
    )
}
type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;
async fn command(State(s): State<Server>, Json(body): Json<Value>) -> ApiResult {
    if matches!(
        body["action"].as_str(),
        Some(
            "setTheme" | "minimizeWindow" | "toggleWindowMaximized"
                | "windowMaximized" | "dragWindow" | "closeWindow"
        )
    ) {
        let action = serde_json::from_value(body).map_err(|error| fail(error.into()))?;
        return (s.window)(action).map(Json).map_err(fail);
    }
    #[cfg(windows)]
    if body["action"] == "pickReceiveFolder" {
        s.controller.active().map_err(fail)?;
        let folder = tokio::task::spawn_blocking(crate::platform::windows::pick_receive_folder)
            .await
            .map_err(|e| fail(e.into()))?
            .map_err(fail)?;
        return Ok(Json(json!({"folder": folder})));
    }
    if body["action"] == "setFileSettings" || body["action"] == "setUsage" {
        let controller = s.controller.clone();
        tokio::task::spawn_blocking(move || controller.command(body))
            .await
            .map_err(|e| fail(e.into()))?
            .map_err(fail)?;
    } else {
        s.controller.command(body).map_err(fail)?;
    }
    Ok(Json(s.controller.status()))
}
#[derive(Deserialize)]
struct Chunk {
    id: Uuid,
    offset: u64,
}
async fn upload(State(s): State<Server>, Query(chunk): Query<Chunk>, body: Bytes) -> ApiResult {
    let (_, files) = s.controller.active().map_err(fail)?;
    files
        .upload(chunk.id, chunk.offset, body.to_vec())
        .await
        .map_err(fail)?;
    Ok(Json(json!({})))
}
async fn talk(State(s): State<Server>, ws: WebSocketUpgrade) -> Response {
    let Ok((room, _)) = s.controller.active() else {
        return StatusCode::CONFLICT.into_response();
    };
    ws.protocols([format!("br-{}",s.token)]).max_message_size(crate::room::MAX_TALK_INPUT).max_frame_size(crate::room::MAX_TALK_INPUT)
        .on_upgrade(move|mut socket|async move{
            let (tx,input)=mpsc::channel(64);
            let (output,mut rx)=mpsc::channel(160);
            let chat=room.talk(input,output);
            tokio::pin!(chat);
            loop{
                tokio::select!{
                    _=&mut chat=>break,
                    data=rx.recv()=>{
                        let Some(data)=data else{break};
                        if socket.send(Message::Binary(data.into())).await.is_err(){break}
                    }
                    received=socket.recv()=>match received{
                        Some(Ok(Message::Binary(data)))=>if tx.try_send(data.to_vec()).is_err(){break},
                        Some(Ok(Message::Ping(_)|Message::Pong(_)))=>continue,
                        _=>break,
                    }
                }
            }
        })
}

#[cfg(test)]
mod tests;
