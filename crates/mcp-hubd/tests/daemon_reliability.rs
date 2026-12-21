#![cfg(windows)]

use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mcp_hub_core::{RpcRequest, ensure_daemon_running_with_binary, pipe_name, send_rpc};
use tempfile::TempDir;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct DaemonProcess(Option<Child>);

impl DaemonProcess {
    fn stop(mut self) {
        if let Some(mut child) = self.0.take() {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                }
            }
        }
    }
}

impl Drop for DaemonProcess {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_daemon(root: &std::path::Path) -> DaemonProcess {
    let child = Command::new(env!("CARGO_BIN_EXE_mcp-hubd"))
        .arg("--data-root")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .expect("start first daemon");
    DaemonProcess(Some(child))
}

async fn wait_until_ready(root: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if send_rpc(root, RpcRequest::Ping).await.is_ok() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "daemon {} did not become ready",
            pipe_name(root)
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn second_daemon_for_same_data_root_reports_the_existing_instance() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("data");
    let first = spawn_daemon(&root);
    wait_until_ready(&root).await;

    let second = tokio::task::spawn_blocking({
        let root = root.clone();
        move || {
            Command::new(env!("CARGO_BIN_EXE_mcp-hubd"))
                .arg("--data-root")
                .arg(root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .expect("start duplicate daemon")
        }
    })
    .await
    .unwrap();

    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains("already running"),
        "duplicate daemon should explain why it exited, got: {stderr}"
    );

    send_rpc(&root, RpcRequest::Shutdown)
        .await
        .expect("stop first daemon");
    first.stop();
    assert!(
        !root.join("daemon.lock").exists(),
        "normal daemon shutdown should remove its lock file"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_autostart_requests_converge_on_one_daemon() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("data");
    let binary = std::path::PathBuf::from(env!("CARGO_BIN_EXE_mcp-hubd"));

    let (first, second) = tokio::join!(
        ensure_daemon_running_with_binary(&root, &binary),
        ensure_daemon_running_with_binary(&root, &binary)
    );
    assert!(first.is_ok(), "{first:?}");
    assert!(second.is_ok(), "{second:?}");
    send_rpc(&root, RpcRequest::Ping).await.unwrap();

    let log = std::fs::read_to_string(root.join("logs").join("daemon.jsonl")).unwrap();
    assert_eq!(
        log.matches("\"event\":\"daemon_started\"").count(),
        1,
        "{log}"
    );

    send_rpc(&root, RpcRequest::Shutdown).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while root.join("daemon.lock").exists() {
        assert!(Instant::now() < deadline, "daemon did not stop");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
