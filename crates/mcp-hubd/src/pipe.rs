use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mcp_hub_core::{
    HubError, HubErrorCode, HubResult, RPC_MAX_MESSAGE_BYTES, RpcReply, RpcRequestEnvelope,
    RpcResponseEnvelope,
};
use serde_json::json;

use crate::state::AppState;

#[cfg(windows)]
pub async fn serve(pipe_name: &str, state: Arc<AppState>) -> anyhow::Result<()> {
    let (stopping, mut stopped) = tokio::sync::watch::channel(false);
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let mut server = create_server(pipe_name, true)?;
    loop {
        tokio::select! {
            result = server.connect() => result?,
            changed = stopped.changed() => {
                if changed.is_err() || *stopped.borrow() {
                    break;
                }
                continue;
            }
            _ = &mut ctrl_c => break,
        }
        let current = server;
        server = create_server(pipe_name, false)?;
        let state = state.clone();
        let stopping_for_client = stopping.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_client(current, &state, &stopping_for_client).await {
                append_log(
                    &state,
                    json!({"event": "connection_error", "error": error.to_string()}),
                );
            }
        });
    }
    Ok(())
}

#[cfg(windows)]
fn create_server(
    pipe_name: &str,
    first_pipe_instance: bool,
) -> anyhow::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first_pipe_instance)
        .reject_remote_clients(true);
    crate::pipe_security::create(&options, pipe_name)
        .map_err(|error| anyhow::anyhow!("creating named pipe {pipe_name}: {error}"))
}

#[cfg(not(windows))]
pub async fn serve(_pipe_name: &str, _state: Arc<AppState>) -> anyhow::Result<()> {
    anyhow::bail!("mcp-hubd v0.1 named-pipe server is supported on Windows only")
}

#[cfg(windows)]
async fn handle_client(
    mut stream: tokio::net::windows::named_pipe::NamedPipeServer,
    state: &Arc<AppState>,
    stopping: &tokio::sync::watch::Sender<bool>,
) -> anyhow::Result<()> {
    let started = Instant::now();
    let bytes = match read_bounded_line(&mut stream, RPC_MAX_MESSAGE_BYTES).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(()),
        Err(error) => {
            let response = RpcResponseEnvelope::new("", RpcReply::err(error));
            write_response(&mut stream, &response).await?;
            return Ok(());
        }
    };
    let envelope: RpcRequestEnvelope = match serde_json::from_slice(&bytes) {
        Ok(envelope) => envelope,
        Err(error) => {
            let response = RpcResponseEnvelope::new(
                "",
                RpcReply::err(HubError::new(
                    HubErrorCode::InvalidArguments,
                    format!("invalid RPC request: {error}"),
                )),
            );
            write_response(&mut stream, &response).await?;
            return Ok(());
        }
    };

    let id = envelope.id.clone();
    if envelope.version != mcp_hub_core::PROTOCOL_VERSION {
        let response = RpcResponseEnvelope::new(
            id,
            RpcReply::err(HubError::new(
                HubErrorCode::UnsupportedProtocolVersion,
                format!("unsupported protocol version {}", envelope.version),
            )),
        );
        write_response(&mut stream, &response).await?;
        return Ok(());
    }

    let method = envelope.request.method_name();
    let (reply, should_stop) = state.handle(envelope.request).await;
    let ok = reply.error.is_none();
    let response = RpcResponseEnvelope::new(id, reply);
    let response_bytes = write_response(&mut stream, &response).await?;
    if should_stop {
        let _ = stopping.send(true);
    }
    append_log(
        state,
        json!({
            "timestamp_unix_ms": SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            "method": method,
            "ok": ok,
            "elapsed_ms": started.elapsed().as_millis(),
            "response_bytes": response_bytes
        }),
    );
    Ok(())
}

#[cfg(windows)]
async fn write_response(
    stream: &mut tokio::net::windows::named_pipe::NamedPipeServer,
    response: &RpcResponseEnvelope,
) -> anyhow::Result<usize> {
    use tokio::io::AsyncWriteExt;

    let mut encoded = serde_json::to_vec(response)?;
    if encoded.len() > RPC_MAX_MESSAGE_BYTES {
        encoded = serde_json::to_vec(&RpcResponseEnvelope::new(
            response.id.clone(),
            RpcReply::err(HubError::new(
                HubErrorCode::ResultTooLarge,
                "response exceeds the named-pipe frame limit",
            )),
        ))?;
    }
    let bytes = encoded.len();
    encoded.push(b'\n');
    stream.write_all(&encoded).await?;
    stream.flush().await?;
    Ok(bytes)
}

#[cfg(windows)]
async fn read_bounded_line<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> HubResult<Option<Vec<u8>>> {
    use tokio::io::AsyncReadExt;

    let mut result = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = reader.read(&mut chunk).await?;
        if count == 0 {
            return if result.is_empty() {
                Ok(None)
            } else {
                Err(HubError::new(
                    HubErrorCode::InvalidArguments,
                    "incomplete RPC frame",
                ))
            };
        }
        if let Some(newline) = chunk[..count].iter().position(|byte| *byte == b'\n') {
            if result.len().saturating_add(newline) > max_bytes {
                return Err(HubError::new(
                    HubErrorCode::InvalidArguments,
                    "RPC frame exceeds limit",
                ));
            }
            result.extend_from_slice(&chunk[..newline]);
            return Ok(Some(result));
        }
        if result.len().saturating_add(count) > max_bytes {
            return Err(HubError::new(
                HubErrorCode::InvalidArguments,
                "RPC frame exceeds limit",
            ));
        }
        result.extend_from_slice(&chunk[..count]);
    }
}

fn append_log(state: &AppState, value: serde_json::Value) {
    let policy = state
        .config_store
        .load()
        .map(|config| config.storage)
        .unwrap_or_default();
    let _ = crate::logging::append(&state.root, value, &policy);
}
