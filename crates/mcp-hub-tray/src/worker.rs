use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use mcp_hub_core::{
    ApprovalQueueItem, ApprovalVerdict, RpcRequest, ensure_daemon_running, send_rpc,
};
use serde_json::Value;

use crate::model;

#[derive(Debug)]
pub enum TrayCommand {
    Refresh,
    Status,
    StartDaemon,
    Decide {
        request_id: String,
        verdict: ApprovalVerdict,
    },
}

#[derive(Debug)]
pub struct StatusSnapshot {
    pub doctor: Value,
    pub cache_bytes: u64,
}

#[derive(Debug)]
pub enum TrayEvent {
    Queue(Result<Vec<ApprovalQueueItem>, String>),
    Status(Result<StatusSnapshot, String>),
    Decision(Result<String, String>),
    DaemonStart(Result<(), String>),
}

pub fn spawn_worker(
    data_root: PathBuf,
    notify: Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<(Sender<TrayCommand>, Receiver<TrayEvent>)> {
    let (command_sender, command_receiver) = mpsc::channel();
    let (event_sender, event_receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("mcp-hub-tray-rpc".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("building tray RPC runtime");
            while let Ok(command) = command_receiver.recv() {
                let events = runtime.block_on(handle_command(&data_root, command));
                for event in events {
                    if event_sender.send(event).is_err() {
                        return;
                    }
                    notify();
                }
            }
        })?;
    Ok((command_sender, event_receiver))
}

async fn handle_command(data_root: &Path, command: TrayCommand) -> Vec<TrayEvent> {
    match command {
        TrayCommand::Refresh => vec![TrayEvent::Queue(fetch_queue(data_root).await)],
        TrayCommand::Status => vec![TrayEvent::Status(fetch_status(data_root).await)],
        TrayCommand::StartDaemon => {
            let started = ensure_daemon_running(data_root)
                .await
                .map_err(|error| format!("{:?}: {}", error.code(), error.message()));
            if started.is_err() {
                vec![TrayEvent::DaemonStart(started)]
            } else {
                vec![
                    TrayEvent::DaemonStart(Ok(())),
                    TrayEvent::Status(fetch_status(data_root).await),
                    TrayEvent::Queue(fetch_queue(data_root).await),
                ]
            }
        }
        TrayCommand::Decide {
            request_id,
            verdict,
        } => {
            let decision = send_rpc(data_root, model::decision_request(&request_id, verdict))
                .await
                .map(|_| request_id)
                .map_err(|error| format!("{:?}: {}", error.code(), error.message()));
            vec![
                TrayEvent::Decision(decision),
                TrayEvent::Queue(fetch_queue(data_root).await),
            ]
        }
    }
}

async fn fetch_queue(data_root: &Path) -> Result<Vec<ApprovalQueueItem>, String> {
    let value = send_rpc(data_root, RpcRequest::ApprovalQueueList)
        .await
        .map_err(|error| format!("{:?}: {}", error.code(), error.message()))?;
    model::parse_queue(&value)
}

async fn fetch_status(data_root: &Path) -> Result<StatusSnapshot, String> {
    let doctor = send_rpc(data_root, RpcRequest::Doctor)
        .await
        .map_err(|error| format!("{:?}: {}", error.code(), error.message()))?;
    let cache_bytes = model::directory_size(&data_root.join("cache").join("results"));
    Ok(StatusSnapshot {
        doctor,
        cache_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn passive_refresh_never_starts_a_missing_daemon() {
        let directory = tempfile::tempdir().unwrap();
        let events = handle_command(directory.path(), TrayCommand::Refresh).await;
        assert_eq!(events.len(), 1);
        assert!(matches!(events.first(), Some(TrayEvent::Queue(Err(_)))));
        assert!(!directory.path().join("daemon.lock").exists());
        assert!(!directory.path().join("daemon.start.lock").exists());
    }
}
