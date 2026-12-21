use std::path::Path;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{HubError, HubErrorCode, HubResult};
use crate::rpc::{RPC_MAX_MESSAGE_BYTES, RpcRequest, RpcRequestEnvelope, RpcResponseEnvelope};

pub fn default_data_root() -> std::path::PathBuf {
    if let Some(value) = std::env::var_os("MCP_HUB_DATA_ROOT") {
        return std::path::PathBuf::from(value);
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    local.join("mcp-hub")
}

pub fn pipe_name(data_root: &Path) -> String {
    let normalized = data_root
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let digest = Sha256::digest(normalized.as_bytes());
    let suffix = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("\\\\.\\pipe\\mcp-hub-v1-{suffix}")
}

pub async fn send_rpc(data_root: &Path, request: RpcRequest) -> HubResult<serde_json::Value> {
    let envelope = RpcRequestEnvelope::new(Uuid::new_v4().to_string(), request);
    send_envelope(&pipe_name(data_root), envelope).await
}

pub async fn ensure_daemon_running(data_root: &Path) -> HubResult<()> {
    ensure_daemon_running_inner(data_root, None).await
}

pub async fn ensure_daemon_running_with_binary(data_root: &Path, binary: &Path) -> HubResult<()> {
    ensure_daemon_running_inner(data_root, Some(binary)).await
}

async fn ensure_daemon_running_inner(data_root: &Path, binary: Option<&Path>) -> HubResult<()> {
    #[cfg(windows)]
    {
        use fs2::FileExt;

        std::fs::create_dir_all(data_root)?;
        let lock_path = data_root.join("daemon.start.lock");
        let lock = tokio::task::spawn_blocking(move || -> HubResult<std::fs::File> {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&lock_path)?;
            file.lock_exclusive()?;
            Ok(file)
        })
        .await
        .map_err(|error| {
            HubError::new(
                HubErrorCode::DaemonUnavailable,
                format!("waiting for daemon start lock: {error}"),
            )
        })??;

        if send_rpc(data_root, RpcRequest::Ping).await.is_ok() {
            drop(lock);
            return Ok(());
        }
        spawn_daemon(data_root, binary)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if send_rpc(data_root, RpcRequest::Ping).await.is_ok() {
                drop(lock);
                return Ok(());
            }
            if Instant::now() >= deadline {
                drop(lock);
                return Err(HubError::new(
                    HubErrorCode::DaemonTimeout,
                    "daemon did not become ready within 10 seconds",
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    #[cfg(not(windows))]
    {
        let _ = data_root;
        let _ = binary;
        Err(HubError::new(
            HubErrorCode::NotSupported,
            "mcp-hub daemon autostart is supported on Windows only",
        ))
    }
}

#[cfg(windows)]
fn spawn_daemon(data_root: &Path, binary: Option<&Path>) -> HubResult<()> {
    let daemon = binary
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("MCP_HUB_DAEMON_BIN").map(std::path::PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(|parent| parent.join("mcp-hubd.exe")))
        })
        .ok_or_else(|| {
            HubError::new(
                HubErrorCode::DaemonUnavailable,
                "could not locate mcp-hubd.exe",
            )
        })?;
    if !daemon.is_file() {
        return Err(HubError::new(
            HubErrorCode::DaemonUnavailable,
            format!(
                "daemon binary not found at {}; build the workspace or set MCP_HUB_DAEMON_BIN",
                daemon.display()
            ),
        ));
    }
    let mut command = std::process::Command::new(&daemon);
    command
        .arg("--data-root")
        .arg(data_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.spawn().map_err(|error| {
        HubError::new(
            HubErrorCode::DaemonUnavailable,
            format!("starting daemon {}: {error}", daemon.display()),
        )
    })?;
    Ok(())
}

#[cfg(windows)]
pub async fn send_envelope(
    pipe: &str,
    envelope: RpcRequestEnvelope,
) -> HubResult<serde_json::Value> {
    use tokio::io::AsyncWriteExt;
    use tokio::net::windows::named_pipe::ClientOptions;

    let mut stream = ClientOptions::new().open(pipe).map_err(|error| {
        HubError::new(
            HubErrorCode::DaemonUnavailable,
            format!("connecting to {pipe}: {error}"),
        )
    })?;
    let mut encoded = serde_json::to_vec(&envelope)?;
    encoded.push(b'\n');
    stream.write_all(&encoded).await?;
    stream.flush().await?;

    let bytes = read_bounded_line(&mut stream, RPC_MAX_MESSAGE_BYTES).await?;
    let response: RpcResponseEnvelope = serde_json::from_slice(&bytes)?;
    if response.version != crate::PROTOCOL_VERSION {
        return Err(HubError::new(
            HubErrorCode::UnsupportedProtocolVersion,
            format!("daemon protocol version {}", response.version),
        ));
    }
    if response.id != envelope.id {
        return Err(HubError::new(
            HubErrorCode::UpstreamProtocol,
            "daemon response id did not match request",
        ));
    }
    match (response.reply.result, response.reply.error) {
        (Some(result), None) => Ok(result),
        (None, Some(error)) => Err(error),
        _ => Err(HubError::new(
            HubErrorCode::UpstreamProtocol,
            "daemon response must contain exactly one of result or error",
        )),
    }
}

#[cfg(not(windows))]
pub async fn send_envelope(
    _pipe: &str,
    _envelope: RpcRequestEnvelope,
) -> HubResult<serde_json::Value> {
    Err(HubError::new(
        HubErrorCode::NotSupported,
        "mcp-hub v0.1 daemon IPC is supported on Windows only",
    ))
}

#[cfg(windows)]
async fn read_bounded_line<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> HubResult<Vec<u8>> {
    use tokio::io::AsyncReadExt;

    let mut result = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = reader.read(&mut chunk).await?;
        if count == 0 {
            return Err(HubError::new(
                HubErrorCode::DaemonUnavailable,
                "daemon closed the pipe before sending a complete response",
            ));
        }
        if let Some(newline) = chunk[..count].iter().position(|byte| *byte == b'\n') {
            if result.len().saturating_add(newline) > max_bytes {
                return Err(HubError::new(
                    HubErrorCode::UpstreamProtocol,
                    "daemon response exceeds the frame limit",
                ));
            }
            result.extend_from_slice(&chunk[..newline]);
            return Ok(result);
        }
        if result.len().saturating_add(count) > max_bytes {
            return Err(HubError::new(
                HubErrorCode::UpstreamProtocol,
                "daemon response exceeds the frame limit",
            ));
        }
        result.extend_from_slice(&chunk[..count]);
    }
}
