use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use clap::ValueEnum;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::Fixture;

const REQUEST_BODY_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HttpAuthMode {
    Validate,
    Unauthorized,
    Forbidden,
}

pub struct HttpServerHandle {
    endpoint: String,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<()>>,
}

impl HttpServerHandle {
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub async fn stop(mut self) -> Result<()> {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.task.await.context("joining HTTP fixture server")?
    }

    pub async fn wait(mut self) -> Result<()> {
        let result = self.task.await.context("joining HTTP fixture server")?;
        self.shutdown.take();
        result
    }
}

#[derive(Clone)]
struct AuthState {
    expected_token: Arc<Zeroizing<String>>,
    mode: HttpAuthMode,
    fixture: Fixture,
    expire_before_tool_call: bool,
}

pub async fn spawn_http(
    fixture: Fixture,
    expected_token: &str,
    bind: SocketAddr,
    auth_mode: HttpAuthMode,
    expire_before_tool_call: bool,
) -> Result<HttpServerHandle> {
    if expected_token.is_empty() {
        bail!("HTTP fixture bearer token must not be empty");
    }

    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("binding HTTP fixture to {bind}"))?;
    let address = listener.local_addr()?;
    let endpoint = format!("http://{address}/mcp");
    let service = StreamableHttpService::<Fixture, LocalSessionManager>::new(
        {
            let fixture = fixture.clone();
            move || Ok(fixture.clone())
        },
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    let state = AuthState {
        expected_token: Arc::new(Zeroizing::new(expected_token.to_owned())),
        mode: auth_mode,
        fixture,
        expire_before_tool_call,
    };
    let router = axum::Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(state, authorize));
    let (shutdown, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = stopped.await;
            })
            .await
            .context("serving HTTP fixture")
    });

    Ok(HttpServerHandle {
        endpoint,
        shutdown: Some(shutdown),
        task,
    })
}

async fn authorize(State(state): State<AuthState>, request: Request, next: Next) -> Response {
    let supplied = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_bearer);

    match state.mode {
        HttpAuthMode::Unauthorized => {
            state.fixture.record("http:unauthorized");
            return unauthorized_response();
        }
        HttpAuthMode::Forbidden => {
            state.fixture.record("http:forbidden");
            return forbidden_response();
        }
        HttpAuthMode::Validate => {}
    }

    let valid = supplied.is_some_and(|candidate| {
        constant_time_equal(state.expected_token.as_bytes(), candidate.as_bytes())
    });
    if !valid {
        state.fixture.record("http:unauthorized");
        return unauthorized_response();
    }
    state.fixture.record("http:authorized");

    if state.expire_before_tool_call {
        let (parts, body) = request.into_parts();
        let bytes = match to_bytes(body, REQUEST_BODY_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => {
                return (StatusCode::BAD_REQUEST, "invalid request body").into_response();
            }
        };
        if is_tool_call(&bytes) {
            state.fixture.record("http:session_expired");
            return StatusCode::NOT_FOUND.into_response();
        }
        return next
            .run(Request::from_parts(parts, Body::from(bytes)))
            .await;
    }

    next.run(request).await
}

fn parse_bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.split_once(char::is_whitespace)?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    let length = left.len().max(right.len());
    for index in 0..length {
        difference |= usize::from(
            left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0),
        );
    }
    difference == 0
}

fn is_tool_call(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .is_ok_and(|value| value.get("method").and_then(Value::as_str) == Some("tools/call"))
}

fn unauthorized_response() -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(WWW_AUTHENTICATE, "Bearer")
        .body(Body::empty())
        .expect("static unauthorized response is valid")
}

fn forbidden_response() -> Response {
    Response::builder()
        .status(StatusCode::FORBIDDEN)
        .header(
            WWW_AUTHENTICATE,
            r#"Bearer error="insufficient_scope", scope="fixture:admin""#,
        )
        .body(Body::empty())
        .expect("static forbidden response is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_scheme_is_case_insensitive() {
        assert_eq!(parse_bearer("Bearer token"), Some("token"));
        assert_eq!(parse_bearer("bEaReR token"), Some("token"));
        assert_eq!(parse_bearer("Basic token"), None);
    }

    #[test]
    fn token_comparison_checks_all_bytes() {
        assert!(constant_time_equal(b"secret", b"secret"));
        assert!(!constant_time_equal(b"secret", b"secreu"));
        assert!(!constant_time_equal(b"secret", b"secret-longer"));
    }
}
