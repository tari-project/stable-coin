//! The local web dashboard: a single page served on the loopback interface, backed by the same
//! [`Issuer`] the command line uses.
//!
//! The server holds the decrypted key for as long as it runs, so every API call must carry the
//! random token printed at start-up.

use std::sync::Arc;

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use rand::RngCore;
use serde_json::json;
use tokio::{net::TcpListener, sync::Mutex};

use crate::issuer::{Action, Deployment, Issuer};

const MAX_ACTION_BODY_BYTES: usize = 64 * 1024;

struct App {
    issuer: Mutex<Issuer>,
    deployment: Deployment,
    token: String,
}

pub async fn serve(issuer: Issuer, deployment: Deployment, port: u16) -> anyhow::Result<()> {
    let mut token = [0u8; 16];
    rand::rng().fill_bytes(&mut token);
    let token = hex::encode(token);

    let app = Arc::new(App {
        issuer: Mutex::new(issuer),
        deployment,
        token: token.clone(),
    });
    let router = app_router(app);

    // Loopback only: the dashboard signs with the unlocked key.
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let bound_port = listener.local_addr()?.port();
    println!("Dashboard: http://127.0.0.1:{bound_port}/?token={token}");
    println!("Press Ctrl-C to stop.");
    axum::serve(listener, router).await?;
    Ok(())
}

fn app_router(app: Arc<App>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/status", get(status))
        .route("/api/action", post(action))
        .with_state(app)
}

async fn index() -> impl IntoResponse {
    (
        [(header::REFERRER_POLICY, "no-referrer")],
        Html(include_str!("../web/index.html")),
    )
}

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if !authorized(&app, &headers) {
        return denied();
    }
    let issuer = app.issuer.lock().await;
    match issuer.status(&app.deployment).await {
        Ok(status) => Json(status).into_response(),
        Err(err) => failure(&err),
    }
}

async fn action(State(app): State<Arc<App>>, request: Request) -> Response {
    if !authorized(&app, request.headers()) {
        return denied();
    }
    let bytes = match to_bytes(request.into_body(), MAX_ACTION_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(err) => return failure(&anyhow::Error::new(err)),
    };
    let action: Action = match serde_json::from_slice(&bytes) {
        Ok(action) => action,
        Err(err) => return failure(&anyhow::anyhow!("Invalid action payload: {err}")),
    };
    let mut issuer = app.issuer.lock().await;
    match issuer.execute(&app.deployment, action).await {
        Ok((label, summary)) => {
            Json(json!({ "label": label, "transaction": summary })).into_response()
        }
        Err(err) => failure(&err),
    }
}

fn authorized(app: &App, headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|provided| constant_time_eq(provided.as_bytes(), app.token.as_bytes()))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right.iter())
        .fold(0u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

fn denied() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "Missing or wrong token" })),
    )
        .into_response()
}

fn failure(err: &anyhow::Error) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": format!("{err:#}") })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ootle_rs::{
        Network,
        keys::OotleSecretKey,
        template_types::{ComponentAddress, ResourceAddress, TemplateAddress},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        stream.write_all(raw_request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8(buf).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let status = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        (status, head.to_ascii_lowercase(), body.to_string())
    }

    #[tokio::test]
    async fn it_checks_auth_before_parsing_body_and_returns_json_errors() {
        let key = OotleSecretKey::random(Network::LocalNet);
        let issuer = Issuer::connect(key, "http://127.0.0.1:1").await.unwrap();
        let deployment = Deployment {
            indexer_url: "http://127.0.0.1:1".to_string(),
            template: TemplateAddress::default(),
            component: ComponentAddress::from_array([1u8; 32]),
            resource: ResourceAddress::from_array([2u8; 32]),
        };
        let app = Arc::new(App {
            issuer: Mutex::new(issuer),
            deployment,
            token: "test-token".to_string(),
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app_router(app)).await;
        });

        // Unauthenticated malformed POST must return 401 JSON, not 400/415/422 plain text.
        let (status, _, body) = send_raw_http(
            port,
            "POST /api/action HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: 3\r\n\r\nbad",
        )
        .await;
        assert_eq!(
            status, 401,
            "expected 401 before body parse, got {status}: {body}"
        );

        // Authenticated malformed JSON must return 400 application/json with `error`.
        let (status, headers, body) = send_raw_http(
            port,
            "POST /api/action HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer test-token\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: 11\r\n\r\n{\"bad\":true",
        )
        .await;
        assert_eq!(status, 400);
        assert!(
            headers.contains("content-type: application/json"),
            "{headers}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(parsed.get("error").is_some());

        // Index HTML must set Referrer-Policy: no-referrer and format large values with BigInt.
        let (status, headers, html) = send_raw_http(
            port,
            "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert_eq!(status, 200);
        assert!(
            headers.contains("referrer-policy: no-referrer"),
            "{headers}"
        );
        assert!(html.contains("BigInt(value).toLocaleString"));

        handle.abort();
    }
}
