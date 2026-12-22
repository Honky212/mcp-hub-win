use std::process::Command;

#[test]
fn cli_binary_starts_and_parses_version_and_configure_help() {
    let binary = env!("CARGO_BIN_EXE_mcp-hub");
    let version = Command::new(binary).arg("--version").output().unwrap();
    assert!(
        version.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&version.stderr)
    );
    assert!(String::from_utf8_lossy(&version.stdout).contains("0.3.0"));

    let help = Command::new(binary)
        .args(["client", "configure", "--help"])
        .output()
        .unwrap();
    assert!(
        help.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&help.stderr)
    );
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--apply"));
    assert!(stdout.contains("--dry-run"));
}
