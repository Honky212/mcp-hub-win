use std::collections::HashMap;
use std::future::ready;
use std::io;
use std::sync::Arc;

use futures::StreamExt;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue, WWW_AUTHENTICATE};
use reqwest::{Response, StatusCode};
use rmcp::model::{ClientJsonRpcMessage, ClientRequest, ErrorData, ServerJsonRpcMessage};
use rmcp::transport::common::client_side_sse::BoxedSseResponse;
use rmcp::transport::common::http_header::{
    EVENT_STREAM_MIME_TYPE, HEADER_SESSION_ID, JSON_MIME_TYPE,
};
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, InsufficientScopeError, StreamableHttpClient, StreamableHttpError,
    StreamableHttpPostResponse,
};
use sse_stream::SseStream;

use crate::catalog_requests::{CatalogRequests, RawMessage};

const MAX_BODY: usize = 16 * 1024 * 1024;

type HttpError = StreamableHttpError<reqwest::Error>;

#[derive(Clone)]
pub(crate) struct PreservingHttpClient {
    client: reqwest::Client,
    catalog: Arc<CatalogRequests>,
}

impl PreservingHttpClient {
    pub(crate) fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .user_agent(format!("mcp-hub/{}", env!("CARGO_PKG_VERSION")))
                .pool_max_idle_per_host(0)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            catalog: Arc::default(),
        })
    }

    fn decode(&self, body: &[u8]) -> serde_json::Result<ServerJsonRpcMessage> {
        if self.catalog.pending() {
            self.catalog.decode(serde_json::from_slice(body)?)
        } else {
            serde_json::from_slice(body)
        }
    }

    fn preserve_catalog(&self, stream: BoxedSseResponse) -> BoxedSseResponse {
        let catalog = self.catalog.clone();
        stream
            .map(move |event| {
                event.map(|mut event| {
                    if matches!(event.event.as_deref(), None | Some("") | Some("message"))
                        && catalog.pending()
                        && let Some(data) = &mut event.data
                        && let Ok(mut message) = serde_json::from_str::<RawMessage>(data)
                        && catalog.preserve(&mut message)
                    {
                        *data = serde_json::to_string(&message).expect("serializing JSON result");
                    }
                    event
                })
            })
            .boxed()
    }
}

impl StreamableHttpClient for PreservingHttpClient {
    type Error = reqwest::Error;

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxedSseResponse, HttpError> {
        self.get_stream_with_max_sse_event_size(
            uri,
            session_id,
            last_event_id,
            auth_token,
            headers,
            MAX_BODY,
        )
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        max_event_size: usize,
    ) -> Result<BoxedSseResponse, HttpError> {
        let stream = self
            .client
            .get_stream_with_max_sse_event_size(
                uri,
                session_id,
                last_event_id,
                auth_token,
                headers,
                max_event_size,
            )
            .await?;
        Ok(self.preserve_catalog(stream))
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), HttpError> {
        self.client
            .delete_session(uri, session_id, auth_token, headers)
            .await
    }

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.post_message_with_max_sse_event_size(
            uri, message, session_id, auth_token, headers, MAX_BODY,
        )
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        max_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        let mut request = self
            .client
            .post(uri.as_ref())
            .header(ACCEPT, [EVENT_STREAM_MIME_TYPE, JSON_MIME_TYPE].join(", "));
        if let Some(token) = auth_token {
            request = request.bearer_auth(token);
        }
        for (name, value) in headers {
            if matches!(name.as_str(), "accept" | "mcp-session-id" | "last-event-id") {
                return Err(HttpError::ReservedHeaderConflict(name.to_string()));
            }
            request = request.header(name, value);
        }
        if let Some(session_id) = &session_id {
            request = request.header(HEADER_SESSION_ID, session_id.as_ref());
        }
        self.catalog.sent(&message);
        let response = request.json(&message).send().await?;
        let status = response.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
            && let Some(challenge) = response.headers().get(WWW_AUTHENTICATE)
        {
            let challenge = challenge.to_str().map_err(|_| {
                HttpError::UnexpectedServerResponse("invalid www-authenticate header value".into())
            })?;
            return Err(if status == StatusCode::UNAUTHORIZED {
                HttpError::AuthRequired(AuthRequiredError::new(challenge.to_owned()))
            } else {
                HttpError::InsufficientScope(InsufficientScopeError::new(
                    challenge.to_owned(),
                    required_scope(challenge),
                ))
            });
        }

        let expects_reply = matches!(message, ClientJsonRpcMessage::Request(_));
        if matches!(status, StatusCode::ACCEPTED | StatusCode::NO_CONTENT)
            || (status.is_success() && !expects_reply && response.content_length() == Some(0))
        {
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        if status == StatusCode::NOT_FOUND && session_id.is_some() {
            return Err(HttpError::SessionExpired);
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .map(|header| String::from_utf8_lossy(header.as_bytes()).into_owned());
        let response_session = response
            .headers()
            .get(HEADER_SESSION_ID)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let is_json = content_type
            .as_deref()
            .is_some_and(|ty| ty.starts_with(JSON_MIME_TYPE));

        if !status.is_success() {
            let discovery_id = if session_id.is_none()
                && status.is_client_error()
                && !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                && let ClientJsonRpcMessage::Request(request) = &message
                && matches!(request.request, ClientRequest::DiscoverRequest(_))
            {
                Some(&request.id)
            } else {
                None
            };
            if discovery_id.is_none() && !is_json {
                return Err(HttpError::UnexpectedServerResponse(
                    format!("HTTP {status}").into(),
                ));
            }
            let body = bounded_body(response, MAX_BODY).await.map_err(|error| {
                HttpError::UnexpectedServerResponse(format!("HTTP {status}: {error}").into())
            })?;
            let parsed = self.decode(&body);
            if let Some(id) = discovery_id {
                let error = match parsed {
                    Ok(ServerJsonRpcMessage::Error(error)) => error.error,
                    _ => ErrorData::invalid_request(
                        format!(
                            "server/discover rejected with HTTP {status}: {}",
                            preview(&body)
                        ),
                        None,
                    ),
                };
                return Ok(StreamableHttpPostResponse::Json(
                    ServerJsonRpcMessage::error(error, Some(id.clone())),
                    None,
                ));
            }
            if let Ok(error @ ServerJsonRpcMessage::Error(_)) = parsed {
                return Ok(StreamableHttpPostResponse::Json(error, response_session));
            }
            return Err(HttpError::UnexpectedServerResponse(
                format!("HTTP {status}: {}", preview(&body)).into(),
            ));
        }

        if is_json {
            let body = bounded_body(response, MAX_BODY).await?;
            return match self.decode(&body) {
                Ok(message) => Ok(StreamableHttpPostResponse::Json(message, response_session)),
                Err(_) if !expects_reply => Ok(StreamableHttpPostResponse::Accepted),
                Err(error) => Err(HttpError::UnexpectedServerResponse(
                    format!("invalid JSON-RPC response: {error}: {}", preview(&body)).into(),
                )),
            };
        }
        if content_type
            .as_deref()
            .is_some_and(|ty| ty.starts_with(EVENT_STREAM_MIME_TYPE))
        {
            return Ok(StreamableHttpPostResponse::Sse(
                self.preserve_catalog(bounded_sse(response, max_event_size)),
                response_session,
            ));
        }
        Err(HttpError::UnexpectedContentType(content_type))
    }
}

fn required_scope(challenge: &str) -> Option<String> {
    let start = challenge.to_ascii_lowercase().find("scope=")? + "scope=".len();
    let scope = &challenge[start..];
    if let Some(quoted) = scope.strip_prefix('"') {
        return quoted.split_once('"').map(|(value, _)| value.to_owned());
    }
    let value = scope
        .split(|character: char| character == ',' || character == ';' || character.is_whitespace())
        .next()?;
    (!value.is_empty()).then(|| value.to_owned())
}

fn preview(body: &[u8]) -> std::borrow::Cow<'_, str> {
    if body.is_empty() {
        return "<empty>".into();
    }
    String::from_utf8_lossy(&body[..body.len().min(256)]).into()
}

async fn bounded_body(mut response: Response, limit: usize) -> Result<Vec<u8>, HttpError> {
    let too_large = || {
        HttpError::UnexpectedServerResponse(
            format!("HTTP response body exceeds {limit} bytes").into(),
        )
    };
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > limit - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[derive(Default)]
struct EventBytes {
    completed_lines: usize,
    current_line: usize,
    comment: bool,
    previous_cr: bool,
}

impl EventBytes {
    fn observe(&mut self, chunk: &[u8], limit: usize) -> io::Result<()> {
        for &byte in chunk {
            if std::mem::take(&mut self.previous_cr) && byte == b'\n' {
                continue;
            }
            match byte {
                b'\r' | b'\n' => {
                    self.previous_cr = byte == b'\r';
                    if self.current_line == 0 {
                        self.completed_lines = 0;
                    } else if !self.comment {
                        self.completed_lines =
                            self.completed_lines.saturating_add(self.current_line + 1);
                    }
                    self.current_line = 0;
                }
                _ => {
                    if self.current_line == 0 {
                        self.comment = byte == b':';
                    }
                    self.current_line += 1;
                }
            }
            if self.completed_lines.saturating_add(self.current_line) > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("SSE event exceeds {limit} bytes"),
                ));
            }
        }
        Ok(())
    }
}

fn bounded_sse(response: Response, limit: usize) -> BoxedSseResponse {
    let stream = response
        .bytes_stream()
        .scan(Some(EventBytes::default()), move |state, chunk| {
            let Some(mut bytes) = state.take() else {
                return ready(None);
            };
            let bounded = chunk.map_err(io::Error::other).and_then(|chunk| {
                bytes.observe(&chunk, limit)?;
                *state = Some(bytes);
                Ok(chunk)
            });
            ready(Some(bounded))
        });
    SseStream::from_bytes_stream(stream).boxed()
}
