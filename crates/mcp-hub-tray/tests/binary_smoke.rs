use std::process::Command;

#[test]
fn tray_binary_starts_and_reports_version() {
    let binary = env!("CARGO_BIN_EXE_mcp-hub-tray");
    let output = Command::new(binary).arg("--version").output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "mcp-hub-tray 0.3.0"
    );
}
